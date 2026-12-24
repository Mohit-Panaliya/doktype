use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Redirect};
use loco_rs::prelude::*;

/// Root catch-all. Static routes win; everything else is either a bare
/// website-doc route (`has_web_view` DocTypes), the Desk SPA, or a JSON 404
/// so API clients never receive an HTML page.
async fn fallback(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Path(path): Path<String>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Result<Response> {
    let path = path.trim_start_matches('/');
    if path.is_empty() {
        return Ok(Redirect::to("/admin").into_response());
    }
    if path == "api" || path.starts_with("api/") {
        return not_found();
    }
    if let Some(result) = crate::website::try_webview(&ctx, &headers, &params, path).await {
        return result;
    }
    // One-segment paths that are neither SPA assets nor web-view routes are
    // real 404s (Frappe's bare-route behaviour), not the Desk shell.
    if !path.contains('/') && !path.contains('.') {
        return not_found();
    }
    crate::admin::serve_path(path).await
}

pub fn routes() -> Routes {
    Routes::new()
        .add("/", get(|| async { Redirect::to("/admin") }))
        .add("/{*path}", get(fallback))
}
