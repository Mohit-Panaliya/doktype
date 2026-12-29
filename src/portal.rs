//! Website portal (Frappe `website/portal.py` + `www/me.py` subset):
//! server-rendered pages for signed-in users.
//!
//! v1 scope, documented: `/me` lists the Portal Settings menu entries with
//! per-DocType counts plus the account section (avatar/name/roles with
//! links to profile, password and connected apps); `/me/profile` edits
//! the user's own first/last name, image and language; `/me/password`
//! changes the password after verifying the current one; `/me/apps`
//! lists OAuth clients holding refresh tokens for the user with
//! per-app revoke. Form posts use double-submit CSRF (cookie vs hidden
//! field, mirroring the API header check). `/portal/<route>` lists the
//! user's readable documents (search + pagination);
//! `/portal/<route>/<name>` shows one document with its comments.
//! Routes live under `/portal` (Frappe mounts bare DocType
//! routes; a dynamic catch-all would collide with the API surface here), and
//! unauthenticated visitors are redirected to the Desk login.

use axum::body::Body;
use std::collections::HashMap;

use axum::extract::{Form, Path, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::Response;
use loco_rs::prelude::*;
use sea_orm::{ConnectionTrait, DbBackend, IntoActiveModel, Statement, Value as SqlValue};
use serde_json::{json, Value as Json};

use crate::doctype::Document;
use crate::document_service::{self, ListOptions};
use crate::permissions::UserContext;
use crate::{authz, shared};

const PAGE_SIZE: i64 = 20;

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

fn layout(title: &str, body: &str, user: Option<&UserContext>) -> String {
    let header = user
        .map(|u| {
            format!(
                r#"<header class="top"><a href="/me" class="brand">doktype</a>
      <nav><a href="/me">Home</a><a href="/admin">Desk</a></nav>
      <span class="who">{}</span></header>"#,
                escape(&u.email)
            )
        })
        .unwrap_or_default();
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
  .cards {{ display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 12px; }}
  .card {{ display: block; padding: 14px 16px; background: #fff; border: 1px solid #e5e5e5; border-radius: 10px; text-decoration: none; color: inherit; }}
  .card:hover {{ border-color: #a3a3a3; }}
  .card .count {{ font-size: 22px; font-weight: 700; }}
  .card .label {{ color: #525252; font-size: 14px; }}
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
  h2 {{ font-size: 15px; margin: 22px 0 8px; }}
  .comment {{ background: #fff; border: 1px solid #e5e5e5; border-radius: 10px; padding: 10px 14px; margin-bottom: 8px; }}
  .comment .meta {{ color: #737373; font-size: 12px; margin-bottom: 4px; }}
  .empty {{ color: #737373; font-size: 14px; }}
  .account {{ display: flex; align-items: center; gap: 14px; background: #fff; border: 1px solid #e5e5e5; border-radius: 10px; padding: 16px; margin-bottom: 18px; }}
  .avatar {{ width: 52px; height: 52px; border-radius: 50%; object-fit: cover; background: #e5e5e5; }}
  .avatar-fallback {{ width: 52px; height: 52px; border-radius: 50%; background: #2563eb; color: #fff; display: inline-flex; align-items: center; justify-content: center; font-size: 20px; font-weight: 700; }}
  .account .who-name {{ font-size: 16px; font-weight: 600; }}
  .account .roles {{ color: #737373; font-size: 12.5px; }}
  .account nav {{ margin-left: auto; display: flex; gap: 14px; font-size: 13.5px; }}
  form.portal-form {{ background: #fff; border: 1px solid #e5e5e5; border-radius: 10px; padding: 18px; display: grid; gap: 12px; max-width: 520px; }}
  form.portal-form label {{ font-size: 13px; color: #404040; display: grid; gap: 4px; }}
  form.portal-form input, form.portal-form select {{ padding: 8px 10px; border: 1px solid #d4d4d4; border-radius: 7px; font-size: 14px; }}
  form.portal-form button {{ justify-self: start; padding: 8px 16px; border-radius: 7px; border: 1px solid #d4d4d4; background: #fff; font-size: 14px; cursor: pointer; }}
  .ok {{ color: #15803d; font-size: 13.5px; }}
</style></head>
<body>{}{}
</body></html>"#,
        escape(title),
        header,
        body
    )
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|part| {
            let (key, value) = part.trim().split_once('=')?;
            (key == name).then(|| value.to_string())
        })
}

/// Double-submit CSRF for portal forms: the hidden field must equal the
/// csrf_token cookie (Bearer/API-key clients without the cookie pass).
fn csrf_ok(headers: &HeaderMap, form: &HashMap<String, String>) -> bool {
    match cookie_value(headers, "csrf_token") {
        Some(expected) => form.get("csrf_token").map(|v| v == &expected).unwrap_or(false),
        None => true,
    }
}

fn csrf_input(headers: &HeaderMap) -> String {
    match cookie_value(headers, "csrf_token") {
        Some(value) => format!(
            r#"<input type="hidden" name="csrf_token" value="{}">"#,
            escape(&value)
        ),
        None => String::new(),
    }
}

fn csrf_forbidden() -> Error {
    Error::CustomError(
        StatusCode::FORBIDDEN,
        loco_rs::controller::ErrorDetail::with_reason("CSRF token missing or incorrect"),
    )
}

async fn own_user_doc(ctx: &AppContext, user: &UserContext) -> Option<Document> {
    let db = shared::turso_db(ctx).ok()?;
    let registry = shared::registry(ctx).ok()?;
    document_service::get_with_ctx(
        db.connection(),
        &registry,
        "User",
        &user.email,
        user,
        Some(ctx),
    )
    .await
    .ok()
}

fn display_name(doc: Option<&Document>, email: &str) -> String {
    if let Some(doc) = doc {
        let full = doc.get_str("full_name").unwrap_or("").trim();
        if !full.is_empty() {
            return full.to_string();
        }
        let joined = [doc.get_str("first_name").unwrap_or("").trim(), doc.get_str("last_name").unwrap_or("").trim()]
            .iter()
            .filter(|s| !s.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");
        if !joined.is_empty() {
            return joined;
        }
    }
    email.split('@').next().unwrap_or(email).to_string()
}

/// Portal Settings menu entries visible to the user (role gate when set).
async fn menu_items(ctx: &AppContext, user: &UserContext) -> Result<Vec<Document>> {
    let db = shared::turso_db(ctx)?;
    let registry = shared::registry(ctx)?;
    let settings = match document_service::get(
        db.connection(),
        &registry,
        "Portal Settings",
        "Portal Settings",
        user,
    )
    .await
    {
        Ok(doc) => doc,
        Err(_) => return Ok(Vec::new()),
    };
    let rows = settings
        .get("portal_menu_items")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(rows
        .into_iter()
        .map(Document::from_value)
        .filter(|item| {
            let role = item.get_str("role").unwrap_or("");
            role.is_empty() || user.email == "Administrator" || user.roles.iter().any(|r| r == role)
        })
        .filter(|item| {
            !item.get_str("route").unwrap_or("").trim().is_empty()
                && !item
                    .get_str("reference_doctype")
                    .unwrap_or("")
                    .trim()
                    .is_empty()
        })
        .collect())
}

async fn count_docs(ctx: &AppContext, user: &UserContext, doctype: &str) -> Result<i64> {
    let db = shared::turso_db(ctx)?;
    let registry = shared::registry(ctx)?;
    let options = ListOptions {
        limit: 1,
        ..Default::default()
    };
    let (_, total) = document_service::list_with_ctx(
        db.connection(),
        &registry,
        doctype,
        user,
        &options,
        Some(ctx),
    )
    .await
    .map_err(|err| Error::Message(format!("portal count {doctype}: {err}")))?;
    Ok(total)
}

async fn me_page(State(ctx): State<AppContext>, headers: HeaderMap) -> Result<Response> {
    let Some(user) = auth_user(&ctx, &headers).await else {
        return redirect("/admin/login?next=/me");
    };
    let items = menu_items(&ctx, &user).await?;
    let mut cards = String::new();
    for item in &items {
        let doctype = item.get_str("reference_doctype").unwrap_or("");
        let route = item.get_str("route").unwrap_or("");
        let title = item.get_str("title").unwrap_or(doctype);
        let count = count_docs(&ctx, &user, doctype).await.unwrap_or(0);
        cards.push_str(&format!(
            r#"<a class="card" href="/portal/{}"><div class="count">{}</div><div class="label">{}</div></a>"#,
            escape(route),
            count,
            escape(title)
        ));
    }
    if cards.is_empty() {
        cards = r#"<p class="empty">No portal items yet. Add them in Portal Settings from the Desk.</p>"#.to_string();
    }
    let own = own_user_doc(&ctx, &user).await;
    let display = display_name(own.as_ref(), &user.email);
    let image = own
        .as_ref()
        .and_then(|d| d.get_str("user_image"))
        .unwrap_or("")
        .trim()
        .to_string();
    let avatar = if !image.is_empty() {
        format!(r#"<img class="avatar" src="{}" alt="">"#, escape(&image))
    } else {
        format!(
            r#"<span class="avatar-fallback">{}</span>"#,
            escape(
                &display
                    .chars()
                    .next()
                    .map(|c| c.to_string())
                    .unwrap_or_default()
            )
        )
    };
    let account = format!(
        r#"<section class="account">{avatar}<div><div class="who-name">{}</div><div class="roles">{} · {}</div></div><nav><a href="/me/profile">Edit Profile</a><a href="/me/password">Reset Password</a><a href="/me/apps">Third-party Apps</a></nav></section>"#,
        escape(&display),
        escape(&user.email),
        escape(&user.roles.join(", "))
    );
    let body = format!(
        r#"<main>{account}<h1>Hello, {}</h1><p class="sub">Your documents, grouped by type.</p>
    <div class="cards">{cards}</div></main>"#,
        escape(&display)
    );
    html_response(layout("Home", &body, Some(&user)))
}

fn find_item(items: &[Document], route: &str) -> Option<(String, String)> {
    items.iter().find_map(|item| {
        if item.get_str("route").unwrap_or("") == route {
            Some((
                item.get_str("reference_doctype").unwrap_or("").to_string(),
                item.get_str("title").unwrap_or(route).to_string(),
            ))
        } else {
            None
        }
    })
}

async fn list_page(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(route): Path<String>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Result<Response> {
    let Some(user) = auth_user(&ctx, &headers).await else {
        return redirect(&format!("/admin/login?next=/portal/{route}"));
    };
    let items = menu_items(&ctx, &user).await?;
    let Some((doctype, title)) = find_item(&items, &route) else {
        return Err(Error::NotFound);
    };
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    let meta = document_service::meta(&registry, &doctype).map_err(engine_error)?;
    let q = params.get("q").cloned().unwrap_or_default();
    let page: i64 = params
        .get("page")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
        .max(0);
    // Search matches the field users see: the title field, else the first
    // visible text field (e.g. ToDo.description), else the name.
    let search_field = if !meta.title_field.is_empty() {
        meta.title_field.clone()
    } else {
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
    };
    let filters = if q.trim().is_empty() {
        Json::Null
    } else {
        json!([[search_field, "like", format!("%{}%", q.trim())]])
    };
    let options = ListOptions {
        limit_start: page * PAGE_SIZE,
        limit: PAGE_SIZE,
        order_by: "modified desc".to_string(),
        fields: Vec::new(),
        filters,
    };
    let (rows, total) = document_service::list_with_ctx(
        db.connection(),
        &registry,
        &doctype,
        &user,
        &options,
        Some(&ctx),
    )
    .await
    .map_err(engine_error)?;
    let title_field = meta.title_field.clone();
    let mut table_rows = String::new();
    for row in &rows {
        let name = row.get("name").and_then(Json::as_str).unwrap_or("");
        let label = if title_field.is_empty() {
            name.to_string()
        } else {
            row.get(&title_field)
                .and_then(Json::as_str)
                .unwrap_or(name)
                .to_string()
        };
        let modified = row.get("modified").and_then(Json::as_str).unwrap_or("");
        table_rows.push_str(&format!(
            r#"<tr><td><a href="/portal/{}/{}/{}">{}</a></td><td>{}</td><td>{}</td></tr>"#,
            escape(&route),
            escape(name),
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
        r#"<main><h1>{title}</h1><p class="sub">{total} documents</p>
    <form class="search" method="get"><input name="q" value="{q}" placeholder="Search">
    <button type="submit">Search</button></form>
    <table><thead><tr><th>Title</th><th>ID</th><th>Modified</th></tr></thead>
    <tbody>{table_rows}</tbody></table>
    <div class="pager">{prev}{next}</div></main>"#,
        title = escape(&title),
        total = total,
        q = escape(&q),
    );
    html_response(layout(&title, &body, Some(&user)))
}

async fn detail_page(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path((route, name)): Path<(String, String)>,
) -> Result<Response> {
    let Some(user) = auth_user(&ctx, &headers).await else {
        return redirect(&format!("/admin/login?next=/portal/{route}/{name}"));
    };
    let items = menu_items(&ctx, &user).await?;
    let Some((doctype, title)) = find_item(&items, &route) else {
        return Err(Error::NotFound);
    };
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    let doc = document_service::get_with_ctx(
        db.connection(),
        &registry,
        &doctype,
        &name,
        &user,
        Some(&ctx),
    )
    .await
    .map_err(engine_error)?;
    let meta = document_service::meta(&registry, &doctype).map_err(engine_error)?;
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
    let info = crate::comments::docinfo(db.connection(), &registry, &user, &doctype, &name)
        .await
        .map_err(engine_error)?;
    let mut comments = String::new();
    if let Some(rows) = info.get("comments").and_then(Json::as_array) {
        for c in rows.iter().rev().take(20) {
            let owner = c.get("owner").and_then(Json::as_str).unwrap_or("");
            let created = c.get("creation").and_then(Json::as_str).unwrap_or("");
            let content = c.get("content").and_then(Json::as_str).unwrap_or("");
            comments.push_str(&format!(
                r#"<div class="comment"><div class="meta">{} · {}</div>{}</div>"#,
                escape(owner),
                escape(created),
                escape(content)
            ));
        }
    }
    if comments.is_empty() {
        comments = r#"<p class="empty">No comments yet.</p>"#.to_string();
    }
    let body = format!(
        r#"<main><p class="sub"><a href="/portal/{route}">← {title}</a></p>
    <h1>{name}</h1>
    <dl>{fields}</dl>
    <h2>Timeline</h2>{comments}</main>"#,
        route = escape(&route),
        title = escape(&title),
        name = escape(&name),
    );
    html_response(layout(&name, &body, Some(&user)))
}


async fn profile_page(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response> {
    let Some(user) = auth_user(&ctx, &headers).await else {
        return redirect("/admin/login?next=/me/profile");
    };
    let own = own_user_doc(&ctx, &user).await;
    let saved = if params.contains_key("saved") {
        r#"<p class="ok">Profile saved.</p>"#
    } else {
        ""
    };
    let mut options_html = String::new();
    if let (Ok(db), Ok(registry)) = (shared::turso_db(&ctx), shared::registry(&ctx)) {
        let opts = ListOptions {
            limit: 200,
            fields: vec!["name".into(), "language_name".into()],
            ..Default::default()
        };
        if let Ok((rows, _)) = document_service::list_with_ctx(
            db.connection(),
            &registry,
            "Language",
            &user,
            &opts,
            Some(&ctx),
        )
        .await
        {
            let current = own
                .as_ref()
                .and_then(|d| d.get_str("language"))
                .unwrap_or("");
            for row in rows {
                let code = row.get("name").and_then(Json::as_str).unwrap_or("");
                let label = row
                    .get("language_name")
                    .and_then(Json::as_str)
                    .unwrap_or(code);
                let selected = if code == current { " selected" } else { "" };
                options_html.push_str(&format!(
                    r#"<option value="{}"{}>{}</option>"#,
                    escape(code),
                    selected,
                    escape(label)
                ));
            }
        }
    }
    let field = |name: &str| {
        own.as_ref()
            .and_then(|d| d.get_str(name))
            .unwrap_or("")
            .to_string()
    };
    let body = format!(
        r#"<main><h1>Edit Profile</h1>{saved}<form class="portal-form" method="post" action="/me/profile">{csrf}
    <label>Email<input type="text" value="{}" readonly></label>
    <label>First name<input name="first_name" value="{}"></label>
    <label>Last name<input name="last_name" value="{}"></label>
    <label>Profile image URL<input name="user_image" value="{}" placeholder="/files/..."></label>
    <label>Language<select name="language">{options}</select></label>
    <button type="submit">Save Profile</button></form></main>"#,
        escape(&user.email),
        escape(&field("first_name")),
        escape(&field("last_name")),
        escape(&field("user_image")),
        csrf = csrf_input(&headers),
        options = options_html,
        saved = saved
    );
    html_response(layout("Edit Profile", &body, Some(&user)))
}

async fn profile_submit(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Result<Response> {
    let Some(user) = auth_user(&ctx, &headers).await else {
        return redirect("/admin/login?next=/me/profile");
    };
    if !csrf_ok(&headers, &form) {
        return Err(csrf_forbidden());
    }
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    let sys = crate::app_bundle::system_user();
    // finish_update expects the submitted values (it derives the profile
    // full name from them and writes it back), like the Desk save flow.
    let mut patch = Document::new();
    for field in ["first_name", "last_name", "user_image", "language"] {
        if let Some(value) = form.get(field) {
            patch.set(field, value.clone());
        }
    }
    let submitted = patch.clone();
    document_service::update(
        &ctx,
        db.connection(),
        &registry,
        "User",
        &user.email,
        patch,
        &sys,
    )
    .await
    .map_err(engine_error)?;
    crate::users_sync::finish_update(&ctx, &user.email, &submitted).await?;
    redirect("/me/profile?saved=1")
}

async fn password_page(State(ctx): State<AppContext>, headers: HeaderMap) -> Result<Response> {
    let Some(user) = auth_user(&ctx, &headers).await else {
        return redirect("/admin/login?next=/me/password");
    };
    let body = format!(
        r#"<main><h1>Reset Password</h1><form class="portal-form" method="post" action="/me/password">{csrf}
    <label>Current password<input type="password" name="current_password" autocomplete="current-password"></label>
    <label>New password<input type="password" name="new_password" autocomplete="new-password"></label>
    <label>Confirm new password<input type="password" name="confirm_password" autocomplete="new-password"></label>
    <button type="submit">Update Password</button></form></main>"#,
        csrf = csrf_input(&headers)
    );
    html_response(layout("Reset Password", &body, Some(&user)))
}

async fn password_submit(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Result<Response> {
    let Some(user) = auth_user(&ctx, &headers).await else {
        return redirect("/admin/login?next=/me/password");
    };
    if !csrf_ok(&headers, &form) {
        return Err(csrf_forbidden());
    }
    let new_password = form
        .get("new_password")
        .cloned()
        .unwrap_or_default();
    if new_password.chars().count() < 8 {
        return Err(Error::BadRequest(
            "Password must be at least 8 characters".into(),
        ));
    }
    if form.get("confirm_password").cloned().unwrap_or_default() != new_password {
        return Err(Error::BadRequest("Passwords do not match".into()));
    }
    let model = crate::models::users::Model::find_by_email(&ctx.db, &user.email)
        .await
        .map_err(|_| Error::Unauthorized("Invalid session".into()))?;
    let current = form.get("current_password").cloned().unwrap_or_default();
    if !model.verify_password(&current) {
        return Err(Error::BadRequest("Current password is incorrect".into()));
    }
    model
        .into_active_model()
        .reset_password(&ctx.db, &new_password)
        .await?;
    redirect("/me?password=changed")
}

async fn apps_page(State(ctx): State<AppContext>, headers: HeaderMap) -> Result<Response> {
    let Some(user) = auth_user(&ctx, &headers).await else {
        return redirect("/admin/login?next=/me/apps");
    };
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    let sys = crate::app_bundle::system_user();
    let mut names: HashMap<String, String> = HashMap::new();
    let opts = ListOptions {
        limit: 500,
        fields: vec!["client_id".into(), "app_name".into()],
        ..Default::default()
    };
    if let Ok((rows, _)) = document_service::list_with_ctx(
        db.connection(),
        &registry,
        "OAuth Client",
        &sys,
        &opts,
        Some(&ctx),
    )
    .await
    {
        for row in rows {
            if let (Some(cid), Some(app)) = (
                row.get("client_id").and_then(Json::as_str),
                row.get("app_name").and_then(Json::as_str),
            ) {
                names.insert(cid.to_string(), app.to_string());
            }
        }
    }
    let rows = db
        .connection()
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT DISTINCT \"client_id\" FROM \"__doktype_oauth_refresh\" WHERE \"email\" = ? AND COALESCE(\"revoked\", 0) = 0 AND COALESCE(\"client_id\", '') <> '' ORDER BY \"client_id\"",
            [SqlValue::String(Some(user.email.clone()))],
        ))
        .await
        .unwrap_or_default();
    let csrf = csrf_input(&headers);
    let mut items = String::new();
    for row in &rows {
        let cid = row
            .try_get::<Option<String>>("", "client_id")
            .ok()
            .flatten()
            .unwrap_or_default();
        if cid.is_empty() {
            continue;
        }
        let label = names.get(&cid).cloned().unwrap_or_else(|| cid.clone());
        items.push_str(&format!(
            r#"<div class="card"><div class="label">{}</div><form method="post" action="/me/apps/revoke">{csrf}<input type="hidden" name="client_id" value="{}"><button type="submit">Revoke</button></form></div>"#,
            escape(&label),
            escape(&cid)
        ));
    }
    if items.is_empty() {
        items = r#"<p class="empty">No third-party apps connected.</p>"#.to_string();
    }
    let body = format!(
        r#"<main><h1>Third-party Apps</h1><p class="sub">Apps holding refresh tokens for your account. Revoking signs them out.</p><div class="cards">{items}</div></main>"#
    );
    html_response(layout("Third-party Apps", &body, Some(&user)))
}

async fn apps_revoke(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Result<Response> {
    let Some(user) = auth_user(&ctx, &headers).await else {
        return redirect("/admin/login?next=/me/apps");
    };
    if !csrf_ok(&headers, &form) {
        return Err(csrf_forbidden());
    }
    let client_id = form
        .get("client_id")
        .cloned()
        .unwrap_or_default();
    if client_id.is_empty() {
        return Err(Error::BadRequest("client_id is required".into()));
    }
    let db = shared::turso_db(&ctx)?;
    db.connection()
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE \"__doktype_oauth_refresh\" SET \"revoked\" = 1 WHERE \"email\" = ? AND \"client_id\" = ?",
            [
                SqlValue::String(Some(user.email.clone())),
                SqlValue::String(Some(client_id)),
            ],
        ))
        .await
        .map_err(|err| Error::Message(format!("revoke connected app: {err}")))?;
    redirect("/me/apps")
}

pub fn routes() -> Routes {
    Routes::new()
        .add("/me", get(me_page))
        .add("/me/profile", get(profile_page).post(profile_submit))
        .add("/me/password", get(password_page).post(password_submit))
        .add("/me/apps", get(apps_page))
        .add("/me/apps/revoke", post(apps_revoke))
        .add("/portal/{route}", get(list_page))
        .add("/portal/{route}/{name}", get(detail_page))
}
