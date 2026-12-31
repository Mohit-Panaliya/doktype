//! Automation Engine (Frappe `frappe/automation_engine` subset):
//! declarative flows (`Automation Flow` documents) whose steps run on
//! DocType events. In-process and best-effort like notifications:
//! dispatch happens after the triggering write commits, failures are
//! recorded on the run, never raised into the triggering request.
//!
//! Supported: triggers Doc Created/Updated/Deleted/Submitted/
//! Cancelled/Field Value Changed (from/to values), Manual (API),
//! Scheduled (scheduler tick via cron), Date Based (scheduler tick),
//! Custom Event (`doktype.automation.emit`). Steps: the 8 core actions
//! (SetFieldValue, CreateDocument, IncrementFieldValue,
//! SendNotification, AssignToUser, CallWebhook, RunScript + Wait),
//! If/Else branches (`parent_step`/`branch`), per-step conditions,
//! `{{doc.field}}` Jinja params (MiniJinja over doc/target/trigger),
//! output aliases, run_as user resolution, stop_on_error, run/step
//! logging in `Automation Run`. Divergences: no trigger queue/drainer
//! (waits are re-dispatched by the scheduler), no relationship-graph
//! targeting beyond step `target` aliases into earlier outputs
//! (`wait`ed `WaitForEvent` steps park with event_name +
//! correlation_key + timeout and resume when the event emits),
//! params `validation`
//! endpoints are approximate (capabilities only).

use std::collections::HashMap;

use chrono::NaiveDateTime;
use loco_rs::app::AppContext;
use serde_json::{json, Map, Value as Json};
use std::time::Instant;

use sea_orm::ConnectionTrait;

use crate::doctype::{DocTypeRegistry, Document};
use crate::document_service;
use crate::permissions::UserContext;

const DATETIME: &str = "%Y-%m-%d %H:%M:%S";

thread_local! {
    /// Automation-driven writes must not re-trigger automations
    /// (Frappe _dispatch_allowed / depth guard analogue).
    static SUPPRESS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

const MAX_DEPTH: usize = 3;

fn suppressed() -> bool {
    SUPPRESS.with(|s| s.get())
}

/// Set the thread-local suppression flag around an async block. The
/// flag is thread-local, while awaits may migrate threads; automations
/// run on the scheduler/request task where the dispatch re-enters on
/// the same task in practice — and the depth counter is the hard guard
/// against recursion regardless.
async fn with_suppressed<F: std::future::Future>(f: F) -> F::Output {
    let prev = SUPPRESS.with(|s| s.replace(true));
    let out = f.await;
    SUPPRESS.with(|s| s.set(prev));
    out
}

fn enter() -> bool {
    DEPTH.with(|d| {
        let v = d.get();
        if v >= MAX_DEPTH {
            false
        } else {
            d.set(v + 1);
            true
        }
    })
}

fn exit() {
    DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
}

pub fn automation_user() -> UserContext {
    UserContext {
        email: "Administrator".to_string(),
        roles: vec!["Administrator".to_string(), "System Manager".to_string()],
        is_admin: true,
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

fn flag_of(map: &Map<String, Json>, key: &str, default: bool) -> bool {
    match map.get(key) {
        Some(Json::Bool(b)) => *b,
        Some(Json::Number(n)) => n.as_i64().map(|v| v != 0).unwrap_or(default),
        Some(Json::String(s)) => s == "1" || s.eq_ignore_ascii_case("true"),
        _ => default,
    }
}

fn params_of(step: &Map<String, Json>) -> Map<String, Json> {
    match step.get("params") {
        Some(Json::Object(map)) => map.clone(),
        Some(Json::String(s)) => serde_json::from_str(s).unwrap_or_default(),
        _ => Map::new(),
    }
}

fn render_value(value: &Json, ctx: &Json) -> Json {
    let Some(text) = value.as_str() else {
        return value.clone();
    };
    if !text.contains("{{") && !text.contains("{%") {
        return value.clone();
    }
    let mut env = minijinja::Environment::new();
    if env.add_template("param", text).is_err() {
        return value.clone();
    }
    let rendered: Result<String, String> = (|| {
        let template = env.get_template("param").map_err(|e| e.to_string())?;
        template
            .render(minijinja::Value::from_serialize(ctx.clone()))
            .map_err(|e| e.to_string())
    })();
    match rendered {
        Ok(rendered) => Json::String(rendered),
        Err(_) => value.clone(),
    }
}

fn render_map(params: &Map<String, Json>, ctx: &Json) -> Map<String, Json> {
    params
        .iter()
        .map(|(k, v)| (k.clone(), render_deep(v, ctx)))
        .collect()
}

fn render_deep(value: &Json, ctx: &Json) -> Json {
    match value {
        Json::Object(map) => Json::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), render_deep(v, ctx)))
                .collect(),
        ),
        Json::Array(items) => Json::Array(items.iter().map(|v| render_deep(v, ctx)).collect()),
        other => render_value(other, ctx),
    }
}

fn condition_matches(flow: &Map<String, Json>, doc: &Json) -> bool {
    let condition = str_of(flow, "condition");
    if condition.trim().is_empty() {
        return true;
    }
    crate::scripts::eval_condition(&condition, doc)
}

fn step_condition_matches(step: &Map<String, Json>, doc: &Json) -> bool {
    let condition = str_of(step, "step_condition");
    if condition.trim().is_empty() {
        return true;
    }
    crate::scripts::eval_condition(&condition, doc)
}

/// Load enabled flows for a DocType (full documents, admin read).
async fn flows_for(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
) -> Vec<Map<String, Json>> {
    // Flows are re-listed on every document write; cache briefly
    // (invalidated on Automation Flow writes in document_service).
    let cache_key = format!("rules:flows:{doctype}");
    if let Some(Json::Array(rows)) = crate::cache::get(ctx, "Administrator", &cache_key) {
        return rows
            .into_iter()
            .filter_map(|r| r.as_object().cloned())
            .collect();
    }
    let admin = automation_user();
    let options = document_service::ListOptions {
        limit: 500,
        fields: vec!["*".to_string()],
        ..Default::default()
    };
    let Ok((rows, _)) =
        document_service::list(db, registry, "Automation Flow", &admin, &options).await
    else {
        return Vec::new();
    };
    // List projections exclude child tables, so reload each flow doc
    // (same pattern as notifications::list_full_docs).
    let mut out = Vec::new();
    for row in rows {
        let Some(name) = row.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let Ok(full) = document_service::get(db, registry, "Automation Flow", name, &admin).await
        else {
            continue;
        };
        let Some(flow) = full.as_json().as_object().cloned() else {
            continue;
        };
        if flow.get("document_type").and_then(|v| v.as_str()) == Some(doctype) {
            out.push(flow);
        }
    }
    crate::cache::set(
        ctx,
        "Administrator",
        &cache_key,
        Json::Array(
            out.iter()
                .map(|f| Json::Object(f.clone()))
                .collect::<Vec<_>>(),
        ),
        Some(std::time::Duration::from_secs(30)),
        vec!["d:Automation Flow".to_string()],
    );
    out
}

fn trigger_matches(flow: &Map<String, Json>, event: &str, doc: &Json) -> bool {
    if !flag_of(flow, "enabled", true) {
        return false;
    }
    let trigger = str_of(flow, "trigger_type");
    let expected = match event {
        "New" => "Doc Created",
        "Save" => "Doc Updated",
        "Delete" => "Doc Deleted",
        "Submit" => "Doc Submitted",
        "Cancel" => "Doc Cancelled",
        other => other,
    };
    if trigger == "Field Value Changed" {
        if event != "Save" {
            return false;
        }
        let field = str_of(flow, "trigger_field");
        if field.is_empty() {
            return false;
        }
        let current = doc.get(&field).cloned().unwrap_or(Json::Null);
        let from = str_of(flow, "from_value");
        let to = str_of(flow, "to_value");
        let current_text = match &current {
            Json::String(s) => s.clone(),
            Json::Number(n) => n.to_string(),
            Json::Bool(b) => b.to_string(),
            Json::Null => String::new(),
            other => other.to_string(),
        };
        // Post-update doc only: to_value must match now; from_value is a
        // transition guard approximated as "already left the from state"
        // (the pre-update value is not carried by update events).
        let left_from = from.is_empty() || current_text != from;
        return left_from && (to.is_empty() || current_text == to);
    }
    trigger == expected
}

fn run_as_user(flow: &Map<String, Json>, doc: &Json, actor: &str) -> UserContext {
    let mode = str_of(flow, "run_as");
    let email = match mode.as_str() {
        "Triggering User" => actor.to_string(),
        "Document Owner" => doc
            .get("owner")
            .and_then(|v| v.as_str())
            .unwrap_or(actor)
            .to_string(),
        _ => {
            let configured = str_of(flow, "automation_user");
            if configured.is_empty() {
                "Administrator".to_string()
            } else {
                configured
            }
        }
    };
    UserContext {
        email: email.clone(),
        roles: vec!["Administrator".to_string(), "System Manager".to_string()],
        is_admin: email == "Administrator",
    }
}

async fn create_run(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    flow: &Map<String, Json>,
    doctype: &str,
    doc_json: &Json,
    user: &UserContext,
) -> Result<String, String> {
    let mut doc = Document::new();
    doc.set("automation_flow", str_of(flow, "name"));
    doc.set("document_type", doctype.to_string());
    doc.set(
        "document_name",
        doc_json
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
    );
    doc.set("status", "Waiting".to_string());
    let created = document_service::create(ctx, db, registry, "Automation Run", doc, user)
        .await
        .map_err(|err| err.to_string())?;
    created
        .name()
        .map(str::to_string)
        .ok_or_else(|| "run has no name".to_string())
}

#[allow(clippy::too_many_arguments)]
async fn append_run_steps(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    run_name: &str,
    flow: &Map<String, Json>,
    steps_out: &[(String, String, String, i64)],
    status: &str,
    detail: &str,
    user: &UserContext,
) -> Result<(), String> {
    let rows: Vec<Json> = steps_out
        .iter()
        .map(|(key, st, det, dur)| {
            json!({
                "doctype": "Automation Run Step",
                "step_key": key,
                "status": st,
                "detail": det,
                "duration_ms": dur,
            })
        })
        .collect();
    let mut patch = Document::new();
    patch.set("status", status.to_string());
    patch.set("detail", detail.to_string());
    patch.set("steps", Json::Array(rows));
    let _ = flow;
    document_service::update_with_options(
        ctx,
        db,
        registry,
        "Automation Run",
        run_name,
        patch,
        user,
        document_service::SaveOptions {
            ignore_permissions: true,
            ..Default::default()
        },
    )
    .await
    .map_err(|err| err.to_string())?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn append_run_steps_ex(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    run_name: &str,
    flow: &Map<String, Json>,
    steps_out: &[(String, String, String, i64)],
    status: &str,
    detail: &str,
    resume_at: Option<&str>,
    resume_step: i64,
    taken: Option<&HashMap<String, String>>,
    user: &UserContext,
) -> Result<(), String> {
    let _ = flow;
    let rows: Vec<Json> = steps_out
        .iter()
        .map(|(key, st, det, dur)| {
            json!({
                "doctype": "Automation Run Step",
                "step_key": key,
                "status": st,
                "detail": det,
                "duration_ms": dur,
            })
        })
        .collect();
    let mut patch = Document::new();
    patch.set("status", status.to_string());
    patch.set("detail", detail.to_string());
    patch.set("steps", Json::Array(rows));
    patch.set("resume_at", resume_at.unwrap_or("").to_string());
    patch.set("resume_step", json!(resume_step));
    if let Some(branches) = taken {
        let map: Map<String, Json> = branches
            .iter()
            .map(|(k, v)| (k.clone(), Json::String(v.clone())))
            .collect();
        patch.set("branches", Json::Object(map));
    }
    document_service::update_with_options(
        ctx,
        db,
        registry,
        "Automation Run",
        run_name,
        patch,
        user,
        document_service::SaveOptions {
            ignore_permissions: true,
            ..Default::default()
        },
    )
    .await
    .map_err(|err| err.to_string())?;
    Ok(())
}

/// Resume due Waiting runs (scheduler tick): reload the flow + target
/// doc and continue from the parked step.
pub async fn tick_waits(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
) -> Result<(), String> {
    let admin = automation_user();
    let options = document_service::ListOptions {
        limit: 200,
        fields: vec!["*".to_string()],
        filters: json!([["status", "=", "Waiting"]]),
        ..Default::default()
    };
    let (rows, _) = document_service::list(db, registry, "Automation Run", &admin, &options)
        .await
        .map_err(|err| err.to_string())?;
    let now = chrono::Utc::now().naive_utc();
    for row in rows {
        let resume_at_text = row
            .get("resume_at")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        // Event waits have no resume_at; their timeout lives in the
        // parked step detail. Expired event waits resume via tick.
        let resume_at_opt = NaiveDateTime::parse_from_str(&resume_at_text, DATETIME).ok();
        let due = match resume_at_opt {
            Some(at) => at <= now,
            None => {
                let detail = row.get("detail").and_then(|v| v.as_str()).unwrap_or("");
                let timeout_secs: i64 = detail
                    .rsplit("timeout:")
                    .next()
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0);
                if timeout_secs <= 0 {
                    continue;
                }
                match row.get("modified").and_then(|v| v.as_str()) {
                    Some(modified) => match NaiveDateTime::parse_from_str(modified, DATETIME) {
                        Ok(updated) => updated + chrono::Duration::seconds(timeout_secs) <= now,
                        Err(_) => false,
                    },
                    None => false,
                }
            }
        };
        if !due {
            continue;
        }
        let run_name = row
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let flow_name = row
            .get("automation_flow")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let doctype = row
            .get("document_type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let docname = row
            .get("document_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let resume_step = row.get("resume_step").and_then(|v| v.as_i64()).unwrap_or(0);
        if resume_step <= 0 || flow_name.is_empty() || doctype.is_empty() || docname.is_empty() {
            continue;
        }
        let flow_doc = match document_service::get(
            db,
            registry,
            "Automation Flow",
            &flow_name,
            &admin,
        )
        .await
        {
            Ok(doc) => doc,
            Err(_) => continue,
        };
        let Some(flow) = flow_doc.as_json().as_object().cloned() else {
            continue;
        };
        let target = match document_service::get(db, registry, &doctype, &docname, &admin).await {
            Ok(doc) => doc.as_json(),
            Err(_) => continue,
        };
        let mut branches: HashMap<String, String> = HashMap::new();
        if let Some(Json::Object(map)) = row.get("branches") {
            for (key, value) in map {
                if let Some(s) = value.as_str() {
                    branches.insert(key.clone(), s.to_string());
                }
            }
        }
        // List projections exclude child tables: reload for steps.
        let prior_steps: Vec<Json> =
            match document_service::get(db, registry, "Automation Run", &run_name, &admin).await {
                Ok(full) => full
                    .as_json()
                    .get("steps")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default(),
                Err(_) => Vec::new(),
            };
        // resume_step is 1-based idx of the Wait step; resume AFTER it.
        let start_idx = resume_step as usize;
        let _ = execute_flow_from(
            ctx,
            db,
            registry,
            &flow,
            &target,
            "Administrator",
            &json!({}),
            Some((run_name, start_idx, branches, prior_steps)),
        )
        .await;
    }
    // Crash recovery: drain any trigger rows a previous process left
    // Queued (immediate drain in on_event covers the normal path).
    if let Err(err) = drain_queue(ctx, db, registry).await {
        tracing::warn!(error = %err, "automation trigger queue drain failed");
    }
    Ok(())
}

struct StepOutcome {
    status: String,
    detail: String,
    duration_ms: i64,
}

fn branch_active(step: &Map<String, Json>, taken: &HashMap<String, String>) -> bool {
    let parent = step
        .get("parent_step")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if parent == 0 {
        return true;
    }
    match taken.get(&parent.to_string()) {
        Some(arm) => str_of(step, "branch") == *arm || str_of(step, "branch").is_empty(),
        None => false,
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_action(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    flow: &Map<String, Json>,
    step: &Map<String, Json>,
    doc_json: &Json,
    render_ctx: &Json,
    outputs: &mut Map<String, Json>,
    actor: &str,
) -> Result<String, String> {
    let action_type = str_of(step, "action_type");
    let params = render_map(&params_of(step), render_ctx);
    let user = run_as_user(flow, doc_json, actor);
    // Step target: an output alias from an earlier step, or a
    // "DocType/name" reference; default is the flow's trigger doc.
    let target_alias = str_of(step, "target");
    let (doc_type, doc_name) = if !target_alias.is_empty() {
        if let Some(alias_doc) = render_ctx.get("outputs").and_then(|v| v.get(&target_alias)) {
            (
                alias_doc
                    .get("doctype")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                alias_doc
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            )
        } else if let Some((dt, dn)) = target_alias.split_once('/') {
            (dt.trim().to_string(), dn.trim().to_string())
        } else {
            (
                doc_json
                    .get("doctype")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                doc_json
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            )
        }
    } else {
        (
            doc_json
                .get("doctype")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            doc_json
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        )
    };

    let result: Result<String, String> = (async {
        match action_type.as_str() {
            "SetFieldValue" => {
                let mut pairs: Map<String, Json> = Map::new();
                let values = params.get("values").cloned().unwrap_or(Json::Null);
                match values {
                    Json::Object(map) => pairs.extend(map),
                    Json::String(s) => {
                        if let Ok(Json::Object(map)) = serde_json::from_str::<Json>(&s) {
                            pairs.extend(map);
                        }
                    }
                    _ => {}
                }
                let single_field = str_of(&params, "field");
                if !single_field.is_empty() {
                    pairs.insert(
                        single_field.clone(),
                        params.get("value").cloned().unwrap_or(Json::Null),
                    );
                }
                if pairs.is_empty() {
                    return Err("Set at least one field".to_string());
                }
                if doc_type.is_empty() || doc_name.is_empty() {
                    return Err("SetFieldValue requires a target document".to_string());
                }
                crate::realtime::publish(
                    ctx,
                    "automation_set",
                    &doc_type,
                    &doc_name,
                    Some(doc_json),
                );
                let mut patch = Document::new();
                patch.data = pairs.clone();
                document_service::update_with_options(
                    ctx,
                    db,
                    registry,
                    &doc_type,
                    &doc_name,
                    patch,
                    &user,
                    document_service::SaveOptions {
                        ignore_permissions: true,
                        ..Default::default()
                    },
                )
                .await
                .map_err(|err| err.to_string())?;
                Ok(format!(
                    "Set {}",
                    pairs.keys().cloned().collect::<Vec<_>>().join(", ")
                ))
            }
            "IncrementFieldValue" => {
                let field = str_of(&params, "field");
                if field.is_empty() {
                    return Err("Increment requires a field".to_string());
                }
                let delta = params
                    .get("increment")
                    .or_else(|| params.get("amount"))
                    .or_else(|| params.get("value"))
                    .and_then(|v| {
                        v.as_str()
                            .and_then(|s| s.parse::<f64>().ok())
                            .or_else(|| v.as_f64())
                    })
                    .unwrap_or(1.0);
                let current = doc_json.get(&field).and_then(|v| v.as_f64()).unwrap_or(0.0);
                let new_value = current + delta;
                let mut patch = Document::new();
                patch.set(&field, json!(new_value));
                document_service::update_with_options(
                    ctx,
                    db,
                    registry,
                    &doc_type,
                    &doc_name,
                    patch,
                    &user,
                    document_service::SaveOptions {
                        ignore_permissions: true,
                        ..Default::default()
                    },
                )
                .await
                .map_err(|err| err.to_string())?;
                Ok(format!("Set {field} to {new_value}"))
            }
            "CreateDocument" => {
                let target = str_of(&params, "doctype");
                if target.is_empty() {
                    return Err("Target Document Type is required".to_string());
                }
                let mut data = Map::new();
                if let Some(Json::Object(map)) = params.get("values") {
                    data.extend(map.clone());
                } else if let Some(Json::String(s)) = params.get("values") {
                    if let Ok(Json::Object(map)) = serde_json::from_str::<Json>(s) {
                        data.extend(map);
                    }
                }
                data.insert("doctype".to_string(), Json::String(target.clone()));
                let created = document_service::create_with_options(
                    ctx,
                    db,
                    registry,
                    &target,
                    Document::from_value(Json::Object(data)),
                    &user,
                    document_service::SaveOptions {
                        ignore_permissions: true,
                        ..Default::default()
                    },
                )
                .await
                .map_err(|err| err.to_string())?;
                let created_json = created.as_json();
                let alias = str_of(step, "output_alias");
                if !alias.is_empty() {
                    outputs.insert(alias, created_json.clone());
                }
                Ok(format!(
                    "Created {}",
                    created_json.get("name").cloned().unwrap_or(Json::Null)
                ))
            }
            "SendNotification" => {
                let notification = str_of(&params, "notification");
                if notification.is_empty() {
                    return Err("SendNotification requires a notification".to_string());
                }
                let doc = document_service::get_with_ctx(
                    db,
                    registry,
                    &doc_type,
                    &doc_name,
                    &user,
                    Some(ctx),
                )
                .await
                .map_err(|err| err.to_string())?;
                // Notifications fire through their own handle path; the
                // engine triggers it by re-dispatching the doc event to
                // the named notification only.
                let fired = crate::notifications::fire_named(
                    ctx,
                    db,
                    registry,
                    &notification,
                    &doc_type,
                    &doc.as_json(),
                    &user.email,
                )
                .await;
                if !fired {
                    return Err(format!("Notification {notification} not found"));
                }
                Ok(format!("Sent notification {notification}"))
            }
            "AssignToUser" => {
                let assignees: Vec<String> =
                    match params.get("users").or_else(|| params.get("user")) {
                        Some(Json::Array(items)) => items
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect(),
                        Some(Json::String(s)) if !s.is_empty() => vec![s.clone()],
                        _ => Vec::new(),
                    };
                if assignees.is_empty() {
                    return Err("AssignToUser requires at least one user".to_string());
                }
                // Assignments are ToDo rows referencing this document
                // (same shape as frappe.desk.form.assign_to.add).
                for email in &assignees {
                    let todo = Document::from_value(json!({
                        "doctype": "ToDo",
                        "description": format!("Assignment for {doc_type} {doc_name}"),
                        "status": "Open",
                        "priority": "Medium",
                        "allocated_to": email,
                        "reference_type": doc_type,
                        "reference_name": doc_name,
                    }));
                    document_service::create_with_options(
                        ctx,
                        db,
                        registry,
                        "ToDo",
                        todo,
                        &user,
                        document_service::SaveOptions {
                            ignore_permissions: true,
                            ..Default::default()
                        },
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                }
                Ok(format!("Assigned to {}", assignees.join(", ")))
            }
            "CallWebhook" => {
                let url = str_of(&params, "url");
                if url.is_empty() {
                    return Err("CallWebhook requires a url".to_string());
                }
                let method = str_of(&params, "method").to_ascii_uppercase();
                let method = if HTTP_METHODS_PLACEHOLDER.contains(&method.as_str()) {
                    method
                } else {
                    "POST".to_string()
                };
                let timeout_secs = params
                    .get("timeout")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(30)
                    .min(120);
                let body = params
                    .get("data")
                    .cloned()
                    .unwrap_or_else(|| render_ctx.clone());
                let client = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(timeout_secs))
                    .redirect(reqwest::redirect::Policy::limited(5))
                    .build()
                    .map_err(|err| err.to_string())?;
                let mut request = match method.as_str() {
                    "GET" => client.get(&url),
                    "PUT" => client.put(&url),
                    "PATCH" => client.patch(&url),
                    "DELETE" => client.delete(&url),
                    _ => client.post(&url),
                };
                if let Some(Json::Object(headers)) = params.get("headers") {
                    for (key, value) in headers {
                        if let Some(v) = value.as_str() {
                            request = request.header(key, v);
                        }
                    }
                }
                if method != "GET" {
                    request = request.body(serde_json::to_string(&body).unwrap_or_default());
                }
                let response = request.send().await.map_err(|err| err.to_string())?;
                let status = response.status().as_u16();
                if status >= 400 {
                    return Err(format!("Webhook responded {status}"));
                }
                Ok(format!("Webhook {status}"))
            }
            "RunScript" => {
                let method = str_of(&params, "method");
                let Some(name) = method.strip_prefix("script.").or(Some(method.as_str())) else {
                    return Err("RunScript requires a script.<name> method".to_string());
                };
                let script_params: Map<String, Json> = params
                    .iter()
                    .filter(|(k, _)| *k != "method")
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                let mut payload = Json::Object(script_params);
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("doc".to_string(), doc_json.clone());
                }
                let result = crate::scripts::run_method(ctx, name, payload)
                    .map_err(|err| err.to_string())?;
                Ok(result.to_string())
            }
            other => Err(format!("Unknown action type {other}")),
        }
    })
    .await;
    result
}

const HTTP_METHODS_PLACEHOLDER: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

async fn execute_flow(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    flow: &Map<String, Json>,
    doc_json: &Json,
    actor: &str,
    payload: &Json,
) -> Result<(), String> {
    execute_flow_from(ctx, db, registry, flow, doc_json, actor, payload, None).await
}

type ResumeState = Option<(String, usize, HashMap<String, String>, Vec<Json>)>;

#[allow(clippy::too_many_arguments)]
async fn execute_flow_from(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    flow: &Map<String, Json>,
    doc_json: &Json,
    actor: &str,
    payload: &Json,
    resume: ResumeState,
) -> Result<(), String> {
    if resume.is_none() && !condition_matches(flow, doc_json) {
        return Ok(());
    }
    let user = run_as_user(flow, doc_json, actor);
    let (existing_run, start_idx, taken_init, prior_steps) = match &resume {
        Some((name, idx, branches, steps)) => {
            (Some(name.clone()), *idx, branches.clone(), steps.clone())
        }
        None => (None, 0usize, HashMap::new(), Vec::new()),
    };
    let run_name = if let Some(name) = &existing_run {
        name.clone()
    } else {
        create_run(
            ctx,
            db,
            registry,
            flow,
            doc_json
                .get("doctype")
                .and_then(|v| v.as_str())
                .unwrap_or(""),
            doc_json,
            &automation_user(),
        )
        .await?
    };
    let steps: Vec<Map<String, Json>> = flow
        .get("actions")
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.as_object().cloned())
                .collect()
        })
        .unwrap_or_default();

    let mut taken: HashMap<String, String> = taken_init;
    let mut outputs: Map<String, Json> = Map::new();
    let mut outcomes: Vec<(String, String, String, i64)> = prior_steps
        .iter()
        .filter_map(|row| {
            Some((
                row.get("step_key")?.as_str()?.to_string(),
                row.get("status")?.as_str().unwrap_or("").to_string(),
                row.get("detail")?.as_str().unwrap_or("").to_string(),
                row.get("duration_ms")?.as_i64().unwrap_or(0),
            ))
        })
        .collect();
    // Steps mutate the document; later steps (conditions, branches,
    // params) must see those writes, as Frappe's in-memory doc does.
    let mut current_doc = doc_json.clone();
    let target_type = doc_json
        .get("doctype")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let target_name = doc_json
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    macro_rules! refresh_doc {
        () => {
            if !target_type.is_empty() && !target_name.is_empty() {
                if let Ok(fresh) = document_service::get_with_ctx(
                    db,
                    registry,
                    &target_type,
                    &target_name,
                    &user,
                    Some(ctx),
                )
                .await
                {
                    current_doc = fresh.as_json();
                }
            }
        };
    }
    let mut overall = "Success".to_string();
    let mut resume_at: Option<String> = None;
    let mut resume_step: i64 = 0;
    let stop_on_error = flag_of(flow, "stop_on_error", false);
    let mut waiting: Option<String> = None;

    // Child rows carry idx by position in the stored list; parent_step
    // refers to that 1-based position (Frappe child idx semantics).
    for (position, step) in steps.iter().enumerate() {
        let idx = (position + 1) as i64;
        let step_key = {
            let configured = str_of(step, "step_key");
            if configured.is_empty() {
                format!("step_{idx}")
            } else {
                configured
            }
        };
        let step_type = {
            let t = str_of(step, "step_type");
            if t.is_empty() {
                "Action".to_string()
            } else {
                t
            }
        };
        if !branch_active(step, &taken) {
            continue;
        }
        if position < start_idx {
            continue;
        }
        let started = Instant::now();
        let outcome: Result<StepOutcome, String> = (async {
            if step_type == "If" {
                refresh_doc!();
                let arm = if step_condition_matches(step, &current_doc) {
                    "If".to_string()
                } else {
                    "Else".to_string()
                };
                taken.insert(idx.to_string(), arm.clone());
                return Ok(StepOutcome {
                    status: "Success".to_string(),
                    detail: format!("Condition took the {arm} branch"),
                    duration_ms: 0,
                });
            }
            refresh_doc!();
            if !step_condition_matches(step, &current_doc) {
                return Ok(StepOutcome {
                    status: "Skipped".to_string(),
                    detail: "Step condition did not match".to_string(),
                    duration_ms: 0,
                });
            }
            if step_type == "Wait" {
                let params = params_of(step);
                let value = params.get("value").and_then(|v| v.as_i64()).unwrap_or(0);
                let unit = str_of(&params, "unit");
                let factor = match unit.as_str() {
                    "Seconds" => 1,
                    "Hours" => 3600,
                    "Days" => 86400,
                    _ => 60,
                };
                let seconds = value * factor;
                let unit_label = if unit.is_empty() {
                    "Minutes"
                } else {
                    unit.as_str()
                };
                return Ok(StepOutcome {
                    status: "Waiting".to_string(),
                    detail: format!("Waiting {value} {unit_label} ({seconds}s)"),
                    duration_ms: 0,
                });
            }
            if step_type == "WaitForEvent" {
                let params = params_of(step);
                let mut render_ctx = Map::new();
                render_ctx.insert("doc".to_string(), current_doc.clone());
                render_ctx.insert("target".to_string(), current_doc.clone());
                render_ctx.insert("trigger".to_string(), doc_json.clone());
                render_ctx.insert("payload".to_string(), payload.clone());
                let render_ctx = Json::Object(render_ctx);
                let event_name = str_of(&params, "event_name");
                let correlation = render_value(
                    &params.get("correlation_key").cloned().unwrap_or(Json::Null),
                    &render_ctx,
                )
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
                let timeout_value = params.get("timeout").and_then(|v| v.as_i64()).unwrap_or(0);
                let timeout_unit = str_of(&params, "timeout_unit");
                let factor = match timeout_unit.as_str() {
                    "Seconds" => 1,
                    "Hours" => 3600,
                    "Days" => 86400,
                    _ => 60,
                };
                let timeout_secs = timeout_value * factor;
                if event_name.trim().is_empty() {
                    return Err("WaitForEvent requires event_name".to_string());
                }
                if correlation.is_empty() {
                    return Err("WaitForEvent correlation key rendered empty".to_string());
                }
                return Ok(StepOutcome {
                    status: "Waiting".to_string(),
                    detail: format!(
                        "event:{event_name}|correlation:{correlation}|timeout:{timeout_secs}"
                    ),
                    duration_ms: 0,
                });
            }
            let mut render_ctx = Map::new();
            render_ctx.insert("doc".to_string(), current_doc.clone());
            render_ctx.insert("target".to_string(), current_doc.clone());
            render_ctx.insert("trigger".to_string(), doc_json.clone());
            render_ctx.insert("payload".to_string(), payload.clone());
            render_ctx.insert("outputs".to_string(), Json::Object(outputs.clone()));
            let render_value_ctx = Json::Object(render_ctx);
            let detail = run_action(
                ctx,
                db,
                registry,
                flow,
                step,
                &current_doc,
                &render_value_ctx,
                &mut outputs,
                actor,
            )
            .await?;
            Ok(StepOutcome {
                status: "Success".to_string(),
                detail,
                duration_ms: started.elapsed().as_millis() as i64,
            })
        })
        .await;

        match outcome {
            Ok(outcome) => {
                if outcome.status == "Waiting" {
                    waiting = Some(format!(
                        "step {} ({}) waiting: {}",
                        idx, step_key, outcome.detail
                    ));
                    resume_step = idx;
                    if let Some(seconds) = outcome
                        .detail
                        .rsplit('(')
                        .next()
                        .and_then(|s| s.strip_suffix("s)"))
                        .and_then(|s| s.parse::<i64>().ok())
                    {
                        resume_at = Some(
                            (chrono::Utc::now() + chrono::Duration::seconds(seconds))
                                .format(DATETIME)
                                .to_string(),
                        );
                    }
                    outcomes.push((
                        step_key,
                        outcome.status,
                        outcome.detail,
                        outcome.duration_ms,
                    ));
                    break;
                }
                if outcome.status == "Failed" {
                    overall = "Partially Failed".to_string();
                }
                outcomes.push((
                    step_key,
                    outcome.status,
                    outcome.detail,
                    outcome.duration_ms,
                ));
            }
            Err(err) => {
                overall = "Partially Failed".to_string();
                outcomes.push((
                    step_key,
                    "Failed".to_string(),
                    err,
                    started.elapsed().as_millis() as i64,
                ));
                if stop_on_error {
                    overall = "Failed".to_string();
                    break;
                }
            }
        }
    }

    let (status, detail) = match &waiting {
        Some(w) => ("Waiting".to_string(), w.clone()),
        None => (overall, String::new()),
    };
    append_run_steps_ex(
        ctx,
        db,
        registry,
        &run_name,
        flow,
        &outcomes,
        &status,
        &detail,
        resume_at.as_deref(),
        resume_step,
        if waiting.is_some() {
            Some(&taken)
        } else {
            None
        },
        &automation_user(),
    )
    .await?;
    let _ = user;
    return Ok(());
    #[allow(unreachable_code)]
    append_run_steps(
        ctx,
        db,
        registry,
        &run_name,
        flow,
        &outcomes,
        &status,
        &detail,
        &automation_user(),
    )
    .await?;
    let _ = user;
    Ok(())
}

static DRAIN_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const MAX_TRIGGER_ATTEMPTS: i64 = 3;

/// Persist one trigger dispatch as Queued. The row survives a crash
/// between the triggering write committing and the flow executing;
/// the scheduler tick drains anything left behind.
#[allow(clippy::too_many_arguments)]
async fn enqueue_trigger(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    flow_name: &str,
    doctype: &str,
    doc: &Json,
    event: &str,
    actor: &str,
) -> Result<String, String> {
    let mut row = Document::new();
    row.set("automation_flow", flow_name.to_string());
    row.set("document_type", doctype.to_string());
    row.set(
        "document_name",
        doc.get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
    );
    row.set("event", event.to_string());
    row.set("payload", doc.clone());
    row.set("status", "Queued".to_string());
    row.set("actor", actor.to_string());
    let created = document_service::create_with_options(
        ctx,
        db,
        registry,
        "Automation Trigger Queue",
        row,
        &automation_user(),
        document_service::SaveOptions {
            ignore_permissions: true,
            ..Default::default()
        },
    )
    .await
    .map_err(|err| err.to_string())?;
    created
        .name()
        .map(str::to_string)
        .ok_or_else(|| "trigger queue row has no name".to_string())
}

/// Drain queued triggers (immediate drain after enqueue keeps the
/// historical synchronous semantics; the scheduler tick is the
/// crash-recovery path). One drain at a time via DRAIN_LOCK; each row
/// is claimed Processing, executed, then marked Done, or re-queued
/// with attempts+1 until MAX_TRIGGER_ATTEMPTS, then Failed.
pub async fn drain_queue(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
) -> Result<usize, String> {
    if !registry.contains("Automation Trigger Queue") {
        return Ok(0);
    }
    let Ok(_guard) = DRAIN_LOCK.try_lock() else {
        return Ok(0);
    };
    let admin = automation_user();
    let options = document_service::ListOptions {
        limit: 50,
        order_by: "creation asc".to_string(),
        fields: vec!["name".to_string()],
        filters: json!([["status", "=", "Queued"]]),
        ..Default::default()
    };
    let (rows, _) =
        document_service::list(db, registry, "Automation Trigger Queue", &admin, &options)
            .await
            .map_err(|err| err.to_string())?;
    let mut processed = 0usize;
    for stub in &rows {
        let Some(queue_name) = stub
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::to_string)
        else {
            continue;
        };
        let Ok(row_doc) = document_service::get(
            db,
            registry,
            "Automation Trigger Queue",
            &queue_name,
            &admin,
        )
        .await
        else {
            continue;
        };
        let row = row_doc.as_json();
        let flow_name = row
            .get("automation_flow")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let actor = row
            .get("actor")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Administrator")
            .to_string();
        let attempts = row.get("attempts").and_then(|v| v.as_i64()).unwrap_or(0);
        let payload: Json = match row.get("payload") {
            Some(Json::String(s)) => serde_json::from_str(s).unwrap_or_else(|_| json!({})),
            Some(other) => other.clone(),
            None => json!({}),
        };
        // Claim the row so a concurrent drain cannot double-execute.
        // Raw SQL transitions (not document updates): a deleted flow
        // would fail Link re-validation and strand the row Queued
        // forever — queue rows are system-owned state, not user docs.
        let claimed = db
            .execute_raw(sea_orm::Statement::from_sql_and_values(
                sea_orm::DbBackend::Sqlite,
                "UPDATE \"tabAutomation Trigger Queue\" SET \"status\" = 'Processing' \
                 WHERE \"name\" = ? AND \"status\" = 'Queued'",
                [sea_orm::Value::String(Some(queue_name.clone()))],
            ))
            .await;
        match claimed {
            Ok(result) if result.rows_affected() > 0 => {}
            _ => continue,
        }
        let outcome = async {
            let flow_doc =
                document_service::get(db, registry, "Automation Flow", &flow_name, &admin)
                    .await
                    .map_err(|err| err.to_string())?;
            let flow = flow_doc
                .as_json()
                .as_object()
                .cloned()
                .ok_or_else(|| "flow is not an object".to_string())?;
            with_suppressed(execute_flow(
                ctx,
                db,
                registry,
                &flow,
                &payload,
                &actor,
                &json!({}),
            ))
            .await
        }
        .await;
        let (next_status, next_attempts, next_error) = match &outcome {
            Ok(()) => ("Done", attempts, String::new()),
            Err(err) => {
                let next = attempts + 1;
                let status = if next >= MAX_TRIGGER_ATTEMPTS {
                    "Failed"
                } else {
                    "Queued"
                };
                (status, next, err.clone())
            }
        };
        let _ = db
            .execute_raw(sea_orm::Statement::from_sql_and_values(
                sea_orm::DbBackend::Sqlite,
                "UPDATE \"tabAutomation Trigger Queue\" \
                 SET \"status\" = ?, \"attempts\" = ?, \"error\" = ? WHERE \"name\" = ?",
                [
                    sea_orm::Value::String(Some(next_status.to_string())),
                    sea_orm::Value::BigInt(Some(next_attempts)),
                    sea_orm::Value::String(Some(next_error)),
                    sea_orm::Value::String(Some(queue_name.clone())),
                ],
            ))
            .await;
        processed += 1;
    }
    // Retention: prune finished rows older than 7 days (bounded batch).
    prune_trigger_queue(ctx, db, registry).await;
    Ok(processed)
}

async fn prune_trigger_queue(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
) {
    let admin = automation_user();
    let cutoff = (chrono::Utc::now().naive_utc() - chrono::Duration::days(7))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    for status in ["Done", "Failed"] {
        let options = document_service::ListOptions {
            limit: 100,
            order_by: "creation asc".to_string(),
            fields: vec!["name".to_string(), "creation".to_string()],
            filters: json!([["status", "=", status], ["creation", "<", cutoff]]),
            ..Default::default()
        };
        let Ok((rows, _)) =
            document_service::list(db, registry, "Automation Trigger Queue", &admin, &options)
                .await
        else {
            continue;
        };
        for row in rows {
            let Some(name) = row.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let _ = document_service::delete(
                ctx,
                db,
                registry,
                "Automation Trigger Queue",
                name,
                &admin,
                false,
            )
            .await;
        }
    }
}

/// Entry point from document_service wrappers (best-effort; depth and
/// self-suppression guarded). `event` is New/Save/Delete/Submit/Cancel.
pub async fn on_event(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    event: &str,
    doc: &Json,
    actor: &str,
) {
    if suppressed()
        || matches!(
            doctype,
            "Automation Flow"
                | "Automation Run"
                | "Automation Run Step"
                | "Automation Action"
                | "Automation Trigger Queue"
        )
    {
        return;
    }
    if !registry.contains("Automation Flow") {
        return;
    }
    if !enter() {
        return;
    }
    // Durable dispatch: persist one queue row per matching flow, then
    // drain immediately so synchronous semantics are preserved; the
    // scheduler tick drains anything a crash left Queued.
    let flows = flows_for(ctx, db, registry, doctype).await;
    for flow in &flows {
        if !trigger_matches(flow, event, doc) {
            continue;
        }
        let flow_name = str_of(flow, "name");
        if let Err(err) =
            enqueue_trigger(ctx, db, registry, &flow_name, doctype, doc, event, actor).await
        {
            tracing::warn!(error = %err, flow = %flow_name, "automation trigger enqueue failed");
        }
    }
    if let Err(err) = drain_queue(ctx, db, registry).await {
        tracing::warn!(error = %err, "automation trigger drain failed");
    }
    exit();
}

/// Manual trigger / custom event emit (API methods).
pub async fn run_flow_now(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    flow_name: &str,
    doc_json: &Json,
    actor: &str,
) -> Result<Json, String> {
    let admin = automation_user();
    let row = document_service::get(db, registry, "Automation Flow", flow_name, &admin)
        .await
        .map_err(|err| err.to_string())?;
    let flow = row
        .as_json()
        .as_object()
        .cloned()
        .ok_or_else(|| "flow is not an object".to_string())?;
    execute_flow(ctx, db, registry, &flow, doc_json, actor, &json!({})).await?;
    Ok(json!({"status": "Success"}))
}

/// Resume runs parked on WaitForEvent whose event+correlation match
/// the emitted event. Returns how many runs were resumed. Parked runs
/// are identified by the waiting step detail
/// `event:<name>|correlation:<key>|timeout:<secs>`; timeout-expired
/// waits resume via the scheduler tick instead.
pub async fn resume_event_waits(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    event_name: &str,
    payload: &Json,
    actor: &str,
) -> Result<usize, String> {
    let admin = automation_user();
    let options = document_service::ListOptions {
        limit: 200,
        fields: vec!["*".to_string()],
        filters: json!([["status", "=", "Waiting"]]),
        ..Default::default()
    };
    let (rows, _) = document_service::list(db, registry, "Automation Run", &admin, &options)
        .await
        .map_err(|err| err.to_string())?;
    let payload_correlation = payload
        .get("correlation_key")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let mut resumed = 0usize;
    for row in rows {
        let run_name = row
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let detail = row
            .get("detail")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        // detail: "step N (key) waiting: event:X|correlation:Y|timeout:Z"
        let Some(rest) = detail.split("waiting: ").nth(1) else {
            continue;
        };
        let mut parked_event = "";
        let mut parked_correlation = "";
        for part in rest.split('|') {
            if let Some(v) = part.strip_prefix("event:") {
                parked_event = v;
            } else if let Some(v) = part.strip_prefix("correlation:") {
                parked_correlation = v;
            }
        }
        if parked_event != event_name || parked_event.is_empty() {
            continue;
        }
        if !parked_correlation.is_empty()
            && !payload_correlation.is_empty()
            && parked_correlation != payload_correlation
        {
            continue;
        }
        let resume_step = row.get("resume_step").and_then(|v| v.as_i64()).unwrap_or(0);
        if resume_step <= 0 {
            continue;
        }
        let flow_name = row
            .get("automation_flow")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let doctype = row
            .get("document_type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let docname = row
            .get("document_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let flow_doc = match document_service::get(
            db,
            registry,
            "Automation Flow",
            &flow_name,
            &admin,
        )
        .await
        {
            Ok(doc) => doc,
            Err(_) => continue,
        };
        let Some(flow) = flow_doc.as_json().as_object().cloned() else {
            continue;
        };
        let target = match document_service::get(db, registry, &doctype, &docname, &admin).await {
            Ok(doc) => doc.as_json(),
            Err(_) => continue,
        };
        let mut branches: HashMap<String, String> = HashMap::new();
        if let Some(Json::Object(map)) = row.get("branches") {
            for (key, value) in map {
                if let Some(s) = value.as_str() {
                    branches.insert(key.clone(), s.to_string());
                }
            }
        }
        let prior_steps: Vec<Json> =
            match document_service::get(db, registry, "Automation Run", &run_name, &admin).await {
                Ok(full) => full
                    .as_json()
                    .get("steps")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default(),
                Err(_) => Vec::new(),
            };
        let _ = execute_flow_from(
            ctx,
            db,
            registry,
            &flow,
            &target,
            actor,
            payload,
            Some((run_name, resume_step as usize, branches, prior_steps)),
        )
        .await;
        resumed += 1;
    }
    Ok(resumed)
}

pub async fn emit_event(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    event_name: &str,
    payload: &Json,
    actor: &str,
) -> Result<Json, String> {
    let admin = automation_user();
    let options = document_service::ListOptions {
        limit: 500,
        fields: vec!["*".to_string()],
        ..Default::default()
    };
    let (rows, _) = document_service::list(db, registry, "Automation Flow", &admin, &options)
        .await
        .map_err(|err| err.to_string())?;
    let mut rows = rows;
    for row in rows.iter_mut() {
        if let Some(name) = row.get("name").and_then(|v| v.as_str()).map(str::to_string) {
            if let Ok(full) =
                document_service::get(db, registry, "Automation Flow", &name, &admin).await
            {
                *row = full.as_json();
            }
        }
    }
    let resumed = resume_event_waits(ctx, db, registry, event_name, payload, actor)
        .await
        .unwrap_or(0);
    let mut fired = resumed;
    for row in rows {
        let Some(flow) = row.as_object() else {
            continue;
        };
        if !flag_of(flow, "enabled", true) {
            continue;
        }
        if str_of(flow, "trigger_type") != "Custom Event"
            || str_of(flow, "custom_event") != event_name
        {
            continue;
        }
        let doctype = str_of(flow, "document_type");
        let doc_name = payload
            .get("docname")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let doc_json = if doctype.is_empty() || doc_name.is_empty() {
            payload.clone()
        } else {
            document_service::get(db, registry, &doctype, doc_name, &admin)
                .await
                .map_err(|err| err.to_string())?
                .as_json()
        };
        execute_flow(ctx, db, registry, flow, &doc_json, actor, payload).await?;
        fired += 1;
    }
    Ok(json!({"fired": fired}))
}

/// Scheduler tick: Scheduled (cron_expression) and Date Based flows.
/// Cold-start next_run is derived without firing.
pub async fn tick_scheduled(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
) -> Result<(), String> {
    let admin = automation_user();
    let options = document_service::ListOptions {
        limit: 500,
        fields: vec!["*".to_string()],
        ..Default::default()
    };
    let (rows, _) = document_service::list(db, registry, "Automation Flow", &admin, &options)
        .await
        .map_err(|err| err.to_string())?;
    let mut rows = rows;
    for row in rows.iter_mut() {
        if let Some(name) = row.get("name").and_then(|v| v.as_str()).map(str::to_string) {
            if let Ok(full) =
                document_service::get(db, registry, "Automation Flow", &name, &admin).await
            {
                *row = full.as_json();
            }
        }
    }
    let now = chrono::Utc::now().naive_utc();
    for row in rows {
        let Some(flow) = row.as_object() else {
            continue;
        };
        if !flag_of(flow, "enabled", true) {
            continue;
        }
        let trigger = str_of(flow, "trigger_type");
        let due = match trigger.as_str() {
            "Scheduled" => {
                let expr = str_of(flow, "cron_expression");
                if expr.is_empty() {
                    continue;
                }
                let next = flow
                    .get("next_run")
                    .and_then(|v| v.as_str())
                    .and_then(|s| NaiveDateTime::parse_from_str(s, DATETIME).ok());
                match next {
                    Some(next) => next <= now,
                    None => {
                        // Seed next_run on first sight (no fire), like
                        // Scheduled Job Type cold start.
                        if let Ok(cron) = expr.parse::<crate::scheduler::Cron>() {
                            if let Some(first) = cron.next_after(now) {
                                let mut patch = Document::new();
                                patch.set("next_run", first.format(DATETIME).to_string());
                                let _ = document_service::update_with_options(
                                    ctx,
                                    db,
                                    registry,
                                    "Automation Flow",
                                    &str_of(flow, "name"),
                                    patch,
                                    &admin,
                                    document_service::SaveOptions {
                                        ignore_permissions: true,
                                        ..Default::default()
                                    },
                                )
                                .await;
                            }
                        }
                        false
                    }
                }
            }
            "Date Based" => {
                let field = str_of(flow, "date_field");
                if field.is_empty() {
                    continue;
                }
                let offset = flow
                    .get("date_offset")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                let direction = str_of(flow, "date_direction");
                let doctype = str_of(flow, "document_type");
                if doctype.is_empty() {
                    continue;
                }
                let options = document_service::ListOptions {
                    limit: 200,
                    fields: vec!["name".to_string(), field.clone()],
                    ..Default::default()
                };
                let Ok((docs, _)) =
                    document_service::list(db, registry, &doctype, &admin, &options).await
                else {
                    continue;
                };
                let mut fired_here = false;
                for doc_row in docs {
                    let Some(date_text) = doc_row.get(&field).and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let Some(target) = parse_date_value(date_text) else {
                        continue;
                    };
                    let shifted = if direction.eq_ignore_ascii_case("Before") {
                        target - chrono::Duration::days(offset)
                    } else {
                        target + chrono::Duration::days(offset)
                    };
                    if shifted.date() == now.date() {
                        let doc_json = doc_row.clone();
                        let _ = execute_flow(
                            ctx,
                            db,
                            registry,
                            flow,
                            &doc_json,
                            "Administrator",
                            &json!({}),
                        )
                        .await;
                        fired_here = true;
                    }
                }
                fired_here
            }
            _ => continue,
        };
        if due {
            let doctype = str_of(flow, "document_type");
            let synthetic = json!({
                "doctype": doctype,
                "name": str_of(flow, "name"),
            });
            let _ = execute_flow(
                ctx,
                db,
                registry,
                flow,
                &synthetic,
                "Administrator",
                &json!({}),
            )
            .await;
            // Advance next_run for cron flows.
            if trigger == "Scheduled" {
                if let Ok(cron) = str_of(flow, "cron_expression").parse::<crate::scheduler::Cron>()
                {
                    if let Some(next) = cron.next_after(now) {
                        let mut patch = Document::new();
                        patch.set("next_run", next.format(DATETIME).to_string());
                        let _ = document_service::update_with_options(
                            ctx,
                            db,
                            registry,
                            "Automation Flow",
                            &str_of(flow, "name"),
                            patch,
                            &admin,
                            document_service::SaveOptions {
                                ignore_permissions: true,
                                ..Default::default()
                            },
                        )
                        .await;
                    }
                }
            }
        }
    }
    Ok(())
}

fn parse_date_value(text: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(text, DATETIME)
        .ok()
        .or_else(|| {
            chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
                .ok()
                .map(|d| d.and_hms_opt(0, 0, 0).unwrap())
        })
}
