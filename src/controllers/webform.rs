//! Public Web Forms (Frappe `Web Form` parity).
//!
//! `GET /api/webform/{name}` returns the published form definition
//! (looked up by name, title, or route). Subroutes mirror Frappe's
//! page routes: `GET /api/webform/{name}/list` (the user's documents),
//! `GET /api/webform/{name}/doc/{docname}` (one document for
//! view/edit), `POST /api/webform/{name}/submit` (create) and
//! `POST /api/webform/{name}/submit/{docname}` (update, requires
//! `allow_edit`). Creation/update run with `ignore_permissions`
//! unless the form sets `apply_document_permissions` (Frappe
//! semantics: the published form definition is the gate, ownership
//! rules apply otherwise); mandatory/link validation still applies.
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
        "allow_edit": flag(&form, "allow_edit"),
        "allow_multiple": flag(&form, "allow_multiple"),
        "anonymous": flag(&form, "anonymous"),
        "success_message": form.get_str("success_message"),
        "success_url": form.get_str("success_url"),
        "fields": fields,
    }))
}

/// Resolve the acting user for a form request (shared by submit/list/doc).
async fn resolve_actor(
    ctx: &AppContext,
    form: &Document,
    headers: &HeaderMap,
    http_method: &axum::http::Method,
) -> Result<UserContext, Error> {
    let guest = UserContext {
        email: "Guest".to_string(),
        roles: vec!["All".to_string()],
        is_admin: false,
    };
    if flag(form, "login_required") {
        let auth = authz::authenticate(ctx, headers, http_method).await?;
        authz::user_context(ctx, &auth).await
    } else {
        match authz::authenticate(ctx, headers, http_method).await {
            Ok(auth) => authz::user_context(ctx, &auth).await.or(Ok(guest)),
            Err(_) => Ok(guest),
        }
    }
}

fn form_doc_type(form: &Document) -> Result<String, Error> {
    form.get_str("doc_type")
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| Error::BadRequest("Web Form has no DocType".into()))
}

/// Whitelist: only declared, non-read-only form fields are accepted.
fn whitelist_values(
    form: &Document,
    doc_type: &str,
    values: &Map<String, Json>,
) -> Map<String, Json> {
    let mut data = Map::new();
    data.insert("doctype".to_string(), Json::String(doc_type.to_string()));
    for row in form_fields(form) {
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
    data
}

fn payload_values(payload: &Json) -> &Map<String, Json> {
    static EMPTY: std::sync::OnceLock<Map<String, Json>> = std::sync::OnceLock::new();
    match payload.get("values") {
        Some(Json::Object(map)) => map,
        _ => payload
            .as_object()
            .unwrap_or_else(|| EMPTY.get_or_init(Map::new)),
    }
}

fn project_doc(doc: &Document, fieldnames: &[String]) -> Json {
    let mut out = Map::new();
    for key in ["name", "owner", "modified"] {
        if let Some(value) = doc.get(key) {
            out.insert(key.to_string(), value.clone());
        }
    }
    for fieldname in fieldnames {
        if let Some(value) = doc.get(fieldname) {
            out.insert(fieldname.clone(), value.clone());
        }
    }
    if let Some(name) = doc.name() {
        out.insert("name".to_string(), json!(name));
    }
    Json::Object(out)
}

fn declared_fieldnames(form: &Document) -> Vec<String> {
    form_fields(form)
        .iter()
        .filter_map(|row| {
            row.get("fieldname")
                .and_then(Json::as_str)
                .map(str::to_string)
        })
        .collect()
}

/// Load a target document under the web-form access rules: with
/// `apply_document_permissions`, the caller's read permission decides;
/// otherwise only the document owner (or anyone, for `anonymous`
/// forms) may view/edit it.
async fn load_target_doc(
    ctx: &AppContext,
    db: &crate::turso_db::TursoDb,
    registry: &DocTypeRegistry,
    form: &Document,
    user: &UserContext,
    doc_type: &str,
    docname: &str,
) -> Result<Document, Error> {
    if flag(form, "apply_document_permissions") {
        return document_service::get_with_ctx(
            db.connection(),
            registry,
            doc_type,
            docname,
            user,
            Some(ctx),
        )
        .await
        .map_err(engine_error);
    }
    let doc = document_service::get_unchecked(db.connection(), registry, doc_type, docname)
        .await
        .map_err(engine_error)?;
    let owner = doc.get_str("owner").unwrap_or("");
    if owner == user.email || flag(form, "anonymous") {
        Ok(doc)
    } else {
        Err(Error::CustomError(
            StatusCode::FORBIDDEN,
            ErrorDetail::with_reason("You don't have the permissions to access this document"),
        ))
    }
}

async fn published_form(
    db: &crate::turso_db::TursoDb,
    registry: &DocTypeRegistry,
    name: &str,
) -> Result<Document, Error> {
    let form = load_web_form(db, registry, name).await?;
    if !flag(&form, "published") {
        return Err(not_found("Web Form not found"));
    }
    Ok(form)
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
    let doc_type = form_doc_type(&form)?;
    let user = resolve_actor(&ctx, &form, &headers, &http_method).await?;

    let payload: Json = serde_json::from_slice(&body).unwrap_or(Json::Null);
    let data = whitelist_values(&form, &doc_type, payload_values(&payload));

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

/// `GET /api/webform/{name}/list`: the acting user's documents of the
/// form's DocType (owner-filtered, or permission-filtered when the
/// form applies document permissions).
async fn list_web_form_docs(
    State(ctx): State<AppContext>,
    Path(name): Path<String>,
    headers: HeaderMap,
    http_method: axum::http::Method,
) -> Result<Response> {
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    let form = published_form(&db, &registry, &name).await?;
    let doc_type = form_doc_type(&form)?;
    let user = resolve_actor(&ctx, &form, &headers, &http_method).await?;
    let fieldnames = declared_fieldnames(&form);
    let mut projection = vec![
        "name".to_string(),
        "owner".to_string(),
        "modified".to_string(),
    ];
    for fieldname in &fieldnames {
        if !projection.contains(fieldname) {
            projection.push(fieldname.clone());
        }
    }
    let apply = flag(&form, "apply_document_permissions");
    let rows: Vec<Document> = if apply {
        let options = document_service::ListOptions {
            limit: 200,
            fields: projection,
            ..Default::default()
        };
        let (docs, _) = document_service::list_with_ctx(
            db.connection(),
            &registry,
            &doc_type,
            &user,
            &options,
            Some(&ctx),
        )
        .await
        .map_err(engine_error)?;
        docs.into_iter().map(Document::from_value).collect()
    } else {
        // Submissions were created with the form as gate (owner = the
        // acting user); list as admin and filter by owner in code so
        // submitters without DocType read permission still see theirs.
        let admin = UserContext {
            email: "Administrator".to_string(),
            roles: Vec::new(),
            is_admin: true,
        };
        let options = document_service::ListOptions {
            limit: 500,
            fields: projection,
            ..Default::default()
        };
        let (docs, _) =
            document_service::list(db.connection(), &registry, &doc_type, &admin, &options)
                .await
                .map_err(engine_error)?;
        docs.into_iter()
            .map(Document::from_value)
            .filter(|doc| doc.get_str("owner").unwrap_or("") == user.email)
            .collect()
    };
    let data: Vec<Json> = rows
        .iter()
        .map(|doc| project_doc(doc, &fieldnames))
        .collect();
    format::json(json!({ "data": data }))
}

/// `GET /api/webform/{name}/doc/{docname}`: one document for the
/// view/edit page (whitelisted projection).
async fn get_web_form_doc(
    State(ctx): State<AppContext>,
    Path((name, docname)): Path<(String, String)>,
    headers: HeaderMap,
    http_method: axum::http::Method,
) -> Result<Response> {
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    let form = published_form(&db, &registry, &name).await?;
    let doc_type = form_doc_type(&form)?;
    let user = resolve_actor(&ctx, &form, &headers, &http_method).await?;
    let doc = load_target_doc(&ctx, &db, &registry, &form, &user, &doc_type, &docname).await?;
    format::json(json!({
        "data": project_doc(&doc, &declared_fieldnames(&form)),
        "doc_type": doc_type,
    }))
}

/// `POST /api/webform/{name}/submit/{docname}`: update an existing
/// document through the form (requires `allow_edit`).
async fn submit_web_form_update(
    State(ctx): State<AppContext>,
    Path((name, docname)): Path<(String, String)>,
    headers: HeaderMap,
    http_method: axum::http::Method,
    body: Bytes,
) -> Result<Response> {
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    let form = published_form(&db, &registry, &name).await?;
    let doc_type = form_doc_type(&form)?;
    let user = resolve_actor(&ctx, &form, &headers, &http_method).await?;
    if !flag(&form, "allow_edit") {
        return Err(Error::CustomError(
            StatusCode::FORBIDDEN,
            ErrorDetail::with_reason("Editing is not allowed for this Web Form"),
        ));
    }
    // Access gate (also 404s unknown documents through the engine).
    let _current = load_target_doc(&ctx, &db, &registry, &form, &user, &doc_type, &docname).await?;
    let payload: Json = serde_json::from_slice(&body).unwrap_or(Json::Null);
    let data = whitelist_values(&form, &doc_type, payload_values(&payload));
    let options = document_service::SaveOptions {
        ignore_permissions: !flag(&form, "apply_document_permissions"),
        ignore_links: false,
        ignore_mandatory: false,
    };
    let updated = document_service::update_with_options(
        &ctx,
        db.connection(),
        &registry,
        &doc_type,
        &docname,
        Document::from_value(Json::Object(data)),
        &user,
        options,
    )
    .await
    .map_err(engine_error)?;
    format::json(json!({
        "message": {
            "name": updated.name(),
            "doctype": doc_type,
        }
    }))
}

pub fn routes() -> Routes {
    Routes::new()
        .prefix("/api")
        .add("/webform/{name}", get(get_web_form))
        .add("/webform/{name}/list", get(list_web_form_docs))
        .add("/webform/{name}/doc/{docname}", get(get_web_form_doc))
        .add("/webform/{name}/submit", post(submit_web_form))
        .add(
            "/webform/{name}/submit/{docname}",
            post(submit_web_form_update),
        )
}

pub fn admin_routes() -> Routes {
    Routes::new()
        .prefix("/admin/api")
        .add("/webform/{name}", get(get_web_form))
        .add("/webform/{name}/list", get(list_web_form_docs))
        .add("/webform/{name}/doc/{docname}", get(get_web_form_doc))
        .add("/webform/{name}/submit", post(submit_web_form))
        .add(
            "/webform/{name}/submit/{docname}",
            post(submit_web_form_update),
        )
}
