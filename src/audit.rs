use loco_rs::app::AppContext;
use sea_orm_turso::TursoConnection;
use serde_json::json;

use crate::{
    doctype::{DocTypeRegistry, Document},
    document_service,
    shared,
};

/// Audit targets are never themselves audited, or every log write would
/// recurse into another log write.
const LOG_DOCTYPES: [&str; 3] = ["Activity Log", "Access Log", "Error Log"];

async fn insert_log(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    actor: &str,
    data: serde_json::Value,
) {
    let doc = Document::from_value(data);
    if let Err(err) =
        document_service::insert_system_doc(db, registry, doctype, doc, actor).await
    {
        tracing::debug!(doctype, actor, error = %err, "audit write failed");
    }
}

pub async fn record(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    actor: &str,
    action: &str,
    doctype: &str,
    name: &str,
    ip: &str,
) {
    if actor.is_empty() || LOG_DOCTYPES.contains(&doctype) || doctype == "Version" {
        return;
    }
    insert_log(
        db,
        registry,
        "Activity Log",
        actor,
        json!({
            "user": actor,
            "action": action,
            "reference_doctype": doctype,
            "reference_name": name,
            "ip_address": ip,
        }),
    )
    .await;
}

async fn record_access(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    user: &str,
    status: &str,
    ip: &str,
    platform: &str,
) {
    insert_log(
        db,
        registry,
        "Access Log",
        user,
        json!({
            "user": user,
            "login_status": status,
            "ip_address": ip,
            "platform": platform,
        }),
    )
    .await;
}

async fn insert_error(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    method: &str,
    error: &str,
    traceback: &str,
    user: &str,
) {
    insert_log(
        db,
        registry,
        "Error Log",
        user,
        json!({
            "method": method,
            "error": error,
            "traceback": traceback,
            "user": user,
        }),
    )
    .await;
}

/// Login / logout audit trail (Frappe's Access Log).
pub async fn record_login(ctx: &AppContext, user: &str, status: &str, ip: &str, platform: &str) {
    let (Ok(db), Ok(registry)) = (shared::turso_db(ctx), shared::registry(ctx)) else {
        return;
    };
    record_access(db.connection(), &registry, user, status, ip, platform).await;
}

/// Server-side failures (5xx) captured by the error-envelope middleware.
pub async fn record_error(ctx: &AppContext, method: &str, error: &str, user: &str) {
    let (Ok(db), Ok(registry)) = (shared::turso_db(ctx), shared::registry(ctx)) else {
        return;
    };
    insert_error(db.connection(), &registry, method, error, "", user).await;
}
