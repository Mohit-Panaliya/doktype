//! Assignment Rules (Frappe `automation/doctype/assignment_rule` + the
//! `assignment_rule.apply` doc event): on save, enabled rules for the
//! DocType (priority desc) unassign, assign or close ToDos referencing the
//! document.
//!
//! v1 scope, deliberately documented: conditions are evaluated as JS with a
//! `doc` global (doktype has no Python runtime) via the same QuickJS sandbox
//! as Server Scripts; `assignment_days`, due dates, notifications and the
//! weighted distribution are not applied. Round Robin, Load Balancing and
//! Based on Field user selection are supported.

use loco_rs::app::AppContext;
use sea_orm_turso::TursoConnection;
use serde_json::{json, Value as Json};

use crate::doctype::{DocType, DocTypeRegistry, Document};
use crate::document_service::{self, ListOptions};
use crate::error::EngineResult;
use crate::permissions::UserContext;

/// Log/bookkeeping types that never run assignment rules (Frappe skips log
/// types and forbids rules on ToDo; we also skip our own bookkeeping docs
/// so creating an assignment can never recurse).
const SKIP: &[&str] = &[
    "ToDo",
    "Comment",
    "Version",
    "Activity Log",
    "Access Log",
    "Error Log",
    "Scheduled Job Log",
    "RQ Job",
    "Email Queue",
    "View Log",
];

fn system_user() -> UserContext {
    UserContext::new("Administrator", vec!["System Manager".to_string()])
}

/// Frappe `safe_eval(fieldname, doc)` with our JS sandbox; an empty or
/// broken expression is false (errors are logged, never block the save).
fn condition(rule: &Document, field: &str, doc: &Json) -> bool {
    let expr = rule.get_str(field).unwrap_or("").trim().to_string();
    if expr.is_empty() {
        return false;
    }
    match std::panic::catch_unwind(|| crate::scripts::eval_condition(&expr, doc)) {
        Ok(value) => value,
        Err(_) => {
            tracing::warn!(
                rule = rule.get_str("name").unwrap_or(""),
                field,
                "assignment condition failed"
            );
            false
        }
    }
}

async fn todos_for(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    name: &str,
    open_only: bool,
) -> EngineResult<Vec<Json>> {
    // Frappe get_assignments: every ToDo not Cancelled (Closed included,
    // so close/reopen sees them); open_only narrows to live assignments.
    let mut filters = json!([
        ["reference_type", "=", doctype],
        ["reference_name", "=", name],
    ]);
    if open_only {
        filters = json!([
            ["reference_type", "=", doctype],
            ["reference_name", "=", name],
            ["status", "!=", "Cancelled"],
        ]);
    }
    let options = ListOptions {
        limit: 100,
        order_by: String::new(),
        fields: vec![
            "name".to_string(),
            "allocated_to".to_string(),
            "assignment_rule".to_string(),
            "status".to_string(),
        ],
        filters,
        ..Default::default()
    };
    let (rows, _) = document_service::list(db, registry, "ToDo", &system_user(), &options).await?;
    Ok(rows)
}

async fn set_todo_status(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    name: &str,
    status: &str,
) -> EngineResult<()> {
    let patch = Document::from_value(json!({ "status": status }));
    // Boxed: update -> assignments::apply -> update is a future-size cycle.
    Box::pin(document_service::update(
        ctx,
        db,
        registry,
        "ToDo",
        name,
        patch,
        &system_user(),
    ))
    .await?;
    Ok(())
}

async fn pick_user(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    rule: &Document,
    doc: &Json,
) -> Option<String> {
    let users: Vec<String> = rule
        .get("users")
        .and_then(Json::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|r| r.get("user").and_then(Json::as_str))
                .filter(|u| !u.trim().is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if users.is_empty() {
        return None;
    }
    let mode = rule.get_str("rule").unwrap_or("Round Robin");
    match mode {
        "Load Balancing" => {
            let mut best = users[0].clone();
            let mut best_count = i64::MAX;
            for user in &users {
                let options = ListOptions {
                    limit: 1,
                    fields: vec!["name".to_string()],
                    filters: json!([["allocated_to", "=", user], ["status", "=", "Open"],]),
                    ..Default::default()
                };
                let (rows, total) =
                    document_service::list(db, registry, "ToDo", &system_user(), &options)
                        .await
                        .unwrap_or((Vec::new(), 0));
                let count = if rows.is_empty() { 0 } else { total };
                if count < best_count {
                    best_count = count;
                    best = user.clone();
                }
            }
            Some(best)
        }
        "Based on Field" => {
            let field = rule.get_str("field").unwrap_or("");
            let value = doc.get(field).and_then(Json::as_str).unwrap_or("");
            if users.iter().any(|u| u == value) {
                Some(value.to_string())
            } else {
                users.first().cloned()
            }
        }
        _ => {
            // Round Robin: advance past last_user (persisted on the rule).
            let last = rule.get_str("last_user").unwrap_or("");
            let next = match users.iter().position(|u| u == last) {
                Some(i) if i + 1 < users.len() => users[i + 1].clone(),
                _ => users[0].clone(),
            };
            let _ = ctx;
            Some(next)
        }
    }
}

/// Run the assignment-rule pass for a saved document (post-commit,
/// best-effort: failures are logged and never fail the document save).
pub async fn apply(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    doc: &Json,
) -> EngineResult<()> {
    if SKIP.iter().any(|d| d.eq_ignore_ascii_case(doctype)) {
        return Ok(());
    }
    let name = doc.get("name").and_then(Json::as_str).unwrap_or("");
    if name.is_empty() {
        return Ok(());
    }
    let admin = system_user();
    // Rules are re-listed on every create; cache the fully-reloaded
    // rule docs briefly (invalidated on Assignment Rule writes).
    let cache_key = format!("rules:assignment:{doctype}");
    let rules: Vec<Document> = match crate::cache::get(ctx, "Administrator", &cache_key) {
        Some(Json::Array(rows)) => rows
            .into_iter()
            .map(Document::from_value)
            .collect::<Vec<_>>(),
        _ => {
            let options = ListOptions {
                limit: 50,
                order_by: "priority desc".to_string(),
                fields: vec!["*".to_string()],
                filters: json!([["document_type", "=", doctype], ["disabled", "=", 0],]),
                ..Default::default()
            };
            let (rule_rows, _) =
                document_service::list(db, registry, "Assignment Rule", &admin, &options).await?;
            // The list projection has no child tables; reload each
            // rule in full so `users` are present.
            let mut loaded: Vec<Document> = Vec::new();
            for row in rule_rows {
                if let Some(rule_name) = row.get("name").and_then(Json::as_str) {
                    if let Ok(full) =
                        document_service::get(db, registry, "Assignment Rule", rule_name, &admin)
                            .await
                    {
                        loaded.push(full);
                    }
                }
            }
            crate::cache::set(
                ctx,
                "Administrator",
                &cache_key,
                Json::Array(loaded.iter().map(|d| d.as_json()).collect()),
                Some(std::time::Duration::from_secs(30)),
                vec!["d:Assignment Rule".to_string()],
            );
            loaded
        }
    };
    if rules.is_empty() {
        return Ok(());
    }

    let mut assignments = todos_for(db, registry, doctype, name, true).await?;
    let mut cleared = true;
    let mut newly_applied = false;

    // 1) Unassign first: a rule whose unassign condition fires clears the
    //    document's assignments so another team can be assigned.
    if !assignments.is_empty() {
        cleared = false;
        for rule in &rules {
            let rule_name = rule.get_str("name").unwrap_or("");
            let owned = assignments
                .iter()
                .any(|t| t.get("assignment_rule").and_then(Json::as_str) == Some(rule_name));
            if owned && condition(rule, "unassign_condition", doc) {
                for todo in &assignments {
                    if let Some(todo_name) = todo.get("name").and_then(Json::as_str) {
                        let _ = set_todo_status(ctx, db, registry, todo_name, "Cancelled").await;
                    }
                }
                cleared = true;
                assignments.clear();
                break;
            }
        }
    }

    // 2) Assign: the first matching rule assigns a user (Frappe `do_assignment`
    //    clears existing assignments first, then picks one user).
    if cleared {
        for rule in &rules {
            if !condition(rule, "assign_condition", doc) {
                continue;
            }
            let Some(user) = pick_user(ctx, db, registry, rule, doc).await else {
                continue;
            };
            let rule_name = rule.get_str("name").unwrap_or("").to_string();
            let description = rule
                .get_str("description")
                .filter(|d| !d.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("Assignment for {doctype} {name}"));
            let due = rule
                .get_str("due_date_based_on")
                .and_then(|f| doc.get(f))
                .cloned()
                .unwrap_or(Json::Null);
            let todo = Document::from_value(json!({
                "description": description,
                "status": "Open",
                "priority": "Medium",
                "date": due,
                "allocated_to": user,
                "reference_type": doctype,
                "reference_name": name,
                "assignment_rule": rule_name,
            }));
            if let Err(err) = Box::pin(document_service::create(
                ctx, db, registry, "ToDo", todo, &admin,
            ))
            .await
            {
                tracing::warn!("assignment rule create ToDo failed: {err}");
                continue;
            }
            // Persist the round-robin cursor.
            let mut patch = Document::new();
            patch.set("last_user", json!(user));
            let _ = Box::pin(document_service::update(
                ctx,
                db,
                registry,
                "Assignment Rule",
                &rule_name,
                patch,
                &admin,
            ))
            .await;
            newly_applied = true;
            break;
        }
    }

    // 3) Close / reopen: a satisfied close condition closes every ToDo for
    //    the document; otherwise closed ones reopen (Frappe
    //    `reopen_closed_assignment`).
    assignments = todos_for(db, registry, doctype, name, true).await?;
    if !assignments.is_empty() && !newly_applied {
        let mut reopened_checked = false;
        for rule in &rules {
            if condition(rule, "close_condition", doc) {
                for todo in &assignments {
                    if let Some(todo_name) = todo.get("name").and_then(Json::as_str) {
                        let _ = set_todo_status(ctx, db, registry, todo_name, "Closed").await;
                    }
                }
                break;
            }
            if !reopened_checked {
                reopened_checked = true;
                let closed: Vec<String> = assignments
                    .iter()
                    .filter(|t| t.get("status").and_then(Json::as_str) == Some("Closed"))
                    .filter_map(|t| t.get("name").and_then(Json::as_str).map(str::to_string))
                    .collect();
                if !closed.is_empty() {
                    for todo_name in closed {
                        let _ = set_todo_status(ctx, db, registry, &todo_name, "Open").await;
                    }
                    break;
                }
            }
        }
    }
    Ok(())
}

/// Validate a rule the way Frappe's `AssignmentRule.validate` does.
pub fn validate_rule(dt: &DocType, doc: &Document) -> EngineResult<()> {
    if !dt.name.eq_ignore_ascii_case("Assignment Rule") {
        return Ok(());
    }
    let target = doc.get_str("document_type").unwrap_or("").trim();
    // Only judge fields present in this save (updates send partial patches).
    if doc.get("document_type").is_some() && target.eq_ignore_ascii_case("ToDo") {
        return Err(crate::error::EngineError::Validation(
            "Assignment Rule is not allowed on document type ToDo".to_string(),
        ));
    }
    if doc.get("assign_condition").is_some()
        && doc
            .get_str("assign_condition")
            .unwrap_or("")
            .trim()
            .is_empty()
    {
        return Err(crate::error::EngineError::Validation(
            "Assign Condition is required".to_string(),
        ));
    }
    Ok(())
}
