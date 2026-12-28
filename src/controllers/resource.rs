use std::collections::HashMap;

use axum::http::StatusCode;
use axum::routing::delete;
use loco_rs::{controller::ErrorDetail, prelude::*};
use serde::Deserialize;
use serde_json::json;

use crate::{
    authz,
    doctype::Document,
    document_service::{self, ListOptions},
    error::EngineError,
    permissions::{self, Action},
    shared, shares,
};

pub(crate) fn engine_error(error: EngineError) -> Error {
    match error {
        EngineError::Validation(message) => Error::BadRequest(message),
        EngineError::Permission(message) => {
            Error::CustomError(StatusCode::FORBIDDEN, ErrorDetail::with_reason(message))
        }
        EngineError::NotFound(message) => {
            Error::CustomError(StatusCode::NOT_FOUND, ErrorDetail::with_reason(message))
        }
        EngineError::Duplicate(message) => {
            Error::CustomError(StatusCode::CONFLICT, ErrorDetail::with_reason(message))
        }
        EngineError::TimestampMismatch(message) => {
            // Frappe's TimestampMismatchError is a ValidationError → HTTP 417.
            Error::CustomError(
                StatusCode::EXPECTATION_FAILED,
                ErrorDetail::with_reason(message),
            )
        }
        EngineError::LinkExists(message) => Error::CustomError(
            StatusCode::EXPECTATION_FAILED,
            ErrorDetail::with_reason(message),
        ),
        EngineError::Db(err) => {
            tracing::error!("doctype engine database error: {err}");
            crate::sentry::capture_db_error(&err.to_string());
            Error::InternalServerError
        }
    }
}

fn stores(ctx: &AppContext) -> Result<(crate::turso_db::TursoDb, crate::doctype::SharedRegistry)> {
    Ok((shared::turso_db(ctx)?, shared::registry(ctx)?))
}

async fn list_docs(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path(doctype): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let (db, registry) = stores(&ctx)?;
    let mut options = ListOptions::from_query(&query).map_err(engine_error)?;
    // Frappe's REST list returns every field unless the caller narrows it.
    if options.fields.is_empty() {
        options.fields = vec!["*".to_string()];
    }
    let (docs, total) = document_service::list_with_ctx(
        db.connection(),
        &registry,
        &doctype,
        &user,
        &options,
        Some(&ctx),
    )
    .await
    .map_err(engine_error)?;
    format::json(json!({ "data": docs, "total": total }))
}

async fn get_doc(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path((doctype, name)): Path<(String, String)>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let (db, registry) = stores(&ctx)?;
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
    format::json(json!({ "data": doc }))
}

async fn create_doc(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path(doctype): Path<String>,
    Json(mut doc): Json<Document>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let (db, registry) = stores(&ctx)?;
    let is_user = doctype.eq_ignore_ascii_case("User");
    if is_user {
        crate::users_sync::validate_create(&doc)?;
    }
    crate::comments::prepare_create(db.connection(), &registry, &user, &doctype, &mut doc)
        .await
        .map_err(engine_error)?;
    let source = doc.clone();
    let doc = document_service::create(&ctx, db.connection(), &registry, &doctype, doc, &user)
        .await
        .map_err(engine_error)?;
    crate::cache::touch(&ctx, &doctype, doc.get_str("name").unwrap_or_default());
    crate::realtime::publish(
        &ctx,
        "create",
        &doctype,
        doc.get_str("name").unwrap_or_default(),
        Some(&doc.as_json()),
    );
    if is_user {
        let mut merged = doc.clone();
        if let Some(password) = source.get_str("new_password") {
            merged.set("new_password", password);
        }
        crate::users_sync::finish_create(&ctx, &merged).await?;
    }
    if doctype.eq_ignore_ascii_case("Comment") {
        crate::comments::notify_mentions(&ctx, db.connection(), &registry, &user.email, &doc).await;
    }
    format::json(json!({ "data": doc }))
}

async fn update_doc(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path((doctype, name)): Path<(String, String)>,
    Json(doc): Json<Document>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let (db, registry) = stores(&ctx)?;
    let is_user = doctype.eq_ignore_ascii_case("User");
    let source = doc.clone();
    let doc = document_service::update(
        &ctx,
        db.connection(),
        &registry,
        &doctype,
        &name,
        doc,
        &user,
    )
    .await
    .map_err(engine_error)?;
    crate::cache::touch(&ctx, &doctype, &name);
    crate::realtime::publish(&ctx, "update", &doctype, &name, Some(&doc.as_json()));
    if is_user {
        crate::users_sync::finish_update(&ctx, &name, &source).await?;
    }
    format::json(json!({ "data": doc }))
}

async fn delete_doc(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path((doctype, name)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let (db, registry) = stores(&ctx)?;
    let is_user = doctype.eq_ignore_ascii_case("User");
    if is_user {
        crate::users_sync::guard_delete(&name, &user.email)?;
    }
    let blob = crate::controllers::files::blob_url(&ctx, &doctype, &name).await;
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
    crate::cache::touch(&ctx, &doctype, &name);
    crate::realtime::publish(&ctx, "delete", &doctype, &name, None);
    if let Some(url) = blob {
        crate::controllers::files::remove_url(&ctx, &url).await;
    }
    if is_user {
        crate::users_sync::finish_delete(&ctx, &name).await?;
    }
    format::json(json!({ "data": { "name": name } }))
}

async fn submit_doc(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path((doctype, name)): Path<(String, String)>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let (db, registry) = stores(&ctx)?;
    let doc = document_service::submit(&ctx, db.connection(), &registry, &doctype, &name, &user)
        .await
        .map_err(engine_error)?;
    crate::cache::touch(&ctx, &doctype, &name);
    crate::realtime::publish(&ctx, "submit", &doctype, &name, Some(&doc.as_json()));
    format::json(json!({ "data": doc }))
}

async fn cancel_doc(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path((doctype, name)): Path<(String, String)>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let (db, registry) = stores(&ctx)?;
    let doc = document_service::cancel(&ctx, db.connection(), &registry, &doctype, &name, &user)
        .await
        .map_err(engine_error)?;
    crate::cache::touch(&ctx, &doctype, &name);
    crate::realtime::publish(&ctx, "cancel", &doctype, &name, Some(&doc.as_json()));
    format::json(json!({ "data": doc }))
}

async fn amend_doc(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path((doctype, name)): Path<(String, String)>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let (db, registry) = stores(&ctx)?;
    let doc = document_service::amend(&ctx, db.connection(), &registry, &doctype, &name, &user)
        .await
        .map_err(engine_error)?;
    crate::cache::touch(&ctx, &doctype, doc.get_str("name").unwrap_or(&name));
    crate::realtime::publish(
        &ctx,
        "amend",
        &doctype,
        doc.get_str("name").unwrap_or(&name),
        Some(&doc.as_json()),
    );
    format::json(json!({ "data": doc }))
}

#[derive(Debug, Deserialize)]
struct RenameRequest {
    new_name: String,
}

async fn rename_doc(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path((doctype, name)): Path<(String, String)>,
    Json(body): Json<RenameRequest>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let (db, registry) = stores(&ctx)?;
    let doc = document_service::rename(
        db.connection(),
        &registry,
        &doctype,
        &name,
        &body.new_name,
        &user,
    )
    .await
    .map_err(engine_error)?;
    crate::cache::touch(&ctx, &doctype, &name);
    crate::cache::touch(&ctx, &doctype, &body.new_name);
    crate::realtime::publish(
        &ctx,
        "rename",
        &doctype,
        &body.new_name,
        Some(&doc.as_json()),
    );
    format::json(json!({ "data": doc }))
}

async fn list_versions(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path((doctype, name)): Path<(String, String)>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let (db, registry) = stores(&ctx)?;
    let versions = document_service::versions(db.connection(), &registry, &doctype, &name, &user)
        .await
        .map_err(engine_error)?;
    format::json(json!({ "data": versions }))
}

fn target_from(body: &serde_json::Value) -> shares::ShareTarget {
    let text = |key: &str| {
        body.get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let flag = |key: &str| match body.get(key) {
        Some(serde_json::Value::Bool(value)) => *value,
        Some(serde_json::Value::Number(value)) => value.as_i64().unwrap_or(0) != 0,
        _ => false,
    };
    shares::ShareTarget {
        user_email: text("user"),
        role: text("role"),
        everyone: flag("everyone"),
        read: body.get("read").map(|_| flag("read")).unwrap_or(true),
        write: flag("write"),
        share: flag("share"),
    }
}

async fn list_shares(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path((doctype, name)): Path<(String, String)>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let (_db, registry) = stores(&ctx)?;
    let dt = registry.get(&doctype).ok_or_else(|| {
        Error::CustomError(
            StatusCode::NOT_FOUND,
            ErrorDetail::with_reason(format!("DocType {doctype} not found")),
        )
    })?;
    let db = shared::turso_db(&ctx)?;
    let granted = user.is_admin()
        || permissions::has_action(&dt, &user, Action::Share)
        || shares::can_share(db.connection(), &dt.name, &name, &user)
            .await
            .map_err(engine_error)?;
    if !granted {
        return Err(Error::CustomError(
            StatusCode::FORBIDDEN,
            ErrorDetail::with_reason("Not permitted to share this document"),
        ));
    }
    let rows = shares::list_for_doc(&ctx, &dt.name, &name).await?;
    format::json(json!({ "data": rows }))
}

async fn add_share(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path((doctype, name)): Path<(String, String)>,
    Json(body): Json<serde_json::Value>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let (_db, registry) = stores(&ctx)?;
    let dt = registry.get(&doctype).ok_or_else(|| {
        Error::CustomError(
            StatusCode::NOT_FOUND,
            ErrorDetail::with_reason(format!("DocType {doctype} not found")),
        )
    })?;
    let db = shared::turso_db(&ctx)?;
    let granted = user.is_admin()
        || permissions::has_action(&dt, &user, Action::Share)
        || shares::can_share(db.connection(), &dt.name, &name, &user)
            .await
            .map_err(engine_error)?;
    if !granted {
        return Err(Error::CustomError(
            StatusCode::FORBIDDEN,
            ErrorDetail::with_reason("Not permitted to share this document"),
        ));
    }
    shares::add(&ctx, &dt.name, &name, &target_from(&body)).await?;
    format::json(json!({ "message": "Shared" }))
}

async fn remove_share(
    State(ctx): State<AppContext>,
    auth: authz::Authenticated,
    Path((doctype, name, who)): Path<(String, String, String)>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let (_db, registry) = stores(&ctx)?;
    let dt = registry.get(&doctype).ok_or_else(|| {
        Error::CustomError(
            StatusCode::NOT_FOUND,
            ErrorDetail::with_reason(format!("DocType {doctype} not found")),
        )
    })?;
    let db = shared::turso_db(&ctx)?;
    let granted = user.is_admin()
        || permissions::has_action(&dt, &user, Action::Share)
        || shares::can_share(db.connection(), &dt.name, &name, &user)
            .await
            .map_err(engine_error)?;
    if !granted {
        return Err(Error::CustomError(
            StatusCode::FORBIDDEN,
            ErrorDetail::with_reason("Not permitted to share this document"),
        ));
    }
    shares::remove(&ctx, &dt.name, &name, &who).await?;
    format::json(json!({ "message": "Share removed" }))
}

fn add_routes(routes: Routes) -> Routes {
    routes
        .add("/{doctype}", get(list_docs).post(create_doc))
        .add(
            "/{doctype}/{name}",
            get(get_doc)
                .put(update_doc)
                .patch(update_doc)
                .delete(delete_doc),
        )
        .add("/{doctype}/{name}/submit", post(submit_doc))
        .add("/{doctype}/{name}/cancel", post(cancel_doc))
        .add("/{doctype}/{name}/amend", post(amend_doc))
        .add("/{doctype}/{name}/rename", post(rename_doc))
        .add("/{doctype}/{name}/versions", get(list_versions))
        .add("/{doctype}/{name}/share", get(list_shares).post(add_share))
        .add("/{doctype}/{name}/share/{who}", delete(remove_share))
}

pub fn routes() -> Routes {
    add_routes(Routes::new().prefix("/api/resource"))
}

/// The embedded Desk calls the API under its own base path (`/admin/api`).
pub fn admin_routes() -> Routes {
    add_routes(Routes::new().prefix("/admin/api/resource"))
}
