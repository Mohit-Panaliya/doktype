//! Studio subset (Frappe `frappe/studio`): `Studio App` documents own
//! `Studio Page`s rendered server-side from their `blocks` JSON.
//!
//! Block shape (doktype rendering contract, modelled on Studio's block
//! tree): a JSON array (or `{"blocks": [...]}`) of block objects
//! `{type|component, text|content|html, children?, props?}`. Rendering:
//! * `text` blocks: escaped text in a paragraph (MiniJinja `{{ }}` and
//!   `{% %}` in text/html are evaluated with the page variables and
//!   `frappe.session.user` in scope);
//! * `html` blocks: raw HTML (authored by System Managers, like Web
//!   Page HTML sections);
//! * component blocks: look up the `Studio Component` by name/id and
//!   render its `block` with its inputs as variables;
//! * `data_list` blocks: wire a DocType as a data source —
//!   `{type:"data_list", doctype, limit?, fields?, list_title?}`
//!   renders a permission-checked (viewer) list server-side
//!   (borrowed from Frappe Studio's data-source wiring);
//! * unknown types render as a `div` with their text content.
//!
//! Pages render at `/studio/<route>` (published only; guests only with
//! `allow_guest`). The Desk block editor (`/admin/studio`) edits blocks
//! with drag-and-drop + a Tailwind palette and saves straight to the
//! database — pages render on the next request, no build step (Frappe
//! Studio's export-to-source + vite build pipeline is not ported;
//! app bundles are doktype's source-carrying vehicle instead).

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::Response;
use loco_rs::prelude::*;
use serde_json::{json, Map, Value as Json};

use crate::doctype::{DocTypeRegistry, Document};
use crate::document_service::{self, ListOptions};
use crate::permissions::UserContext;
use crate::{authz, shared};

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn html_response(contents: String) -> Result<Response> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(contents))
        .map_err(|err| Error::Message(err.to_string()))
}

fn redirect(location: &str) -> Result<Response> {
    Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, location)
        .body(Body::empty())
        .map_err(|err| Error::Message(err.to_string()))
}

async fn auth_user(ctx: &AppContext, headers: &HeaderMap) -> Option<UserContext> {
    let auth = authz::authenticate(ctx, headers, &Method::GET).await.ok()?;
    authz::user_context(ctx, &auth).await.ok()
}

fn engine_error(err: crate::error::EngineError) -> Error {
    Error::Message(format!("{err}"))
}

fn flag(doc: &Document, key: &str) -> bool {
    doc.get_i64(key).map(|v| v != 0).unwrap_or(false)
}

fn layout(title: &str, body: &str) -> String {
    format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{} · doktype studio</title>
<style>
  :root {{ color-scheme: light; }}
  body {{ margin: 0; font-family: system-ui, sans-serif; background: #fff; color: #171717; }}
  header.top {{ display: flex; align-items: center; gap: 16px; padding: 10px 20px; background: #fff; border-bottom: 1px solid #e5e5e5; }}
  header.top .brand {{ font-weight: 700; text-decoration: none; color: #171717; }}
  main {{ max-width: 880px; margin: 0 auto; padding: 28px 20px 60px; }}
  h1 {{ font-size: 24px; }}
</style></head>
<body><header class="top"><a class="brand" href="/studio">doktype studio</a></header>
<main>{}</main>
</body></html>"#,
        escape(title),
        body
    )
}

fn variable_map(page: &Document) -> Map<String, Json> {
    let mut vars = Map::new();
    if let Some(rows) = page.get("variables").and_then(Json::as_array) {
        for row in rows {
            let Some(key) = row.get("key").and_then(Json::as_str) else {
                continue;
            };
            let raw = row.get("value").and_then(Json::as_str).unwrap_or("");
            let typ = row.get("type").and_then(Json::as_str).unwrap_or("");
            let value = match typ {
                "Number" => match raw.parse::<i64>() {
                    Ok(n) => json!(n),
                    Err(_) => raw.parse::<f64>().map(|n| json!(n)).unwrap_or(Json::Null),
                },
                "Boolean" => json!(raw == "1" || raw.eq_ignore_ascii_case("true")),
                "JSON" => serde_json::from_str(raw).unwrap_or(Json::String(raw.to_string())),
                _ => Json::String(raw.to_string()),
            };
            vars.insert(key.to_string(), value);
        }
    }
    vars
}

fn render_template(text: &str, vars: &Map<String, Json>) -> String {
    if !text.contains("{{") && !text.contains("{%") {
        return text.to_string();
    }
    let mut env = minijinja::Environment::new();
    if env.add_template("block", text).is_err() {
        return text.to_string();
    }
    let rendered: Result<String, String> = (|| {
        let template = env.get_template("block").map_err(|e| e.to_string())?;
        template
            .render(minijinja::Value::from_serialize(Json::Object(vars.clone())))
            .map_err(|e| e.to_string())
    })();
    rendered.unwrap_or_else(|_| text.to_string())
}

fn block_text(block: &Map<String, Json>) -> String {
    for key in ["text", "content", "html", "value"] {
        if let Some(v) = block.get(key).and_then(|v| v.as_str()) {
            if !v.is_empty() {
                return v.to_string();
            }
        }
    }
    String::new()
}

async fn find_component(ctx: &AppContext, name: &str) -> Option<Document> {
    let db = shared::turso_db(ctx).ok()?;
    let registry = shared::registry(ctx).ok()?;
    if !registry.contains("Studio Component") {
        return None;
    }
    let admin = UserContext {
        email: "Administrator".to_string(),
        roles: vec!["Administrator".to_string()],
        is_admin: true,
    };
    // By document name first.
    if let Ok(doc) =
        document_service::get(db.connection(), &registry, "Studio Component", name, &admin).await
    {
        return Some(doc);
    }
    let options = ListOptions {
        limit: 200,
        fields: vec!["*".to_string()],
        ..Default::default()
    };
    let Ok((rows, _)) = document_service::list(
        db.connection(),
        &registry,
        "Studio Component",
        &admin,
        &options,
    )
    .await
    else {
        return None;
    };
    let matched = rows.into_iter().map(Document::from_value).find(|doc| {
        doc.get_str("component_name") == Some(name) || doc.get_str("component_id") == Some(name)
    })?;
    // List projections exclude child tables (inputs): reload by name.
    let doc_name = matched.name()?.to_string();
    match document_service::get(
        db.connection(),
        &registry,
        "Studio Component",
        &doc_name,
        &admin,
    )
    .await
    {
        Ok(full) => Some(full),
        Err(_) => Some(matched),
    }
}

async fn render_blocks(
    ctx: &AppContext,
    blocks: &[Json],
    vars: &Map<String, Json>,
    depth: usize,
    viewer: &UserContext,
) -> String {
    if depth > 16 {
        return String::new();
    }
    let mut out = String::new();
    for block in blocks {
        let Some(map) = block.as_object() else {
            continue;
        };
        let block_type = map
            .get("type")
            .or_else(|| map.get("component"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let text = block_text(map);
        match block_type.as_str() {
            "html" | "HTML" => {
                out.push_str(&render_template(&text, vars));
            }
            "text" | "Text" | "paragraph" | "heading" | "heading1" | "heading2" | "heading3" => {
                let tag = match block_type.as_str() {
                    "heading1" => "h1",
                    "heading2" => "h2",
                    "heading3" => "h3",
                    "heading" => "h2",
                    _ => "p",
                };
                out.push_str(&format!(
                    "<{tag}>{}</{tag}>",
                    escape(&render_template(&text, vars))
                ));
            }
            "" => {
                if !text.is_empty() {
                    out.push_str(&render_template(&text, vars));
                }
            }
            "data_list" | "datalist" | "data-list" => {
                out.push_str(&data_list_html(ctx, viewer, map).await);
            }
            other => {
                // Component reference: render the component's own block
                // with page variables plus its declared inputs.
                match find_component(ctx, other).await {
                    Some(component) => {
                        if flag(&component, "is_disabled") {
                            continue;
                        }
                        let mut merged = vars.clone();
                        // Block-level props win over declared inputs.
                        if let Some(props) = map.get("props").and_then(|v| v.as_object()) {
                            for (key, value) in props {
                                merged.insert(key.clone(), value.clone());
                            }
                        }
                        if let Some(inputs) = component.get("inputs").and_then(Json::as_array) {
                            for input in inputs {
                                if let (Some(key), Some(value)) = (
                                    input.get("key").and_then(|v| v.as_str()),
                                    input.get("value").and_then(|v| v.as_str()),
                                ) {
                                    merged.insert(key.to_string(), Json::String(value.to_string()));
                                }
                            }
                        }
                        if let Some(props) = map.get("props").and_then(|v| v.as_object()) {
                            for (key, value) in props {
                                merged.insert(key.clone(), value.clone());
                            }
                        }
                        let inner = component.get_str("block").unwrap_or("").to_string();
                        let parsed: Vec<Json> = serde_json::from_str::<Json>(&inner)
                            .ok()
                            .and_then(|v| match v {
                                Json::Array(rows) => Some(rows),
                                Json::Object(obj) => {
                                    obj.get("blocks").and_then(|b| b.as_array()).cloned()
                                }
                                _ => None,
                            })
                            .unwrap_or_default();
                        if parsed.is_empty() {
                            out.push_str(&render_template(&inner, &merged));
                        } else {
                            out.push_str(
                                &Box::pin(render_blocks(ctx, &parsed, &merged, depth + 1, viewer))
                                    .await,
                            );
                        }
                    }
                    None => {
                        if !text.is_empty() {
                            out.push_str(&format!(
                                "<div>{}</div>",
                                escape(&render_template(&text, vars))
                            ));
                        }
                    }
                }
            }
        }
        if let Some(children) = map.get("children").and_then(|v| v.as_array()) {
            out.push_str(&Box::pin(render_blocks(ctx, children, vars, depth + 1, viewer)).await);
        }
    }
    out
}

/// Render a `data_list` block: a permission-checked list of documents
/// from a DocType (viewer-scoped via `list_with_ctx`). Configuration
/// lives on the block (`doctype`, `limit`, `fields`, `list_title`) or
/// under `props`. Any failure (unknown DocType, no read permission)
/// renders nothing — data blocks fail closed.
async fn data_list_html(ctx: &AppContext, viewer: &UserContext, map: &Map<String, Json>) -> String {
    let props = map.get("props").and_then(|v| v.as_object());
    let get = |key: &str| map.get(key).or_else(|| props.and_then(|p| p.get(key)));
    let doctype = get("doctype")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if doctype.is_empty() {
        return String::new();
    }
    let (db, registry) = match (shared::turso_db(ctx), shared::registry(ctx)) {
        (Ok(db), Ok(registry)) => (db, registry),
        _ => return String::new(),
    };
    let Some(dt) = registry.get(&doctype) else {
        return String::new();
    };
    let limit = get("limit")
        .and_then(|v| v.as_i64())
        .unwrap_or(10)
        .clamp(1, 100);
    let title_field = dt.title_field().to_string();
    let mut fields: Vec<String> = get("fields")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if fields.is_empty() {
        fields.push(title_field.clone());
    }
    // Display fallbacks (description/title) must be projected too, or
    // doctypes without an explicit title_field render bare hashes.
    for cand in [
        &title_field,
        &"description".to_string(),
        &"title".to_string(),
        &"name".to_string(),
    ] {
        let cand = cand.as_str();
        if dt.field(cand).is_some() && !fields.iter().any(|f| f == cand) {
            fields.push(cand.to_string());
        }
    }
    if !fields.iter().any(|f| f == "name") {
        fields.push("name".to_string());
    }
    let options = ListOptions {
        limit,
        fields,
        ..Default::default()
    };
    let Ok((rows, _)) = document_service::list_with_ctx(
        db.connection(),
        &registry,
        &doctype,
        viewer,
        &options,
        Some(ctx),
    )
    .await
    else {
        return String::new();
    };
    let heading = get("list_title")
        .or_else(|| get("title"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let mut out = String::from("<section class=\"doktype-data-list\">");
    if !heading.is_empty() {
        out.push_str(&format!("<h3>{}</h3>", escape(heading)));
    }
    out.push_str("<ul>");
    // Display preference: explicit title_field, then description/title.
    // (title_field defaults to "name", which would shadow both.)
    let mut candidates: Vec<&str> = Vec::new();
    if title_field != "name" {
        candidates.push(title_field.as_str());
    }
    candidates.extend(["description", "title", "name"]);
    for row in &rows {
        let display = candidates
            .iter()
            .find_map(|cand| {
                row.get(*cand)
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_default();
        out.push_str(&format!("<li>{}</li>", escape(&display)));
    }
    out.push_str("</ul></section>");
    out
}

fn parse_blocks(raw: &str) -> Vec<Json> {
    match serde_json::from_str::<Json>(raw) {
        Ok(Json::Array(rows)) => rows,
        Ok(Json::Object(obj)) => obj
            .get("blocks")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default(),
        _ => vec![json!({"type": "text", "text": raw.to_string()})],
    }
}

async fn render_page(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(route): Path<String>,
) -> Result<Response> {
    let user = auth_user(&ctx, &headers).await;
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    if !registry.contains("Studio Page") {
        return Err(Error::NotFound);
    }
    let viewer = user
        .clone()
        .unwrap_or_else(|| UserContext::new("Guest", vec!["Guest".to_string(), "All".to_string()]));
    let options = ListOptions {
        limit: 1,
        fields: vec!["*".to_string()],
        filters: json!([["route", "=", route], ["published", "=", 1]]),
        ..Default::default()
    };
    let (rows, _) = document_service::list_with_ctx(
        db.connection(),
        &registry,
        "Studio Page",
        &viewer,
        &options,
        Some(&ctx),
    )
    .await
    .map_err(engine_error)?;
    let Some(row) = rows.first() else {
        return Err(Error::NotFound);
    };
    // List projections exclude child tables: reload for variables.
    // Published pages are site chrome (like Website Theme CSS), so the
    // reload runs as the system user; guest gating already happened.
    let page_name = row
        .get("name")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string();
    let sys_user = UserContext {
        email: "Administrator".to_string(),
        roles: vec!["Administrator".to_string()],
        is_admin: true,
    };
    let page = match document_service::get_with_ctx(
        db.connection(),
        &registry,
        "Studio Page",
        &page_name,
        &sys_user,
        Some(&ctx),
    )
    .await
    {
        Ok(doc) => doc,
        Err(_) => Document::from_value(row.clone()),
    };
    if user.is_none() && !flag(&page, "allow_guest") {
        return redirect(&format!("/admin/login?next=/studio/{}", escape(&route)));
    }
    let title = page.get_str("page_title").unwrap_or("").to_string();
    let mut vars = variable_map(&page);
    vars.insert(
        "frappe".to_string(),
        json!({"session": {"user": viewer.email}}),
    );
    let blocks_raw = page.get_str("blocks").unwrap_or("").to_string();
    let rendered = render_blocks(&ctx, &parse_blocks(&blocks_raw), &vars, 0, &viewer).await;
    let body = format!(
        r#"<h1>{}</h1><div class="studio-page">{}</div>"#,
        escape(&title),
        rendered
    );
    html_response(layout(&title, &body))
}

async fn studio_index(State(ctx): State<AppContext>, headers: HeaderMap) -> Result<Response> {
    let user = auth_user(&ctx, &headers).await;
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    if !registry.contains("Studio App") {
        return Err(Error::NotFound);
    }
    let viewer = user
        .clone()
        .unwrap_or_else(|| UserContext::new("Guest", vec!["Guest".to_string(), "All".to_string()]));
    let options = ListOptions {
        limit: 200,
        fields: vec![
            "app_name".to_string(),
            "app_title".to_string(),
            "route".to_string(),
            "app_home".to_string(),
        ],
        ..Default::default()
    };
    let Ok((apps, _)) = document_service::list_with_ctx(
        db.connection(),
        &registry,
        "Studio App",
        &viewer,
        &options,
        Some(&ctx),
    )
    .await
    else {
        return html_response(layout("Studio", "<main><p>No studio apps yet.</p></main>"));
    };
    let mut items = String::new();
    for app in &apps {
        let name = app.get("app_name").and_then(Json::as_str).unwrap_or("");
        let title = app
            .get("app_title")
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(name);
        let route = app.get("route").and_then(Json::as_str).unwrap_or("");
        let href = if !route.is_empty() {
            format!("/studio/{route}")
        } else {
            format!("/studio/apps/{name}")
        };
        items.push_str(&format!(
            r#"<div class="card"><a href="{}">{}</a></div>"#,
            escape(&href),
            escape(title)
        ));
    }
    if items.is_empty() {
        items = "<p>No studio apps yet.</p>".to_string();
    }
    let body = format!(r#"<h1>Studio Apps</h1><div class="cards">{items}</div>"#);
    html_response(layout("Studio", &body))
}

/// Boot payload for one app (Frappe `get_app_boot` analogue): the app
/// doc plus its published pages.
pub async fn app_boot(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    app_name: &str,
    user: &UserContext,
) -> Result<Json, String> {
    let app = document_service::get(db, registry, "Studio App", app_name, user)
        .await
        .map_err(|err| err.to_string())?;
    let options = ListOptions {
        limit: 500,
        fields: vec![
            "page_name".to_string(),
            "page_title".to_string(),
            "route".to_string(),
            "published".to_string(),
        ],
        filters: json!([["studio_app", "=", app_name]]),
        ..Default::default()
    };
    let (pages, _) =
        document_service::list_with_ctx(db, registry, "Studio Page", user, &options, Some(ctx))
            .await
            .map_err(|err| err.to_string())?;
    Ok(json!({
        "app": app.as_json(),
        "pages": pages,
    }))
}

pub fn routes() -> Routes {
    Routes::new()
        .add("/studio", get(studio_index))
        .add("/studio/{route}", get(render_page))
}
