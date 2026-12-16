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
    enqueue_with_sender(
        ctx, recipients, None, subject, message, None, reference, send_after,
    )
    .await
}

/// Enqueue with explicit sender and optional HTML body (Email Account
/// resolution at send time prefers an account matching `sender`).
#[allow(clippy::too_many_arguments)]
pub async fn enqueue_with_sender(
    ctx: &AppContext,
    recipients: &str,
    sender: Option<&str>,
    subject: &str,
    message: &str,
    message_html: Option<&str>,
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
    if let Some(sender) = sender.filter(|s| !s.trim().is_empty()) {
        doc.set("sender", sender.to_string());
    }
    if let Some(html) = message_html.filter(|s| !s.trim().is_empty()) {
        doc.set("message_html", html.to_string());
    }
    if let Some((doctype, name)) = reference {
        doc.set("reference_doctype", doctype.to_string());
        doc.set("reference_name", name.to_string());
    }
    let created =
        document_service::create(ctx, db.connection(), &registry, QUEUE_DOCTYPE, doc, &user)
            .await?;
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
    let sender = doc.get_str("sender").unwrap_or("").to_string();
    let message_html = doc.get_str("message_html").map(str::to_string);

    let account = resolve_account(&db, &registry, &doc).await;
    let outcome = match &account {
        Some(acct) => {
            send_smtp(
                acct,
                &sender,
                &recipients,
                &subject,
                &message,
                message_html.as_deref(),
            )
            .await
        }
        None => write_eml(name, &recipients, &subject, &message, now),
    };
    let mut patch = Document::new();
    if let Some(acct) = &account {
        if let Some(aname) = acct.name() {
            patch.set("email_account", aname.to_string());
        }
    }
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
    let updated = document_service::update(
        ctx,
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

fn acct_flag(doc: &Document, key: &str, default: bool) -> bool {
    doc.get_i64(key).map(|v| v != 0).unwrap_or(default)
}

/// Pick the outgoing Email Account for a queue row: explicit pin, then
/// sender-address match, then the default outgoing account, then the
/// first enabled account. `None` falls back to the file outbox.
async fn resolve_account(
    db: &crate::turso_db::TursoDb,
    registry: &crate::doctype::DocTypeRegistry,
    queue_doc: &Document,
) -> Option<Document> {
    if !registry.contains("Email Account") {
        return None;
    }
    let user = system_user();
    let options = document_service::ListOptions {
        fields: vec!["*".to_string()],
        limit: 100,
        ..Default::default()
    };
    let (rows, _) =
        document_service::list(db.connection(), registry, "Email Account", &user, &options)
            .await
            .ok()?;
    let mut enabled: Vec<Document> = Vec::new();
    for row in rows {
        let doc = Document::from_value(row);
        if acct_flag(&doc, "enable_outgoing", false) {
            enabled.push(doc);
        }
    }
    if enabled.is_empty() {
        return None;
    }
    let explicit = queue_doc.get_str("email_account").unwrap_or("");
    if !explicit.is_empty() {
        if let Some(a) = enabled.iter().find(|a| a.name() == Some(explicit)) {
            return Some(a.clone());
        }
    }
    let sender = queue_doc.get_str("sender").unwrap_or("");
    if !sender.is_empty() {
        if let Some(a) = enabled.iter().find(|a| {
            a.get_str("email_id")
                .map(|e| e.eq_ignore_ascii_case(sender))
                .unwrap_or(false)
        }) {
            return Some(a.clone());
        }
    }
    if let Some(a) = enabled
        .iter()
        .find(|a| acct_flag(a, "default_outgoing", false))
    {
        return Some(a.clone());
    }
    enabled.into_iter().next()
}

async fn send_smtp(
    account: &Document,
    sender: &str,
    recipients: &str,
    subject: &str,
    message: &str,
    message_html: Option<&str>,
) -> Result<(), String> {
    use lettre::message::MultiPart;
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::transport::smtp::client::{Tls, TlsParameters};
    use lettre::{AsyncSmtpTransport, AsyncTransport, Message};

    let host = account
        .get_str("smtp_server")
        .unwrap_or("")
        .trim()
        .to_string();
    if host.is_empty() {
        return Err("email account has no SMTP server".to_string());
    }
    let port: u16 = account
        .get_str("smtp_port")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(587);
    let email_id = account.get_str("email_id").unwrap_or("").to_string();
    let from_str = if !sender.trim().is_empty() {
        sender.trim().to_string()
    } else if !email_id.is_empty() {
        email_id.clone()
    } else {
        std::env::var("DOKTYPE_MAIL_FROM").unwrap_or_else(|_| "doktype@localhost".to_string())
    };
    let from: lettre::message::Mailbox = from_str
        .parse()
        .map_err(|e| format!("invalid sender {from_str}: {e}"))?;

    let mut builder = Message::builder()
        .from(from.clone())
        .subject(subject.to_string());
    for part in recipients.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let addr: lettre::message::Mailbox = part
            .parse()
            .map_err(|e| format!("invalid recipient {part}: {e}"))?;
        builder = builder.to(addr);
    }
    let message_obj = if let Some(html) = message_html.filter(|h| !h.trim().is_empty()) {
        builder
            .multipart(MultiPart::alternative_plain_html(
                message.to_string(),
                html.to_string(),
            ))
            .map_err(|e| e.to_string())?
    } else {
        builder
            .body(message.to_string())
            .map_err(|e| e.to_string())?
    };

    let login_id = account
        .get_str("login_id")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&email_id)
        .to_string();
    let password = account.get_str("password").unwrap_or("").to_string();

    let mut transport_builder =
        AsyncSmtpTransport::<lettre::Tokio1Executor>::builder_dangerous(&host).port(port);
    if acct_flag(account, "use_ssl", false) {
        transport_builder = transport_builder.tls(Tls::Wrapper(
            TlsParameters::new(host.clone()).map_err(|e| e.to_string())?,
        ));
    } else if acct_flag(account, "use_tls", false) {
        transport_builder = transport_builder.tls(Tls::Required(
            TlsParameters::new(host.clone()).map_err(|e| e.to_string())?,
        ));
    }
    if !password.is_empty() {
        transport_builder = transport_builder.credentials(Credentials::new(login_id, password));
    }
    let transport = transport_builder.build();
    transport
        .send(message_obj)
        .await
        .map_err(|e| format!("SMTP {host}:{port}: {e}"))?;
    Ok(())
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
    let from =
        std::env::var("DOKTYPE_MAIL_FROM").unwrap_or_else(|_| "doktype@localhost".to_string());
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
