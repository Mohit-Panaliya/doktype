//! Frappe-compatible workflow engine: active `Workflow` definitions drive
//! state transitions on documents that carry the `workflow_state` field.

use loco_rs::prelude::AppContext;
use sea_orm_turso::TursoConnection;
use serde_json::{json, Value as Json};

use crate::{
    doctype::{DocTypeRegistry, Document},
    document_service::{self, ListOptions},
    error::{EngineError, EngineResult},
    permissions::UserContext,
};

const STATE_FIELD: &str = "workflow_state";

fn field_name<'a>(workflow: &'a Document, default: &'a str) -> &'a str {
    workflow
        .get_str("workflow_state_field")
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(default)
}

fn child_rows<'a>(workflow: &'a Document, key: &str) -> &'a [Json] {
    match workflow.get(key) {
        Some(Json::Array(rows)) => rows.as_slice(),
        _ => &[],
    }
}

fn row_str<'a>(row: &'a Json, key: &str) -> &'a str {
    row.get(key).and_then(Json::as_str).unwrap_or("")
}

fn row_status(row: &Json) -> i64 {
    match row.get("doc_status") {
        Some(Json::Number(number)) => number.as_i64().unwrap_or(0),
        Some(Json::String(text)) => text.trim().parse().unwrap_or(0),
        Some(Json::Bool(flag)) => i64::from(*flag),
        _ => 0,
    }
}

async fn active_workflow(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    user: &UserContext,
    doctype: &str,
) -> EngineResult<Option<Document>> {
    let options = ListOptions {
        limit: 1,
        fields: vec!["name".to_string()],
        filters: json!([["document_type", "=", doctype], ["is_active", "=", 1]]),
        ..Default::default()
    };
    let (rows, _) = document_service::list(db, registry, "Workflow", user, &options).await?;
    let Some(name) = rows
        .first()
        .and_then(|row| row.get("name"))
        .and_then(Json::as_str)
    else {
        return Ok(None);
    };
    Ok(Some(
        document_service::get(db, registry, "Workflow", name, user).await?,
    ))
}

fn initial_state(workflow: &Document) -> &str {
    child_rows(workflow, "states")
        .first()
        .map(|row| row_str(row, "state"))
        .unwrap_or("")
}

fn state_status(workflow: &Document, state: &str) -> i64 {
    child_rows(workflow, "states")
        .iter()
        .find(|row| row_str(row, "state").eq_ignore_ascii_case(state))
        .map(row_status)
        .unwrap_or(0)
}

fn allowed(transition: &Json, user: &UserContext) -> bool {
    let role = row_str(transition, "allowed");
    role.is_empty() || user.has_role(role)
}

/// Transitions available from `from_state` (or the workflow's initial state).
fn available<'a>(workflow: &'a Document, from_state: &str, user: &UserContext) -> Vec<&'a Json> {
    child_rows(workflow, "transitions")
        .iter()
        .filter(|row| row_str(row, "state").eq_ignore_ascii_case(from_state))
        .filter(|row| allowed(row, user))
        .collect()
}

pub async fn transitions(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    user: &UserContext,
    doctype: &str,
    docname: Option<&str>,
) -> EngineResult<Json> {
    let Some(workflow) = active_workflow(db, registry, user, doctype).await? else {
        return Ok(json!([]));
    };
    let state_field = field_name(&workflow, STATE_FIELD);
    let current = match docname {
        Some(name) => {
            let doc = document_service::get(db, registry, doctype, name, user).await?;
            doc.get_str(state_field)
                .map(str::to_string)
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| initial_state(&workflow).to_string())
        }
        None => initial_state(&workflow).to_string(),
    };
    let actions: Vec<Json> = available(&workflow, &current, user)
        .into_iter()
        .map(|row| {
            let next_state = row_str(row, "next_state");
            json!({
                "action": row_str(row, "action"),
                "state": row_str(row, "state"),
                "next_state": next_state,
                "doc_status": state_status(&workflow, next_state),
                "allowed": row_str(row, "allowed"),
            })
        })
        .collect();
    Ok(json!({ "state": current, "state_field": state_field, "actions": actions }))
}

pub async fn apply(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    user: &UserContext,
    doctype: &str,
    name: &str,
    action: &str,
) -> EngineResult<Json> {
    let Some(workflow) = active_workflow(db, registry, user, doctype).await? else {
        return Err(EngineError::NotFound(format!(
            "No active workflow for {doctype}"
        )));
    };
    let state_field = field_name(&workflow, STATE_FIELD).to_string();
    let dt = document_service::meta(registry, doctype)?;
    if dt.field(&state_field).is_none() {
        return Err(EngineError::Validation(format!(
            "{doctype} has no '{state_field}' field; add it before using the workflow"
        )));
    }
    let doc = document_service::get(db, registry, doctype, name, user).await?;
    let current = doc
        .get_str(&state_field)
        .map(str::to_string)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| initial_state(&workflow).to_string());
    let transition = child_rows(&workflow, "transitions")
        .iter()
        .find(|row| {
            row_str(row, "state").eq_ignore_ascii_case(&current)
                && row_str(row, "action").eq_ignore_ascii_case(action)
        })
        .ok_or_else(|| {
            EngineError::Validation(format!(
                "Action '{action}' is not available from state '{current}'"
            ))
        })?;
    if !allowed(transition, user) {
        return Err(EngineError::Permission(format!(
            "Role '{}' cannot perform '{action}'",
            row_str(transition, "allowed")
        )));
    }
    let next_state = row_str(transition, "next_state").to_string();
    if next_state.is_empty() {
        return Err(EngineError::Validation(
            "Transition has no next state".to_string(),
        ));
    }
    let target_status = state_status(&workflow, &next_state);
    let current_status = doc.get_i64("docstatus").unwrap_or(0);
    if target_status == 0 && current_status != 0 {
        return Err(EngineError::Validation(
            "A submitted document cannot return to draft".to_string(),
        ));
    }

    let mut patch = Document::new();
    patch.set(&state_field, json!(next_state));
    document_service::update(ctx, db, registry, doctype, name, patch, user).await?;
    let updated = if target_status == 1 && current_status == 0 {
        document_service::submit(ctx, db, registry, doctype, name, user).await?
    } else if target_status == 2 && current_status == 1 {
        document_service::cancel(ctx, db, registry, doctype, name, user).await?
    } else {
        document_service::get(db, registry, doctype, name, user).await?
    };

    crate::cache::touch(ctx, doctype, name);
    crate::realtime::publish(ctx, "update", doctype, name, Some(&updated.as_json()));
    Ok(updated.as_json())
}
