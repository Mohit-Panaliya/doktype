use axum::http::StatusCode;
use loco_rs::{controller::ErrorDetail, prelude::*};
use serde_json::Value;

use crate::{app_bundle, authz, permissions::UserContext};

fn require_admin(user: &UserContext) -> Result<()> {
    if user.is_admin() || user.has_role("System Manager") {
        Ok(())
    } else {
        Err(Error::CustomError(
            StatusCode::FORBIDDEN,
            ErrorDetail::with_reason("Only System Manager or Administrator can manage app bundles"),
        ))
    }
}

/// `POST /api/app-bundle/export` — `{name?, version?}` → one bundle document
/// containing every DocType and Server Script.
async fn export_app(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
    Json(body): Json<Value>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    require_admin(&user)?;
    let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("app");
    let version = body
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("0.1.0");
    let bundle = app_bundle::export_bundle(&ctx, name, version)
        .await
        .map_err(Error::Message)?;
    format::json(bundle)
}

/// `POST /api/app-bundle/import` — `{bundle: {...}, conflict?: "fail"|"skip"|"overwrite"}`
/// → per-item import report.
async fn import_app(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
    Json(body): Json<Value>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    require_admin(&user)?;
    let bundle = body
        .get("bundle")
        .cloned()
        .ok_or_else(|| Error::BadRequest("bundle is required".to_string()))?;
    let conflict = body
        .get("conflict")
        .and_then(|v| v.as_str())
        .unwrap_or("overwrite");
    let report = app_bundle::import_bundle(&ctx, &bundle, conflict)
        .await
        .map_err(Error::BadRequest)?;
    format::json(report)
}

fn add_routes(routes: Routes) -> Routes {
    routes
        .add("/app-bundle/export", post(export_app))
        .add("/app-bundle/import", post(import_app))
}

pub fn routes() -> Routes {
    add_routes(Routes::new().prefix("/api"))
}

pub fn admin_routes() -> Routes {
    add_routes(Routes::new().prefix("/admin/api"))
}
