//! Frappe REST API v2 routes used by the Desk frontend.
//!
//! `/api/v2/document/<doctype>` (GET/QUERY/POST), `/api/v2/document/<doctype>/<name>`
//! (GET/PATCH/PUT/DELETE), `/api/v2/doctype/<doctype>/count` and `/meta`.
//! Note that Frappe uses the non-standard HTTP method "QUERY" for list reads.

use std::collections::HashMap;

use axum::{
    body::Bytes,
    http::{Method, StatusCode},
    routing::any,
};
use loco_rs::prelude::*;
use serde_json::{json, Value as JsonValue};

use crate::{
    authz,
    doctype::{Document, SharedRegistry},
    document_service::{self, ListOptions},
    shared,
};

use super::resource::engine_error;

fn decode_component(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(value) => {
                        out.push(value);
                        i += 3;
                    }
                    None => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_form(bytes: &[u8]) -> HashMap<String, String> {
    let text = String::from_utf8_lossy(bytes);
    let mut map = HashMap::new();
    for pair in text.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(decode_component(key), decode_component(value));
    }
    map
}

fn params(query: &HashMap<String, String>, body: &Bytes) -> HashMap<String, String> {
    let mut merged = query.clone();
    if !body.is_empty() && !body.starts_with(b"{") && !body.starts_with(b"[") {
        merged.extend(parse_form(body));
    }
    merged
}

struct Stores {
    db: crate::turso_db::TursoDb,
    registry: SharedRegistry,
}

fn stores(ctx: &AppContext) -> Result<Stores> {
    Ok(Stores {
        db: shared::turso_db(ctx)?,
        registry: shared::registry(ctx)?,
    })
}

async fn document_collection(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path(doctype): Path<String>,
    method: Method,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let Stores { db, registry } = stores(&ctx)?;
    match (method.as_str(), doctype.as_str()) {
        ("GET" | "QUERY", _) => {
            let params = params(&query, &body);
            let mut options = ListOptions::from_query(&params).map_err(engine_error)?;
            if !params.contains_key("limit_start") {
                if let Some(start) = params
                    .get("start")
                    .and_then(|value| value.trim().parse::<i64>().ok())
                {
                    options.limit_start = start.max(0);
                }
            }
            if options.fields.is_empty() {
                options.fields = vec!["*".to_string()];
            }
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
            let has_next_page =
                options.limit > 0 && total > options.limit_start + rows.len() as i64;
            format::json(json!({
                "data": rows,
                "has_next_page": has_next_page,
                "user_info": {},
            }))
        }
        ("POST", _) => {
            let value: JsonValue = serde_json::from_slice(&body)
                .map_err(|_| Error::BadRequest("expected a JSON document body".into()))?;
            let mut doc = Document::from_value(value);
            crate::comments::prepare_create(db.connection(), &registry, &user, &doctype, &mut doc)
                .await
                .map_err(engine_error)?;
            let created = create_with_hooks(&ctx, &db, &registry, &user, &doctype, doc).await?;
            format::json(json!({ "data": created.as_json() }))
        }
        (other, _) => Err(Error::CustomError(
            StatusCode::METHOD_NOT_ALLOWED,
            loco_rs::controller::ErrorDetail::with_reason(format!(
                "method {other} is not allowed on this endpoint"
            )),
        )),
    }
}

async fn create_with_hooks(
    ctx: &AppContext,
    db: &crate::turso_db::TursoDb,
    registry: &SharedRegistry,
    user: &crate::permissions::UserContext,
    doctype: &str,
    doc: Document,
) -> Result<Document> {
    let is_user = doctype.eq_ignore_ascii_case("User");
    if is_user {
        crate::users_sync::validate_create(&doc)?;
    }
    let password = doc.get_str("new_password").map(str::to_string);
    let created = document_service::create(ctx, db.connection(), registry, doctype, doc, user)
        .await
        .map_err(engine_error)?;
    crate::realtime::publish(
        ctx,
        "create",
        doctype,
        created.name().unwrap_or_default(),
        Some(&created.as_json()),
    );
    if is_user {
        let mut merged = created.clone();
        if let Some(password) = password {
            merged.set("new_password", password);
        }
        crate::users_sync::finish_create(ctx, &merged).await?;
    }
    Ok(created)
}

async fn document_item(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path((doctype, name)): Path<(String, String)>,
    method: Method,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let Stores { db, registry } = stores(&ctx)?;
    match method.as_str() {
        "GET" => {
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
            let _ = query;
            format::json(json!({ "data": doc.as_json() }))
        }
        "PATCH" | "PUT" | "POST" => {
            let value: JsonValue = serde_json::from_slice(&body).unwrap_or(JsonValue::Null);
            let mut patch = Document::from_value(value);
            if patch.is_empty() {
                let params = params(&query, &body);
                let mut map = serde_json::Map::new();
                for (key, value) in params {
                    map.insert(key, JsonValue::String(value));
                }
                patch = Document::from_value(JsonValue::Object(map));
            }
            let updated = document_service::update(
                &ctx,
                db.connection(),
                &registry,
                &doctype,
                &name,
                patch,
                &user,
            )
            .await
            .map_err(engine_error)?;
            crate::cache::touch(&ctx, &doctype, &name);
            crate::realtime::publish(&ctx, "update", &doctype, &name, Some(&updated.as_json()));
            format::json(json!({ "data": updated.as_json() }))
        }
        "DELETE" => {
            let force = matches!(
                query
                    .get("force")
                    .map(|v| v.trim().to_ascii_lowercase())
                    .as_deref(),
                Some("1" | "true" | "yes" | "on")
            );
            document_service::delete(
                &ctx,
                db.connection(),
                &registry,
                &doctype,
                &name,
                &user,
                force,
            )
            .await
            .map_err(engine_error)?;
            let mut response = format::json(json!({ "data": "ok" }))?;
            *response.status_mut() = StatusCode::ACCEPTED;
            Ok(response)
        }
        other => Err(Error::CustomError(
            StatusCode::METHOD_NOT_ALLOWED,
            loco_rs::controller::ErrorDetail::with_reason(format!(
                "method {other} is not allowed on this endpoint"
            )),
        )),
    }
}

async fn count_docs(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path(doctype): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let Stores { db, registry } = stores(&ctx)?;
    let params = params(&query, &body);
    let mut options = ListOptions::from_query(&params).map_err(engine_error)?;
    options.limit = 1;
    if options.fields.is_empty() {
        options.fields = vec!["name".to_string()];
    }
    let (_, total) = document_service::list_with_ctx(
        db.connection(),
        &registry,
        &doctype,
        &user,
        &options,
        Some(&ctx),
    )
    .await
    .map_err(engine_error)?;
    format::json(json!({ "data": total }))
}

async fn doctype_meta(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path(doctype): Path<String>,
) -> Result<Response> {
    let _user = authz::user_context(&ctx, &auth).await?;
    let registry = shared::registry(&ctx)?;
    let dt = registry.get(&doctype).ok_or_else(|| {
        engine_error(crate::error::EngineError::NotFound(format!(
            "DocType '{doctype}' not found"
        )))
    })?;
    format::json(json!({ "data": crate::desk::meta_doc(&dt) }))
}

fn add_routes(routes: Routes) -> Routes {
    // The Desk's REST client addresses single documents with a trailing slash;
    // other callers omit it. Register both, keeping only one catch-all per path
    // (axum refuses to merge two MethodRouters that each define a fallback).
    routes
        .add("/document/{doctype}", any(document_collection))
        .add(
            "/document/{doctype}/{name}",
            get(document_item)
                .post(document_item)
                .put(document_item)
                .patch(document_item)
                .delete(document_item),
        )
        .add("/doctype/{doctype}/count", any(count_docs))
        .add("/doctype/{doctype}/meta", any(doctype_meta))
}

pub fn routes() -> Routes {
    add_routes(Routes::new().prefix("/api/v2"))
}

pub fn admin_routes() -> Routes {
    add_routes(Routes::new().prefix("/admin/api/v2"))
}

/// Frappe's `db.js` requests docs at `document/<dt>/<name>/` (trailing slash).
/// Loco strips trailing slashes from registered route patterns, so these two
/// paths are attached to the final Axum router in `Hooks::after_routes`.
pub fn trailing_routes(mut router: axum::Router, ctx: AppContext) -> axum::Router {
    for prefix in ["/api/v2", "/admin/api/v2"] {
        let path = format!("{prefix}/document/{{doctype}}/{{name}}/");
        router = router.route(&path, any(document_item).with_state(ctx.clone()));
    }
    router
}
