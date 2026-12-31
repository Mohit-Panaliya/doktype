//! Notification rules + webhooks (Frappe `Notification` / `Webhook`
//! parity, v1 subset).
//!
//! Fired best-effort from the `document_service` wrappers after a write
//! commits — failures are logged, never propagated to the caller.
//! Notification events: `New`, `Save` (incl. `Value Change` when the
//! configured field is present in the saved doc), `Submit`, `Cancel`.
//! Channels: `Email` (mail queue) and `System Notification`
//! (`Notification Log` rows); `Slack`/`SMS` are skipped with a debug log.
//! Conditions are evaluated with the QuickJS sandbox (`doc` in scope) —
//! Frappe evaluates Python snippets; the JS-compatible subset used by
//! most conditions works unchanged. Webhooks deliver fire-and-forget
//! HTTP requests (spawned), with optional HMAC-SHA256 signature
//! (`X-Frappe-Webhook-Signature`, base64) when security is enabled.

use std::time::Duration;

use loco_rs::prelude::*;
use sea_orm::{ConnectionTrait, DbBackend, Statement, Value};
use serde_json::{json, Map, Value as Json};
use sha2::{Digest, Sha256};

use crate::{
    doctype::{DocTypeRegistry, Document},
    permissions::UserContext,
};

fn admin_user() -> UserContext {
    UserContext {
        email: "Administrator".to_string(),
        roles: Vec::new(),
        is_admin: true,
    }
}

fn acct_html(doc: &Document) -> bool {
    doc.get_i64("use_html").map(|v| v != 0).unwrap_or(false)
}

/// Render a `{{doc.path}}` template against a document (public for the
/// `doktype.email.render_template` method and Desk previews).
pub fn render_template(template: &str, doc: &Json) -> String {
    substitute(template, doc)
}

fn flag_of(map: &Map<String, Json>, key: &str, default: bool) -> bool {
    match map.get(key) {
        Some(Json::Bool(b)) => *b,
        Some(Json::Number(n)) => n.as_i64().map(|v| v != 0).unwrap_or(false),
        Some(Json::String(s)) => s == "1" || s.eq_ignore_ascii_case("true"),
        _ => default,
    }
}

fn str_of(map: &Map<String, Json>, key: &str) -> String {
    match map.get(key) {
        Some(Json::String(s)) => s.clone(),
        Some(Json::Number(n)) => n.to_string(),
        Some(Json::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// Dotted-path lookup (`doc.field`, nested objects/arrays by index).
fn lookup<'a>(doc: &'a Json, path: &str) -> Option<&'a Json> {
    let mut cur = doc;
    for part in path.split('.').filter(|p| !p.is_empty()) {
        cur = match cur {
            Json::Object(map) => map.get(part)?,
            Json::Array(arr) => arr.get(part.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

fn scalar_string(v: &Json) -> String {
    match v {
        Json::String(s) => s.clone(),
        Json::Number(n) => n.to_string(),
        Json::Bool(b) => b.to_string(),
        Json::Null => String::new(),
        other => other.to_string(),
    }
}

/// Minimal `{{doc.path}}` substitution (Frappe templates are Jinja; this
/// covers the placeholder subset webhook/notification bodies use).
fn substitute(template: &str, doc: &Json) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let expr = after[..end].trim();
        let path = expr.strip_prefix("doc.").unwrap_or(expr);
        if let Some(value) = lookup(doc, path) {
            out.push_str(&scalar_string(value));
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

async fn list_full_docs(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    filter_field: &str,
    filter_value: &str,
) -> Vec<Json> {
    if !registry.contains(doctype) {
        return Vec::new();
    }
    // Rule lists are queried on every document write; cache them
    // briefly (invalidated on rule-doc writes in document_service).
    let cache_key = format!("rules:list:{doctype}:{filter_field}={filter_value}");
    if let Some(Json::Array(rows)) = crate::cache::get(ctx, "Administrator", &cache_key) {
        return rows;
    }
    let admin = admin_user();
    let options = crate::document_service::ListOptions {
        fields: vec!["*".to_string()],
        filters: json!([[filter_field, "=", filter_value]]),
        limit: 500,
        ..Default::default()
    };
    let (rows, _) =
        match crate::document_service::list(db, registry, doctype, &admin, &options).await {
            Ok(pair) => pair,
            Err(err) => {
                tracing::warn!(error = %err, doctype, "notification/webhook list failed");
                return Vec::new();
            }
        };
    let mut out = Vec::new();
    for row in &rows {
        let Some(name) = row.get("name").and_then(Json::as_str) else {
            continue;
        };
        match crate::document_service::get_unchecked(db, registry, doctype, name).await {
            Ok(doc) => out.push(doc.as_json()),
            Err(err) => {
                tracing::warn!(error = %err, doctype, name, "notification/webhook load failed")
            }
        }
    }
    crate::cache::set(
        ctx,
        "Administrator",
        &cache_key,
        Json::Array(out.clone()),
        Some(std::time::Duration::from_secs(30)),
        vec![format!("d:{doctype}")],
    );
    out
}

async fn users_by_role(db: &sea_orm_turso::TursoConnection, role: &str) -> Vec<String> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"user_email\" FROM \"__doktype_user_roles\" WHERE \"role\" = ?",
            [Value::String(Some(role.to_string()))],
        ))
        .await;
    match rows {
        Ok(rows) => rows
            .iter()
            .filter_map(|row| row.try_get::<String>("", "user_email").ok())
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn push_email(out: &mut Vec<String>, raw: &str) {
    let v = raw.trim();
    if v.contains('@') && !out.iter().any(|e| e == v) {
        out.push(v.to_string());
    }
}

async fn resolve_recipients(
    db: &sea_orm_turso::TursoConnection,
    n: &Map<String, Json>,
    doc: &Json,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let Some(rows) = n.get("recipients").and_then(Json::as_array) else {
        return out;
    };
    for row in rows {
        let Some(obj) = row.as_object() else { continue };
        let condition = str_of(obj, "condition");
        if !condition.trim().is_empty() && !crate::scripts::eval_condition(&condition, doc) {
            continue;
        }
        let by_field = str_of(obj, "receiver_by_document_field");
        if !by_field.trim().is_empty() {
            if let Some(v) = lookup(doc, by_field.trim()) {
                push_email(&mut out, &scalar_string(v));
            }
        }
        let role = str_of(obj, "receiver_by_role");
        if !role.trim().is_empty() {
            for email in users_by_role(db, role.trim()).await {
                push_email(&mut out, &email);
            }
        }
        for key in ["cc", "bcc"] {
            let raw = str_of(obj, key);
            if raw.trim().is_empty() {
                continue;
            }
            if raw.contains('@') {
                for part in raw.split(',') {
                    push_email(&mut out, part);
                }
            } else if let Some(v) = lookup(doc, raw.trim()) {
                push_email(&mut out, &scalar_string(v));
            }
        }
    }
    out
}

/// Fire one named Notification against a document (Automation Engine
/// `SendNotification` action). Returns false when no enabled
/// Notification with that name exists. Event matching is skipped: the
/// caller (the automation step) is the dispatch decision.
pub async fn fire_named(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    name: &str,
    doctype: &str,
    doc: &Json,
    actor: &str,
) -> bool {
    let Some(n) = list_full_docs(ctx, db, registry, "Notification", "document_type", doctype)
        .await
        .into_iter()
        .find(|row| row.get("name").and_then(|v| v.as_str()) == Some(name))
    else {
        return false;
    };
    match handle_notification(ctx, db, registry, &n, doctype, "Save", doc, actor).await {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!(error = %err, notification = name, "named notification failed");
            false
        }
    }
}

/// Entry point called (best-effort) from document_service wrappers after
/// a successful create/update/submit/cancel/delete commit.
pub async fn on_event(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    event: &str,
    doc: &Json,
    actor: &str,
) {
    if matches!(doctype, "Notification" | "Notification Log" | "Webhook") {
        return;
    }
    let admin = admin_user();
    let _ = admin; // list_full_docs builds its own admin context

    for n in list_full_docs(ctx, db, registry, "Notification", "document_type", doctype).await {
        if let Err(err) =
            handle_notification(ctx, db, registry, &n, doctype, event, doc, actor).await
        {
            tracing::warn!(error = %err, doctype, event, "notification handling failed");
        }
    }
    for w in list_full_docs(ctx, db, registry, "Webhook", "webhook_doctype", doctype).await {
        dispatch_webhook(&w, doctype, event, doc);
    }
    crate::automation_engine::on_event(ctx, db, registry, doctype, event, doc, actor).await;
}

#[allow(clippy::too_many_arguments)]
async fn handle_notification(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    n: &Json,
    doctype: &str,
    event: &str,
    doc: &Json,
    actor: &str,
) -> Result<(), crate::error::EngineError> {
    let Some(obj) = n.as_object() else {
        return Ok(());
    };
    if !flag_of(obj, "enabled", true) {
        return Ok(());
    }
    let ev = str_of(obj, "event");
    let matches = ev.is_empty()
        || ev == event
        || (ev == "Value Change" && event == "Save")
        || (ev == "Save" && event == "Save");
    if !matches {
        return Ok(());
    }
    if ev == "Value Change" {
        let field = str_of(obj, "value_changed");
        if !field.trim().is_empty() && lookup(doc, field.trim()).is_none() {
            return Ok(());
        }
    }
    let condition = str_of(obj, "condition");
    if !condition.trim().is_empty() && !crate::scripts::eval_condition(&condition, doc) {
        return Ok(());
    }

    let channel = {
        let c = str_of(obj, "channel");
        if c.is_empty() {
            "Email".to_string()
        } else {
            c
        }
    };
    let want_system =
        channel == "System Notification" || flag_of(obj, "send_system_notification", false);
    let want_email = channel == "Email";
    if !want_email && !want_system {
        tracing::debug!(channel = %channel, "notification channel not supported in v1; skipped");
        return Ok(());
    }

    let mut subject = str_of(obj, "subject");
    let mut message = str_of(obj, "message");
    let mut message_html: Option<String> = None;
    if want_email {
        let template_name = str_of(obj, "email_template");
        if !template_name.trim().is_empty() {
            if let Ok(tpl) = crate::document_service::get_unchecked(
                db,
                registry,
                "Email Template",
                &template_name,
            )
            .await
            {
                if let Some(s) = tpl.get_str("subject") {
                    subject = s.to_string();
                }
                if let Some(r) = tpl.get_str("response") {
                    message = r.to_string();
                }
                if acct_html(&tpl) {
                    if let Some(h) = tpl.get_str("response_html") {
                        message_html = Some(h.to_string());
                    }
                }
            }
        }
    }
    let subject = substitute(&subject, doc);
    let message = substitute(&message, doc);
    let message_html = message_html.map(|h| substitute(&h, doc));
    let sender_raw = str_of(obj, "sender_email");
    let sender = if sender_raw.contains('@') {
        let s = substitute(&sender_raw, doc);
        if s.contains('@') {
            Some(s)
        } else {
            None
        }
    } else if !sender_raw.trim().is_empty() {
        lookup(doc, sender_raw.trim())
            .map(scalar_string)
            .filter(|s| s.contains('@'))
    } else {
        None
    };
    let recipients = resolve_recipients(db, obj, doc).await;
    let docname = doc
        .get("name")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string();

    if want_email && !recipients.is_empty() {
        if let Err(err) = crate::mail::enqueue_with_sender(
            ctx,
            &recipients.join(","),
            sender.as_deref(),
            &subject,
            &message,
            message_html.as_deref(),
            Some((doctype, &docname)),
            None,
        )
        .await
        {
            tracing::warn!(error = %err, doctype, "notification email enqueue failed");
        }
    }
    if want_system {
        let admin = admin_user();
        for recipient in &recipients {
            let log_doc = Document::from_value(json!({
                "doctype": "Notification Log",
                "title": subject,
                "subject": subject,
                "description": message,
                "email_content": message,
                "document_type": doctype,
                "document_name": docname,
                "for_user": recipient,
                "from_user": actor,
            }));
            match crate::document_service::create_no_hooks(
                Some(ctx),
                db,
                registry,
                "Notification Log",
                log_doc,
                &admin,
            )
            .await
            {
                Ok(_) => {
                    crate::realtime::publish_to_user(
                        ctx,
                        recipient,
                        json!({
                            "event": "notification",
                            "title": subject,
                            "document_type": doctype,
                            "document_name": docname,
                        }),
                    );
                }
                Err(err) => {
                    tracing::warn!(error = %err, "notification log create failed");
                }
            }
        }
    }
    Ok(())
}

fn webhook_event_matches(w: &Map<String, Json>, event: &str, doc: &Json) -> bool {
    let docstatus = doc.get("docstatus").and_then(Json::as_i64).unwrap_or(0);
    match str_of(w, "webhook_docevent").as_str() {
        "after_insert" => event == "New",
        "on_update" => event == "Save",
        "on_update_after_submit" => event == "Save" && docstatus == 1,
        "on_submit" => event == "Submit",
        "on_cancel" => event == "Cancel",
        "on_trash" => event == "Delete",
        "on_change" => matches!(event, "New" | "Save"),
        _ => false,
    }
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut k = if key.len() > 64 {
        Sha256::digest(key).to_vec()
    } else {
        key.to_vec()
    };
    k.resize(64, 0);
    let ipad: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
    let opad: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
    let mut h1 = Sha256::new();
    h1.update(&ipad);
    h1.update(msg);
    let inner = h1.finalize();
    let mut h2 = Sha256::new();
    h2.update(&opad);
    h2.update(inner);
    h2.finalize().to_vec()
}

fn form_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn dispatch_webhook(w: &Json, doctype: &str, event: &str, doc: &Json) {
    let Some(obj) = w.as_object() else { return };
    if !flag_of(obj, "enabled", true) {
        return;
    }
    if !webhook_event_matches(obj, event, doc) {
        return;
    }
    let condition = str_of(obj, "condition");
    if !condition.trim().is_empty() && !crate::scripts::eval_condition(&condition, doc) {
        return;
    }
    let url = substitute(&str_of(obj, "request_url"), doc);
    if url.trim().is_empty() {
        return;
    }
    let method = {
        let m = str_of(obj, "request_method");
        if m.is_empty() {
            "POST".to_string()
        } else {
            m.to_uppercase()
        }
    };
    let timeout_secs = obj
        .get("timeout")
        .and_then(Json::as_u64)
        .unwrap_or(5)
        .clamp(1, 30);

    let form_encoded = str_of(obj, "request_structure") == "Form URL-Encoded";
    let data_rows: Vec<(String, String)> = obj
        .get("webhook_data")
        .and_then(Json::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let o = row.as_object()?;
                    let key = str_of(o, "key");
                    if key.trim().is_empty() {
                        return None;
                    }
                    let fieldname = str_of(o, "fieldname");
                    let value = lookup(doc, fieldname.trim())
                        .map(scalar_string)
                        .unwrap_or_default();
                    Some((key, value))
                })
                .collect()
        })
        .unwrap_or_default();

    let webhook_json = str_of(obj, "webhook_json");
    let (body, content_type) = if !webhook_json.trim().is_empty() {
        (substitute(&webhook_json, doc), "application/json")
    } else if form_encoded {
        let encoded = data_rows
            .iter()
            .map(|(k, v)| format!("{}={}", form_encode(k), form_encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        (encoded, "application/x-www-form-urlencoded")
    } else {
        let mut map = Map::new();
        for (k, v) in &data_rows {
            map.insert(k.clone(), Json::String(v.clone()));
        }
        (Json::Object(map).to_string(), "application/json")
    };

    let mut headers: Vec<(String, String)> = obj
        .get("webhook_headers")
        .and_then(Json::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let o = row.as_object()?;
                    let key = str_of(o, "key");
                    if key.trim().is_empty() {
                        return None;
                    }
                    Some((key, substitute(&str_of(o, "value"), doc)))
                })
                .collect()
        })
        .unwrap_or_default();

    if flag_of(obj, "enable_security", false) {
        let secret = str_of(obj, "webhook_secret");
        if !secret.is_empty() {
            use base64::{engine::general_purpose::STANDARD, Engine as _};
            let sig = STANDARD.encode(hmac_sha256(secret.as_bytes(), body.as_bytes()));
            headers.push(("X-Frappe-Webhook-Signature".to_string(), sig));
        }
    }

    let name = str_of(obj, "name");
    let event = event.to_string();
    let doctype = doctype.to_string();
    tokio::spawn(async move {
        let client = match reqwest::Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .build()
        {
            Ok(c) => c,
            Err(err) => {
                tracing::warn!(error = %err, webhook = %name, "webhook client build failed");
                return;
            }
        };
        let method = match method.as_str() {
            "PUT" => reqwest::Method::PUT,
            "DELETE" => reqwest::Method::DELETE,
            _ => reqwest::Method::POST,
        };
        let mut req = client
            .request(method, &url)
            .header("Content-Type", content_type)
            .body(body);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        match req.send().await {
            Ok(resp) => {
                tracing::info!(status = %resp.status(), webhook = %name, doctype, event, "webhook delivered");
            }
            Err(err) => {
                tracing::warn!(error = %err, webhook = %name, doctype, event, "webhook delivery failed");
            }
        }
    });
}
