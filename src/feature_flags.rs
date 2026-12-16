//! Runtime feature toggles — the mechanism behind "start with lite, enable
//! Full features gradually from the UI".
//!
//! A small catalog of named features. Each has an edition default (full vs
//! lite binaries differ today only in `process_supervisor`); an Administrator
//! or System Manager can override any of them from Settings → Feature flags,
//! persisted as `Feature Flag` documents. Gates call [`enabled`] at the point
//! of use (devtools routes, script reload, PDF method, realtime stream,
//! email enqueue/flush). Reads go straight to the (tiny) `tabFeature Flag`
//! table — no cache to invalidate, and gated surfaces are not hot paths.

use loco_rs::app::AppContext;
use sea_orm::{ConnectionTrait, DbBackend, QueryResult, Statement};
use serde_json::{json, Value as Json};

use crate::doctype::Document;
use crate::document_service::{self, ListOptions};
use crate::permissions::UserContext;
use crate::shared;

pub struct FlagDef {
    pub name: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    /// Default when no `Feature Flag` row exists, per binary edition.
    pub default_full: bool,
    pub default_lite: bool,
}

pub const FLAGS: &[FlagDef] = &[
    FlagDef {
        name: "process_supervisor",
        label: "Process supervisor",
        description: "Start/stop dev commands from the Desk (/api/dev). Administrator only; also killable with DOKTYPE_PROCESS_CONTROL=off. Default: on in full, off in lite.",
        default_full: true,
        default_lite: false,
    },
    FlagDef {
        name: "server_scripts",
        label: "Server Scripts (QuickJS)",
        description: "DocType Event hooks and script.* API methods from Server Script documents. Turning this off empties the in-memory script index immediately.",
        default_full: true,
        default_lite: true,
    },
    FlagDef {
        name: "pdf_generation",
        label: "PDF generation (Typst)",
        description: "frappe.utils.print_format.download_pdf and the Desk PDF button.",
        default_full: true,
        default_lite: true,
    },
    FlagDef {
        name: "realtime",
        label: "Realtime (SSE)",
        description: "GET /api/events document-update stream used by the Desk's live refresh.",
        default_full: true,
        default_lite: true,
    },
    FlagDef {
        name: "email",
        label: "Email queue",
        description: "Queueing and sending Email Queue documents (assignment/@mention notifications included). Queued mail is kept, not sent, while off.",
        default_full: true,
        default_lite: true,
    },
];

pub fn catalog() -> &'static [FlagDef] {
    FLAGS
}

pub fn flag_def(name: &str) -> Option<&'static FlagDef> {
    FLAGS.iter().find(|flag| flag.name == name)
}

/// The edition default for a flag (what applies before any UI override).
pub fn default_enabled(name: &str) -> bool {
    match flag_def(name) {
        Some(def) => {
            if cfg!(feature = "full") {
                def.default_full
            } else {
                def.default_lite
            }
        }
        None => false,
    }
}

fn row_enabled(row: &QueryResult, column: &str) -> Option<bool> {
    if let Ok(Some(value)) = row.try_get::<Option<i64>>("", column) {
        return Some(value != 0);
    }
    if let Ok(Some(value)) = row.try_get::<Option<String>>("", column) {
        return match value.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Some(true),
            "0" | "false" | "no" | "off" | "" => Some(false),
            _ => None,
        };
    }
    None
}

async fn stored_enabled(ctx: &AppContext, name: &str) -> Option<bool> {
    let db = shared::turso_db(ctx).ok()?;
    let escaped = name.replace('\'', "''");
    let rows = db
        .connection()
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            format!(
                "SELECT \"enabled\" FROM \"tabFeature Flag\" \
                 WHERE \"flag_name\" = '{escaped}' LIMIT 1"
            ),
        ))
        .await
        .ok()?;
    rows.first().and_then(|row| row_enabled(row, "enabled"))
}

/// Effective state of a flag: stored override, else the edition default.
/// Unknown flags are off. Never fails — a missing table (pre-seed boot)
/// simply yields defaults.
pub async fn enabled(ctx: &AppContext, name: &str) -> bool {
    stored_enabled(ctx, name)
        .await
        .unwrap_or_else(|| default_enabled(name))
}

/// Every flag with its effective state, for the Settings UI.
pub async fn list_flags(ctx: &AppContext) -> Result<Vec<Json>, String> {
    let mut out = Vec::new();
    for def in FLAGS {
        let stored = stored_enabled(ctx, def.name).await;
        out.push(json!({
            "name": def.name,
            "label": def.label,
            "description": def.description,
            "enabled": stored.unwrap_or_else(|| default_enabled(def.name)),
            "overridden": stored.is_some(),
            "default_enabled": default_enabled(def.name),
            "edition": if cfg!(feature = "full") { "full" } else { "lite" }
        }));
    }
    Ok(out)
}

/// Persist a flag override as a `Feature Flag` document (create or update).
pub async fn set_flag(
    ctx: &AppContext,
    user: &UserContext,
    name: &str,
    enabled: bool,
) -> Result<Json, String> {
    let def = flag_def(name).ok_or_else(|| format!("unknown feature flag '{name}'"))?;
    let db = shared::turso_db(ctx).map_err(|err| err.to_string())?;
    let registry = crate::initializers::doctype::ensure_registry(ctx)
        .await
        .map_err(|err| err.to_string())?;

    let options = ListOptions {
        limit: 1,
        fields: vec!["*".to_string()],
        filters: json!([["flag_name", "=", name]]),
        ..Default::default()
    };
    let (existing, _) =
        document_service::list(db.connection(), &registry, "Feature Flag", user, &options)
            .await
            .map_err(|err| err.to_string())?;

    let mut doc = json!({
        "flag_name": name,
        "label": def.label,
        "description": def.description,
        "enabled": if enabled { 1 } else { 0 }
    });
    if let Some(found) = existing.first() {
        let existing_name = found
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        doc["name"] = json!(existing_name);
        document_service::update(
            ctx,
            db.connection(),
            &registry,
            "Feature Flag",
            &existing_name,
            Document::from_value(doc),
            user,
        )
        .await
        .map_err(|err| err.to_string())?;
    } else {
        document_service::create(
            ctx,
            db.connection(),
            &registry,
            "Feature Flag",
            Document::from_value(doc),
            user,
        )
        .await
        .map_err(|err| err.to_string())?;
    }

    if name == "server_scripts" {
        crate::scripts::reload(ctx)
            .await
            .map_err(|err| err.to_string())?;
    }

    Ok(json!({
        "name": name,
        "label": def.label,
        "description": def.description,
        "enabled": enabled,
        "overridden": true,
        "default_enabled": default_enabled(name),
        "edition": if cfg!(feature = "full") { "full" } else { "lite" }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_names_are_unique_and_complete() {
        let mut names: Vec<&str> = FLAGS.iter().map(|f| f.name).collect();
        let total = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), total, "duplicate flag names");
        assert!(flag_def("process_supervisor").is_some());
        assert!(flag_def("server_scripts").is_some());
        assert!(flag_def("nope").is_none());
        assert!(!default_enabled("nope"));
    }

    #[test]
    fn supervisor_defaults_differ_by_edition() {
        let def = flag_def("process_supervisor").expect("supervisor flag");
        assert!(def.default_full);
        assert!(!def.default_lite);
        assert_eq!(
            default_enabled("process_supervisor"),
            cfg!(feature = "full")
        );
        // Core surfaces default on in both editions.
        for name in ["server_scripts", "pdf_generation", "realtime", "email"] {
            let def = flag_def(name).expect(name);
            assert!(def.default_full && def.default_lite, "{name}");
        }
    }
}
