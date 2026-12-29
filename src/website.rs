//! Bare website routes + published Web Pages (Frappe `website/router.py`,
//! `page_renderers/document_page.py`, `website/doctype/web_page` subset).
//!
//! v1 scope, documented: a DocType opts in with `has_web_view`; its list is
//! served at its `route` (default: lowercase, spaces removed, pluralized by
//! a trailing `s`) and documents at `<route>/<name>`. Anonymous access is
//! allowed only with `allow_guest_to_view`; otherwise a readable document
//! and a logged-in user are required (login redirect like the portal).
//! Published `Web Page` documents render at `/webpages/<route>` with
//! MiniJinja main sections, date windows, and simple Page Builder blocks;
//! the default `Website Theme` CSS is injected into every website page.
//! Dynamic routes: a DocType `route` may contain `<fieldname>` segments
//! (e.g. `notices/<category>`) captured from the path and AND-ed into the
//! list (and verified on the detail page). Web Pages support Frappe's
//! `context_script` (evaluated in the script sandbox with the doc as
//! args, returned object merged into the template context), custom
//! `javascript`, and `content_type = Slideshow` rendering a linked
//! `Website Slideshow`. Theme `custom_scss` is compiled with the SCSS
//! subset compiler (`src/scss.rs`: variables, nesting, media bubbling)
//! and prepended to the theme's custom CSS.

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::Response;
use chrono::NaiveDateTime;
use loco_rs::prelude::*;
use serde_json::{json, Value as Json};

use crate::doctype::{DocType, Document};
use crate::document_service::{self, ListOptions};
use crate::permissions::UserContext;
use crate::{authz, shared};

const PAGE_SIZE: i64 = 20;
const DATETIME: &str = "%Y-%m-%d %H:%M:%S";

fn engine_error(err: crate::error::EngineError) -> Error {
    Error::Message(format!("{err}"))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// A theme's custom CSS is author-supplied site CSS: strip `</style`
/// breakouts (case-insensitive) so the page can't be broken out of.
fn sanitize_css(css: &str) -> String {
    let mut out = css.to_string();
    loop {
        let lowered = out.to_ascii_lowercase();
        let Some(idx) = lowered.find("</style") else {
            break;
        };
        out.replace_range(idx..idx + 6, "");
    }
    out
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

/// The default Website Theme's custom CSS (Frappe injects the site theme
/// stylesheet into every website page).
async fn theme_css(ctx: &AppContext, user: Option<&UserContext>) -> String {
    let db = match shared::turso_db(ctx) {
        Ok(db) => db,
        Err(_) => return String::new(),
    };
    let registry = match shared::registry(ctx) {
        Ok(registry) => registry,
        Err(_) => return String::new(),
    };
    if !registry.contains("Website Theme") {
        return String::new();
    }
    // Theme CSS is site chrome, not user data: always read as the system
    // user (a Guest page view must still get the site theme).
    let admin = UserContext {
        email: "Administrator".to_string(),
        roles: vec!["Administrator".to_string(), "System Manager".to_string()],
        is_admin: true,
    };
    let _ = user;
    let options = ListOptions {
        limit: 200,
        fields: vec!["*".to_string()],
        ..Default::default()
    };
    let Ok((rows, _)) = document_service::list(
        db.connection(),
        &registry,
        "Website Theme",
        &admin,
        &options,
        // Default::default() has no theme filter; scan is fine at v1 scale.
    )
    .await
    else {
        return String::new();
    };
    // Prefer the flagged default; else the first theme with custom CSS.
    let mut fallback = String::new();
    for row in rows {
        let is_default = matches!(
            row.get("is_default"),
            Some(Json::Number(n)) if n.as_i64() == Some(1)
        ) || matches!(row.get("is_default"), Some(Json::Bool(true)));
        let custom_css = row
            .get("custom_css")
            .and_then(Json::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(sanitize_css)
            .unwrap_or_default();
        let scss = row.get("custom_scss").and_then(Json::as_str).unwrap_or("");
        let compiled = if scss.trim().is_empty() {
            String::new()
        } else {
            let mut vars: Vec<(String, String)> = Vec::new();
            for (field, var) in [
                ("primary_color", "primary-color"),
                ("text_color", "text-color"),
                ("background_color", "background-color"),
                ("font_size", "font-size"),
            ] {
                if let Some(value) = row
                    .get(field)
                    .and_then(Json::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    vars.push((var.to_string(), value.to_string()));
                }
            }
            match crate::scss::compile_scss(scss, &vars) {
                Ok(css) => sanitize_css(&css),
                Err(err) => {
                    tracing::warn!(
                        theme = row.get("theme").and_then(Json::as_str).unwrap_or(""),
                        error = %err,
                        "custom_scss failed to compile; serving custom_css only"
                    );
                    String::new()
                }
            }
        };
        let css = [compiled, custom_css]
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if css.is_empty() {
            continue;
        }
        if is_default {
            return css;
        }
        if fallback.is_empty() {
            fallback = css;
        }
    }
    fallback
}

fn layout(title: &str, body: &str, user: Option<&UserContext>, css: &str) -> String {
    let header = user
        .map(|u| {
            format!(
                r#"<header class="top"><a href="/" class="brand">doktype</a>
      <nav><a href="/admin">Desk</a><a href="/me">Portal</a></nav>
      <span class="who">{}</span></header>"#,
                escape(&u.email)
            )
        })
        .unwrap_or_else(|| {
            r#"<header class="top"><a href="/" class="brand">doktype</a>
      <nav><a href="/admin/login">Login</a></nav></header>"#
                .to_string()
        });
    format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{} · doktype</title>
<style>
  :root {{ color-scheme: light; }}
  body {{ margin: 0; font-family: system-ui, sans-serif; background: #f5f5f5; color: #171717; }}
  header.top {{ display: flex; align-items: center; gap: 16px; padding: 10px 20px; background: #fff; border-bottom: 1px solid #e5e5e5; }}
  header.top .brand {{ font-weight: 700; text-decoration: none; color: #171717; }}
  header.top nav a {{ margin-right: 12px; color: #525252; text-decoration: none; font-size: 14px; }}
  header.top nav a:hover {{ color: #171717; }}
  header.top .who {{ margin-left: auto; font-size: 13px; color: #737373; }}
  main {{ max-width: 1040px; margin: 0 auto; padding: 24px 20px 60px; }}
  h1 {{ font-size: 22px; margin: 0 0 4px; }}
  p.sub {{ margin: 0 0 20px; color: #737373; font-size: 14px; }}
  table {{ width: 100%; border-collapse: collapse; background: #fff; border: 1px solid #e5e5e5; border-radius: 10px; overflow: hidden; }}
  th, td {{ text-align: left; padding: 8px 12px; border-bottom: 1px solid #f0f0f0; font-size: 14px; }}
  th {{ background: #fafafa; color: #737373; font-weight: 500; }}
  tr:last-child td {{ border-bottom: none; }}
  td a {{ color: #171717; font-weight: 500; text-decoration: none; }}
  td a:hover {{ text-decoration: underline; }}
  .search {{ display: flex; gap: 8px; margin-bottom: 12px; }}
  .search input {{ flex: 1; max-width: 320px; padding: 7px 10px; border: 1px solid #d4d4d4; border-radius: 7px; font-size: 14px; }}
  .search button, .pager a {{ padding: 7px 12px; border: 1px solid #d4d4d4; border-radius: 7px; background: #fff; font-size: 14px; text-decoration: none; color: #171717; }}
  .pager {{ display: flex; gap: 8px; margin-top: 12px; }}
  dl {{ display: grid; grid-template-columns: 200px 1fr; gap: 2px 16px; background: #fff; border: 1px solid #e5e5e5; border-radius: 10px; padding: 16px; }}
  dt {{ color: #737373; font-size: 13px; padding: 5px 0; }}
  dd {{ margin: 0; font-size: 14px; padding: 5px 0; border-bottom: 1px solid #f5f5f5; word-break: break-word; }}
  .empty {{ color: #737373; font-size: 14px; }}
  .web-page {{ background: #fff; border: 1px solid #e5e5e5; border-radius: 10px; padding: 24px; }}
  .web-page .shade {{ background: #fafafa; }}
  {css}
</style></head>
<body>{header}
{body}
</body></html>"#,
        escape(title),
        header = header,
        body = body,
        css = css,
    )
}

fn default_route(meta: &DocType) -> String {
    if !meta.route.trim().is_empty() {
        return meta.route.trim().trim_matches('/').to_string();
    }
    let base = meta.name.to_ascii_lowercase().replace(' ', "");
    if base.ends_with('s') {
        base
    } else {
        format!("{base}s")
    }
}

fn display_field(meta: &DocType) -> String {
    if !meta.title_field.trim().is_empty() {
        return meta.title_field.clone();
    }
    meta.data_fields()
        .filter(|f| !f.hidden && !f.is_table())
        .filter(|f| {
            matches!(
                f.fieldtype.as_str(),
                "Data" | "Text" | "Small Text" | "Long Text" | "Text Editor"
            )
        })
        .map(|f| f.fieldname.clone())
        .next()
        .unwrap_or_else(|| "name".to_string())
}

async fn find_meta(ctx: &AppContext, route: &str) -> Result<Option<DocType>> {
    let registry = shared::registry(ctx)?;
    for meta in registry.web_view_doctypes() {
        if default_route(&meta) == route {
            return Ok(Some(meta));
        }
    }
    Ok(None)
}

fn route_template(meta: &DocType) -> Vec<String> {
    default_route(meta)
        .split('/')
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .collect()
}

fn is_placeholder(segment: &str) -> bool {
    segment.starts_with('<') && segment.ends_with('>') && segment.len() > 2
}

fn match_template(template: &[String], segments: &[&str]) -> Option<Vec<(String, String)>> {
    if template.len() != segments.len() {
        return None;
    }
    let mut captured = Vec::new();
    for (want, got) in template.iter().zip(segments.iter()) {
        if is_placeholder(want) {
            captured.push((want[1..want.len() - 1].to_string(), (*got).to_string()));
        } else if want != got {
            return None;
        }
    }
    Some(captured)
}

fn substitute_route(template: &[String], captured: &[(String, String)]) -> String {
    template
        .iter()
        .map(|segment| {
            if is_placeholder(segment) {
                let name = &segment[1..segment.len() - 1];
                captured
                    .iter()
                    .find(|(field, _)| field == name)
                    .map(|(_, value)| value.clone())
                    .unwrap_or_else(|| segment.clone())
            } else {
                segment.clone()
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

async fn slideshow_html(ctx: &AppContext, viewer: &UserContext, name: &str) -> String {
    let Ok(db) = shared::turso_db(ctx) else {
        return String::new();
    };
    let Ok(registry) = shared::registry(ctx) else {
        return String::new();
    };
    let Ok(doc) = document_service::get_with_ctx(
        db.connection(),
        &registry,
        "Website Slideshow",
        name,
        viewer,
        Some(ctx),
    )
    .await
    else {
        return String::new();
    };
    let mut items = String::new();
    if let Some(slides) = doc.get("slideshow_items").and_then(Json::as_array) {
        for slide in slides {
            let image = slide.get("image").and_then(Json::as_str).unwrap_or("");
            let heading = slide.get("heading").and_then(Json::as_str).unwrap_or("");
            let description = slide
                .get("description")
                .and_then(Json::as_str)
                .unwrap_or("");
            let url = slide.get("url").and_then(Json::as_str).unwrap_or("");
            let img = if image.trim().is_empty() {
                String::new()
            } else {
                format!(r#"<img src="{}" alt="{}">"#, escape(image), escape(heading))
            };
            let caption = format!(
                "<figcaption><h2>{}</h2><p>{}</p></figcaption>",
                escape(heading),
                escape(description)
            );
            let inner = format!("{img}{caption}");
            items.push_str(&format!(
                r#"<figure class="slideshow-slide">{}</figure>"#,
                if url.trim().is_empty() {
                    inner
                } else {
                    format!(r#"<a href="{}">{}</a>"#, escape(url), inner)
                }
            ));
        }
    }
    format!(r#"<div class="slideshow">{items}</div>"#)
}

fn parse_date(value: Option<&str>) -> Option<NaiveDateTime> {
    let text = value?.trim();
    NaiveDateTime::parse_from_str(text, DATETIME)
        .ok()
        .or_else(|| NaiveDateTime::parse_from_str(&format!("{text} 00:00:00"), DATETIME).ok())
}

async fn webview_list_inner(
    ctx: AppContext,
    headers: HeaderMap,
    meta: DocType,
    captured: Vec<(String, String)>,
    route_path: String,
    params: std::collections::HashMap<String, String>,
) -> Result<Response> {
    let user = auth_user(&ctx, &headers).await;
    if user.is_none() && !meta.allow_guest_to_view {
        return redirect(&format!("/admin/login?next=/{}", escape(&route_path)));
    }
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    let q = params.get("q").cloned().unwrap_or_default();
    let page: i64 = params
        .get("page")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
        .max(0);
    let search_field = display_field(&meta);
    let mut filter_triples: Vec<Json> = captured
        .iter()
        .map(|(field, value)| json!([field, "=", value]))
        .collect();
    if !q.trim().is_empty() {
        filter_triples.push(json!([search_field, "like", format!("%{}%", q.trim())]));
    }
    let filters = if filter_triples.is_empty() {
        Json::Null
    } else {
        Json::Array(filter_triples)
    };
    let mut projection = vec!["name".to_string(), "modified".to_string()];
    if !search_field.is_empty() && !projection.contains(&search_field) {
        projection.push(search_field.clone());
    }
    if !meta.title_field.is_empty() && !projection.contains(&meta.title_field) {
        projection.push(meta.title_field.clone());
    }
    let options = ListOptions {
        limit_start: page * PAGE_SIZE,
        limit: PAGE_SIZE,
        order_by: "modified desc".to_string(),
        fields: projection,
        filters,
    };
    let viewer = user
        .clone()
        .unwrap_or_else(|| UserContext::new("Guest", vec!["Guest".to_string(), "All".to_string()]));
    let (rows, total) = match document_service::list_with_ctx(
        db.connection(),
        &registry,
        &meta.name,
        &viewer,
        &options,
        Some(&ctx),
    )
    .await
    {
        Ok(v) => v,
        Err(err) => return Err(engine_error(err)),
    };
    let title_field = meta.title_field.clone();
    let mut table_rows = String::new();
    for row in &rows {
        let name = row.get("name").and_then(Json::as_str).unwrap_or("");
        let label = if title_field.is_empty() {
            row.get(&search_field)
                .and_then(Json::as_str)
                .map(str::to_string)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| name.to_string())
        } else {
            row.get(&title_field)
                .and_then(Json::as_str)
                .unwrap_or(name)
                .to_string()
        };
        let modified = row.get("modified").and_then(Json::as_str).unwrap_or("");
        table_rows.push_str(&format!(
            r#"<tr><td><a href="/{}/{}">{}</a></td><td>{}</td><td>{}</td></tr>"#,
            escape(&route_path),
            escape(name),
            escape(&label),
            escape(name),
            escape(modified)
        ));
    }
    if table_rows.is_empty() {
        table_rows = r#"<tr><td colspan="3" class="empty">Nothing here yet.</td></tr>"#.to_string();
    }
    let q_param = if q.trim().is_empty() {
        String::new()
    } else {
        format!("&q={}", escape(q.trim()))
    };
    let prev = if page > 0 {
        format!(r#"<a href="?page={}{q_param}">Previous</a>"#, page - 1)
    } else {
        String::new()
    };
    let next = if (page + 1) * PAGE_SIZE < total {
        format!(r#"<a href="?page={}{q_param}">Next</a>"#, page + 1)
    } else {
        String::new()
    };
    let body = format!(
        r#"<main><h1>{}</h1><p class="sub">{} documents</p>
    <form class="search" method="get"><input name="q" value="{}" placeholder="Search">
    <button type="submit">Search</button></form>
    <table><thead><tr><th>Title</th><th>ID</th><th>Modified</th></tr></thead>
    <tbody>{}</tbody></table>
    <div class="pager">{}{}</div></main>"#,
        escape(&meta.name),
        total,
        escape(&q),
        table_rows,
        prev,
        next
    );
    let css = theme_css(&ctx, user.as_ref()).await;
    html_response(layout(&meta.name, &body, user.as_ref(), &css))
}

async fn webview_detail_inner(
    ctx: AppContext,
    headers: HeaderMap,
    meta: DocType,
    captured: Vec<(String, String)>,
    route_path: String,
    name: String,
) -> Result<Response> {
    let user = auth_user(&ctx, &headers).await;
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    let doc = if let Some(u) = &user {
        document_service::get_with_ctx(db.connection(), &registry, &meta.name, &name, u, Some(&ctx))
            .await
            .map_err(engine_error)?
    } else if meta.allow_guest_to_view {
        let guest = UserContext::new("Guest", vec!["Guest".to_string(), "All".to_string()]);
        document_service::get_with_ctx(
            db.connection(),
            &registry,
            &meta.name,
            &name,
            &guest,
            Some(&ctx),
        )
        .await
        .map_err(engine_error)?
    } else {
        return redirect(&format!(
            "/admin/login?next=/{}/{}",
            escape(&route_path),
            escape(&name)
        ));
    };
    // Dynamic-route captures must match the document's own field values.
    for (field, value) in &captured {
        if doc.get_str(field).map(str::trim) != Some(value.trim()) {
            return Err(Error::NotFound);
        }
    }
    let mut fields = String::new();
    for field in meta.data_fields() {
        if field.hidden || field.is_table() {
            continue;
        }
        let value = match doc.get(&field.fieldname) {
            None | Some(Json::Null) => String::new(),
            Some(Json::String(text)) => text.clone(),
            Some(other) => other.to_string(),
        };
        if value.trim().is_empty() {
            continue;
        }
        let label = if field.label.is_empty() {
            field.fieldname.clone()
        } else {
            field.label.clone()
        };
        fields.push_str(&format!(
            "<dt>{}</dt><dd>{}</dd>",
            escape(&label),
            escape(&value)
        ));
    }
    let body = format!(
        r#"<main><p class="sub"><a href="/{}">← {}</a></p>
    <h1>{}</h1><dl>{}</dl></main>"#,
        escape(&route_path),
        escape(&meta.name),
        escape(&name),
        fields
    );
    let css = theme_css(&ctx, user.as_ref()).await;
    html_response(layout(&name, &body, user.as_ref(), &css))
}

async fn web_page_view(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(route): Path<String>,
) -> Result<Response> {
    let user = auth_user(&ctx, &headers).await;
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    if !registry.contains("Web Page") {
        return Err(Error::NotFound);
    }
    let viewer = user
        .clone()
        .unwrap_or_else(|| UserContext::new("Guest", vec!["Guest".to_string(), "All".to_string()]));
    let segments: Vec<&str> = route.split('/').filter(|s| !s.is_empty()).collect();
    // Resolution order (Frappe DocumentPage): exact published route first
    // (single segment), then dynamic_route templates with <param>
    // segments capturing path parts into the template context.
    let exact_options = ListOptions {
        limit: 1,
        fields: vec!["*".to_string()],
        filters: json!([["route", "=", route], ["published", "=", 1]]),
        ..Default::default()
    };
    let (exact_rows, _) = document_service::list_with_ctx(
        db.connection(),
        &registry,
        "Web Page",
        &viewer,
        &exact_options,
        Some(&ctx),
    )
    .await
    .map_err(engine_error)?;
    let mut captured: Vec<(String, String)> = Vec::new();
    let row_owned;
    let row: &Json = if let Some(first) = exact_rows.first() {
        row_owned = first.clone();
        &row_owned
    } else {
        let dyn_options = ListOptions {
            limit: 200,
            fields: vec!["*".to_string()],
            filters: json!([["dynamic_route", "=", 1], ["published", "=", 1]]),
            ..Default::default()
        };
        let (candidates, _) = document_service::list_with_ctx(
            db.connection(),
            &registry,
            "Web Page",
            &viewer,
            &dyn_options,
            Some(&ctx),
        )
        .await
        .map_err(engine_error)?;
        let mut found: Option<(Json, Vec<(String, String)>)> = None;
        for candidate in candidates {
            let template_route = candidate
                .get("route")
                .and_then(Json::as_str)
                .unwrap_or("")
                .trim_matches('/');
            if template_route.is_empty() {
                continue;
            }
            let template: Vec<String> = template_route
                .split('/')
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            if !template.iter().any(|s| is_placeholder(s)) {
                continue;
            }
            if let Some(params) = match_template(&template, &segments) {
                found = Some((candidate, params));
                break;
            }
        }
        let Some((candidate, params)) = found else {
            return Err(Error::NotFound);
        };
        captured = params;
        row_owned = candidate;
        &row_owned
    };
    let row = row.clone();
    let page = Document::from_value(row.clone());
    let now = chrono::Local::now().naive_local();
    if let Some(start) = parse_date(page.get_str("start_date")) {
        if now < start {
            return Err(Error::NotFound);
        }
    }
    if let Some(end) = parse_date(page.get_str("end_date")) {
        if now > end {
            return Err(Error::NotFound);
        }
    }
    let title = page.get_str("title").unwrap_or("").to_string();
    let show_title = matches!(page.get("show_title"), Some(Json::Number(n)) if n.as_i64() != Some(0))
        || matches!(page.get("show_title"), Some(Json::Bool(true)));
    let content_type = page
        .get_str("content_type")
        .unwrap_or("Rich Text")
        .to_string();
    let raw = if content_type.eq_ignore_ascii_case("HTML") {
        page.get_str("main_section_html")
            .or_else(|| page.get_str("main_section"))
            .unwrap_or("")
            .to_string()
    } else {
        page.get_str("main_section").unwrap_or("").to_string()
    };
    let mut context = row.as_object().cloned().unwrap_or_default();
    context.insert("doc".to_string(), row.clone());
    if !captured.is_empty() {
        let mut params = serde_json::Map::new();
        for (key, value) in &captured {
            context.insert(key.clone(), json!(value));
            params.insert(key.clone(), json!(value));
        }
        context.insert("params".to_string(), Json::Object(params));
    }
    context.insert("title".to_string(), json!(title));
    context.insert("route".to_string(), json!(route));
    context.insert(
        "frappe".to_string(),
        json!({
            "session": { "user": viewer.email },
            "utils": { "nowdate": chrono::Local::now().format("%Y-%m-%d").to_string() },
        }),
    );
    if let Some(script) = page
        .get_str("context_script")
        .filter(|s| !s.trim().is_empty())
    {
        if crate::feature_flags::enabled(&ctx, "server_scripts").await {
            let args = json!({"doc": row.clone(), "route": route, "title": title});
            match crate::scripts::run_context_script(&ctx, script, args) {
                Ok(Json::Object(extra)) => {
                    for (key, value) in extra {
                        if key != "doc" {
                            context.insert(key, value);
                        }
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    return Err(Error::BadRequest(format!(
                        "Web Page context script failed: {err}"
                    )))
                }
            }
        }
    }
    let rendered = if raw.contains("{{") || raw.contains("{%") {
        let mut env = minijinja::Environment::new();
        env.add_template("web_page", &raw)
            .map_err(|err| Error::BadRequest(format!("Invalid Web Page template: {err}")))?;
        env.get_template("web_page")
            .map_err(|err| Error::BadRequest(format!("Invalid Web Page template: {err}")))?
            .render(minijinja::Value::from_serialize(Json::Object(context)))
            .map_err(|err| Error::BadRequest(format!("Web Page template failed: {err}")))?
    } else {
        raw
    };
    let mut blocks_html = String::new();
    if let Some(blocks) = page.get("page_blocks").and_then(Json::as_array) {
        for block in blocks {
            if matches!(block.get("hide_block"), Some(Json::Number(n)) if n.as_i64() == Some(1))
                || matches!(block.get("hide_block"), Some(Json::Bool(true)))
            {
                continue;
            }
            let heading = block.get("title").and_then(Json::as_str).unwrap_or("");
            let content = block.get("content").and_then(Json::as_str).unwrap_or("");
            let template = block
                .get("web_template")
                .and_then(Json::as_str)
                .unwrap_or("");
            let classes = [block.get("css_class").and_then(Json::as_str).unwrap_or("")]
                .iter()
                .filter(|s| !s.trim().is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            let class_attr = if classes.is_empty() {
                String::new()
            } else {
                format!(" class=\"web-block {}\"", escape(&classes))
            };
            let shade = if matches!(block.get("add_shade"), Some(Json::Number(n)) if n.as_i64() == Some(1))
                || matches!(block.get("add_shade"), Some(Json::Bool(true)))
            {
                " shade"
            } else {
                ""
            };
            let inner = if template.trim().is_empty() {
                [
                    if heading.is_empty() {
                        String::new()
                    } else {
                        format!("<h2>{}</h2>", escape(heading))
                    },
                    content.to_string(),
                ]
                .concat()
            } else {
                format!(
                    "<div{cls}><p class=\"empty\">Web Template: {tpl}</p>{content}</div>",
                    cls = class_attr,
                    tpl = escape(template),
                    content = content
                )
            };
            blocks_html.push_str(&format!(
                "<section class=\"web-block{shade}\"{class_attr}>{inner}</section>",
                shade = shade,
                class_attr = if template.trim().is_empty() {
                    class_attr
                } else {
                    String::new()
                },
                inner = inner
            ));
        }
    }
    let rendered = if content_type.eq_ignore_ascii_case("Slideshow") {
        let slideshow_name = page.get_str("slideshow").unwrap_or("").trim();
        if slideshow_name.is_empty() {
            rendered
        } else {
            slideshow_html(&ctx, &viewer, slideshow_name).await
        }
    } else {
        rendered
    };
    let custom_css = sanitize_css(page.get_str("css").unwrap_or(""));
    let theme = theme_css(&ctx, user.as_ref()).await;
    let css = format!("{theme}\n{custom_css}");
    let heading = if show_title {
        format!(r#"<h1>{}</h1>"#, escape(&title))
    } else {
        String::new()
    };
    let js = page.get_str("javascript").unwrap_or("");
    let script_tag = if js.trim().is_empty() {
        String::new()
    } else {
        format!("<script>\n{js}\n</script>")
    };
    let body = format!(
        r#"<main><div class="web-page">{heading}<div class="web-page-body">{rendered}</div>{blocks}{scripts}</div></main>"#,
        heading = heading,
        rendered = rendered,
        blocks = blocks_html,
        scripts = script_tag
    );
    html_response(layout(&title, &body, user.as_ref(), &css))
}

pub fn routes() -> Routes {
    Routes::new().add("/webpages/{*rest}", get(web_page_view))
}

/// Try the bare web-view routes for an unmatched path (called from the SPA
/// fallback, which owns `/{*path}`): `<route>` lists and `<route>/<name>`
/// details for DocTypes with `has_web_view`. `None` means "not a web-view
/// route" so the caller can fall back to the Desk SPA; `Some(result)` is
/// the route's own outcome (including its errors).
pub async fn try_webview(
    ctx: &AppContext,
    headers: &HeaderMap,
    params: &std::collections::HashMap<String, String>,
    path: &str,
) -> Option<Result<Response>> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [route] => {
            if let Ok(Some(meta)) = find_meta(ctx, route).await {
                return Some(
                    webview_list_inner(
                        ctx.clone(),
                        headers.clone(),
                        meta,
                        Vec::new(),
                        (*route).to_string(),
                        params.clone(),
                    )
                    .await,
                );
            }
        }
        [route, name] => {
            if let Ok(Some(meta)) = find_meta(ctx, route).await {
                return Some(
                    webview_detail_inner(
                        ctx.clone(),
                        headers.clone(),
                        meta,
                        Vec::new(),
                        (*route).to_string(),
                        (*name).to_string(),
                    )
                    .await,
                );
            }
        }
        _ => {}
    }
    // Dynamic routes: templates with <field> segments (route =
    // "notices/<category>") match segment-wise; captured values filter
    // the list and are verified against the document on detail pages.
    let registry = shared::registry(ctx).ok()?;
    for meta in registry.list() {
        if !meta.has_web_view {
            continue;
        }
        let template = route_template(&meta);
        if !template.iter().any(|s| is_placeholder(s)) {
            continue;
        }
        if segments.len() == template.len() {
            if let Some(captured) = match_template(&template, &segments) {
                let route_path = substitute_route(&template, &captured);
                return Some(
                    webview_list_inner(
                        ctx.clone(),
                        headers.clone(),
                        meta,
                        captured,
                        route_path,
                        params.clone(),
                    )
                    .await,
                );
            }
        }
        if segments.len() == template.len() + 1 {
            if let Some(captured) = match_template(&template, &segments[..template.len()]) {
                let route_path = substitute_route(&template, &captured);
                let name = segments[template.len()].to_string();
                return Some(
                    webview_detail_inner(
                        ctx.clone(),
                        headers.clone(),
                        meta,
                        captured,
                        route_path,
                        name,
                    )
                    .await,
                );
            }
        }
    }
    None
}
