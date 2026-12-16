use axum::http::StatusCode;
use loco_rs::{controller::ErrorDetail, prelude::*};
use serde_json::{json, Value};

use crate::{authz, feature_flags, permissions::UserContext};

fn require_admin(user: &UserContext) -> Result<()> {
    if user.is_admin() || user.has_role("System Manager") {
        Ok(())
    } else {
        Err(Error::CustomError(
            StatusCode::FORBIDDEN,
            ErrorDetail::with_reason(
                "Only System Manager or Administrator can manage feature flags",
            ),
        ))
    }
}

/// `GET /api/feature-flags` — catalog with effective (override ?? default) state.
async fn list(auth: authz::Authenticated, State(ctx): State<AppContext>) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    require_admin(&user)?;
    let flags = feature_flags::list_flags(&ctx)
        .await
        .map_err(Error::Message)?;
    format::json(json!({"data": flags}))
}

/// `PUT /api/feature-flags/{name}` — `{enabled: bool}` persists an override.
async fn update(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    require_admin(&user)?;
    let enabled = body
        .get("enabled")
        .and_then(|v| v.as_bool())
        .ok_or_else(|| Error::BadRequest("enabled (boolean) is required".to_string()))?;
    let flag = feature_flags::set_flag(&ctx, &user, &name, enabled)
        .await
        .map_err(Error::BadRequest)?;
    format::json(flag)
}

fn add_routes(routes: Routes) -> Routes {
    routes
        .add("/feature-flags", get(list))
        .add("/feature-flags/{name}", put(update))
}

pub fn routes() -> Routes {
    add_routes(Routes::new().prefix("/api"))
}

pub fn admin_routes() -> Routes {
    add_routes(Routes::new().prefix("/admin/api"))
}
