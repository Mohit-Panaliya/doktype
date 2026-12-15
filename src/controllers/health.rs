use std::sync::OnceLock;
use std::time::Instant;

use loco_rs::prelude::*;
use serde_json::json;

use crate::{metrics, shared};

static START: OnceLock<Instant> = OnceLock::new();

/// Called once at boot so `uptime_seconds` reflects the process, not the
/// first health probe.
pub fn mark_start() {
    let _ = START.set(Instant::now());
}

fn version() -> String {
    format!(
        "{} ({})",
        env!("CARGO_PKG_VERSION"),
        option_env!("BUILD_SHA")
            .or(option_env!("GITHUB_SHA"))
            .unwrap_or("dev")
    )
}

pub fn routes() -> Routes {
    Routes::new().prefix("/api").add("/health", get(health))
}

async fn health(State(ctx): State<AppContext>) -> Result<Response> {
    let db = shared::turso_db(&ctx).ok();
    let (path, journal, bytes) = match &db {
        Some(db) => {
            let path = db.path();
            let journal = db
                .connection()
                .journal_mode()
                .await
                .unwrap_or_else(|err| format!("error: {err}"));
            let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            (path, journal, bytes)
        }
        None => (String::new(), "unavailable".to_string(), 0),
    };
    let pool = std::env::var("DOKTYPE_DB_POOL")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(8);
    let doctypes = shared::registry(&ctx).map(|r| r.len()).unwrap_or(0);
    let uptime = START.get().map(|s| s.elapsed().as_secs()).unwrap_or(0);
    let (requests, errors) = metrics::totals();

    #[allow(unused_mut)]
    let mut body = json!({
        "status": "ok",
        "framework": "doktype",
        "version": version(),
        "pid": std::process::id(),
        "uptime_seconds": uptime,
        "db": {
            "path": path,
            "bytes": bytes,
            "pool_size": pool,
            "journal_mode": journal,
            "doctypes": doctypes,
        },
        "requests": { "total": requests, "errors": errors },
    });

    #[cfg(feature = "full")]
    if let Ok(manager) = shared::process_manager(&ctx) {
        let (total, running) = manager.summary();
        body["processes"] = json!({ "total": total, "running": running });
    }

    format::json(body)
}
