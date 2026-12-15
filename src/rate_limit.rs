use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use axum::{
    extract::{ConnectInfo, Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use loco_rs::{app::AppContext, controller::middleware::MiddlewareLayer, Result};
use serde_json::Value;

/// Sliding-window limiter for API requests.
///   DOKTYPE_RATE_LIMIT         requests allowed per window (0 / unset = off)
///   DOKTYPE_RATE_LIMIT_WINDOW  window in seconds (default 60)
pub struct RateLimit(pub AppContext);

impl MiddlewareLayer for RateLimit {
    fn name(&self) -> &'static str {
        "rate-limit"
    }

    fn config(&self) -> serde_json::Result<Value> {
        Ok(Value::Null)
    }

    fn apply(&self, app: axum::Router<AppContext>) -> Result<axum::Router<AppContext>> {
        Ok(app.layer(axum::middleware::from_fn_with_state(self.0.clone(), guard)))
    }
}

fn env_usize(key: &str, default: usize) -> usize {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

fn is_exempt(path: &str) -> bool {
    path == "/api/health" || path.contains("/events")
}

async fn guard(State(_ctx): State<AppContext>, request: Request, next: Next) -> Response {
    let limit = env_usize("DOKTYPE_RATE_LIMIT", 0);
    if limit == 0 {
        return next.run(request).await;
    }
    let path = request.uri().path().to_string();
    let counted = path.starts_with("/api/") || path.starts_with("/admin/api/");
    if !counted || is_exempt(&path) {
        return next.run(request).await;
    }

    let key = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty())
        .map(|v| format!("auth:{v}"))
        .or_else(|| {
            request
                .headers()
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok())
                .map(|v| format!("ip:{}", v.split(',').next().unwrap_or(v).trim()))
        })
        .or_else(|| {
            request
                .extensions()
                .get::<ConnectInfo<SocketAddr>>()
                .map(|ConnectInfo(addr)| format!("ip:{}", addr.ip()))
        })
        .unwrap_or_else(|| "ip:unknown".to_string());

    let window = Duration::from_secs(env_usize("DOKTYPE_RATE_LIMIT_WINDOW", 60) as u64);
    let now = Instant::now();
    let overflow = {
        let hits = HITS.get_or_init(|| Mutex::new(HashMap::new()));
        let mut map = hits.lock().unwrap();
        if map.len() > 10_000 {
            map.retain(|_, q| {
                q.back()
                    .map(|t| now.duration_since(*t) < window)
                    .unwrap_or(false)
            });
        }
        let queue = map.entry(key).or_default();
        while queue
            .front()
            .map(|t| now.duration_since(*t) >= window)
            .unwrap_or(false)
        {
            queue.pop_front();
        }
        if queue.len() >= limit {
            queue.front().map(|t| {
                window
                    .saturating_sub(now.duration_since(*t))
                    .as_secs()
                    .max(1)
            })
        } else {
            queue.push_back(now);
            None
        }
    };

    if let Some(retry) = overflow {
        let body = serde_json::json!({
            "error": "Too many requests",
            "message": "Too many requests",
            "exc_type": "RateLimitExceededError",
            "http_status_code": 429,
            "retry_after": retry,
        });
        let mut response = axum::Json(body).into_response();
        *response.status_mut() = StatusCode::TOO_MANY_REQUESTS;
        response.headers_mut().insert(
            header::RETRY_AFTER,
            HeaderValue::from_str(&retry.to_string()).unwrap(),
        );
        return response;
    }
    next.run(request).await
}

static HITS: OnceLock<Mutex<HashMap<String, VecDeque<Instant>>>> = OnceLock::new();
