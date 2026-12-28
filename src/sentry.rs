//! Sentry error reporting (Frappe `sentry` wiring subset): when
//! `DOKTYPE_SENTRY_DSN` (or `FRAPPE_SENTRY_DSN`) is set, engine database
//! errors — the 500 paths — are reported as Sentry envelopes over HTTPS.
//!
//! Delivery is fire-and-forget on a background task: reporting never
//! blocks or fails the request that hit the error. Without a DSN this is
//! a no-op. Envelope format follows Sentry's store protocol
//! (`protocol.7.security`); no SDK dependency (single binary, rustls).
//! DSN shape: `https://<public_key>@<host>/<project_id>`.

use std::sync::OnceLock;

use serde_json::json;

struct Dsn {
    endpoint: String,
    public_key: String,
    project_id: String,
}

static DSN: OnceLock<Option<Dsn>> = OnceLock::new();

fn dsn() -> Option<&'static Dsn> {
    DSN.get_or_init(|| {
        let raw = std::env::var("DOKTYPE_SENTRY_DSN")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| std::env::var("FRAPPE_SENTRY_DSN").ok())?;
        parse_dsn(raw.trim())
    })
    .as_ref()
}

fn parse_dsn(raw: &str) -> Option<Dsn> {
    let (scheme, rest) = raw.split_once("://")?;
    let (auth, host_and_project) = rest.split_once('@')?;
    let public_key = auth.split(':').next()?.trim().to_string();
    if public_key.is_empty() {
        return None;
    }
    let project_id = host_and_project
        .rsplit('/')
        .next()?
        .trim()
        .trim_end_matches('/')
        .to_string();
    if project_id.is_empty() {
        return None;
    }
    Some(Dsn {
        endpoint: format!("{scheme}://{host_and_project}"),
        public_key,
        project_id,
    })
}

/// Whether reporting is configured.
pub fn enabled() -> bool {
    dsn().is_some()
}

async fn send_event(dsn: &Dsn, event: serde_json::Value) {
    let url = format!("{}api/{}/store/", dsn.endpoint, dsn.project_id);
    let client = reqwest::Client::new();
    let body = serde_json::to_string(&event).unwrap_or_default();
    let resp = client
        .post(&url)
        .header(
            "X-Sentry-Auth",
            format!(
                "Sentry sentry_version=7, sentry_key={}, sentry_client=doktype/0.1",
                dsn.public_key
            ),
        )
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await;
    if let Err(err) = resp {
        tracing::warn!("sentry report failed: {err}");
    }
}

async fn capture_with_dsn(dsn: &Dsn, message: &str) {
    let event = json!({
        "event_id": uuid::Uuid::new_v4().simple().to_string(),
        "timestamp": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        "platform": "other",
        "level": "error",
        "logger": "doktype",
        "culprit": "doktype engine",
        "exception": {
            "values": [{
                "type": "EngineDatabaseError",
                "value": message,
            }]
        },
        "tags": { "source": "doktype" },
    });
    send_event(dsn, event).await;
}

/// Report an engine database error to Sentry (no-op without a DSN).
/// Fire-and-forget: spawns a detached task; failures are logged locally.
pub fn capture_db_error(message: &str) {
    let Some(dsn) = dsn() else { return };
    let message = message.to_string();
    tokio::spawn(async move {
        capture_with_dsn(dsn, &message).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn capture_posts_envelope_to_local_sink() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind sink");
        let port = listener.local_addr().expect("addr").port();
        let handle = std::thread::spawn(move || {
            listener.set_nonblocking(false).expect("blocking");
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = vec![0u8; 16384];
            let n = stream.read(&mut buf).unwrap_or(0);
            let text = String::from_utf8_lossy(&buf[..n]).to_string();
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}");
            text
        });
        let dsn = Dsn {
            endpoint: format!("http://127.0.0.1:{port}/"),
            public_key: "testkey".to_string(),
            project_id: "42".to_string(),
        };
        // Await the send directly: blocking on the sink thread from inside
        // the runtime would starve the spawned reqwest task.
        capture_with_dsn(&dsn, "simulated db failure").await;
        let request = handle.join().expect("sink thread");
        assert!(
            request.contains("EngineDatabaseError"),
            "request: {request}"
        );
        assert!(
            request.contains("simulated db failure"),
            "request: {request}"
        );
        assert!(request.contains("/api/42/store/"), "request: {request}");
    }

    #[test]
    fn parses_dsn_shapes() {
        let d = parse_dsn("https://abc123@o0.ingest.sentry.io/42").expect("dsn");
        assert_eq!(d.public_key, "abc123");
        assert_eq!(d.project_id, "42");
        assert_eq!(d.endpoint, "https://o0.ingest.sentry.io/42");
        assert!(parse_dsn("not-a-dsn").is_none());
        assert!(parse_dsn("https://@host/1").is_none());
    }
}
