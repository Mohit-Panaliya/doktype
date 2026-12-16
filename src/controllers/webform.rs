//! Public Web Forms (Frappe `Web Form` parity, v1 subset).
//!
//! `GET /api/webform/{name}` returns the published form definition
//! (looked up by name, title, or route). `POST /api/webform/{name}/submit`
//! creates a document of the form's DocType from whitelisted form fields
//! only. Creation runs with `ignore_permissions` unless the form sets
//! `apply_document_permissions` (Frappe semantics: the published form
//! definition is the gate); mandatory/link validation still applies.
//! `login_required` forms require a valid Bearer/session credential.

use axum::{
    body::Bytes,
    extract::Path,
    http::{HeaderMap, StatusCode},
};
use loco_rs::{controller::ErrorDetail, prelude::*};
use serde_json::{json, Map, Value as Json};

use crate::{
    authz,
    doctype::{DocTypeRegistry, Document},
    document_service,
    permissions::UserContext,
    shared,
};

use super::resource::engine_error;

fn not_found(reason: impl Into<String>) -> Error {
    Error::CustomError(
        StatusCode::NOT_FOUND,
        ErrorDetail::with_reason(reason.into()),
    )
}

fn flag(doc: &Document, key: &str) -> bool {
    doc.get_i64(key).map(|v| v != 0).unwrap_or(false)
        || doc
            .get_str(key)
            .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
}

async fn load_web_form(
    db: &crate::turso_db::TursoDb,
    registry: &DocTypeRegistry,
    name: &str,
) -> Result<Document, Error> {
    match document_service::get_unchecked(db.connection(), registry, "Web Form", name).await {
        Ok(doc) => return Ok(doc),
        Err(crate::error::EngineError::NotFound(_)) => {}
        Err(err) => return Err(engine_error(err)),
    }
    // Fall back to lookup by title or route (Frappe routes Web Forms by
    // their `route` slug, falling back to the document name/title).
    let admin = UserContext {
        email: "Administrator".to_string(),
        roles: Vec::new(),
        is_admin: true,
    };
    let options = document_service::ListOptions {
        fields: vec!["name".to_string()],
        limit: 500,
        ..Default::default()
    };
    let (docs, _) = document_service::list(db.connection(), registry, "Web Form", &admin, &options)
        .await
        .map_err(engine_error)?;
    for row in &docs {
        let Some(doc_name) = row.get("name").and_then(Json::as_str) else {
            continue;
        };
        let full = document_service::get_unchecked(db.connection(), registry, "Web Form", doc_name)
            .await
            .map_err(engine_error)?;
        let title = full.get_str("title").unwrap_or("");
        let route = full.get_str("route").unwrap_or("");
        if title == name || route == name {
            return Ok(full);
        }
    }
    Err(not_found("Web Form not found"))
}

fn form_fields(doc: &Document) -> Vec<Json> {
    match doc.get("web_form_fields") {
        Some(Json::Array(rows)) => rows.clone(),
        _ => Vec::new(),
    }
}

const PUBLIC_FIELD_KEYS: &[&str] = &[
    "fieldname",
    "label",
    "fieldtype",
    "options",
    "reqd",
    "read_only",
    "hidden",
    "default",
    "description",
    "placeholder",
    "depends_on",
    "mandatory_depends_on",
    "read_only_depends_on",
    "precision",
    "max_length",
];

async fn get_web_form(State(ctx): State<AppContext>, Path(name): Path<String>) -> Result<Response> {
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    let form = load_web_form(&db, &registry, &name).await?;
    if !flag(&form, "published") {
        return Err(not_found("Web Form not found"));
    }
    let fields: Vec<Json> = form_fields(&form)
        .iter()
        .filter_map(|row| {
            let Json::Object(map) = row else { return None };
            let mut out = Map::new();
            for key in PUBLIC_FIELD_KEYS {
                if let Some(v) = map.get(*key) {
                    out.insert(key.to_string(), v.clone());
                }
            }
            Some(Json::Object(out))
        })
        .collect();
    format::json(json!({
        "name": form.name(),
        "title": form.get_str("title"),
        "doc_type": form.get_str("doc_type"),
        "introduction_text": form.get_str("introduction_text"),
        "button_label": form.get_str("button_label").filter(|s| !s.is_empty()).unwrap_or("Submit"),
        "login_required": flag(&form, "login_required"),
        "success_message": form.get_str("success_message"),
        "success_url": form.get_str("success_url"),
        "fields": fields,
    }))
}

async fn submit_web_form(
    State(ctx): State<AppContext>,
    Path(name): Path<String>,
    headers: HeaderMap,
    http_method: axum::http::Method,
    body: Bytes,
) -> Result<Response> {
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    let form = load_web_form(&db, &registry, &name).await?;
    if !flag(&form, "published") {
        return Err(not_found("Web Form not found"));
    }
    let doc_type = form
        .get_str("doc_type")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::BadRequest("Web Form has no DocType".into()))?
        .to_string();

    // Resolve the acting user: required for login_required forms,
    // best-effort (Guest) otherwise.
    let guest = UserContext {
        email: "Guest".to_string(),
        roles: vec!["All".to_string()],
        is_admin: false,
    };
    let user = if flag(&form, "login_required") {
        let auth = authz::authenticate(&ctx, &headers, &http_method).await?;
        authz::user_context(&ctx, &auth).await?
    } else {
        match authz::authenticate(&ctx, &headers, &http_method).await {
            Ok(auth) => authz::user_context(&ctx, &auth).await.unwrap_or(guest),
            Err(_) => guest,
        }
    };

    let payload: Json = serde_json::from_slice(&body).unwrap_or(Json::Null);
    let empty_values = Map::new();
    let values: &Map<String, Json> = match payload.get("values") {
        Some(Json::Object(map)) => map,
        _ => payload.as_object().unwrap_or(&empty_values),
    };

    // Whitelist: only declared, non-read-only form fields are accepted.
    let mut data = Map::new();
    data.insert("doctype".to_string(), Json::String(doc_type.clone()));
    for row in form_fields(&form) {
        let Some(obj) = row.as_object() else { continue };
        let Some(fieldname) = obj.get("fieldname").and_then(Json::as_str) else {
            continue;
        };
        let read_only = obj
            .get("read_only")
            .map(|v| {
                v.as_i64()
                    .map(|n| n != 0)
                    .unwrap_or(v.as_bool().unwrap_or(false))
            })
            .unwrap_or(false);
        if read_only {
            continue;
        }
        if let Some(value) = values.get(fieldname) {
            data.insert(fieldname.to_string(), value.clone());
        }
    }

    let options = document_service::SaveOptions {
        ignore_permissions: !flag(&form, "apply_document_permissions"),
        ignore_links: false,
        ignore_mandatory: false,
    };
    let created = document_service::create_with_options(
        &ctx,
        db.connection(),
        &registry,
        &doc_type,
        Document::from_value(Json::Object(data)),
        &user,
        options,
    )
    .await
    .map_err(engine_error)?;

    format::json(json!({
        "message": {
            "name": created.name(),
            "doctype": doc_type,
        }
    }))
}

pub fn routes() -> Routes {
    Routes::new()
        .prefix("/api")
        .add("/webform/{name}", get(get_web_form))
        .add("/webform/{name}/submit", post(submit_web_form))
}

pub fn admin_routes() -> Routes {
    Routes::new()
        .prefix("/admin/api")
        .add("/webform/{name}", get(get_web_form))
        .add("/webform/{name}/submit", post(submit_web_form))
}
