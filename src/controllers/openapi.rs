use axum::body::Body;
use axum::http::{header, StatusCode};
use loco_rs::prelude::*;

use crate::{authz, openapi};

/// `GET /openapi.json` — the OpenAPI 3.1 document generated live from the
/// DocType registry. Authenticated like the rest of the API.
async fn spec(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
) -> Result<Response> {
    let _user = authz::user_context(&ctx, &auth).await?;
    let registry = crate::initializers::doctype::ensure_registry(&ctx).await?;
    format::json(openapi::build_spec(&registry))
}

/// `GET /openapi.ts` — a generated TypeScript client (interfaces per DocType
/// plus a `DoktypeClient` with list/get/create/update/delete helpers).
async fn ts_client(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
) -> Result<Response> {
    let _user = authz::user_context(&ctx, &auth).await?;
    let registry = crate::initializers::doctype::ensure_registry(&ctx).await?;
    let ts = openapi::generate_ts_client(&openapi::build_spec(&registry));
    Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            "text/typescript; charset=utf-8",
        )
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(ts))
        .map_err(|err| Error::Message(err.to_string()))
}

fn add_routes(routes: Routes) -> Routes {
    routes
        .add("/openapi.json", get(spec))
        .add("/openapi.ts", get(ts_client))
}

pub fn routes() -> Routes {
    add_routes(Routes::new().prefix("/api"))
}

pub fn admin_routes() -> Routes {
    add_routes(Routes::new().prefix("/admin/api"))
}
