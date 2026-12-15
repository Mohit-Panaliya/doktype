//! Email Queue: enqueue, flush and a file-based outbox transport.
//!
//! The queue row is the source of truth (status Not Sent / Sent / Error).
//! Messages are written as `.eml` files under `DOKTYPE_MAIL_DIR` (default
//! `mail-outbox`), which keeps sending deterministic and testable offline.

use chrono::{NaiveDateTime, Utc};
use loco_rs::app::AppContext;
use loco_rs::Error;
use serde_json::{json, Value as Json};
use std::path::PathBuf;

use crate::doctype::Document;
use crate::error::{EngineError, EngineResult};
use crate::permissions::UserContext;
use crate::{cache, document_service, realtime, shared};

const DATETIME: &str = "%Y-%m-%d %H:%M:%S";
const QUEUE_DOCTYPE: &str = "Email Queue";
const MAX_RETRIES: i64 = 3;

fn system_user() -> UserContext {
    UserContext {
        email: "Administrator".to_string(),
        roles: vec!["Administrator".to_string()],
        is_admin: true,
    }
}

fn outbox_dir() -> PathBuf {
    PathBuf::from(std::env::var("DOKTYPE_MAIL_DIR").unwrap_or_else(|_| "mail-outbox".to_string()))
}

fn due_at(value: Option<&str>, fallback: NaiveDateTime) -> NaiveDateTime {
    value
        .and_then(|raw| {
            NaiveDateTime::parse_from_str(raw.trim(), DATETIME)
                .or_else(|_| NaiveDateTime::parse_from_str(raw.trim(), "%Y-%m-%dT%H:%M:%S"))
                .ok()
        })
        .unwrap_or(fallback)
}

pub async fn enqueue(
    ctx: &AppContext,
    recipients: &str,
    subject: &str,
    message: &str,
    reference: Option<(&str, &str)>,
    send_after: Option<&str>,
) -> EngineResult<Json> {
    if !crate::feature_flags::enabled(ctx, "email").await {
        return Err(EngineError::Validation(
            "Email is disabled (Settings → Feature flags)".into(),
        ));
    }
    let db = shared::turso_db(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let registry = shared::registry(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let user = system_user();
    let now = Utc::now().naive_utc();
    let mut doc = Document::new();
    doc.set("recipients", recipients.to_string());
    doc.set("subject", subject.to_string());
    doc.set("message", message.to_string());
    doc.set("status", "Not Sent");
    doc.set("retry_count", 0);
    doc.set(
        "send_after",
        due_at(send_after, now).format(DATETIME).to_string(),
    );
    if let Some((doctype, name)) = reference {
        doc.set("reference_doctype", doctype.to_string());
        doc.set("reference_name", name.to_string());
    }
    let created =
        document_service::create(ctx, db.connection(), &registry, QUEUE_DOCTYPE, doc, &user).await?;
    let name = created.name().unwrap_or_default().to_string();
    cache::touch(ctx, QUEUE_DOCTYPE, &name);
    realtime::publish(
        ctx,
        "create",
        QUEUE_DOCTYPE,
        &name,
        Some(&created.as_json()),
    );
    Ok(created.as_json())
}

/// Sends every email whose `send_after` has passed.
pub async fn flush(ctx: &AppContext) -> EngineResult<Json> {
    if !crate::feature_flags::enabled(ctx, "email").await {
        return Err(EngineError::Validation(
            "Email is disabled (Settings → Feature flags)".into(),
        ));
    }
    let db = shared::turso_db(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let registry = shared::registry(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let user = system_user();
    let options = document_service::ListOptions {
        limit: 100,
        order_by: "send_after asc".into(),
        fields: vec!["name".into(), "send_after".into(), "status".into()],
        filters: json!([["status", "=", "Not Sent"]]),
        ..Default::default()
    };
    let (rows, _) =
        document_service::list(db.connection(), &registry, QUEUE_DOCTYPE, &user, &options).await?;
    let now = Utc::now().naive_utc();
    let mut sent = 0_i64;
    let mut failed = 0_i64;
    let mut deferred = 0_i64;
    for row in rows {
        let row = Document::from_value(row);
        let Some(name) = row.name().map(str::to_string) else {
            continue;
        };
        if due_at(row.get_str("send_after"), now) > now {
            deferred += 1;
            continue;
        }
        match send_one(ctx, &name).await {
            Ok(status) if status == "Sent" => sent += 1,
            Ok(_) => deferred += 1,
            Err(_) => failed += 1,
        }
    }
    Ok(json!({ "sent": sent, "failed": failed, "deferred": deferred }))
}

/// Sends one queued email immediately, regardless of `send_after`.
pub async fn send_named(ctx: &AppContext, name: &str) -> EngineResult<Json> {
    let status = send_one(ctx, name).await?;
    let db = shared::turso_db(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let registry = shared::registry(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let doc = document_service::get(
        db.connection(),
        &registry,
        QUEUE_DOCTYPE,
        name,
        &system_user(),
    )
    .await?;
    Ok(json!({
        "name": name,
        "status": status,
        "retry_count": doc.get_i64("retry_count").unwrap_or(0),
        "error": doc.get_str("error").unwrap_or(""),
        "sent_at": doc.get_str("sent_at").unwrap_or(""),
    }))
}

async fn send_one(ctx: &AppContext, name: &str) -> EngineResult<String> {
    let db = shared::turso_db(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let registry = shared::registry(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let user = system_user();
    let doc = document_service::get(db.connection(), &registry, QUEUE_DOCTYPE, name, &user).await?;
    if doc.get_str("status") == Some("Sent") {
        return Ok("Sent".to_string());
    }
    let now = Utc::now().naive_utc();
    let recipients = doc.get_str("recipients").unwrap_or("").to_string();
    let subject = doc.get_str("subject").unwrap_or("").to_string();
    let message = doc.get_str("message").unwrap_or("").to_string();

    let outcome = write_eml(name, &recipients, &subject, &message, now);
    let mut patch = Document::new();
    let (status, error) = match outcome {
        Ok(()) => {
            patch.set("status", "Sent");
            patch.set("sent_at", now.format(DATETIME).to_string());
            patch.set("error", "");
            ("Sent".to_string(), String::new())
        }
        Err(err) => {
            let retries = doc.get_i64("retry_count").unwrap_or(0) + 1;
            patch.set("retry_count", retries);
            patch.set("error", err.clone());
            if retries < MAX_RETRIES {
                patch.set("status", "Not Sent");
                let delay = 30 * 2_i64.pow((retries - 1).max(0) as u32);
                patch.set(
                    "send_after",
                    (now + chrono::Duration::seconds(delay.min(3600)))
                        .format(DATETIME)
                        .to_string(),
                );
            } else {
                patch.set("status", "Error");
            }
            ("Error".to_string(), err)
        }
    };
    let updated = document_service::update(ctx, 
        db.connection(),
        &registry,
        QUEUE_DOCTYPE,
        name,
        patch,
        &user,
    )
    .await?;
    cache::touch(ctx, QUEUE_DOCTYPE, name);
    realtime::publish(ctx, "update", QUEUE_DOCTYPE, name, Some(&updated.as_json()));
    if status == "Sent" {
        Ok(status)
    } else {
        Err(EngineError::Validation(error))
    }
}

fn write_eml(
    name: &str,
    recipients: &str,
    subject: &str,
    message: &str,
    now: NaiveDateTime,
) -> Result<(), String> {
    let dir = outbox_dir();
    std::fs::create_dir_all(&dir).map_err(|err| format!("create {}: {err}", dir.display()))?;
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let from = std::env::var("DOKTYPE_MAIL_FROM").unwrap_or_else(|_| "doktype@localhost".to_string());
    let date = now.and_utc().to_rfc2822();
    let body = format!(
        "Date: {date}\r\nFrom: {from}\r\nTo: {recipients}\r\nSubject: {subject}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{message}"
    );
    std::fs::write(dir.join(format!("{safe}.eml")), body).map_err(|err| format!("write eml: {err}"))
}

/// Best-effort enqueue for notifications; failures are logged, never raised.
pub async fn notify(
    ctx: &AppContext,
    recipients: &[String],
    subject: &str,
    body: &str,
    reference: Option<(&str, &str)>,
) {
    for email in recipients {
        if let Err(err) = enqueue(ctx, email, subject, body, reference, None).await {
            tracing::warn!(to = %email, "notification enqueue failed: {err}");
        }
    }
}

/// Called on every scheduler tick: sends due emails.
pub async fn poll(ctx: &AppContext) -> Result<(), Error> {
    flush(ctx)
        .await
        .map(|_| ())
        .map_err(|err| Error::Message(format!("email flush: {err}")))
}
