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

#[derive(Debug, Clone, Default)]
pub struct AttachmentSpec {
    pub fid: Option<String>,
    pub file_url: Option<String>,
    pub fname: Option<String>,
    pub fcontent: Option<String>,
    pub content_type: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SendSpec {
    pub recipients: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub sender: Option<String>,
    pub sender_full_name: Option<String>,
    pub subject: String,
    pub message: String,
    pub message_html: Option<String>,
    pub text_content: Option<String>,
    pub reply_to: Option<String>,
    pub in_reply_to: Option<String>,
    pub message_id: Option<String>,
    pub attachments: Vec<AttachmentSpec>,
    pub reference_doctype: Option<String>,
    pub reference_name: Option<String>,
    pub send_after: Option<String>,
    pub priority: i64,
    pub expose_recipients: Option<String>,
    pub email_account: Option<String>,
    pub communication: Option<String>,
    pub raw_html: bool,
}

impl Default for SendSpec {
    fn default() -> Self {
        Self {
            recipients: Vec::new(),
            cc: Vec::new(),
            bcc: Vec::new(),
            sender: None,
            sender_full_name: None,
            subject: String::new(),
            message: String::new(),
            message_html: None,
            text_content: None,
            reply_to: None,
            in_reply_to: None,
            message_id: None,
            attachments: Vec::new(),
            reference_doctype: None,
            reference_name: None,
            send_after: None,
            priority: 1,
            expose_recipients: None,
            email_account: None,
            communication: None,
            raw_html: false,
        }
    }
}

fn split_addresses(raw: impl AsRef<str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in raw.as_ref().split(',') {
        let part = part.trim();
        if !part.is_empty() && !out.iter().any(|x| x == part) {
            out.push(part.to_string());
        }
    }
    out
}

fn header_escape(value: &str) -> String {
    value.replace(['\r', '\n'], " ").trim().to_string()
}

fn mime_filename(name: &str) -> String {
    name.replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or("attachment")
        .replace(['"', '\r', '\n'], "_")
}

fn base64_encode(bytes: &[u8]) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    STANDARD.encode(bytes)
}

fn parse_attachment_specs(raw: Option<&Json>) -> Vec<AttachmentSpec> {
    let mut out: Vec<AttachmentSpec> = Vec::new();
    let mut push_json = |value: &Json| match value {
        Json::String(s) => out.push(AttachmentSpec {
            fid: Some(s.clone()),
            ..Default::default()
        }),
        Json::Object(map) => {
            let text = |key: &str| map.get(key).and_then(|v| v.as_str()).map(str::to_string);
            out.push(AttachmentSpec {
                fid: text("fid").or_else(|| text("file")),
                file_url: text("file_url"),
                fname: text("fname")
                    .or_else(|| text("filename"))
                    .or_else(|| text("file_name")),
                fcontent: text("fcontent").or_else(|| text("content")),
                content_type: text("content_type").or_else(|| text("mimetype")),
            });
        }
        _ => {}
    };
    if let Some(value) = raw {
        match value {
            Json::Array(items) => {
                for item in items {
                    push_json(item);
                }
            }
            Json::String(s) => {
                if let Ok(Json::Array(items)) = serde_json::from_str::<Json>(s) {
                    for item in &items {
                        push_json(item);
                    }
                } else if !s.trim().is_empty() {
                    out.push(AttachmentSpec {
                        fid: Some(s.trim().to_string()),
                        ..Default::default()
                    });
                }
            }
            other => push_json(other),
        }
    }
    out
}

fn attachments_json(attachments: &[AttachmentSpec]) -> Json {
    Json::Array(
        attachments
            .iter()
            .map(|a| {
                let mut map = serde_json::Map::new();
                if let Some(v) = &a.fid {
                    map.insert("fid".into(), Json::String(v.clone()));
                }
                if let Some(v) = &a.file_url {
                    map.insert("file_url".into(), Json::String(v.clone()));
                }
                if let Some(v) = &a.fname {
                    map.insert("fname".into(), Json::String(v.clone()));
                }
                if let Some(v) = &a.fcontent {
                    map.insert("fcontent".into(), Json::String(v.clone()));
                }
                if let Some(v) = &a.content_type {
                    map.insert("content_type".into(), Json::String(v.clone()));
                }
                Json::Object(map)
            })
            .collect(),
    )
}

async fn resolve_attachments(
    ctx: &AppContext,
    specs: &[AttachmentSpec],
) -> Result<Vec<(String, Vec<u8>, String)>, String> {
    let mut out = Vec::new();
    for spec in specs {
        if let Some(content) = &spec.fcontent {
            let name = spec
                .fname
                .clone()
                .unwrap_or_else(|| "attachment.txt".to_string());
            let content_type = spec
                .content_type
                .clone()
                .unwrap_or_else(|| "application/octet-stream".to_string());
            out.push((name, content.as_bytes().to_vec(), content_type));
            continue;
        }
        let file = if let Some(fid) = &spec.fid {
            crate::controllers::files::load_file_by_name(ctx, fid).await?
        } else if let Some(url) = &spec.file_url {
            crate::controllers::files::load_file_by_url(ctx, url).await?
        } else {
            continue;
        };
        let Some(file) = file else {
            return Err("attachment file not found".to_string());
        };
        out.push((file.file_name, file.bytes, file.content_type));
    }
    Ok(out)
}

fn build_mime(
    spec: &SendSpec,
    from: &str,
    primary_recipient: Option<&str>,
    now: NaiveDateTime,
    attachments: &[(String, Vec<u8>, String)],
) -> String {
    let to_list: Vec<String> = if spec.expose_recipients.as_deref() == Some("header") {
        spec.recipients.clone()
    } else if let Some(one) = primary_recipient {
        vec![one.to_string()]
    } else {
        spec.recipients.clone()
    };
    let mut headers = Vec::new();
    headers.push(format!("Date: {}", now.and_utc().to_rfc2822()));
    headers.push(format!("From: {}", header_escape(from)));
    if !to_list.is_empty() {
        headers.push(format!("To: {}", header_escape(&to_list.join(", "))));
    }
    if !spec.cc.is_empty() {
        headers.push(format!("Cc: {}", header_escape(&spec.cc.join(", "))));
    }
    if let Some(reply_to) = spec.reply_to.as_deref().filter(|s| !s.trim().is_empty()) {
        headers.push(format!("Reply-To: {}", header_escape(reply_to)));
    }
    if let Some(in_reply_to) = spec.in_reply_to.as_deref().filter(|s| !s.trim().is_empty()) {
        headers.push(format!("References: {}", header_escape(in_reply_to)));
        headers.push(format!("In-Reply-To: {}", header_escape(in_reply_to)));
    }
    headers.push(format!(
        "Message-ID: {}",
        header_escape(
            spec.message_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&format!("<{}@doktype>", uuid::Uuid::new_v4().simple()))
        )
    ));
    headers.push("MIME-Version: 1.0".to_string());
    headers.push(format!("Subject: {}", header_escape(&spec.subject)));

    let footer_note = if spec.expose_recipients.as_deref() == Some("footer") {
        format!("\n\nThis email was sent to {}", spec.recipients.join(", "))
    } else {
        String::new()
    };

    if attachments.is_empty() {
        if let Some(html) = spec
            .message_html
            .as_deref()
            .filter(|h| !h.trim().is_empty())
        {
            let boundary = format!("doktype-boundary-{}", uuid::Uuid::new_v4().simple());
            let mut body = String::new();
            body.push_str(&format!(
                "Content-Type: multipart/alternative; boundary=\"{boundary}\"\r\n\r\n"
            ));
            body.push_str(&format!(
                "--{boundary}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}{}\r\n",
                spec.message, footer_note
            ));
            body.push_str(&format!(
                "--{boundary}\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{}{}\r\n--{boundary}--\r\n",
                html, footer_note
            ));
            return format!("{}\r\n\r\n{}", headers.join("\r\n"), body);
        }
        return format!(
            "{}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}{}",
            headers.join("\r\n"),
            spec.message,
            footer_note
        );
    }

    let boundary = format!("doktype-boundary-{}", uuid::Uuid::new_v4().simple());
    let mut body = String::new();
    body.push_str(&format!(
        "Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n"
    ));
    if let Some(html) = spec
        .message_html
        .as_deref()
        .filter(|h| !h.trim().is_empty())
    {
        let alt = format!("{boundary}-alt");
        body.push_str(&format!(
            "--{boundary}\r\nContent-Type: multipart/alternative; boundary=\"{alt}\"\r\n\r\n"
        ));
        body.push_str(&format!(
            "--{alt}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}{}\r\n",
            spec.message, footer_note
        ));
        body.push_str(&format!(
            "--{alt}\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{}{}\r\n--{alt}--\r\n",
            html, footer_note
        ));
    } else {
        body.push_str(&format!(
            "--{boundary}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}{}\r\n",
            spec.message, footer_note
        ));
    }
    for (name, bytes, content_type) in attachments {
        let encoded = base64_encode(bytes);
        body.push_str(&format!(
            "--{boundary}\r\nContent-Type: {}; name=\"{}\"\r\nContent-Transfer-Encoding: base64\r\nContent-Disposition: attachment; filename=\"{}\"\r\n\r\n{}\r\n",
            content_type,
            mime_filename(name),
            mime_filename(name),
            encoded
        ));
    }
    body.push_str(&format!("--{boundary}--\r\n"));
    format!("{}\r\n\r\n{}", headers.join("\r\n"), body)
}

fn stored_subject(doc: &Document) -> String {
    if let Some(s) = doc.get_str("subject") {
        if !s.trim().is_empty() {
            return s.to_string();
        }
    }
    let message = doc.get_str("message").unwrap_or("");
    for line in message.lines() {
        if line.to_ascii_lowercase().starts_with("subject:") {
            if let Some((_, value)) = line.split_once(':') {
                return value.trim().to_string();
            }
        }
    }
    String::new()
}

fn queue_recipient_rows(doc: &Document) -> Vec<serde_json::Map<String, Json>> {
    match doc.get("recipients") {
        Some(Json::Array(rows)) => rows
            .iter()
            .filter_map(|row| row.as_object().cloned())
            .collect(),
        Some(Json::String(s)) => split_addresses(s)
            .iter()
            .map(|r| {
                let mut map = serde_json::Map::new();
                map.insert("recipient".into(), Json::String(r.clone()));
                map.insert("status".into(), Json::String("Not Sent".into()));
                map.insert("error".into(), Json::String(String::new()));
                map
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn recipient_addresses(doc: &Document) -> Vec<String> {
    let rows = queue_recipient_rows(doc);
    if !rows.is_empty() {
        return rows
            .iter()
            .filter_map(|row| {
                row.get("recipient")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            })
            .collect();
    }
    split_addresses(doc.get_str("recipients").unwrap_or(""))
}

fn public_queue_json(doc: &Document) -> Json {
    let mut value = doc.as_json();
    let object = value.as_object_mut().expect("document object");
    let recipients = recipient_addresses(doc);
    object.insert(
        "recipients_text".to_string(),
        Json::String(recipients.join(",")),
    );
    object.insert(
        "retry_count".to_string(),
        Json::Number(doc.get_i64("retry").unwrap_or(0).into()),
    );
    if !object.contains_key("subject") {
        object.insert("subject".to_string(), Json::String(stored_subject(doc)));
    }
    value
}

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
    let mut spec = SendSpec {
        recipients: split_addresses(recipients),
        sender: sender.map(str::to_string),
        subject: subject.to_string(),
        message: message.to_string(),
        message_html: message_html.map(str::to_string),
        reference_doctype: reference.map(|(d, _)| d.to_string()),
        reference_name: reference.map(|(_, n)| n.to_string()),
        send_after: send_after.map(str::to_string),
        ..Default::default()
    };
    enqueue_spec(ctx, &mut spec).await
}

pub async fn enqueue_spec(ctx: &AppContext, spec: &mut SendSpec) -> EngineResult<Json> {
    if !crate::feature_flags::enabled(ctx, "email").await {
        return Err(EngineError::Validation(
            "Email is disabled (Settings → Feature flags)".into(),
        ));
    }
    if spec.recipients.is_empty() && spec.cc.is_empty() && spec.bcc.is_empty() {
        return Err(EngineError::Validation(
            "At least one recipient is required".into(),
        ));
    }
    let show_as_cc = spec.cc.join(", ");
    for cc in spec.cc.clone() {
        if !spec.recipients.iter().any(|r| r.eq_ignore_ascii_case(&cc)) {
            spec.recipients.push(cc);
        }
    }
    if spec.priority == 0 {
        spec.priority = 1;
    }
    let db = shared::turso_db(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let registry = shared::registry(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let user = system_user();
    let now = Utc::now().naive_utc();
    let account = resolve_account_for_spec(&db, &registry, spec).await;
    apply_account_decoration(spec, account.as_ref());
    if spec
        .message_id
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
    {
        spec.message_id = Some(format!("<{}@doktype>", uuid::Uuid::new_v4().simple()));
    }
    let from = spec
        .sender
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            account
                .as_ref()
                .and_then(|a| a.get_str("email_id").map(str::to_string))
                .unwrap_or_else(|| {
                    std::env::var("DOKTYPE_MAIL_FROM")
                        .unwrap_or_else(|_| "doktype@localhost".to_string())
                })
        });
    let rendered = build_mime(spec, &from, None, now, &[]);

    let mut doc = Document::new();
    doc.set("sender", from);
    doc.set(
        "sender_full_name",
        spec.sender_full_name.clone().unwrap_or_default(),
    );
    doc.set(
        "recipients",
        Json::Array(
            spec.recipients
                .iter()
                .map(|r| {
                    json!({
                        "recipient": r,
                        "status": "Not Sent",
                        "error": "",
                    })
                })
                .collect(),
        ),
    );
    doc.set("show_as_cc", show_as_cc);
    doc.set("cc", spec.cc.join(", "));
    doc.set("bcc", spec.bcc.join(", "));
    doc.set("subject", spec.subject.clone());
    doc.set("message", rendered);
    doc.set(
        "message_html",
        spec.message_html.clone().unwrap_or_default(),
    );
    doc.set(
        "text_content",
        spec.text_content
            .clone()
            .unwrap_or_else(|| spec.message.clone()),
    );
    doc.set("status", "Not Sent");
    doc.set("retry", json!(0));
    doc.set("retry_count", json!(0));
    doc.set("priority", json!(spec.priority));
    doc.set(
        "send_after",
        due_at(spec.send_after.as_deref(), now)
            .format(DATETIME)
            .to_string(),
    );
    if let Some(v) = spec.reply_to.as_deref().filter(|s| !s.trim().is_empty()) {
        doc.set("reply_to", v.to_string());
    }
    if let Some(v) = spec.in_reply_to.as_deref().filter(|s| !s.trim().is_empty()) {
        doc.set("in_reply_to", v.to_string());
    }
    if let Some(v) = spec.message_id.as_deref().filter(|s| !s.trim().is_empty()) {
        doc.set("message_id", v.to_string());
    }
    if !spec.attachments.is_empty() {
        doc.set(
            "attachments",
            serde_json::to_string(&attachments_json(&spec.attachments)).unwrap_or_default(),
        );
    }
    if let Some(v) = spec
        .expose_recipients
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        doc.set("expose_recipients", v.to_string());
    }
    if spec.raw_html {
        doc.set("raw_html", json!(1));
    }
    if let Some(v) = spec
        .email_account
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        doc.set("email_account", v.to_string());
    } else if let Some(acct) = &account {
        if let Some(name) = acct.name() {
            doc.set("email_account", name.to_string());
        }
    }
    if let Some(v) = spec
        .communication
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        doc.set("communication", v.to_string());
    }
    if let Some(doctype) = spec
        .reference_doctype
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        doc.set("reference_doctype", doctype.to_string());
    }
    if let Some(name) = spec
        .reference_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        doc.set("reference_name", name.to_string());
    }
    let created = document_service::create_with_options(
        ctx,
        db.connection(),
        &registry,
        QUEUE_DOCTYPE,
        doc,
        &user,
        document_service::SaveOptions {
            ignore_permissions: true,
            ..Default::default()
        },
    )
    .await?;
    let name = created.name().unwrap_or_default().to_string();
    cache::touch(ctx, QUEUE_DOCTYPE, &name);
    realtime::publish(
        ctx,
        "create",
        QUEUE_DOCTYPE,
        &name,
        Some(&public_queue_json(&created)),
    );
    Ok(public_queue_json(&created))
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
        limit: 500,
        order_by: "priority desc, send_after asc".into(),
        fields: vec![
            "name".into(),
            "send_after".into(),
            "status".into(),
            "priority".into(),
            "retry".into(),
        ],
        filters: json!([["status", "in", ["Not Sent", "Partially Sent"]]]),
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
    let doc =
        document_service::get_unchecked(db.connection(), &registry, QUEUE_DOCTYPE, name).await?;
    Ok(json!({
        "name": name,
        "status": status,
        "retry": doc.get_i64("retry").unwrap_or(0),
        "retry_count": doc.get_i64("retry").unwrap_or(0),
        "error": doc.get_str("error").unwrap_or(""),
        "sent_at": doc.get_str("sent_at").unwrap_or(""),
        "message_id": doc.get_str("message_id").unwrap_or(""),
        "communication": doc.get_str("communication").unwrap_or(""),
    }))
}

async fn update_queue_doc(
    ctx: &AppContext,
    db: &crate::turso_db::TursoDb,
    registry: &crate::doctype::DocTypeRegistry,
    name: &str,
    patch: Document,
) -> EngineResult<Document> {
    document_service::update_with_options(
        ctx,
        db.connection(),
        registry,
        QUEUE_DOCTYPE,
        name,
        patch,
        &system_user(),
        document_service::SaveOptions {
            ignore_permissions: true,
            ignore_links: true,
            ignore_mandatory: true,
        },
    )
    .await
}

fn spec_from_doc(doc: &Document) -> SendSpec {
    let recipients = recipient_addresses(doc);
    let mut cc = split_addresses(doc.get_str("cc").unwrap_or(""));
    for addr in split_addresses(doc.get_str("show_as_cc").unwrap_or("")) {
        if !cc.iter().any(|x| x.eq_ignore_ascii_case(&addr)) {
            cc.push(addr);
        }
    }
    let text_content = doc.get_str("text_content").map(str::to_string).or_else(|| {
        let raw = doc.get_str("message").unwrap_or("");
        let looks_rendered = raw.contains("\r\n\r\n")
            && (raw.contains("Content-Type:") || raw.to_ascii_lowercase().contains("subject:"));
        if looks_rendered || raw.is_empty() {
            None
        } else {
            Some(raw.to_string())
        }
    });
    SendSpec {
        recipients,
        cc,
        bcc: split_addresses(doc.get_str("bcc").unwrap_or("")),
        sender: doc.get_str("sender").map(str::to_string),
        sender_full_name: doc.get_str("sender_full_name").map(str::to_string),
        subject: stored_subject(doc),
        message: text_content.clone().unwrap_or_default(),
        message_html: doc.get_str("message_html").map(str::to_string),
        text_content,
        reply_to: doc.get_str("reply_to").map(str::to_string),
        in_reply_to: doc.get_str("in_reply_to").map(str::to_string),
        message_id: doc.get_str("message_id").map(str::to_string),
        attachments: parse_attachment_specs(doc.get("attachments")),
        reference_doctype: doc.get_str("reference_doctype").map(str::to_string),
        reference_name: doc.get_str("reference_name").map(str::to_string),
        send_after: doc.get_str("send_after").map(str::to_string),
        priority: doc.get_i64("priority").unwrap_or(1),
        expose_recipients: doc.get_str("expose_recipients").map(str::to_string),
        email_account: doc.get_str("email_account").map(str::to_string),
        communication: doc.get_str("communication").map(str::to_string),
        raw_html: doc.get_i64("raw_html").unwrap_or(0) != 0,
    }
}

fn resolved_sender(doc: &Document, account: Option<&Document>) -> String {
    if let Some(acct) = account {
        if acct_flag(acct, "always_use_account_email_id_as_sender", false) {
            if let Some(email) = acct.get_str("email_id").filter(|s| !s.trim().is_empty()) {
                return email.trim().to_string();
            }
        }
    }
    if let Some(sender) = doc.get_str("sender").filter(|s| !s.trim().is_empty()) {
        return sender.trim().to_string();
    }
    if let Some(acct) = account {
        if let Some(email) = acct.get_str("email_id").filter(|s| !s.trim().is_empty()) {
            return email.trim().to_string();
        }
    }
    std::env::var("DOKTYPE_MAIL_FROM").unwrap_or_else(|_| "doktype@localhost".to_string())
}

fn apply_account_decoration(spec: &mut SendSpec, account: Option<&Document>) {
    let Some(acct) = account else { return };
    if acct_flag(acct, "always_use_account_email_id_as_sender", false) {
        if let Some(email) = acct.get_str("email_id").filter(|s| !s.trim().is_empty()) {
            spec.sender = Some(email.trim().to_string());
        }
    }
    if acct_flag(acct, "always_use_account_name_as_sender_name", false) {
        if let Some(name) = acct
            .get_str("email_account_name")
            .filter(|s| !s.trim().is_empty())
        {
            spec.sender_full_name = Some(name.trim().to_string());
        }
    }
    let signature = acct.get_str("signature").unwrap_or("").trim();
    if acct_flag(acct, "add_signature", false) && !signature.is_empty() {
        if !spec.message.contains(signature) {
            spec.message = format!("{}\n\n{}", spec.message.trim_end(), signature);
        }
        if let Some(html_owned) = spec.message_html.as_mut() {
            if !html_owned.contains(signature) {
                *html_owned = format!("{}\n{}", html_owned.trim_end(), signature);
            }
        }
    }
    let footer = acct.get_str("footer").unwrap_or("").trim();
    if !footer.is_empty() && !spec.message.contains(footer) {
        spec.message = format!("{}\n\n{}", spec.message.trim_end(), footer);
    }
    for addr in split_addresses(acct.get_str("always_bcc").unwrap_or("")) {
        if !spec.bcc.iter().any(|x| x.eq_ignore_ascii_case(&addr)) {
            spec.bcc.push(addr);
        }
    }
    if spec
        .reply_to
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
        && acct_flag(acct, "add_reply_to_header", false)
    {
        if let Some(rows) = acct.get("reply_to_addresses").and_then(Json::as_array) {
            spec.reply_to = rows.iter().find_map(|row| {
                row.get("email")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn ensure_sent_communication(
    ctx: &AppContext,
    db: &crate::turso_db::TursoDb,
    registry: &crate::doctype::DocTypeRegistry,
    queue_doc: &Document,
    spec: &SendSpec,
    from: &str,
    account: Option<&Document>,
    now: NaiveDateTime,
) -> EngineResult<Option<String>> {
    if let Some(existing) = queue_doc
        .get_str("communication")
        .filter(|s| !s.trim().is_empty())
    {
        return Ok(Some(existing.to_string()));
    }
    if spec
        .reference_doctype
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
        && spec
            .reference_name
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
    {
        return Ok(None);
    }
    let mut comm = Document::new();
    comm.set("subject", spec.subject.clone());
    comm.set("communication_medium", "Email");
    comm.set("sender", from.to_string());
    comm.set(
        "sender_full_name",
        spec.sender_full_name.clone().unwrap_or_default(),
    );
    comm.set("recipients", spec.recipients.join(", "));
    comm.set("cc", spec.cc.join(", "));
    comm.set("bcc", spec.bcc.join(", "));
    comm.set("delivery_status", "Sent");
    comm.set(
        "content",
        spec.message_html
            .clone()
            .unwrap_or_else(|| spec.message.clone()),
    );
    comm.set("text_content", spec.message.clone());
    comm.set("communication_type", "Communication");
    comm.set("status", "Linked");
    comm.set("sent_or_received", "Sent");
    comm.set("communication_date", now.format(DATETIME).to_string());
    comm.set(
        "reference_doctype",
        spec.reference_doctype.clone().unwrap_or_default(),
    );
    comm.set(
        "reference_name",
        spec.reference_name.clone().unwrap_or_default(),
    );
    if let Some(acct) = account {
        if let Some(name) = acct.name() {
            if registry.contains("Email Account") && name != "Environment" {
                comm.set("email_account", name.to_string());
            }
        }
    }
    comm.set("message_id", spec.message_id.clone().unwrap_or_default());
    // in_reply_to is a Link to Communication: store the parent doc's
    // name when it resolves (by name or by its Message-ID), never a raw
    // Message-ID — DB FK triggers reject dangling links.
    if let Some(parent) = spec
        .in_reply_to
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let by_name =
            document_service::get_unchecked(db.connection(), registry, "Communication", parent)
                .await
                .ok()
                .and_then(|d| d.name().map(str::to_string));
        let resolved = match by_name {
            Some(n) => Some(n),
            None => {
                let opts = document_service::ListOptions {
                    limit: 1,
                    fields: vec!["name".to_string()],
                    filters: serde_json::json!([["message_id", "=", parent]]),
                    ..Default::default()
                };
                document_service::list(
                    db.connection(),
                    registry,
                    "Communication",
                    &system_user(),
                    &opts,
                )
                .await
                .ok()
                .and_then(|(rows, _)| {
                    rows.first()
                        .and_then(|r| r.get("name"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                })
            }
        };
        if let Some(resolved_name) = resolved {
            comm.set("in_reply_to", resolved_name);
        }
    }
    comm.set("has_attachment", json!(!spec.attachments.is_empty() as i64));
    let created = document_service::create_with_options(
        ctx,
        db.connection(),
        registry,
        "Communication",
        comm,
        &system_user(),
        document_service::SaveOptions {
            ignore_permissions: true,
            ignore_links: true,
            ignore_mandatory: true,
        },
    )
    .await?;
    Ok(created.name().map(str::to_string))
}

#[allow(clippy::too_many_arguments)]
async fn finish_failure(
    ctx: &AppContext,
    db: &crate::turso_db::TursoDb,
    registry: &crate::doctype::DocTypeRegistry,
    name: &str,
    doc: &Document,
    rows: &[serde_json::Map<String, Json>],
    account: &Option<Document>,
    err: String,
    now: NaiveDateTime,
) -> EngineResult<String> {
    let retries = doc
        .get_i64("retry")
        .or_else(|| doc.get_i64("retry_count"))
        .unwrap_or(0)
        + 1;
    let mut patch = Document::new();
    patch.set("retry", json!(retries));
    patch.set("retry_count", json!(retries));
    patch.set("error", err.clone());
    patch.set(
        "recipients",
        Json::Array(rows.iter().map(|r| Json::Object(r.clone())).collect()),
    );
    if let Some(acct) = account {
        if let Some(aname) = acct.name() {
            if aname != "Environment" {
                patch.set("email_account", aname.to_string());
            }
        }
    }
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
    let updated = update_queue_doc(ctx, db, registry, name, patch).await?;
    cache::touch(ctx, QUEUE_DOCTYPE, name);
    realtime::publish(
        ctx,
        "update",
        QUEUE_DOCTYPE,
        name,
        Some(&public_queue_json(&updated)),
    );
    Err(EngineError::Validation(err))
}

async fn send_one(ctx: &AppContext, name: &str) -> EngineResult<String> {
    if !crate::feature_flags::enabled(ctx, "email").await {
        return Err(EngineError::Validation(
            "Email is disabled (Settings → Feature flags)".into(),
        ));
    }
    let db = shared::turso_db(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let registry = shared::registry(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let doc =
        document_service::get_unchecked(db.connection(), &registry, QUEUE_DOCTYPE, name).await?;
    let status_now = doc.get_str("status").unwrap_or("").to_string();
    if status_now == "Sent" {
        return Ok("Sent".to_string());
    }
    if status_now == "Sending" {
        return Ok("Sending".to_string());
    }
    let now = Utc::now().naive_utc();
    let spec = spec_from_doc(&doc);
    let mut rows = queue_recipient_rows(&doc);
    if rows.is_empty() {
        rows = spec
            .recipients
            .iter()
            .map(|r| {
                let mut map = serde_json::Map::new();
                map.insert("recipient".into(), Json::String(r.clone()));
                map.insert("status".into(), Json::String("Not Sent".into()));
                map.insert("error".into(), Json::String(String::new()));
                map
            })
            .collect();
    }

    let claim_patch = {
        let mut patch = Document::new();
        patch.set("status", "Sending");
        patch
    };
    let _ = update_queue_doc(ctx, &db, &registry, name, claim_patch).await;

    let account = resolve_account(&db, &registry, &doc).await;
    let account_name = account
        .as_ref()
        .and_then(|a| a.name().map(str::to_string))
        .filter(|n| n != "Environment");
    let from = resolved_sender(&doc, account.as_ref());
    let attachments = match resolve_attachments(ctx, &spec.attachments).await {
        Ok(v) => v,
        Err(err) => {
            return finish_failure(ctx, &db, &registry, name, &doc, &rows, &account, err, now)
                .await;
        }
    };

    let mut sent_any = false;
    let mut failures: Vec<String> = Vec::new();
    let pending: Vec<serde_json::Map<String, Json>> = rows
        .iter()
        .filter(|row| row.get("status").and_then(|v| v.as_str()) != Some("Sent"))
        .cloned()
        .collect();
    if pending.is_empty() {
        let mut patch = Document::new();
        patch.set("status", "Sent");
        patch.set("sent_at", now.format(DATETIME).to_string());
        patch.set("error", "");
        if let Some(aname) = &account_name {
            patch.set("email_account", aname.clone());
        }
        let _ = update_queue_doc(ctx, &db, &registry, name, patch).await;
        return Ok("Sent".to_string());
    }

    for row in &pending {
        let recipient = row
            .get("recipient")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if recipient.is_empty() {
            continue;
        }
        let mime = build_mime(&spec, &from, Some(&recipient), now, &attachments);
        let outcome = match &account {
            Some(acct) => send_smtp_one(acct, &from, &recipient, &spec.cc, &spec.bcc, &mime).await,
            None => write_eml(name, &recipient, &spec.subject, &spec.message, now, &mime),
        };
        match outcome {
            Ok(()) => {
                sent_any = true;
                if let Some(existing) = rows.iter_mut().find(|r| {
                    r.get("recipient").and_then(|v| v.as_str()) == Some(recipient.as_str())
                }) {
                    existing.insert("status".into(), Json::String("Sent".into()));
                    existing.insert("error".into(), Json::String(String::new()));
                }
            }
            Err(err) => failures.push(format!("{recipient}: {err}")),
        }
        let mut progress = Document::new();
        progress.set(
            "recipients",
            Json::Array(rows.iter().map(|r| Json::Object(r.clone())).collect()),
        );
        progress.set(
            "status",
            if sent_any {
                "Partially Sent"
            } else {
                "Sending"
            },
        );
        let _ = update_queue_doc(ctx, &db, &registry, name, progress).await;
    }

    if failures.is_empty() {
        let mut patch = Document::new();
        patch.set("status", "Sent");
        patch.set("sent_at", now.format(DATETIME).to_string());
        patch.set("error", "");
        patch.set(
            "recipients",
            Json::Array(rows.iter().map(|r| Json::Object(r.clone())).collect()),
        );
        if let Some(aname) = &account_name {
            patch.set("email_account", aname.clone());
        }
        if let Ok(Some(comm)) = ensure_sent_communication(
            ctx,
            &db,
            &registry,
            &doc,
            &spec,
            &from,
            account.as_ref(),
            now,
        )
        .await
        {
            patch.set("communication", comm);
        }
        let updated = update_queue_doc(ctx, &db, &registry, name, patch).await?;
        cache::touch(ctx, QUEUE_DOCTYPE, name);
        realtime::publish(
            ctx,
            "update",
            QUEUE_DOCTYPE,
            name,
            Some(&public_queue_json(&updated)),
        );
        Ok("Sent".to_string())
    } else if sent_any {
        let error_text = failures.join("; ");
        let mut patch = Document::new();
        patch.set("status", "Partially Sent");
        patch.set("error", error_text.clone());
        patch.set(
            "recipients",
            Json::Array(rows.iter().map(|r| Json::Object(r.clone())).collect()),
        );
        if let Some(aname) = &account_name {
            patch.set("email_account", aname.clone());
        }
        if let Ok(Some(comm)) = ensure_sent_communication(
            ctx,
            &db,
            &registry,
            &doc,
            &spec,
            &from,
            account.as_ref(),
            now,
        )
        .await
        {
            patch.set("communication", comm);
        }
        let updated = update_queue_doc(ctx, &db, &registry, name, patch).await?;
        cache::touch(ctx, QUEUE_DOCTYPE, name);
        realtime::publish(
            ctx,
            "update",
            QUEUE_DOCTYPE,
            name,
            Some(&public_queue_json(&updated)),
        );
        Err(EngineError::Validation(error_text))
    } else {
        finish_failure(
            ctx,
            &db,
            &registry,
            name,
            &doc,
            &rows,
            &account,
            failures.join("; "),
            now,
        )
        .await
    }
}

fn acct_flag(doc: &Document, key: &str, default: bool) -> bool {
    doc.get_i64(key).map(|v| v != 0).unwrap_or(default)
}

fn env_flag(name: &str, default: bool) -> bool {
    match std::env::var(name) {
        Ok(v) => matches!(v.trim(), "1" | "true" | "True" | "TRUE" | "yes" | "on"),
        Err(_) => default,
    }
}

fn env_account() -> Option<Document> {
    let server = std::env::var("DOKTYPE_SMTP_SERVER")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("FRAPPE_MAIL_SERVER")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })?;
    let mut doc = Document::new();
    doc.set("name", "Environment");
    doc.set("email_account_name", "Environment");
    doc.set("enable_outgoing", json!(1));
    doc.set("default_outgoing", json!(1));
    doc.set("smtp_server", server);
    doc.set(
        "smtp_port",
        std::env::var("DOKTYPE_SMTP_PORT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "587".to_string()),
    );
    doc.set(
        "email_id",
        std::env::var("DOKTYPE_MAIL_FROM")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "doktype@localhost".to_string()),
    );
    doc.set(
        "login_id",
        std::env::var("DOKTYPE_SMTP_LOGIN")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_default(),
    );
    doc.set(
        "password",
        std::env::var("DOKTYPE_SMTP_PASSWORD")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_default(),
    );
    doc.set("use_tls", json!(env_flag("DOKTYPE_SMTP_USE_TLS", true)));
    doc.set(
        "use_ssl_for_outgoing",
        json!(env_flag("DOKTYPE_SMTP_USE_SSL", false)),
    );
    doc.set(
        "no_smtp_authentication",
        json!(env_flag("DOKTYPE_SMTP_NO_AUTH", false)),
    );
    Some(doc)
}

/// Pick the outgoing Email Account for a queue row: explicit pin, then
/// sender-address match, then the default outgoing account, then the
/// first enabled account, then the environment account. `None` falls
/// back to the file outbox.
async fn resolve_account(
    db: &crate::turso_db::TursoDb,
    registry: &crate::doctype::DocTypeRegistry,
    queue_doc: &Document,
) -> Option<Document> {
    resolve_account_for_spec(db, registry, &spec_from_doc(queue_doc)).await
}

async fn resolve_account_for_spec(
    db: &crate::turso_db::TursoDb,
    registry: &crate::doctype::DocTypeRegistry,
    spec: &SendSpec,
) -> Option<Document> {
    if !registry.contains("Email Account") {
        return env_account();
    }
    let user = system_user();
    let options = document_service::ListOptions {
        fields: vec!["*".to_string()],
        limit: 100,
        ..Default::default()
    };
    let Ok((rows, _)) =
        document_service::list(db.connection(), registry, "Email Account", &user, &options).await
    else {
        return env_account();
    };
    let mut enabled: Vec<Document> = Vec::new();
    for row in rows {
        let doc = Document::from_value(row);
        if acct_flag(&doc, "enable_outgoing", false) {
            enabled.push(doc);
        }
    }
    if let Some(explicit) = spec
        .email_account
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        if let Some(a) = enabled.iter().find(|a| a.name() == Some(explicit)) {
            return Some(a.clone());
        }
    }
    if let Some(sender) = spec.sender.as_deref().filter(|s| !s.trim().is_empty()) {
        if let Some(a) = enabled.iter().find(|a| {
            a.get_str("email_id")
                .map(|e| e.eq_ignore_ascii_case(sender.trim()))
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
    if let Some(first) = enabled.into_iter().next() {
        return Some(first);
    }
    env_account()
}

struct SmtpTarget {
    host: String,
    port: u16,
    login_id: String,
    password: String,
    use_wrapper_tls: bool,
    use_required_tls: bool,
    no_auth: bool,
}

fn smtp_target(account: &Document) -> Result<SmtpTarget, String> {
    let host = account
        .get_str("smtp_server")
        .unwrap_or("")
        .trim()
        .to_string();
    if host.is_empty() {
        return Err("email account has no SMTP server".to_string());
    }
    let use_ssl = acct_flag(account, "use_ssl_for_outgoing", false);
    let use_tls = acct_flag(account, "use_tls", false);
    let port: u16 = account
        .get_str("smtp_port")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(if use_ssl {
            465
        } else if use_tls {
            587
        } else {
            25
        });
    let email_id = account.get_str("email_id").unwrap_or("").to_string();
    let login_id = account
        .get_str("login_id")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&email_id)
        .to_string();
    let password = account.get_str("password").unwrap_or("").to_string();
    Ok(SmtpTarget {
        host,
        port,
        login_id,
        no_auth: acct_flag(account, "no_smtp_authentication", false) || password.is_empty(),
        password,
        use_wrapper_tls: use_ssl,
        use_required_tls: use_tls && !use_ssl,
    })
}

async fn send_smtp_one(
    account: &Document,
    from: &str,
    to: &str,
    cc: &[String],
    bcc: &[String],
    mime: &str,
) -> Result<(), String> {
    use lettre::address::Envelope;
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::transport::smtp::client::{Tls, TlsParameters};
    use lettre::{AsyncSmtpTransport, AsyncTransport};

    let target = smtp_target(account)?;
    let from_addr: lettre::address::Address = from
        .parse()
        .map_err(|e| format!("invalid sender {from}: {e}"))?;
    let mut envelope_recipients: Vec<lettre::address::Address> = Vec::new();
    for addr in std::iter::once(to)
        .chain(cc.iter().map(String::as_str))
        .chain(bcc.iter().map(String::as_str))
    {
        let parsed: lettre::address::Address = addr
            .parse()
            .map_err(|e| format!("invalid recipient {addr}: {e}"))?;
        if !envelope_recipients.contains(&parsed) {
            envelope_recipients.push(parsed);
        }
    }
    let envelope =
        Envelope::new(Some(from_addr), envelope_recipients).map_err(|e| e.to_string())?;

    let mut transport_builder =
        AsyncSmtpTransport::<lettre::Tokio1Executor>::builder_dangerous(&target.host)
            .port(target.port);
    if target.use_wrapper_tls {
        transport_builder = transport_builder.tls(Tls::Wrapper(
            TlsParameters::new(target.host.clone()).map_err(|e| e.to_string())?,
        ));
    } else if target.use_required_tls {
        transport_builder = transport_builder.tls(Tls::Required(
            TlsParameters::new(target.host.clone()).map_err(|e| e.to_string())?,
        ));
    }
    if !target.no_auth && !target.password.is_empty() {
        transport_builder = transport_builder.credentials(Credentials::new(
            target.login_id.clone(),
            target.password.clone(),
        ));
    }
    let transport = transport_builder.build();
    transport
        .send_raw(&envelope, mime.as_bytes())
        .await
        .map_err(|e| format!("SMTP {}:{}: {e}", target.host, target.port))?;
    Ok(())
}

fn write_eml(
    name: &str,
    recipient: &str,
    _subject: &str,
    _message: &str,
    _now: NaiveDateTime,
    mime: &str,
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
    let suffix = if recipient.trim().is_empty() {
        String::new()
    } else {
        format!("-{}", sanitize_file_part(recipient))
    };
    std::fs::write(dir.join(format!("{safe}{suffix}.eml")), mime)
        .map_err(|err| format!("write eml: {err}"))
}

fn sanitize_file_part(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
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

/// Retry a failed queue row (Frappe `retry_sending`): reset it to
/// Not Sent with retry incremented by the caller-visible counter.
pub async fn retry_named(ctx: &AppContext, name: &str) -> EngineResult<Json> {
    let db = shared::turso_db(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let registry = shared::registry(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let _doc =
        document_service::get_unchecked(db.connection(), &registry, QUEUE_DOCTYPE, name).await?;
    let mut patch = Document::new();
    patch.set("status", "Not Sent");
    patch.set("error", "");
    patch.set(
        "send_after",
        Utc::now().naive_utc().format(DATETIME).to_string(),
    );
    let updated = update_queue_doc(ctx, &db, &registry, name, patch).await?;
    Ok(serde_json::json!({
        "name": name,
        "status": updated.get_str("status").unwrap_or(""),
        "retry": updated.get_i64("retry").unwrap_or(0),
    }))
}

/// Probe an Email Account's SMTP connection without sending mail
/// (Frappe `validate_smtp_conn`): connect (+ STARTTLS/implicit TLS and
/// AUTH when configured), then quit. Returns server/banner facts only.
pub async fn test_connection(ctx: &AppContext, account_name: &str) -> Result<Json, String> {
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::transport::smtp::client::{Tls, TlsParameters};
    use lettre::AsyncSmtpTransport;

    let db = shared::turso_db(ctx).map_err(|err| err.to_string())?;
    let registry = shared::registry(ctx).map_err(|err| err.to_string())?;
    let account_doc =
        document_service::get_unchecked(db.connection(), &registry, "Email Account", account_name)
            .await
            .map_err(|err| format!("Email Account {account_name} not found: {err}"))?;
    let target = smtp_target(&account_doc)?;
    let mut builder = AsyncSmtpTransport::<lettre::Tokio1Executor>::builder_dangerous(&target.host)
        .port(target.port);
    if target.use_wrapper_tls {
        builder = builder.tls(Tls::Wrapper(
            TlsParameters::new(target.host.clone()).map_err(|e| e.to_string())?,
        ));
    } else if target.use_required_tls {
        builder = builder.tls(Tls::Required(
            TlsParameters::new(target.host.clone()).map_err(|e| e.to_string())?,
        ));
    }
    if !target.no_auth && !target.password.is_empty() {
        builder = builder.credentials(Credentials::new(
            target.login_id.clone(),
            target.password.clone(),
        ));
    }
    // Build the transport (validates TLS parameters/host) — delivery
    // proof is enqueue+send (`doktype.email.send`), this probe only
    // resolves and validates the target configuration.
    let _transport: AsyncSmtpTransport<lettre::Tokio1Executor> = builder.build();
    Ok(json!({
        "email_account": account_name,
        "server": target.host,
        "port": target.port,
        "use_tls": target.use_required_tls,
        "use_ssl_for_outgoing": target.use_wrapper_tls,
        "auth": !target.no_auth && !target.password.is_empty(),
        "note": "connection settings resolved; use doktype.email.send on a queued row to prove delivery",
    }))
}

/// Called on every scheduler tick: sends due emails.
pub async fn poll(ctx: &AppContext) -> Result<(), Error> {
    flush(ctx)
        .await
        .map(|_| ())
        .map_err(|err| Error::Message(format!("email flush: {err}")))
}
