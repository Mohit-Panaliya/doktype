use std::{convert::Infallible, sync::Arc};

use axum::{
    extract::State,
    http::{HeaderMap, Method, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
};
use loco_rs::prelude::*;
use serde_json::{json, Value as JsonValue};
use tokio::sync::broadcast;
use tokio_stream::{wrappers::BroadcastStream, StreamExt};

use crate::{authz, permissions, shared};

const CHANNEL_CAPACITY: usize = 512;

pub struct Hub {
    tx: broadcast::Sender<String>,
}

impl Default for Hub {
    fn default() -> Self {
        let (tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        Self { tx }
    }
}

pub fn hub(ctx: &AppContext) -> Arc<Hub> {
    match ctx.shared_store.get::<Arc<Hub>>() {
        Some(hub) => hub,
        None => {
            let hub = Arc::new(Hub::default());
            ctx.shared_store.insert(hub.clone());
            hub
        }
    }
}

/// Broadcast a document mutation to SSE subscribers. Subscribers only receive
/// events for DocTypes they can read.
pub fn publish(ctx: &AppContext, action: &str, doctype: &str, name: &str, doc: Option<&JsonValue>) {
    let payload = json!({
        "event": "doc_update",
        "action": action,
        "doctype": doctype,
        "name": name,
        "modified": doc
            .and_then(|value| value.get("modified"))
            .cloned()
            .unwrap_or(JsonValue::Null),
        "data": doc.cloned().unwrap_or(JsonValue::Null),
    });
    let _ = hub(ctx).tx.send(payload.to_string());
}

async fn events(State(ctx): State<AppContext>, headers: HeaderMap) -> Result<Response> {
    let auth = authz::authenticate(&ctx, &headers, &Method::GET).await?;
    let user = authz::user_context(&ctx, &auth).await?;
    if !crate::feature_flags::enabled(&ctx, "realtime").await {
        return Err(Error::CustomError(
            StatusCode::FORBIDDEN,
            loco_rs::controller::ErrorDetail::with_reason(
                "Realtime is disabled (Settings → Feature flags)",
            ),
        ));
    }
    let registry = shared::registry(&ctx)?;
    let receiver = hub(&ctx).tx.subscribe();

    let stream = BroadcastStream::new(receiver).filter_map(move |message| {
        let text = message.ok()?;
        let value = serde_json::from_str::<JsonValue>(&text).ok()?;
        let doctype = value.get("doctype").and_then(JsonValue::as_str)?;
        let meta = registry.get(doctype)?;
        if !permissions::can_read(&meta, &user) {
            return None;
        }
        Some(Ok::<_, Infallible>(
            Event::default().event("doc_update").data(text),
        ))
    });

    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response())
}

pub fn routes() -> Routes {
    Routes::new().prefix("/api").add("/events", get(events))
}

/// The embedded Desk calls the API under its own base path (`/admin/api`).
pub fn admin_routes() -> Routes {
    Routes::new()
        .prefix("/admin/api")
        .add("/events", get(events))
}
