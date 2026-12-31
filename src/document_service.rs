use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime};
use loco_rs::app::AppContext;
use sea_orm::{
    ConnectionTrait, DbBackend, QueryResult, Statement, TransactionSession, TransactionTrait, Value,
};
use sea_orm_turso::{TursoConnection, TursoTransaction};
use serde_json::{json, Map, Value as Json};

use crate::doctype::{quote_ident, table_name, DocField, DocType, DocTypeRegistry, Document};
use crate::error::{EngineError, EngineResult};
use crate::naming::{self, now_str};
use crate::permissions::{self, Action, UserContext};
use crate::{audit, shares, user_permissions};

const MAX_RETRIES: usize = 8;
const DEFAULT_LIMIT: i64 = 20;
const MAX_LIMIT: i64 = 500;

#[derive(Debug, Clone)]
pub struct ListOptions {
    pub limit_start: i64,
    pub limit: i64,
    pub order_by: String,
    pub fields: Vec<String>,
    pub filters: Json,
}

impl Default for ListOptions {
    fn default() -> Self {
        Self {
            limit_start: 0,
            limit: DEFAULT_LIMIT,
            order_by: String::new(),
            fields: Vec::new(),
            filters: Json::Null,
        }
    }
}

impl ListOptions {
    pub fn from_query(query: &HashMap<String, String>) -> EngineResult<Self> {
        let mut options = Self::default();
        if let Some(value) = query.get("limit_start") {
            options.limit_start = value.trim().parse().unwrap_or(0).max(0);
        }
        if let Some(value) = query
            .get("limit_page_length")
            .or_else(|| query.get("limit"))
        {
            options.limit = value.trim().parse().unwrap_or(DEFAULT_LIMIT);
        }
        if let Some(value) = query.get("order_by") {
            options.order_by = value.clone();
        }
        if let Some(value) = query.get("fields") {
            options.fields = parse_fields(value);
        }
        if let Some(raw) = query.get("filters") {
            let raw = raw.trim();
            if !raw.is_empty() {
                options.filters = serde_json::from_str(raw).map_err(|err| {
                    EngineError::Validation(format!("Invalid filters parameter: {err}"))
                })?;
            }
        }
        Ok(options)
    }
}

fn parse_fields(raw: &str) -> Vec<String> {
    if let Ok(Json::Array(items)) = serde_json::from_str::<Json>(raw) {
        return items
            .iter()
            .filter_map(Json::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    raw.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn meta(registry: &DocTypeRegistry, name: &str) -> EngineResult<DocType> {
    registry
        .get(name)
        .ok_or_else(|| EngineError::NotFound(format!("DocType '{name}' not found")))
}

async fn backoff(attempt: usize) {
    // Synced-replica lock windows (sync apply vs local writes) can last
    // seconds; local MVCC conflicts clear in milliseconds. Span both.
    tokio::time::sleep(Duration::from_millis((50 * (attempt as u64 + 1)).min(500))).await;
}

/// Begin a transaction, retrying transient lock contention (synced
/// replicas report "database is locked" while the sync thread applies
/// remote changes — begin() sits outside the create/update retry loops).
async fn begin_retry(db: &TursoConnection) -> EngineResult<TursoTransaction> {
    let mut attempt = 0usize;
    loop {
        match db.begin().await {
            Ok(tx) => return Ok(tx),
            Err(err) => {
                let err = EngineError::from(err);
                attempt += 1;
                if !err.is_retryable() || attempt >= MAX_RETRIES {
                    return Err(err);
                }
                backoff(attempt).await;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Write operations
// ---------------------------------------------------------------------------

/// Create with DocType Event hooks (`before_insert`/`before_save`, then
/// `after_insert` + `on_update` after commit) — the engine-level entry point
/// every caller (REST, `frappe.client.*`, MCP, imports, scheduler) shares,
/// mirroring Frappe's hooks-inside-`Document` behavior. Naming still happens
/// inside the transaction (after `before_save`), so hooks see client-supplied
/// names only — aligning that timing is tracked in the audit checklist.
/// Frappe `Custom Field.validate` (subset): the fieldname must not clash
/// with an existing (standard or custom) field on the target DocType, and
/// `insert_after` must name an existing field (or "append").
fn validate_custom_field(registry: &DocTypeRegistry, doc: &Document) -> EngineResult<()> {
    let Some(dt_name) = doc.get_str("dt").filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let Some(target) = registry.get(dt_name) else {
        return Ok(()); // the Link existence check reports unknown DocTypes
    };
    let fieldname = doc.get_str("fieldname").unwrap_or("");
    if !fieldname.is_empty() && target.fields.iter().any(|f| f.fieldname == fieldname) {
        return Err(EngineError::Validation(format!(
            "A field with the name {fieldname} already exists in {dt_name}"
        )));
    }
    if let Some(insert_after) = doc.get_str("insert_after") {
        if !insert_after.is_empty()
            && insert_after != "append"
            && !target.fields.iter().any(|f| f.fieldname == insert_after)
        {
            let label = doc.get_str("label").unwrap_or(fieldname);
            return Err(EngineError::Validation(format!(
                "Insert After field '{insert_after}' mentioned in Custom Field '{fieldname}', with label '{label}', does not exist"
            )));
        }
    }
    Ok(())
}

/// Custom Field / Property Setter writes change every consumer's Meta, so
/// rebuild the merged registry right after the write commits (Frappe
/// merges these rows at every meta load).
/// Rule lists (notifications, webhooks, automation flows, assignment
/// rules) are cached briefly by their dispatchers; drop the cached
/// entries when a rule document itself is written through the public
/// create/update/delete wrappers.
fn invalidate_rule_cache(ctx: &AppContext, doctype: &str) {
    if matches!(
        doctype,
        "Notification" | "Webhook" | "Automation Flow" | "Assignment Rule"
    ) {
        crate::cache::invalidate_doctype(ctx, doctype);
    }
}

async fn maybe_reload_registry(ctx: &AppContext, dt: &DocType) {
    if dt.name.eq_ignore_ascii_case("Custom Field")
        || dt.name.eq_ignore_ascii_case("Property Setter")
    {
        if let Err(err) = crate::initializers::doctype::reload_registry(ctx).await {
            tracing::warn!(error = %err, "registry reload failed after customization write");
        }
    }
}

pub async fn create(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    doc: Document,
    user: &UserContext,
) -> EngineResult<Document> {
    create_with_options(
        ctx,
        db,
        registry,
        doctype,
        doc,
        user,
        SaveOptions::default(),
    )
    .await
}

pub async fn create_with_options(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    mut doc: Document,
    user: &UserContext,
    options: SaveOptions,
) -> EngineResult<Document> {
    let dt = meta(registry, doctype)?;
    if dt.istable {
        return Err(EngineError::Validation(format!(
            "'{}' is a child table; save it through its parent document",
            dt.name
        )));
    }
    ensure_not_virtual(&dt)?;
    if dt.name.eq_ignore_ascii_case("Custom Field") {
        validate_custom_field(registry, &doc)?;
    }
    crate::scripts::before(ctx, &dt.name, "before_insert", &mut doc)?;
    // before_save runs inside create_in_tx after naming (Frappe order).
    let result =
        create_no_hooks_with_options(Some(ctx), db, registry, doctype, doc, user, options).await?;
    crate::scripts::after(ctx, &dt.name, "after_insert", &result);
    crate::scripts::after(ctx, &dt.name, "on_update", &result);
    if dt.name.eq_ignore_ascii_case("Server Script") {
        if let Err(err) = crate::scripts::reload(ctx).await {
            tracing::warn!(error = %err, "server script reload failed after create");
        }
    }
    maybe_reload_registry(ctx, &dt).await;
    invalidate_rule_cache(ctx, &dt.name);
    let doc_json = result.as_json();
    Box::pin(crate::notifications::on_event(
        ctx,
        db,
        registry,
        &dt.name,
        "New",
        &doc_json,
        &user.email,
    ))
    .await;
    if let Err(err) = crate::assignments::apply(ctx, db, registry, &dt.name, &doc_json).await {
        tracing::warn!("assignment rules failed after create: {err}");
    }
    Ok(result)
}

/// Create without DocType Event hooks — for internal system writes (audit
/// logs) that must not recursively trigger user scripts.
pub async fn create_no_hooks(
    ctx: Option<&AppContext>,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    doc: Document,
    user: &UserContext,
) -> EngineResult<Document> {
    create_no_hooks_with_options(
        ctx,
        db,
        registry,
        doctype,
        doc,
        user,
        SaveOptions::default(),
    )
    .await
}

/// Fast path for engine-generated system rows (audit/activity/access
/// logs): naming + direct insert in one transaction, skipping
/// validation, hooks, versioning, and permission machinery. Audit
/// writes happen on *every* user write, so routing them through the
/// full create path roughly doubled write cost. Fields are
/// engine-controlled strings, so skipping validation is safe here —
/// this helper is deliberately not exposed to user documents.
pub async fn insert_system_doc(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    doc: Document,
    actor: &str,
) -> EngineResult<String> {
    let dt = meta(registry, doctype)?;
    let mut last: Option<EngineError> = None;
    for attempt in 0..MAX_RETRIES {
        let tx = begin_retry(db).await?;
        let mut data = Map::new();
        for (key, value) in &doc.data {
            if is_standard_property(key) {
                continue;
            }
            if dt.field(key).is_some() {
                data.insert(key.clone(), value.clone());
            }
        }
        let name = match naming::make_name(&tx, &dt, &mut data).await {
            Ok(name) => name,
            Err(err) => {
                let _ = tx.rollback().await;
                if err.is_retryable() && attempt + 1 < MAX_RETRIES {
                    last = Some(err);
                    backoff(attempt).await;
                    continue;
                }
                return Err(err);
            }
        };
        let now = now_str();
        let owner = data
            .get("user")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(actor)
            .to_string();
        data.insert("doctype".to_string(), Json::String(dt.name.clone()));
        data.insert("name".to_string(), Json::String(name.clone()));
        data.insert("creation".to_string(), Json::String(now.clone()));
        data.insert("modified".to_string(), Json::String(now.clone()));
        data.insert("modified_by".to_string(), Json::String(owner.clone()));
        data.insert("owner".to_string(), Json::String(owner));
        data.insert("docstatus".to_string(), json!(0));
        data.insert("idx".to_string(), json!(0));
        match insert_row(&tx, &dt, &data).await {
            Ok(()) => match tx.commit().await {
                Ok(()) => return Ok(name),
                Err(err) => {
                    let err = EngineError::from(err);
                    if err.is_retryable() && attempt + 1 < MAX_RETRIES {
                        last = Some(err);
                        backoff(attempt).await;
                        continue;
                    }
                    return Err(err);
                }
            },
            Err(err) => {
                let _ = tx.rollback().await;
                if err.is_retryable() && attempt + 1 < MAX_RETRIES {
                    last = Some(err);
                    backoff(attempt).await;
                    continue;
                }
                return Err(err);
            }
        }
    }
    Err(last.unwrap_or_else(|| EngineError::Validation("Could not save the document".into())))
}

pub async fn create_no_hooks_with_options(
    ctx: Option<&AppContext>,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    doc: Document,
    user: &UserContext,
    options: SaveOptions,
) -> EngineResult<Document> {
    let dt = meta(registry, doctype)?;
    if dt.istable {
        return Err(EngineError::Validation(format!(
            "'{}' is a child table; save it through its parent document",
            dt.name
        )));
    }
    ensure_not_virtual(&dt)?;
    let mut last: Option<EngineError> = None;
    for attempt in 0..MAX_RETRIES {
        let tx = begin_retry(db).await?;
        match create_in_tx(ctx, &tx, registry, &dt, &doc, user, &options).await {
            Ok(result) => match tx.commit().await {
                Ok(()) => {
                    let action = if result.get("amended_from").is_some() {
                        "Amend"
                    } else {
                        "Create"
                    };
                    audit::record(
                        db,
                        registry,
                        &user.email,
                        action,
                        &dt.name,
                        result.name().unwrap_or(""),
                        "",
                    )
                    .await;
                    return Ok(result);
                }
                Err(err) => {
                    let err = EngineError::from(err);
                    if err.is_retryable() && attempt + 1 < MAX_RETRIES {
                        last = Some(err);
                        backoff(attempt).await;
                        continue;
                    }
                    return Err(err);
                }
            },
            Err(err) => {
                let _ = tx.rollback().await;
                if err.is_retryable() && attempt + 1 < MAX_RETRIES {
                    last = Some(err);
                    backoff(attempt).await;
                    continue;
                }
                return Err(err);
            }
        }
    }
    Err(last.unwrap_or_else(|| EngineError::Validation("Could not save the document".into())))
}

async fn create_in_tx(
    ctx: Option<&AppContext>,
    tx: &TursoTransaction,
    registry: &DocTypeRegistry,
    dt: &DocType,
    doc: &Document,
    user: &UserContext,
    options: &SaveOptions,
) -> EngineResult<Document> {
    if !options.ignore_permissions {
        permissions::check(dt, user, Action::Create, 0, None).map_err(EngineError::Permission)?;
    }

    let requested = doc
        .name()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(name) = &requested {
        validate_name(name)?;
    }

    let mut data = Map::new();
    for (key, value) in &doc.data {
        if is_standard_property(key) {
            continue;
        }
        if key == "amended_from" {
            data.insert(key.clone(), value.clone());
            continue;
        }
        if dt.field(key).is_some() {
            data.insert(key.clone(), value.clone());
        }
    }
    apply_defaults(dt, &mut data, user);

    let name = match requested {
        Some(name) => name,
        None => naming::make_name(tx, dt, &mut data).await?,
    };
    let mut name = name.trim().to_string();
    if name.is_empty() {
        return Err(EngineError::Validation("Document name is empty".into()));
    }

    // Frappe order: naming happens between before_insert (caller wrapper)
    // and before_save/validate (here, inside the transaction).
    if let Some(ctx) = ctx {
        data.insert("name".to_string(), Json::String(name.clone()));
        let mut hook_doc = Document::from_value(Json::Object(data.clone()));
        crate::scripts::before(ctx, &dt.name, "before_save", &mut hook_doc)?;
        if let Some(hook_name) = hook_doc
            .name()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            validate_name(&hook_name)?;
            name = hook_name;
        }
        data = hook_doc.data;
    }

    let now = now_str();
    data.insert("doctype".to_string(), Json::String(dt.name.clone()));
    data.insert("name".to_string(), Json::String(name.clone()));
    data.insert("creation".to_string(), Json::String(now.clone()));
    data.insert("modified".to_string(), Json::String(now.clone()));
    data.insert("modified_by".to_string(), Json::String(user.email.clone()));
    data.insert("owner".to_string(), Json::String(user.email.clone()));
    data.insert("docstatus".to_string(), json!(0));
    data.insert("idx".to_string(), json!(0));
    if dt.track_seen {
        data.insert(
            "_seen".to_string(),
            Json::String(json!([user.email.clone()]).to_string()),
        );
    }

    validate_and_coerce(tx, registry, dt, &mut data, Some(&name), options).await?;
    if !user.is_admin() && !options.ignore_permissions {
        user_permissions::check(tx, dt, &user.email, &data).await?;
    }
    insert_row(tx, dt, &data).await?;
    rebuild_tree(tx, dt).await?;
    save_children(tx, registry, dt, &mut data, user, &now, options).await?;

    write_version(
        tx,
        &dt.name,
        &name,
        "create",
        user,
        json!({ "added": [[dt.name, name.clone()]] }),
    )
    .await?;

    // The stored map holds encrypted Password values; decrypt for the
    // caller (reads via fetch_full/json_from_col already decrypt).
    for field in dt.data_fields() {
        if field.fieldtype.as_str() == "Password" {
            if let Some(Json::String(s)) = data.get(&field.fieldname).cloned() {
                let plain = decrypt_if_password(field, s);
                data.insert(field.fieldname.clone(), Json::String(plain));
            }
        }
    }
    Ok(Document::from(data))
}

pub async fn update(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    name: &str,
    patch: Document,
    user: &UserContext,
) -> EngineResult<Document> {
    update_with_options(
        ctx,
        db,
        registry,
        doctype,
        name,
        patch,
        user,
        SaveOptions::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn update_with_options(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    name: &str,
    mut patch: Document,
    user: &UserContext,
    options: SaveOptions,
) -> EngineResult<Document> {
    let dt = meta(registry, doctype)?;
    ensure_not_virtual(&dt)?;
    crate::scripts::before_update(ctx, db, registry, doctype, name, &mut patch, user).await?;
    if dt.issingle {
        let saved = save_single(db, registry, &dt, patch, user, &options).await?;
        crate::scripts::after(ctx, &dt.name, "on_update", &saved);
        if dt.name.eq_ignore_ascii_case("Server Script") {
            if let Err(err) = crate::scripts::reload(ctx).await {
                tracing::warn!(error = %err, "server script reload failed after single save");
            }
        }
        maybe_reload_registry(ctx, &dt).await;
        let doc_json = saved.as_json();
        Box::pin(crate::notifications::on_event(
            ctx,
            db,
            registry,
            &dt.name,
            "Save",
            &doc_json,
            &user.email,
        ))
        .await;
        if let Err(err) = crate::assignments::apply(ctx, db, registry, &dt.name, &doc_json).await {
            tracing::warn!("assignment rules failed after single save: {err}");
        }
        return Ok(saved);
    }
    if dt.istable {
        return Err(EngineError::Validation(format!(
            "'{}' is a child table; edit it through its parent document",
            dt.name
        )));
    }

    let mut last: Option<EngineError> = None;
    for attempt in 0..MAX_RETRIES {
        let tx = begin_retry(db).await?;
        let result = update_in_tx(&tx, registry, &dt, name, &patch, user, &options).await;
        match result {
            Ok(()) => match tx.commit().await {
                Ok(()) => {
                    // The write already committed; re-reading under the
                    // caller's permissions would 403 trusted callers
                    // (ignore_permissions imports, web forms) who may
                    // write but cannot read.
                    let saved = if options.ignore_permissions {
                        get_unchecked(db, registry, doctype, name).await?
                    } else {
                        get(db, registry, doctype, name, user).await?
                    };
                    audit::record(db, registry, &user.email, "Update", &dt.name, name, "").await;
                    crate::scripts::after(ctx, &dt.name, "on_update", &saved);
                    if dt.name.eq_ignore_ascii_case("Server Script") {
                        if let Err(err) = crate::scripts::reload(ctx).await {
                            tracing::warn!(error = %err, "server script reload failed after update");
                        }
                    }
                    maybe_reload_registry(ctx, &dt).await;
                    invalidate_rule_cache(ctx, &dt.name);
                    let doc_json = saved.as_json();
                    Box::pin(crate::notifications::on_event(
                        ctx,
                        db,
                        registry,
                        &dt.name,
                        "Save",
                        &doc_json,
                        &user.email,
                    ))
                    .await;
                    if let Err(err) =
                        crate::assignments::apply(ctx, db, registry, &dt.name, &doc_json).await
                    {
                        tracing::warn!("assignment rules failed after update: {err}");
                    }
                    return Ok(saved);
                }
                Err(err) => {
                    let err = EngineError::from(err);
                    if err.is_retryable() && attempt + 1 < MAX_RETRIES {
                        last = Some(err);
                        backoff(attempt).await;
                        continue;
                    }
                    return Err(err);
                }
            },
            Err(err) => {
                let _ = tx.rollback().await;
                if err.is_retryable() && attempt + 1 < MAX_RETRIES {
                    last = Some(err);
                    backoff(attempt).await;
                    continue;
                }
                return Err(err);
            }
        }
    }
    Err(last.unwrap_or_else(|| EngineError::Validation("Could not save the document".into())))
}

/// Frappe `check_if_latest` parity: when the caller supplies the `modified`
/// timestamp its copy was loaded with, it must still match the database.
/// Partial updates without `modified` skip the check (Frappe's v2 PATCH
/// loads fresh server-side, so it can never mismatch — same outcome).
fn check_modified(
    current: Option<&str>,
    patch: &Document,
    dt: &DocType,
    name: &str,
) -> EngineResult<()> {
    let Some(supplied) = patch
        .get("modified")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(());
    };
    let Some(current) = current.filter(|s| !s.trim().is_empty()) else {
        return Ok(());
    };
    if supplied != current {
        return Err(EngineError::TimestampMismatch(format!(
            "Error: {name} ({}) has been modified after you have opened it. \
             Please refresh to get the latest document.",
            dt.name
        )));
    }
    Ok(())
}

async fn update_in_tx(
    tx: &TursoTransaction,
    registry: &DocTypeRegistry,
    dt: &DocType,
    name: &str,
    patch: &Document,
    user: &UserContext,
    options: &SaveOptions,
) -> EngineResult<()> {
    let old = fetch_full(tx, dt, name)
        .await?
        .ok_or_else(|| EngineError::NotFound(format!("{} {} not found", dt.name, name)))?;
    let owner = map_str(&old, "owner");
    let role_write = permissions::check(dt, user, Action::Write, 0, Some(&owner)).is_ok();
    if !options.ignore_permissions
        && !role_write
        && !shares::can_write(tx, &dt.name, name, user).await?
    {
        return Err(EngineError::Permission(format!(
            "Not permitted to write {}",
            dt.name
        )));
    }

    let docstatus = map_i64(&old, "docstatus");
    if docstatus == 2 {
        return Err(EngineError::Validation(
            "Cancelled documents cannot be modified".into(),
        ));
    }
    check_modified(
        old.get("modified").and_then(|v| v.as_str()),
        patch,
        dt,
        name,
    )?;

    let mut data = old.clone();
    let mut touched_tables: Vec<String> = Vec::new();

    for (key, value) in &patch.data {
        if is_standard_property(key) || key == "amended_from" {
            continue;
        }
        let Some(field) = dt.field(key) else { continue };
        // Read-only fields keep their stored value on update (Frappe
        // excludes them from the save; changes are silently ignored).
        if field.read_only {
            continue;
        }
        // A doc share grants full write at permlevel 0 only.
        let allowed = if role_write {
            permissions::can_write_field(dt, user, Some(&owner), field)
        } else {
            field.permlevel == 0
        };
        if !allowed {
            return Err(EngineError::Permission(format!(
                "Not permitted to edit {}",
                field.label_or_name()
            )));
        }
        if field.is_table() {
            touched_tables.push(key.clone());
        }
        if docstatus == 1 && !field.allow_on_submit {
            if field.is_table() {
                return Err(EngineError::Validation(format!(
                    "Cannot change {} after submit",
                    field.label_or_name()
                )));
            }
            if !loose_eq(data.get(key), Some(value)) {
                return Err(EngineError::Validation(format!(
                    "Cannot change {} after submit",
                    field.label_or_name()
                )));
            }
        }
        if field.set_only_once
            && data.get(key).map(|v| !is_empty_value(v)).unwrap_or(false)
            && !is_empty_value(value)
            && !loose_eq(data.get(key), Some(value))
        {
            return Err(EngineError::Validation(format!(
                "{} can only be set once",
                field.label_or_name()
            )));
        }
        if is_empty_value(value) {
            data.remove(key);
        } else {
            data.insert(key.clone(), value.clone());
        }
    }

    let now = now_str();
    data.insert("modified".to_string(), Json::String(now.clone()));
    data.insert("modified_by".to_string(), Json::String(user.email.clone()));

    if dt.track_seen {
        // Frappe reset_seen on save: _seen restarts at the saving user.
        data.insert(
            "_seen".to_string(),
            Json::String(json!([user.email.clone()]).to_string()),
        );
    }
    validate_and_coerce(tx, registry, dt, &mut data, Some(name), options).await?;
    if !user.is_admin() {
        user_permissions::check(tx, dt, &user.email, &data).await?;
    }
    update_row(tx, dt, name, &data).await?;
    rebuild_tree(tx, dt).await?;

    if !touched_tables.is_empty() {
        save_children_fields(
            tx,
            registry,
            dt,
            &mut data,
            user,
            &now,
            &touched_tables,
            options,
        )
        .await?;
    }

    let mut changes: Vec<Json> = Vec::new();
    for field in dt.data_fields() {
        // Password values (decrypted in memory) must never land in
        // version history at rest.
        if field.fieldtype.as_str() == "Password" {
            continue;
        }
        let old_value = old.get(&field.fieldname);
        let new_value = data.get(&field.fieldname);
        if !loose_eq(old_value, new_value) {
            changes.push(json!([
                field.fieldname,
                old_value.cloned().unwrap_or(Json::Null),
                new_value.cloned().unwrap_or(Json::Null)
            ]));
        }
    }
    if !changes.is_empty() {
        write_version(
            tx,
            &dt.name,
            name,
            "update",
            user,
            json!({ "changed": changes }),
        )
        .await?;
    }

    Ok(())
}

pub async fn save_single(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    dt: &DocType,
    patch: Document,
    user: &UserContext,
    options: &SaveOptions,
) -> EngineResult<Document> {
    if !dt.issingle {
        return Err(EngineError::Validation(format!(
            "{} is not a Single DocType",
            dt.name
        )));
    }

    let mut last: Option<EngineError> = None;
    for attempt in 0..MAX_RETRIES {
        let tx = begin_retry(db).await?;
        let result = save_single_in_tx(&tx, registry, dt, &patch, user, options).await;
        match result {
            Ok(()) => match tx.commit().await {
                Ok(()) => {
                    let saved = get_single(db, registry, dt, user).await?;
                    audit::record(db, registry, &user.email, "Update", &dt.name, &dt.name, "")
                        .await;
                    return Ok(saved);
                }
                Err(err) => {
                    let err = EngineError::from(err);
                    if err.is_retryable() && attempt + 1 < MAX_RETRIES {
                        last = Some(err);
                        backoff(attempt).await;
                        continue;
                    }
                    return Err(err);
                }
            },
            Err(err) => {
                let _ = tx.rollback().await;
                if err.is_retryable() && attempt + 1 < MAX_RETRIES {
                    last = Some(err);
                    backoff(attempt).await;
                    continue;
                }
                return Err(err);
            }
        }
    }
    Err(last.unwrap_or_else(|| EngineError::Validation("Could not save the document".into())))
}

async fn save_single_in_tx(
    tx: &TursoTransaction,
    registry: &DocTypeRegistry,
    dt: &DocType,
    patch: &Document,
    user: &UserContext,
    options: &SaveOptions,
) -> EngineResult<()> {
    if !options.ignore_permissions {
        permissions::check(dt, user, Action::Write, 0, None).map_err(EngineError::Permission)?;
    }

    let mut data = Map::new();
    data.insert("doctype".to_string(), Json::String(dt.name.clone()));
    data.insert("name".to_string(), Json::String(dt.name.clone()));
    apply_defaults(dt, &mut data, user);

    let rows = tx
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"fieldname\", \"value\" FROM \"tabSingles\" WHERE \"doctype\" = ?",
            [Value::String(Some(dt.name.clone()))],
        ))
        .await?;
    for row in &rows {
        let Some(fieldname) = col_string(row, "fieldname") else {
            continue;
        };
        let Some(field) = dt.field(&fieldname) else {
            continue;
        };
        if let Some(value) = col_string(row, "value") {
            data.insert(fieldname, coerce_from_text(field, &value));
        }
    }

    check_modified(
        data.get("modified").and_then(|v| v.as_str()),
        patch,
        dt,
        &dt.name,
    )?;

    for (key, value) in &patch.data {
        if is_standard_property(key) {
            continue;
        }
        if dt.field(key).map(|f| !f.read_only).unwrap_or(false) {
            if is_empty_value(value) {
                data.remove(key);
            } else {
                data.insert(key.clone(), value.clone());
            }
        }
    }

    validate_and_coerce(tx, registry, dt, &mut data, None, options).await?;

    // Child tables on a Single: same child save path as normal documents
    // (deletes existing parent rows, re-inserts with idx order).
    let now = now_str();
    save_children(tx, registry, dt, &mut data, user, &now, options).await?;

    for field in dt.data_fields() {
        if field.is_virtual {
            continue;
        }
        let Some(value) = data.get(&field.fieldname) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        tx.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO \"tabSingles\" (\"doctype\", \"fieldname\", \"value\") VALUES (?, ?, ?) \
             ON CONFLICT(\"doctype\", \"fieldname\") DO UPDATE SET \"value\" = excluded.\"value\"",
            [
                Value::String(Some(dt.name.clone())),
                Value::String(Some(field.fieldname.clone())),
                Value::String(Some(as_text(value))),
            ],
        ))
        .await?;
    }

    write_version(
        tx,
        &dt.name,
        &dt.name,
        "save",
        user,
        json!({ "changed": [[dt.name, dt.name]] }),
    )
    .await?;
    Ok(())
}

pub async fn delete(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    name: &str,
    user: &UserContext,
    force: bool,
) -> EngineResult<()> {
    let dt = meta(registry, doctype)?;
    if dt.issingle {
        return Err(EngineError::Validation(
            "Single DocTypes cannot be deleted".into(),
        ));
    }
    ensure_not_virtual(&dt)?;
    let full = fetch_full(db, &dt, name)
        .await?
        .ok_or_else(|| EngineError::NotFound(format!("{} {} not found", dt.name, name)))?;
    let mut existing = Document::from_value(Json::Object(full));
    crate::scripts::before(ctx, &dt.name, "on_trash", &mut existing)?;

    let mut last: Option<EngineError> = None;
    for attempt in 0..MAX_RETRIES {
        let tx = begin_retry(db).await?;
        let result = delete_in_tx(&tx, registry, &dt, name, user, force).await;
        match result {
            Ok(()) => match tx.commit().await {
                Ok(()) => {
                    audit::record(db, registry, &user.email, "Delete", &dt.name, name, "").await;
                    invalidate_rule_cache(ctx, &dt.name);
                    if dt.name.eq_ignore_ascii_case("Server Script") {
                        if let Err(err) = crate::scripts::reload(ctx).await {
                            tracing::warn!(error = %err, "server script reload failed after delete");
                        }
                    }
                    maybe_reload_registry(ctx, &dt).await;
                    let doc_json = existing.as_json();
                    Box::pin(crate::notifications::on_event(
                        ctx,
                        db,
                        registry,
                        &dt.name,
                        "Delete",
                        &doc_json,
                        &user.email,
                    ))
                    .await;
                    return Ok(());
                }
                Err(err) => {
                    let err = EngineError::from(err);
                    if err.is_retryable() && attempt + 1 < MAX_RETRIES {
                        last = Some(err);
                        backoff(attempt).await;
                        continue;
                    }
                    return Err(err);
                }
            },
            Err(err) => {
                let _ = tx.rollback().await;
                if err.is_retryable() && attempt + 1 < MAX_RETRIES {
                    last = Some(err);
                    backoff(attempt).await;
                    continue;
                }
                return Err(err);
            }
        }
    }
    Err(last.unwrap_or_else(|| EngineError::Validation("Could not delete the document".into())))
}

/// Count live references to a document across every Link/Dynamic Link
/// field (excluding the document's own child rows, which delete with it).
async fn count_references(
    tx: &TursoTransaction,
    registry: &DocTypeRegistry,
    dt: &DocType,
    name: &str,
) -> EngineResult<Vec<(String, i64)>> {
    let mut out: Vec<(String, i64)> = Vec::new();
    for other in registry.list() {
        for field in &other.fields {
            let ftype = field.fieldtype.as_str();
            let is_link = ftype == "Link" && field.options.trim() == dt.name;
            let is_dyn = ftype == "Dynamic Link" && !field.options.trim().is_empty();
            if !is_link && !is_dyn {
                continue;
            }
            let mut clause = format!("{} = ?", quote_ident(&field.fieldname));
            let mut values = vec![Value::String(Some(name.to_string()))];
            if is_dyn {
                clause.push_str(&format!(" AND {} = ?", quote_ident(field.options.trim())));
                values.push(Value::String(Some(dt.name.clone())));
            }
            if other.name == dt.name && !other.istable {
                clause.push_str(" AND \"name\" <> ?");
                values.push(Value::String(Some(name.to_string())));
            }
            if other.istable {
                clause.push_str(" AND NOT (\"parent\" = ? AND \"parenttype\" = ?)");
                values.push(Value::String(Some(name.to_string())));
                values.push(Value::String(Some(dt.name.clone())));
            }
            let row = tx
                .query_one_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    format!(
                        "SELECT COUNT(*) AS total FROM {} WHERE {}",
                        quote_ident(&table_name(&other.name)),
                        clause
                    ),
                    values,
                ))
                .await?;
            let n = row
                .and_then(|r| r.try_get::<i64>("", "total").ok())
                .unwrap_or(0);
            if n > 0 {
                out.push((other.name.clone(), n));
            }
        }
    }
    Ok(out)
}

/// Frappe nested-set maintenance (`frappe.utils.nestedset`): recompute
/// `lft`/`rgt` for the whole tree from the parent field inside the
/// writing transaction. Frappe updates only the affected subtree; a
/// full rebuild is O(n) per write and keeps the invariants (contiguous
/// 1..2n bounds, parents strictly containing children) trivially
/// correct at v1 volumes.
async fn rebuild_tree(tx: &TursoTransaction, dt: &DocType) -> EngineResult<()> {
    if !dt.is_tree {
        return Ok(());
    }
    let Some(parent_field) = dt.tree_parent_field() else {
        return Ok(());
    };
    let rows = tx
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            format!(
                "SELECT \"name\", {} FROM {} ORDER BY \"creation\" ASC, \"name\" ASC",
                quote_ident(&parent_field),
                quote_ident(&dt.table())
            ),
            Vec::<Value>::new(),
        ))
        .await?;
    let mut ids: Vec<String> = Vec::new();
    let mut known: HashSet<String> = HashSet::new();
    for row in &rows {
        if let Some(name) = col_string(row, "name") {
            if known.insert(name.clone()) {
                ids.push(name);
            }
        }
    }
    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    let mut roots: Vec<String> = Vec::new();
    for row in &rows {
        let Some(name) = col_string(row, "name") else {
            continue;
        };
        let parent = col_string(row, &parent_field).unwrap_or_default();
        if parent.is_empty() || parent == name || !known.contains(&parent) {
            roots.push(name);
        } else {
            children.entry(parent).or_default().push(name);
        }
    }
    let mut bounds: HashMap<String, (i64, i64)> = HashMap::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut counter: i64 = 1;
    for root in &roots {
        assign_tree_bounds(root, &children, &mut bounds, &mut counter, &mut visited);
    }
    for id in &ids {
        if !visited.contains(id) {
            assign_tree_bounds(id, &children, &mut bounds, &mut counter, &mut visited);
        }
    }
    for (name, (lft, rgt)) in &bounds {
        tx.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            format!(
                "UPDATE {} SET \"lft\" = ?, \"rgt\" = ? WHERE \"name\" = ?",
                quote_ident(&dt.table())
            ),
            [
                Value::BigInt(Some(*lft)),
                Value::BigInt(Some(*rgt)),
                Value::String(Some(name.clone())),
            ],
        ))
        .await?;
    }
    Ok(())
}

fn assign_tree_bounds(
    id: &str,
    children: &HashMap<String, Vec<String>>,
    bounds: &mut HashMap<String, (i64, i64)>,
    counter: &mut i64,
    visited: &mut HashSet<String>,
) {
    if !visited.insert(id.to_string()) {
        return;
    }
    let lft = *counter;
    *counter += 1;
    if let Some(kids) = children.get(id) {
        for kid in kids.clone() {
            assign_tree_bounds(&kid, children, bounds, counter, visited);
        }
    }
    let rgt = *counter;
    *counter += 1;
    bounds.insert(id.to_string(), (lft, rgt));
}

async fn delete_in_tx(
    tx: &TursoTransaction,
    registry: &DocTypeRegistry,
    dt: &DocType,
    name: &str,
    user: &UserContext,
    force: bool,
) -> EngineResult<()> {
    let old = fetch_full(tx, dt, name)
        .await?
        .ok_or_else(|| EngineError::NotFound(format!("{} {} not found", dt.name, name)))?;
    let owner = map_str(&old, "owner");
    permissions::check(dt, user, Action::Delete, 0, Some(&owner))
        .map_err(EngineError::Permission)?;
    if !user.is_admin() {
        user_permissions::check(tx, dt, &user.email, &old).await?;
    }

    if map_i64(&old, "docstatus") != 0 {
        return Err(EngineError::Validation(
            "Only draft documents can be deleted; cancel this document first".into(),
        ));
    }

    // Frappe delete_doc parity: refuse while other documents link here
    // (LinkExistsError) unless force is set.
    if !force {
        let refs = count_references(tx, registry, dt, name).await?;
        if !refs.is_empty() {
            let total: i64 = refs.iter().map(|(_, n)| *n).sum();
            let summary = refs
                .iter()
                .map(|(d, n)| format!("{d} ({n})"))
                .collect::<Vec<_>>()
                .join(", ");
            let dt_name = &dt.name;
            return Err(EngineError::LinkExists(format!(
                "Cannot delete {name} ({dt_name}): linked from {total} record(s) [{summary}]"
            )));
        }
    }

    for field in dt.table_fields() {
        if !field.options.trim().is_empty() {
            delete_children(tx, field.options.trim(), name).await?;
        }
    }

    tx.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        format!(
            "DELETE FROM {} WHERE \"name\" = ?",
            quote_ident(&dt.table())
        ),
        [Value::String(Some(name.to_string()))],
    ))
    .await?;
    rebuild_tree(tx, dt).await?;

    for (sql, values) in [
        (
            "DELETE FROM \"tabVersion\" WHERE \"ref_doctype\" = ? AND \"docname\" = ?",
            vec![
                Value::String(Some(dt.name.clone())),
                Value::String(Some(name.to_string())),
            ],
        ),
        (
            "DELETE FROM \"tabComment\" WHERE \"reference_doctype\" = ? AND \"reference_name\" = ?",
            vec![
                Value::String(Some(dt.name.clone())),
                Value::String(Some(name.to_string())),
            ],
        ),
        (
            "DELETE FROM \"__doktype_doc_share\" WHERE \"share_doctype\" = ? AND \"doc_name\" = ?",
            vec![
                Value::String(Some(dt.name.clone())),
                Value::String(Some(name.to_string())),
            ],
        ),
        (
            "DELETE FROM \"tabFile\" WHERE \"attached_to_doctype\" = ? AND \"attached_to_name\" = ?",
            vec![
                Value::String(Some(dt.name.clone())),
                Value::String(Some(name.to_string())),
            ],
        ),
    ] {
        tx.execute_raw(Statement::from_sql_and_values(DbBackend::Sqlite, sql.to_string(), values))
            .await?;
    }
    crate::naming::revert_series_if_last(tx, dt, &old, name).await?;

    write_version(
        tx,
        &dt.name,
        name,
        "delete",
        user,
        json!({ "removed": [[dt.name, name]] }),
    )
    .await?;
    Ok(())
}

pub async fn submit(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    name: &str,
    user: &UserContext,
) -> EngineResult<Document> {
    set_docstatus(ctx, db, registry, doctype, name, &SUBMIT_STEP, user).await
}

pub async fn cancel(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    name: &str,
    user: &UserContext,
) -> EngineResult<Document> {
    set_docstatus(ctx, db, registry, doctype, name, &CANCEL_STEP, user).await
}

struct DocstatusStep {
    target: i64,
    action: Action,
    label: &'static str,
}

const SUBMIT_STEP: DocstatusStep = DocstatusStep {
    target: 1,
    action: Action::Submit,
    label: "submit",
};
const CANCEL_STEP: DocstatusStep = DocstatusStep {
    target: 2,
    action: Action::Cancel,
    label: "cancel",
};

async fn set_docstatus(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    name: &str,
    step: &DocstatusStep,
    user: &UserContext,
) -> EngineResult<Document> {
    let dt = meta(registry, doctype)?;
    ensure_not_virtual(&dt)?;
    if !dt.is_submittable {
        return Err(EngineError::Validation(format!(
            "{} is not a submittable DocType",
            dt.name
        )));
    }
    // DocType Event veto hooks (mutations to the fetched copy are not
    // persisted by the docstatus transition itself, matching the previous
    // controller-level behavior).
    let mut existing = get(db, registry, doctype, name, user).await?;
    let before_event = if step.target == 1 {
        "before_submit"
    } else {
        "before_cancel"
    };
    crate::scripts::before(ctx, &dt.name, before_event, &mut existing)?;

    let mut last: Option<EngineError> = None;
    for attempt in 0..MAX_RETRIES {
        let tx = begin_retry(db).await?;
        let result =
            set_docstatus_in_tx(&tx, &dt, name, step.target, step.action, step.label, user).await;
        match result {
            Ok(()) => match tx.commit().await {
                Ok(()) => {
                    let saved = get(db, registry, doctype, name, user).await?;
                    let action = if step.target == 1 { "Submit" } else { "Cancel" };
                    audit::record(db, registry, &user.email, action, &dt.name, name, "").await;
                    crate::scripts::after(
                        ctx,
                        &dt.name,
                        if step.target == 1 {
                            "on_submit"
                        } else {
                            "on_cancel"
                        },
                        &saved,
                    );
                    let doc_json = saved.as_json();
                    Box::pin(crate::notifications::on_event(
                        ctx,
                        db,
                        registry,
                        &dt.name,
                        if step.target == 1 { "Submit" } else { "Cancel" },
                        &doc_json,
                        &user.email,
                    ))
                    .await;
                    return Ok(saved);
                }
                Err(err) => {
                    let err = EngineError::from(err);
                    if err.is_retryable() && attempt + 1 < MAX_RETRIES {
                        last = Some(err);
                        backoff(attempt).await;
                        continue;
                    }
                    return Err(err);
                }
            },
            Err(err) => {
                let _ = tx.rollback().await;
                if err.is_retryable() && attempt + 1 < MAX_RETRIES {
                    last = Some(err);
                    backoff(attempt).await;
                    continue;
                }
                return Err(err);
            }
        }
    }
    Err(last.unwrap_or_else(|| EngineError::Validation("Could not update the document".into())))
}

async fn set_docstatus_in_tx(
    tx: &TursoTransaction,
    dt: &DocType,
    name: &str,
    target: i64,
    action: Action,
    label: &str,
    user: &UserContext,
) -> EngineResult<()> {
    let old = fetch_full(tx, dt, name)
        .await?
        .ok_or_else(|| EngineError::NotFound(format!("{} {} not found", dt.name, name)))?;
    let owner = map_str(&old, "owner");
    permissions::check(dt, user, action, 0, Some(&owner)).map_err(EngineError::Permission)?;

    let current = map_i64(&old, "docstatus");
    let expected = if target == 1 { 0 } else { 1 };
    if current != expected {
        return Err(EngineError::Validation(format!(
            "Cannot {label} {} {} in its current state",
            dt.name, name
        )));
    }

    let now = now_str();
    tx.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        format!(
            "UPDATE {} SET \"docstatus\" = ?, \"modified\" = ?, \"modified_by\" = ? WHERE \"name\" = ?",
            quote_ident(&dt.table())
        ),
        [
            Value::BigInt(Some(target)),
            Value::String(Some(now)),
            Value::String(Some(user.email.clone())),
            Value::String(Some(name.to_string())),
        ],
    ))
    .await?;

    write_version(
        tx,
        &dt.name,
        name,
        label,
        user,
        json!({ "changed": [[dt.name, name, "docstatus", current, target]] }),
    )
    .await?;
    Ok(())
}

pub async fn amend(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    name: &str,
    user: &UserContext,
) -> EngineResult<Document> {
    let dt = meta(registry, doctype)?;
    ensure_not_virtual(&dt)?;
    if !dt.is_submittable {
        return Err(EngineError::Validation(format!(
            "{} is not a submittable DocType",
            dt.name
        )));
    }

    let full = fetch_full(db, &dt, name)
        .await?
        .ok_or_else(|| EngineError::NotFound(format!("{} {} not found", dt.name, name)))?;
    let owner = map_str(&full, "owner");
    permissions::check(&dt, user, Action::Amend, 0, Some(&owner))
        .map_err(EngineError::Permission)?;
    if map_i64(&full, "docstatus") != 2 {
        return Err(EngineError::Validation(
            "Only cancelled documents can be amended".into(),
        ));
    }

    let mut data = Map::new();
    for field in dt.data_fields() {
        if field.no_copy || field.is_virtual {
            continue;
        }
        if let Some(value) = full.get(&field.fieldname) {
            data.insert(field.fieldname.clone(), value.clone());
        }
    }
    for field in dt.table_fields() {
        if field.no_copy {
            continue;
        }
        if let Some(child) = registry.get(field.options.trim()) {
            let rows = load_child_rows(db, &child, name, &field.fieldname, None, None).await?;
            let mut copied = Vec::new();
            for row in rows {
                let Json::Object(mut map) = row else { continue };
                map.remove("name");
                map.remove("idx");
                map.remove("parent");
                map.remove("parenttype");
                map.remove("parentfield");
                map.remove("docstatus");
                map.remove("doctype");
                for key in map.keys().cloned().collect::<Vec<_>>() {
                    if child.field(&key).map(|f| f.no_copy).unwrap_or(false) {
                        map.remove(&key);
                    }
                }
                copied.push(Json::Object(map));
            }
            data.insert(field.fieldname.clone(), Json::Array(copied));
        }
    }
    data.insert("amended_from".to_string(), Json::String(name.to_string()));

    let created = create(ctx, db, registry, doctype, Document::from(data), user).await?;
    if let Some(new_name) = created.name().map(str::to_string) {
        let options = ListOptions {
            filters: json!([
                ["attached_to_doctype", "=", dt.name],
                ["attached_to_name", "=", name]
            ]),
            fields: vec!["*".to_string()],
            limit: 500,
            ..Default::default()
        };
        if let Ok((files, _)) = list(db, registry, "File", user, &options).await {
            for mut file_doc in files {
                if let Json::Object(ref mut map) = file_doc {
                    for key in [
                        "name",
                        "owner",
                        "creation",
                        "modified",
                        "modified_by",
                        "docstatus",
                        "idx",
                    ] {
                        map.remove(key);
                    }
                    map.insert(
                        "attached_to_name".to_string(),
                        Json::String(new_name.clone()),
                    );
                }
                let _ = create(
                    ctx,
                    db,
                    registry,
                    "File",
                    Document::from_value(file_doc),
                    user,
                )
                .await;
            }
        }
    }
    Ok(created)
}

pub async fn rename(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    name: &str,
    new_name: &str,
    user: &UserContext,
) -> EngineResult<Document> {
    let dt = meta(registry, doctype)?;
    ensure_not_virtual(&dt)?;
    if !dt.allow_rename {
        return Err(EngineError::Validation(format!(
            "Renaming {} is not allowed",
            dt.name
        )));
    }
    let new_name = new_name.trim();
    validate_name(new_name)?;
    if new_name == name {
        return get(db, registry, doctype, name, user).await;
    }

    let mut last: Option<EngineError> = None;
    for attempt in 0..MAX_RETRIES {
        let tx = begin_retry(db).await?;
        let result = rename_in_tx(&tx, registry, &dt, name, new_name, user).await;
        match result {
            Ok(()) => match tx.commit().await {
                Ok(()) => {
                    let saved = get(db, registry, doctype, new_name, user).await?;
                    audit::record(db, registry, &user.email, "Rename", &dt.name, new_name, "")
                        .await;
                    return Ok(saved);
                }
                Err(err) => {
                    let err = EngineError::from(err);
                    if err.is_retryable() && attempt + 1 < MAX_RETRIES {
                        last = Some(err);
                        backoff(attempt).await;
                        continue;
                    }
                    return Err(err);
                }
            },
            Err(err) => {
                let _ = tx.rollback().await;
                if err.is_retryable() && attempt + 1 < MAX_RETRIES {
                    last = Some(err);
                    backoff(attempt).await;
                    continue;
                }
                return Err(err);
            }
        }
    }
    Err(last.unwrap_or_else(|| EngineError::Validation("Could not rename the document".into())))
}

async fn rename_in_tx(
    tx: &TursoTransaction,
    registry: &DocTypeRegistry,
    dt: &DocType,
    name: &str,
    new_name: &str,
    user: &UserContext,
) -> EngineResult<()> {
    let old = fetch_full(tx, dt, name)
        .await?
        .ok_or_else(|| EngineError::NotFound(format!("{} {} not found", dt.name, name)))?;
    let owner = map_str(&old, "owner");
    permissions::check(dt, user, Action::Write, 0, Some(&owner))
        .map_err(EngineError::Permission)?;

    if fetch_full(tx, dt, new_name).await?.is_some() {
        return Err(EngineError::Validation(format!(
            "{} {} already exists",
            dt.name, new_name
        )));
    }

    let now = now_str();
    tx.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        format!(
            "UPDATE {} SET \"name\" = ?, \"modified\" = ?, \"modified_by\" = ? WHERE \"name\" = ?",
            quote_ident(&dt.table())
        ),
        [
            Value::String(Some(new_name.to_string())),
            Value::String(Some(now)),
            Value::String(Some(user.email.clone())),
            Value::String(Some(name.to_string())),
        ],
    ))
    .await?;

    for field in dt.table_fields() {
        if field.options.trim().is_empty() {
            continue;
        }
        tx.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            format!(
                "UPDATE {} SET \"parent\" = ? WHERE \"parenttype\" = ? AND \"parent\" = ?",
                quote_ident(&table_name(field.options.trim()))
            ),
            [
                Value::String(Some(new_name.to_string())),
                Value::String(Some(dt.name.clone())),
                Value::String(Some(name.to_string())),
            ],
        ))
        .await?;
    }

    tx.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "UPDATE \"tabVersion\" SET \"docname\" = ? WHERE \"ref_doctype\" = ? AND \"docname\" = ?",
        [
            Value::String(Some(new_name.to_string())),
            Value::String(Some(dt.name.clone())),
            Value::String(Some(name.to_string())),
        ],
    ))
    .await?;

    // Frappe rename_doc parity: cascade the new name to every Link /
    // Dynamic Link field in every DocType, plus loose references.
    for other in registry.list() {
        for field in &other.fields {
            let ftype = field.fieldtype.as_str();
            let target_table = quote_ident(&table_name(&other.name));
            if ftype == "Link" && field.options.trim() == dt.name {
                tx.execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    format!(
                        "UPDATE {} SET {} = ? WHERE {} = ?",
                        target_table,
                        quote_ident(&field.fieldname),
                        quote_ident(&field.fieldname)
                    ),
                    [
                        Value::String(Some(new_name.to_string())),
                        Value::String(Some(name.to_string())),
                    ],
                ))
                .await?;
            } else if ftype == "Dynamic Link" && !field.options.trim().is_empty() {
                tx.execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    format!(
                        "UPDATE {} SET {} = ? WHERE {} = ? AND {} = ?",
                        target_table,
                        quote_ident(&field.fieldname),
                        quote_ident(&field.fieldname),
                        quote_ident(field.options.trim())
                    ),
                    [
                        Value::String(Some(new_name.to_string())),
                        Value::String(Some(name.to_string())),
                        Value::String(Some(dt.name.clone())),
                    ],
                ))
                .await?;
            }
        }
    }
    for (sql, values) in [
        (
            "UPDATE \"__doktype_doc_share\" SET \"doc_name\" = ? WHERE \"share_doctype\" = ? AND \"doc_name\" = ?",
            vec![
                Value::String(Some(new_name.to_string())),
                Value::String(Some(dt.name.clone())),
                Value::String(Some(name.to_string())),
            ],
        ),
        (
            "UPDATE \"tabComment\" SET \"reference_name\" = ? WHERE \"reference_doctype\" = ? AND \"reference_name\" = ?",
            vec![
                Value::String(Some(new_name.to_string())),
                Value::String(Some(dt.name.clone())),
                Value::String(Some(name.to_string())),
            ],
        ),
        (
            "UPDATE \"tabFile\" SET \"attached_to_name\" = ? WHERE \"attached_to_doctype\" = ? AND \"attached_to_name\" = ?",
            vec![
                Value::String(Some(new_name.to_string())),
                Value::String(Some(dt.name.clone())),
                Value::String(Some(name.to_string())),
            ],
        ),
        (
            "UPDATE \"__doktype_user_permission\" SET \"for_value\" = ? WHERE \"allow\" = ? AND \"for_value\" = ?",
            vec![
                Value::String(Some(new_name.to_string())),
                Value::String(Some(dt.name.clone())),
                Value::String(Some(name.to_string())),
            ],
        ),
    ] {
        tx.execute_raw(Statement::from_sql_and_values(DbBackend::Sqlite, sql.to_string(), values))
            .await?;
    }

    write_version(
        tx,
        &dt.name,
        new_name,
        "rename",
        user,
        json!({ "changed": [[dt.name, "name", name, new_name]] }),
    )
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Read operations
// ---------------------------------------------------------------------------

pub async fn get(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    name: &str,
    user: &UserContext,
) -> EngineResult<Document> {
    get_with_ctx(db, registry, doctype, name, user, None).await
}

/// Frappe `track_seen` `add_seen`: stamp the current user into `_seen`
/// (a JSON array stored in the standard `_seen` column).
async fn record_seen(db: &TursoConnection, dt: &DocType, name: &str, user: &UserContext) {
    let rows = match db
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            format!(
                "SELECT \"_seen\" FROM {} WHERE \"name\" = ? LIMIT 1",
                quote_ident(&dt.table())
            ),
            [Value::String(Some(name.to_string()))],
        ))
        .await
    {
        Ok(rows) => rows,
        Err(_) => return,
    };
    let Some(row) = rows.first() else {
        return;
    };
    let current = col_string(row, "_seen").unwrap_or_default();
    let mut seen: Vec<String> = serde_json::from_str(&current).unwrap_or_default();
    if seen.iter().any(|u| u == &user.email) {
        return;
    }
    seen.push(user.email.clone());
    let _ = db
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            format!(
                "UPDATE {} SET \"_seen\" = ? WHERE \"name\" = ?",
                quote_ident(&dt.table())
            ),
            [
                Value::String(Some(
                    serde_json::to_string(&seen).unwrap_or_else(|_| "[]".to_string()),
                )),
                Value::String(Some(name.to_string())),
            ],
        ))
        .await;
}

/// Frappe `track_views`: record a View Log row on HTTP document loads
/// (best-effort; internal `get()` callers without a script context are
/// not user "views").
async fn record_view_log(db: &TursoConnection, dt: &DocType, name: &str, user: &UserContext) {
    let now = now_str();
    let _ = db
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO \"tabView Log\" (\"name\", \"viewed_by\", \"reference_doctype\", \"reference_name\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, 0)",
            [
                Value::String(Some(naming::hash_name())),
                Value::String(Some(user.email.clone())),
                Value::String(Some(dt.name.clone())),
                Value::String(Some(name.to_string())),
                Value::String(Some(user.email.clone())),
                Value::String(Some(now.clone())),
                Value::String(Some(now.clone())),
                Value::String(Some(user.email.clone())),
            ],
        ))
        .await;
}

/// Like `get`, but with an optional script context so virtual DocTypes
/// can resolve through their Server Script providers. HTTP-facing
/// callers pass `Some(ctx)`; internal callers use `get`.
pub async fn get_with_ctx(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    name: &str,
    user: &UserContext,
    ctx: Option<&AppContext>,
) -> EngineResult<Document> {
    let dt = meta(registry, doctype)?;
    if dt.is_virtual {
        return get_virtual(ctx, &dt, name, user);
    }
    if dt.issingle {
        return get_single(db, registry, &dt, user).await;
    }

    let data = fetch_full(db, &dt, name)
        .await?
        .ok_or_else(|| EngineError::NotFound(format!("{} {} not found", dt.name, name)))?;
    let owner = data.get("owner").and_then(Json::as_str).map(str::to_string);
    // Frappe always lets a user read their own User document, even when the
    // row was inserted by an administrator.
    let self_user = dt.name.eq_ignore_ascii_case("User") && name.eq_ignore_ascii_case(&user.email);
    let role_read =
        self_user || permissions::check(&dt, user, Action::Read, 0, owner.as_deref()).is_ok();
    let shared = !role_read && shares::can_read(db, &dt.name, name, user).await?;
    if !role_read && !shared {
        return Err(EngineError::Permission(format!(
            "Not permitted to read {}",
            dt.name
        )));
    }
    if !user.is_admin() {
        user_permissions::check(db, &dt, &user.email, &data).await?;
    }

    // A share (or one's own User row) reads the document as stored, without
    // permlevel masking.
    let view_user;
    let view_user = if shared || self_user {
        view_user = {
            let mut elevated = user.clone();
            elevated.is_admin = true;
            elevated
        };
        &view_user
    } else {
        user
    };

    let mut doc = masked_document(&dt, &data, view_user, owner.as_deref());
    let children = load_children(db, registry, &dt, name, owner.as_deref(), view_user).await?;
    for (key, value) in children {
        doc.data.insert(key, value);
    }
    if ctx.is_some() && dt.track_views {
        record_view_log(db, &dt, name, user).await;
    }
    if ctx.is_some() && dt.track_seen {
        record_seen(db, &dt, name, user).await;
    }
    Ok(doc)
}

/// Load a document with no permission checks — internal trusted path used
/// after the caller has independently authorized the operation (e.g. the
/// print endpoint's Read-or-Print gate, mirroring Frappe's
/// `validate_print_permission`). Children load with an elevated view.
pub async fn get_unchecked(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    name: &str,
) -> EngineResult<Document> {
    let dt = meta(registry, doctype)?;
    if dt.issingle {
        return Err(EngineError::Permission(format!(
            "Print-only access is not supported for Single DocType {}",
            dt.name
        )));
    }
    if dt.is_virtual {
        return Err(EngineError::Permission(format!(
            "Virtual DocType {} cannot be loaded without a script context",
            dt.name
        )));
    }
    let data = fetch_full(db, &dt, name)
        .await?
        .ok_or_else(|| EngineError::NotFound(format!("{} {} not found", dt.name, name)))?;
    let owner = data.get("owner").and_then(Json::as_str).map(str::to_string);
    let view_user = UserContext {
        email: "Administrator".to_string(),
        roles: Vec::new(),
        is_admin: true,
    };
    let mut doc = masked_document(&dt, &data, &view_user, owner.as_deref());
    let children = load_children(db, registry, &dt, name, owner.as_deref(), &view_user).await?;
    for (key, value) in children {
        doc.data.insert(key, value);
    }
    Ok(doc)
}

async fn get_single(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    dt: &DocType,
    user: &UserContext,
) -> EngineResult<Document> {
    permissions::check(dt, user, Action::Read, 0, None).map_err(EngineError::Permission)?;

    let mut data = Map::new();
    data.insert("doctype".to_string(), Json::String(dt.name.clone()));
    data.insert("name".to_string(), Json::String(dt.name.clone()));
    apply_defaults(dt, &mut data, user);

    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"fieldname\", \"value\" FROM \"tabSingles\" WHERE \"doctype\" = ?",
            [Value::String(Some(dt.name.clone()))],
        ))
        .await?;
    for row in &rows {
        let Some(fieldname) = col_string(row, "fieldname") else {
            continue;
        };
        let Some(field) = dt.field(&fieldname) else {
            continue;
        };
        if let Some(value) = col_string(row, "value") {
            data.insert(fieldname, coerce_from_text(field, &value));
        }
    }
    // Child tables on a Single (e.g. Portal Settings menu) live in their own
    // tables keyed by parent = the Single's name.
    let children = load_children(db, registry, dt, &dt.name, None, user).await?;
    for (fieldname, value) in children {
        data.insert(fieldname, value);
    }
    Ok(masked_document(dt, &data, user, None))
}

/// Virtual DocTypes have no table: documents come from Server Script
/// providers (`virtual_get_list`/`virtual_get_doc`) and writes are
/// rejected — the Frappe controller contract, with QuickJS standing in
/// for the controller class.
fn ensure_not_virtual(dt: &DocType) -> EngineResult<()> {
    if dt.is_virtual {
        return Err(EngineError::Validation(format!(
            "{} is a virtual DocType; its documents are provided by Server Scripts and are read-only",
            dt.name
        )));
    }
    Ok(())
}

fn virtual_ctx<'a>(ctx: Option<&'a AppContext>, dt: &DocType) -> EngineResult<&'a AppContext> {
    ctx.ok_or_else(|| {
        EngineError::Validation(format!(
            "{} is a virtual DocType; this call needs a script context",
            dt.name
        ))
    })
}

/// Mask + permlevel-filter one provider row object for the caller.
fn virtual_row(dt: &DocType, user: &UserContext, value: Json, fields: &[String]) -> Option<Json> {
    let Json::Object(map) = value else {
        return None;
    };
    let owner = map.get("owner").and_then(Json::as_str).map(str::to_string);
    let masked = masked_document(dt, &map, user, owner.as_deref()).as_json();
    let Json::Object(mut out) = masked else {
        return None;
    };
    if !fields.is_empty() && !fields.iter().any(|f| f == "*") {
        out.retain(|k, _| fields.iter().any(|f| f == k));
    }
    Some(Json::Object(out))
}

async fn list_virtual(
    ctx: Option<&AppContext>,
    dt: &DocType,
    user: &UserContext,
    options: &ListOptions,
) -> EngineResult<(Vec<Json>, i64)> {
    if !user.is_admin() && !permissions::can_read(dt, user) {
        return Err(EngineError::Permission(format!(
            "Not permitted to read {}",
            dt.name
        )));
    }
    let ctx = virtual_ctx(ctx, dt)?;
    let limit = if options.limit <= 0 {
        DEFAULT_LIMIT
    } else {
        options.limit.min(MAX_LIMIT)
    };
    let start = options.limit_start.max(0);
    let args = json!({
        "doctype": dt.name,
        "filters": options.filters,
        "fields": options.fields,
        "order_by": options.order_by,
        "start": start,
        "limit_start": start,
        "page_length": limit,
        "limit": limit,
        "user": user.email,
    });
    let result = crate::scripts::virtual_get_list(ctx, &dt.name, &user.email, &args)?;
    let (rows_in, total) = match result {
        Some(Json::Array(rows)) => {
            let total = rows.len() as i64;
            (rows, total)
        }
        Some(Json::Object(obj)) => {
            let rows = match obj.get("data") {
                Some(Json::Array(rows)) => rows.clone(),
                _ => Vec::new(),
            };
            let total = obj
                .get("total")
                .and_then(Json::as_i64)
                .unwrap_or(rows.len() as i64);
            (rows, total)
        }
        _ => (Vec::new(), 0),
    };
    let docs: Vec<Json> = rows_in
        .into_iter()
        .filter_map(|row| virtual_row(dt, user, row, &options.fields))
        .collect();
    Ok((docs, total))
}

fn get_virtual(
    ctx: Option<&AppContext>,
    dt: &DocType,
    name: &str,
    user: &UserContext,
) -> EngineResult<Document> {
    if !user.is_admin() && !permissions::can_read(dt, user) {
        return Err(EngineError::Permission(format!(
            "Not permitted to read {}",
            dt.name
        )));
    }
    let ctx = virtual_ctx(ctx, dt)?;
    match crate::scripts::virtual_get_doc(ctx, &dt.name, &user.email, name)? {
        Some(Json::Object(mut map)) => {
            map.entry("name".to_string())
                .or_insert_with(|| Json::String(name.to_string()));
            map.entry("doctype".to_string())
                .or_insert_with(|| Json::String(dt.name.clone()));
            let owner = map.get("owner").and_then(Json::as_str).map(str::to_string);
            Ok(masked_document(dt, &map, user, owner.as_deref()))
        }
        Some(_) => Err(EngineError::Validation(format!(
            "virtual_get_doc for {} must return an object",
            dt.name
        ))),
        None => Err(EngineError::NotFound(format!(
            "{} {} not found",
            dt.name, name
        ))),
    }
}

pub async fn list(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    user: &UserContext,
    options: &ListOptions,
) -> EngineResult<(Vec<Json>, i64)> {
    list_with_ctx(db, registry, doctype, user, options, None).await
}

/// List with an optional script context: HTTP-facing callers pass
/// `Some(ctx)` so `permission_query_conditions` Server Scripts can AND a
/// SQL fragment into the query (Frappe app-hook parity). Internal callers
/// (scheduler, mail, bundle export, ...) pass `None` and stay unfiltered.
pub async fn list_with_ctx(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    user: &UserContext,
    options: &ListOptions,
    ctx: Option<&AppContext>,
) -> EngineResult<(Vec<Json>, i64)> {
    let dt = meta(registry, doctype)?;
    if dt.issingle {
        let doc = get_single(db, registry, &dt, user).await?;
        return Ok((vec![doc.as_json()], 1));
    }
    if dt.is_virtual {
        return list_virtual(ctx, &dt, user, options).await;
    }
    let permission_fragment =
        ctx.and_then(|c| crate::scripts::permission_query(c, &dt.name, &user.email));
    let can_read = permissions::can_read(&dt, user);
    if !can_read {
        // Frappe db_query: `select` (or any user permission for this
        // DocType) without `read` yields a shared-docs-only list instead
        // of a hard denial (`only_if_shared` path).
        let can_select = permissions::check(&dt, user, Action::Select, 0, None).is_ok();
        let has_user_perm = !user.is_admin()
            && user_permissions::load(db, &user.email)
                .await?
                .iter()
                .any(|p| p.allow == dt.name || p.applicable_for == dt.name);
        if !can_select && !has_user_perm {
            return Err(EngineError::Permission(format!(
                "Not permitted to read {}",
                dt.name
            )));
        }
        let (mut where_sql, mut values) = build_where(&dt, &options.filters)?;
        let (share_sql, share_values) = shares::list_clause(&dt.name, user);
        where_sql = if where_sql.is_empty() {
            format!("WHERE {share_sql}")
        } else {
            format!("{where_sql} AND {share_sql}")
        };
        values.extend(share_values);
        if let Some(fragment) = &permission_fragment {
            where_sql = if where_sql.is_empty() {
                format!("WHERE ({fragment})")
            } else {
                format!("{where_sql} AND ({fragment})")
            };
        }
        return list_with_where(db, &dt, user, options, where_sql, values, false).await;
    }

    let owner_scope = permissions::read_restricted_to_owner(&dt, user);
    let (mut where_sql, mut values) = build_where(&dt, &options.filters)?;
    if owner_scope {
        // Own documents plus anything shared with the caller.
        let (share_sql, share_values) = shares::list_clause(&dt.name, user);
        if where_sql.is_empty() {
            where_sql = format!("WHERE (\"owner\" = ? OR {share_sql})");
        } else {
            where_sql = format!("{where_sql} AND (\"owner\" = ? OR {share_sql})");
        }
        values.push(Value::String(Some(user.email.clone())));
        values.extend(share_values);
    }
    if let Some(fragment) = &permission_fragment {
        where_sql = if where_sql.is_empty() {
            format!("WHERE ({fragment})")
        } else {
            format!("{where_sql} AND ({fragment})")
        };
    }
    list_with_where(db, &dt, user, options, where_sql, values, owner_scope).await
}

async fn list_with_where(
    db: &TursoConnection,
    dt: &DocType,
    user: &UserContext,
    options: &ListOptions,
    mut where_sql: String,
    mut values: Vec<Value>,
    owner_scope: bool,
) -> EngineResult<(Vec<Json>, i64)> {
    if !user.is_admin() {
        let (restriction, restriction_values) =
            user_permissions::restriction(db, dt, &user.email).await?;
        if !restriction.is_empty() {
            where_sql = if where_sql.is_empty() {
                format!("WHERE {restriction}")
            } else {
                format!("{where_sql} AND {restriction}")
            };
            values.extend(restriction_values);
        }
    }

    let count_stmt = Statement::from_sql_and_values(
        DbBackend::Sqlite,
        format!(
            "SELECT COUNT(*) AS \"total\" FROM {}{}",
            quote_ident(&dt.table()),
            where_sql
        ),
        values.clone(),
    );
    let total = db
        .query_one_raw(count_stmt)
        .await?
        .and_then(|row| row.try_get::<i64>("", "total").ok())
        .unwrap_or(0);

    let field_owner = if owner_scope {
        Some(user.email.as_str())
    } else {
        None
    };
    let columns = select_columns(dt, &options.fields, user, field_owner);
    let order = order_clause(dt, &options.order_by);
    let limit = if options.limit <= 0 {
        DEFAULT_LIMIT
    } else {
        options.limit.min(MAX_LIMIT)
    };
    let offset = options.limit_start.max(0);

    let sql = format!(
        "SELECT {} FROM {} {} ORDER BY {} LIMIT ? OFFSET ?",
        columns
            .iter()
            .map(|c| quote_ident(c))
            .collect::<Vec<_>>()
            .join(", "),
        quote_ident(&dt.table()),
        where_sql,
        order
    );
    values.push(Value::BigInt(Some(limit)));
    values.push(Value::BigInt(Some(offset)));

    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            sql,
            values,
        ))
        .await?;

    let docs: Vec<Json> = rows
        .iter()
        .map(|row| row_to_list_json(dt, row, &columns))
        .collect();
    Ok((docs, total))
}

pub async fn versions(
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    name: &str,
    user: &UserContext,
) -> EngineResult<Vec<Json>> {
    let dt = meta(registry, doctype)?;
    let full = fetch_full(db, &dt, name)
        .await?
        .ok_or_else(|| EngineError::NotFound(format!("{} {} not found", dt.name, name)))?;
    let owner = map_str(&full, "owner");
    permissions::check(&dt, user, Action::Read, 0, Some(&owner))
        .map_err(EngineError::Permission)?;

    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"name\", \"owner\", \"creation\", \"data\" FROM \"tabVersion\" \
             WHERE \"ref_doctype\" = ? AND \"docname\" = ? ORDER BY \"creation\" DESC LIMIT 50",
            [
                Value::String(Some(dt.name.clone())),
                Value::String(Some(name.to_string())),
            ],
        ))
        .await?;

    Ok(rows
        .iter()
        .map(|row| {
            let data = col_string(row, "data")
                .map(|raw| serde_json::from_str::<Json>(&raw).unwrap_or(Json::String(raw)))
                .unwrap_or(Json::Null);
            json!({
                "name": col_string(row, "name"),
                "owner": col_string(row, "owner"),
                "creation": col_string(row, "creation"),
                "data": data,
            })
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Validation, coercion and defaults
// ---------------------------------------------------------------------------

fn is_standard_property(key: &str) -> bool {
    matches!(
        key,
        "doctype"
            | "name"
            | "creation"
            | "modified"
            | "modified_by"
            | "owner"
            | "docstatus"
            | "idx"
            | "parent"
            | "parenttype"
            | "parentfield"
            | "_user_tags"
            | "_comments"
            | "_assign"
            | "_liked_by"
            | "_seen"
    )
}

fn is_standard_field(name: &str) -> bool {
    matches!(
        name,
        "name" | "creation" | "modified" | "modified_by" | "owner" | "docstatus" | "idx"
    )
}

fn validate_name(name: &str) -> EngineResult<()> {
    if name.is_empty() {
        return Err(EngineError::Validation(
            "Document name cannot be empty".into(),
        ));
    }
    if name.trim() != name {
        return Err(EngineError::Validation(
            "Document name cannot start or end with spaces".into(),
        ));
    }
    if name.chars().count() > 140 {
        return Err(EngineError::Validation(
            "Document name is too long (max 140 characters)".into(),
        ));
    }
    if name
        .chars()
        .any(|c| c.is_control() || c == '/' || c == '\\')
    {
        return Err(EngineError::Validation(
            "Document name contains invalid characters".into(),
        ));
    }
    Ok(())
}

fn apply_defaults(dt: &DocType, data: &mut Map<String, Json>, user: &UserContext) {
    for field in dt.fields.iter() {
        if !field.is_data() || field.is_virtual {
            continue;
        }
        let has_value = data
            .get(&field.fieldname)
            .map(|v| !is_empty_value(v))
            .unwrap_or(false);
        if has_value {
            continue;
        }
        let mut value: Option<Json> = None;
        if let Some(default) = &field.default {
            match default {
                Json::String(s) if s == "__user" => {
                    value = Some(Json::String(user.email.clone()));
                }
                Json::String(s) if s.is_empty() => {}
                Json::Null => {}
                other => value = Some(other.clone()),
            }
        }
        if value.is_none() && field.fieldname == "naming_series" && !dt.naming_series.is_empty() {
            value = Some(Json::String(dt.naming_series.clone()));
        }
        if value.is_none() && field.is_check() {
            value = Some(json!(0));
        }
        if let Some(value) = value {
            data.insert(field.fieldname.clone(), value);
        }
    }
}

/// Internal save flags (Frappe's `ignore_permissions` / `ignore_links` /
/// `ignore_mandatory` Document flags). HTTP callers always use the default
/// (all checks on); importers/installers use the `*_with_options` entry
/// points to write across not-yet-imported links.
#[derive(Clone, Copy, Default)]
pub struct SaveOptions {
    pub ignore_permissions: bool,
    pub ignore_links: bool,
    pub ignore_mandatory: bool,
}

/// Field-level storage constraints applied after coercion on every save
/// path (create/update/fetch): declared `length` (VARCHAR(n) parity),
/// numeric `precision` rounding (Currency defaults to 2, Frappe system
/// currency precision), and Password encryption at rest.
fn apply_field_constraints(field: &DocField, value: &mut Json) -> EngineResult<()> {
    if field.length > 0 {
        if let Json::String(s) = value {
            if s.chars().count() as i64 > field.length {
                return Err(EngineError::Validation(format!(
                    "{} cannot be more than {} characters",
                    field.label_or_name(),
                    field.length
                )));
            }
        }
    }
    if matches!(field.fieldtype.as_str(), "Float" | "Currency" | "Percent") {
        let precision = if field.precision > 0 {
            field.precision
        } else if field.fieldtype.as_str() == "Currency" {
            2
        } else {
            0
        };
        if precision > 0 {
            if let Json::Number(n) = value.clone() {
                if let Some(f) = n.as_f64() {
                    let factor = 10f64.powi(precision as i32);
                    let rounded = (f * factor).round() / factor;
                    if let Some(num) = serde_json::Number::from_f64(rounded) {
                        *value = Json::Number(num);
                    }
                }
            }
        }
    }
    if field.fieldtype.as_str() == "Password" {
        if let Json::String(s) = value.clone() {
            if let Some(enc) = crate::password_crypto::encrypt(&s) {
                *value = Json::String(enc);
            }
        }
    }
    Ok(())
}

fn decrypt_if_password(field: &DocField, s: String) -> String {
    if field.fieldtype.as_str() == "Password" {
        crate::password_crypto::decrypt(&s).unwrap_or(s)
    } else {
        s
    }
}

async fn count_attachments(
    tx: &TursoTransaction,
    doctype: &str,
    name: &str,
    exclude: Option<&str>,
) -> EngineResult<i64> {
    let rows = tx
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"name\" FROM \"tabFile\" WHERE \"attached_to_doctype\" = ? AND \"attached_to_name\" = ?",
            [
                Value::String(Some(doctype.to_string())),
                Value::String(Some(name.to_string())),
            ],
        ))
        .await?;
    Ok(rows
        .iter()
        .filter(|row| col_string(row, "name").as_deref() != exclude)
        .count() as i64)
}

async fn validate_and_coerce(
    tx: &TursoTransaction,
    registry: &DocTypeRegistry,
    dt: &DocType,
    data: &mut Map<String, Json>,
    current_name: Option<&str>,
    options: &SaveOptions,
) -> EngineResult<()> {
    crate::assignments::validate_rule(dt, &Document::from(data.clone()))?;
    crate::auto_repeat::validate(registry, dt, &Document::from(data.clone()))?;
    if dt.name == "Print Format" {
        // A format is either Typst (server PDF) or Jinja/HTML (preview +
        // browser print); each needs its own body.
        let kind = data
            .get("print_format_type")
            .and_then(Json::as_str)
            .unwrap_or("Typst");
        if kind.eq_ignore_ascii_case("Jinja") {
            let html = data.get("html").and_then(Json::as_str).unwrap_or("").trim();
            if html.is_empty() {
                return Err(EngineError::Validation(
                    "HTML is required for a Jinja print format".to_string(),
                ));
            }
        } else {
            let template = data
                .get("template")
                .and_then(Json::as_str)
                .unwrap_or("")
                .trim();
            if template.is_empty() {
                return Err(EngineError::Validation(
                    "Typst Template is required for a Typst print format".to_string(),
                ));
            }
        }
    }
    let fields: Vec<DocField> = dt.data_fields().cloned().collect();
    let tables: Vec<DocField> = dt.table_fields().cloned().collect();

    for field in &fields {
        if field.is_virtual {
            continue;
        }
        let Some(raw) = data.get(&field.fieldname).cloned() else {
            continue;
        };
        if is_empty_value(&raw) {
            if field.is_check() {
                data.insert(field.fieldname.clone(), json!(0));
            } else {
                data.remove(&field.fieldname);
            }
            continue;
        }
        let mut coerced = coerce_value(field, &raw)?;
        apply_field_constraints(field, &mut coerced)?;
        data.insert(field.fieldname.clone(), coerced);
    }

    for field in &fields {
        if field.fetch_from.trim().is_empty() {
            continue;
        }
        if field.fetch_if_empty
            && data
                .get(&field.fieldname)
                .map(|v| !is_empty_value(v))
                .unwrap_or(false)
        {
            continue;
        }
        if let Some(value) = fetch_linked_value(tx, registry, dt, data, &field.fetch_from).await? {
            let mut coerced = coerce_value(field, &value)?;
            apply_field_constraints(field, &mut coerced)?;
            data.insert(field.fieldname.clone(), coerced);
        }
    }

    // max_attachments (Frappe validate_attach): File documents count
    // against the target DocType's limit.
    if dt.name == "File" && !options.ignore_mandatory {
        let target_dt_name = data
            .get("attached_to_doctype")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_string();
        let target_name = data
            .get("attached_to_name")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_string();
        if !target_dt_name.is_empty() && !target_name.is_empty() {
            if let Some(target_dt) = registry.get(&target_dt_name) {
                // `make_attachments_public` on the target DocType forces
                // new attachments to be public (Frappe File privacy).
                let public_flag = target_dt
                    .extra
                    .get("make_attachments_public")
                    .and_then(|v| v.as_bool().or_else(|| v.as_i64().map(|n| n != 0)))
                    .unwrap_or(false);
                if public_flag {
                    data.insert("is_private".to_string(), json!(0));
                }
                if target_dt.max_attachments > 0 {
                    let count =
                        count_attachments(tx, &target_dt_name, &target_name, current_name).await?;
                    if count >= target_dt.max_attachments {
                        return Err(EngineError::Validation(format!(
                            "Maximum attachments allowed to {} {} is {}",
                            target_dt_name, target_name, target_dt.max_attachments
                        )));
                    }
                }
            }
        }
    }

    for field in &fields {
        if !field.reqd || options.ignore_mandatory {
            continue;
        }
        // Script Reports carry no SQL query (their `script` method runs
        // instead) and Custom Reports run their reference report; the seed
        // marks `query` mandatory for Query Reports only.
        if dt.name == "Report"
            && field.fieldname == "query"
            && data
                .get("report_type")
                .and_then(Json::as_str)
                .map(|t| {
                    t.eq_ignore_ascii_case("Script Report")
                        || t.eq_ignore_ascii_case("Custom Report")
                })
                .unwrap_or(false)
        {
            continue;
        }
        let missing = data
            .get(&field.fieldname)
            .map(is_empty_value)
            .unwrap_or(true);
        if missing {
            return Err(EngineError::Validation(format!(
                "{} is required",
                field.label_or_name()
            )));
        }
    }

    // Custom Reports (Report.report_type = "Custom Report") transform a
    // reference report: the reference must exist and `json` (the saved
    // {columns, filters} transforms) must be a JSON object when set.
    // Mirrors Frappe's get_reference_report resolution at run time.
    if dt.name == "Report"
        && data
            .get("report_type")
            .and_then(Json::as_str)
            .map(|t| t.eq_ignore_ascii_case("Custom Report"))
            .unwrap_or(false)
    {
        let reference = data
            .get("reference_report")
            .and_then(Json::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if reference.is_empty() {
            return Err(EngineError::Validation(
                "Reference Report is required for a Custom Report".to_string(),
            ));
        }
        if current_name == Some(reference.as_str()) {
            return Err(EngineError::Validation(
                "A Custom Report cannot reference itself".to_string(),
            ));
        }
        let found = tx
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT \"name\" FROM \"tabReport\" WHERE \"name\" = ?",
                [Value::String(Some(reference.clone()))],
            ))
            .await?;
        if found.is_none() {
            return Err(EngineError::Validation(format!(
                "Reference Report {reference} does not exist"
            )));
        }
        if let Some(raw_json) = data.get("json").and_then(Json::as_str) {
            let trimmed = raw_json.trim();
            if !trimmed.is_empty() {
                match serde_json::from_str::<Json>(trimmed) {
                    Ok(Json::Object(_)) => {}
                    _ => {
                        return Err(EngineError::Validation(
                            "Custom Report JSON must be a JSON object".to_string(),
                        ));
                    }
                }
            }
        }
    }

    for field in &tables {
        if !field.reqd || options.ignore_mandatory {
            continue;
        }
        let empty = data
            .get(&field.fieldname)
            .and_then(Json::as_array)
            .map(|rows| rows.is_empty())
            .unwrap_or(true);
        if empty {
            return Err(EngineError::Validation(format!(
                "{} is required",
                field.label_or_name()
            )));
        }
    }

    for field in &fields {
        if !field.unique {
            continue;
        }
        let Some(Json::String(value)) = data.get(&field.fieldname) else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        let mut sql = format!(
            "SELECT 1 FROM {} WHERE {} = ?",
            quote_ident(&dt.table()),
            quote_ident(&field.fieldname)
        );
        let mut values = vec![Value::String(Some(value.clone()))];
        if let Some(name) = current_name {
            sql.push_str(" AND \"name\" <> ?");
            values.push(Value::String(Some(name.to_string())));
        }
        sql.push_str(" LIMIT 1");
        let rows = tx
            .query_all_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                sql,
                values,
            ))
            .await?;
        if !rows.is_empty() {
            return Err(EngineError::Validation(format!(
                "{} '{}' already exists",
                field.label_or_name(),
                value
            )));
        }
    }

    for field in &fields {
        if !field.fieldtype.is_link() || options.ignore_links {
            continue;
        }
        let Some(Json::String(value)) = data.get(&field.fieldname) else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        let target = if field.fieldtype.0 == "Dynamic Link" {
            data.get(&field.options)
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string()
        } else {
            field.options.trim().to_string()
        };
        if target.is_empty() {
            // Dynamic Link with a value but no DocType selected yet.
            return Err(EngineError::Validation(format!(
                "Could not find {}: {}",
                field.label_or_name(),
                value
            )));
        }
        if target.eq_ignore_ascii_case("DocType") {
            // Meta is not stored as documents (tabDocType has no rows);
            // a Link to DocType resolves against the registry itself.
            // This covers Custom Field.dt, Property Setter.doc_type,
            // Report.ref_doctype and friends. "*" is Frappe's wildcard
            // (Client Script ref_doctype) and always resolves.
            if value == "*" || registry.contains(value) {
                continue;
            }
            return Err(EngineError::Validation(format!(
                "Could not find {}: {}",
                field.label_or_name(),
                value
            )));
        }
        let Some(target_dt) = registry.get(&target) else {
            // A Link to a DocType that is not loaded can never resolve;
            // failing loudly beats persisting a dangling reference.
            return Err(EngineError::Validation(format!(
                "Could not find {}: {}",
                field.label_or_name(),
                value
            )));
        };
        if target_dt.is_virtual {
            continue; // provider-backed: no physical table to probe
        }
        if target_dt.issingle {
            // Singles live in tabSingles keyed by doctype; the linked
            // document is the single itself (name == doctype).
            let rows = tx
                .query_all_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "SELECT 1 FROM \"tabSingles\" WHERE \"doctype\" = ? LIMIT 1",
                    [Value::String(Some(target.clone()))],
                ))
                .await?;
            if rows.is_empty() {
                // A Single with nothing stored yet is still a document
                // (Frappe creates it on demand); only reject values
                // that do not name the Single itself.
                if *value != target {
                    return Err(EngineError::Validation(format!(
                        "Could not find {}: {}",
                        field.label_or_name(),
                        value
                    )));
                }
            }
            continue;
        }
        let rows = tx
            .query_all_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                format!(
                    "SELECT 1 FROM {} WHERE \"name\" = ? LIMIT 1",
                    quote_ident(&table_name(&target))
                ),
                [Value::String(Some(value.clone()))],
            ))
            .await?;
        if rows.is_empty() {
            return Err(EngineError::Validation(format!(
                "Could not find {}: {}",
                field.label_or_name(),
                value
            )));
        }
    }

    Ok(())
}

fn coerce_value(field: &DocField, value: &Json) -> EngineResult<Json> {
    let label = field.label_or_name();
    match field.fieldtype.0.as_str() {
        "Check" => Ok(json!(if truthy(value) { 1 } else { 0 })),
        "Int" => {
            let parsed = to_i64(value).ok_or_else(|| {
                EngineError::Validation(format!("{label} must be a whole number"))
            })?;
            if field.non_negative && parsed < 0 {
                return Err(EngineError::Validation(format!(
                    "{label} cannot be negative"
                )));
            }
            Ok(json!(parsed))
        }
        "Float" | "Currency" | "Percent" | "Rating" | "Duration" => {
            let parsed = to_f64(value)
                .ok_or_else(|| EngineError::Validation(format!("{label} must be a number")))?;
            if field.non_negative && parsed < 0.0 {
                return Err(EngineError::Validation(format!(
                    "{label} cannot be negative"
                )));
            }
            Ok(json!(parsed))
        }
        "Date" => Ok(Json::String(normalize_date(&as_text(value), label)?)),
        "Datetime" => Ok(Json::String(normalize_datetime(&as_text(value), label)?)),
        "Time" => Ok(Json::String(normalize_time(&as_text(value), label)?)),
        "Select" => {
            let text = as_text(value);
            let options: Vec<&str> = field
                .options
                .split('\n')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if !options.is_empty() && !options.contains(&text.as_str()) {
                return Err(EngineError::Validation(format!(
                    "{label} must be one of: {}",
                    options.join(", ")
                )));
            }
            Ok(Json::String(text))
        }
        // Geolocation values are JSON text at rest ({lat, lng} or a GeoJSON
        // point); the Desk form posts objects, so stringify them here.
        // Coordinates are range-validated (the Map view drops invalid
        // pins silently, so a bad value here would vanish from the map).
        "Geolocation" => match value {
            Json::String(text) => {
                validate_geolocation_value(text, label)?;
                Ok(Json::String(text.clone()))
            }
            Json::Object(_) | Json::Array(_) => {
                let text = value.to_string();
                validate_geolocation_value(&text, label)?;
                Ok(Json::String(text))
            }
            Json::Null => Ok(Json::Null),
            _ => Err(EngineError::Validation(format!(
                "{label} must be a location object or JSON text"
            ))),
        },
        "JSON" => match value {
            Json::String(text) => {
                serde_json::from_str::<Json>(text)
                    .map_err(|_| EngineError::Validation(format!("{label} is not valid JSON")))?;
                Ok(Json::String(text.clone()))
            }
            other => Ok(Json::String(other.to_string())),
        },
        _ => match value {
            Json::String(text) => Ok(Json::String(text.clone())),
            Json::Number(number) => Ok(Json::String(number.to_string())),
            Json::Bool(flag) => Ok(Json::String(if *flag { "1" } else { "0" }.to_string())),
            Json::Null => Ok(Json::Null),
            other => Err(EngineError::Validation(format!(
                "{label} must be text (got {})",
                if other.is_array() {
                    "a list"
                } else {
                    "an object"
                }
            ))),
        },
    }
}

/// Validates a Geolocation value: `{lat, lng}` (numbers or numeric
/// strings), a GeoJSON Point (`coordinates: [lng, lat]`), a GeoJSON
/// Feature wrapping a Point, or a bare `[lng, lat]` pair, with
/// lat in [-90, 90] and lng in [-180, 180].
fn validate_geolocation_value(text: &str, label: &str) -> EngineResult<()> {
    fn invalid(label: &str) -> EngineError {
        EngineError::Validation(format!(
            "{label} must be a valid location (lat/lng object or GeoJSON point with in-range coordinates)"
        ))
    }
    fn num(value: Option<&Json>) -> Option<f64> {
        match value {
            Some(Json::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
            Some(Json::String(s)) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
            _ => None,
        }
    }
    fn in_range(lat: f64, lng: f64) -> bool {
        (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lng)
    }
    fn point_from_object(obj: &Map<String, Json>) -> Option<(f64, f64)> {
        let lat = num(obj.get("lat").or_else(|| obj.get("latitude")));
        let lng = num(obj
            .get("lng")
            .or_else(|| obj.get("lon"))
            .or_else(|| obj.get("longitude")));
        if let (Some(lat), Some(lng)) = (lat, lng) {
            return Some((lat, lng));
        }
        // GeoJSON: the object itself is a Point, or a Feature whose
        // geometry is one. Coordinates are [lng, lat] (RFC 7946).
        let geometry = match obj.get("geometry") {
            Some(Json::Object(g)) => Some(g),
            _ => Some(obj),
        };
        if let Some(g) = geometry {
            if let Some(Json::Array(coords)) = g.get("coordinates") {
                if coords.len() >= 2 {
                    if let (Some(lat), Some(lng)) = (num(coords.get(1)), num(coords.first())) {
                        return Some((lat, lng));
                    }
                }
            }
        }
        None
    }

    let parsed: Json = serde_json::from_str(text.trim()).map_err(|_| invalid(label))?;
    let point = match &parsed {
        Json::Object(obj) => point_from_object(obj),
        Json::Array(coords) if coords.len() >= 2 => {
            match (num(coords.get(1)), num(coords.first())) {
                (Some(lat), Some(lng)) => Some((lat, lng)),
                _ => None,
            }
        }
        _ => None,
    };
    match point {
        Some((lat, lng)) if in_range(lat, lng) => Ok(()),
        _ => Err(invalid(label)),
    }
}

fn is_empty_value(value: &Json) -> bool {
    match value {
        Json::Null => true,
        Json::String(s) => s.trim().is_empty(),
        _ => false,
    }
}

fn truthy(value: &Json) -> bool {
    match value {
        Json::Bool(flag) => *flag,
        Json::Number(number) => number.as_f64().unwrap_or(0.0) != 0.0,
        Json::String(text) => {
            let text = text.trim().to_ascii_lowercase();
            matches!(text.as_str(), "1" | "true" | "yes" | "on")
        }
        _ => false,
    }
}

fn to_i64(value: &Json) -> Option<i64> {
    match value {
        Json::Number(number) => number.as_i64().or_else(|| {
            number
                .as_f64()
                .filter(|f| f.fract() == 0.0)
                .map(|f| f as i64)
        }),
        Json::String(text) => text.trim().parse::<i64>().ok().or_else(|| {
            text.trim()
                .parse::<f64>()
                .ok()
                .filter(|f| f.fract() == 0.0)
                .map(|f| f as i64)
        }),
        Json::Bool(flag) => Some(if *flag { 1 } else { 0 }),
        _ => None,
    }
}

fn to_f64(value: &Json) -> Option<f64> {
    match value {
        Json::Number(number) => number.as_f64(),
        Json::String(text) => text.trim().replace(',', "").parse::<f64>().ok(),
        Json::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn as_text(value: &Json) -> String {
    match value {
        Json::String(text) => text.clone(),
        Json::Number(number) => number.to_string(),
        Json::Bool(flag) => {
            if *flag {
                "1".to_string()
            } else {
                "0".to_string()
            }
        }
        Json::Null => String::new(),
        other => other.to_string(),
    }
}

fn normalize_date(raw: &str, label: &str) -> EngineResult<String> {
    let raw = raw.trim();
    if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Ok(date.format("%Y-%m-%d").to_string());
    }
    if let Some((date_part, _)) = raw.split_once(['T', ' ']) {
        if let Ok(date) = NaiveDate::parse_from_str(date_part, "%Y-%m-%d") {
            return Ok(date.format("%Y-%m-%d").to_string());
        }
    }
    Err(EngineError::Validation(format!(
        "{label} must be a date (YYYY-MM-DD)"
    )))
}

fn normalize_datetime(raw: &str, label: &str) -> EngineResult<String> {
    let raw = raw.trim();
    for format in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(value) = NaiveDateTime::parse_from_str(raw, format) {
            return Ok(value.format("%Y-%m-%d %H:%M:%S").to_string());
        }
    }
    if let Ok(value) = DateTime::parse_from_rfc3339(raw) {
        return Ok(value.naive_utc().format("%Y-%m-%d %H:%M:%S").to_string());
    }
    if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Ok(format!("{} 00:00:00", date.format("%Y-%m-%d")));
    }
    Err(EngineError::Validation(format!(
        "{label} must be a date and time (YYYY-MM-DD HH:MM:SS)"
    )))
}

fn normalize_time(raw: &str, label: &str) -> EngineResult<String> {
    let raw = raw.trim();
    for format in ["%H:%M:%S%.f", "%H:%M:%S", "%H:%M"] {
        if let Ok(value) = NaiveTime::parse_from_str(raw, format) {
            return Ok(value.format("%H:%M:%S").to_string());
        }
    }
    Err(EngineError::Validation(format!(
        "{label} must be a time (HH:MM:SS)"
    )))
}

fn coerce_from_text(field: &DocField, text: &str) -> Json {
    match field.fieldtype.0.as_str() {
        "Check" => text
            .trim()
            .parse::<i64>()
            .map(|v| json!(if v != 0 { 1 } else { 0 }))
            .unwrap_or(json!(0)),
        "Int" => text
            .trim()
            .parse::<i64>()
            .map(|v| json!(v))
            .unwrap_or_else(|_| Json::String(text.to_string())),
        "Float" | "Currency" | "Percent" | "Rating" | "Duration" => text
            .trim()
            .parse::<f64>()
            .map(|v| json!(v))
            .unwrap_or_else(|_| Json::String(text.to_string())),
        "JSON" => serde_json::from_str(text).unwrap_or_else(|_| Json::String(text.to_string())),
        _ => Json::String(decrypt_if_password(field, text.to_string())),
    }
}

async fn fetch_linked_value(
    tx: &TursoTransaction,
    registry: &DocTypeRegistry,
    dt: &DocType,
    data: &Map<String, Json>,
    fetch_from: &str,
) -> EngineResult<Option<Json>> {
    let Some((link_field, source_field)) = fetch_from.split_once('.') else {
        return Ok(None);
    };
    let link_field = link_field.trim();
    let source_field = source_field
        .trim()
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .trim();
    let Some(link_meta) = dt.field(link_field) else {
        return Ok(None);
    };
    let Some(Json::String(link_value)) = data.get(link_field) else {
        return Ok(None);
    };
    if link_value.is_empty() {
        return Ok(None);
    }
    let target = if link_meta.fieldtype.0 == "Dynamic Link" {
        data.get(&link_meta.options)
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string()
    } else {
        link_meta.options.trim().to_string()
    };
    if target.is_empty() || registry.get(&target).is_none() || source_field.is_empty() {
        return Ok(None);
    }
    let rows = tx
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            format!(
                "SELECT {} FROM {} WHERE \"name\" = ? LIMIT 1",
                quote_ident(source_field),
                quote_ident(&table_name(&target))
            ),
            [Value::String(Some(link_value.clone()))],
        ))
        .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    Ok(col_string(row, source_field)
        .or_else(|| col_i64(row, source_field).map(|v| v.to_string()))
        .map(Json::String))
}

// ---------------------------------------------------------------------------
// SQL builders
// ---------------------------------------------------------------------------

fn json_to_value(field: &DocField, value: &Json) -> Value {
    match value {
        Json::Null => Value::String(None),
        Json::Bool(flag) => Value::BigInt(Some(if *flag { 1 } else { 0 })),
        Json::Number(number) => {
            if field.fieldtype.is_numeric() && !field.is_check() {
                Value::Double(Some(number.as_f64().unwrap_or(0.0)))
            } else {
                Value::BigInt(Some(number.as_i64().unwrap_or(0)))
            }
        }
        Json::String(text) => Value::String(Some(text.clone())),
        other => Value::String(Some(other.to_string())),
    }
}

fn map_str(map: &Map<String, Json>, key: &str) -> String {
    map.get(key)
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string()
}

fn map_i64(map: &Map<String, Json>, key: &str) -> i64 {
    map.get(key).and_then(Json::as_i64).unwrap_or(0)
}

async fn insert_row(
    tx: &TursoTransaction,
    dt: &DocType,
    data: &Map<String, Json>,
) -> EngineResult<()> {
    let mut columns: Vec<&str> = vec![
        "name",
        "creation",
        "modified",
        "modified_by",
        "owner",
        "docstatus",
        "idx",
    ];
    let mut values = vec![
        Value::String(Some(map_str(data, "name"))),
        Value::String(Some(map_str(data, "creation"))),
        Value::String(Some(map_str(data, "modified"))),
        Value::String(Some(map_str(data, "modified_by"))),
        Value::String(Some(map_str(data, "owner"))),
        Value::BigInt(Some(map_i64(data, "docstatus"))),
        Value::BigInt(Some(map_i64(data, "idx"))),
    ];
    if let Some(seen) = data.get("_seen") {
        columns.push("_seen");
        values.push(Value::String(Some(
            seen.as_str()
                .map(|s| s.to_string())
                .unwrap_or_else(|| seen.to_string()),
        )));
    }

    for field in dt.data_fields() {
        if field.is_virtual {
            continue;
        }
        let Some(value) = data.get(&field.fieldname) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        columns.push(field.fieldname.as_str());
        values.push(json_to_value(field, value));
    }

    if dt.is_submittable {
        if let Some(Json::String(amended_from)) = data.get("amended_from") {
            columns.push("amended_from");
            values.push(Value::String(Some(amended_from.clone())));
        }
    }

    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({})",
        quote_ident(&dt.table()),
        columns
            .iter()
            .map(|c| quote_ident(c))
            .collect::<Vec<_>>()
            .join(", "),
        vec!["?"; columns.len()].join(", ")
    );
    tx.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        sql,
        values,
    ))
    .await?;
    Ok(())
}

async fn update_row(
    tx: &TursoTransaction,
    dt: &DocType,
    name: &str,
    data: &Map<String, Json>,
) -> EngineResult<()> {
    let mut assignments: Vec<String> = vec![
        "\"modified\" = ?".to_string(),
        "\"modified_by\" = ?".to_string(),
    ];
    let mut values = vec![
        Value::String(Some(map_str(data, "modified"))),
        Value::String(Some(map_str(data, "modified_by"))),
    ];
    if let Some(seen) = data.get("_seen") {
        assignments.push("\"_seen\" = ?".to_string());
        values.push(Value::String(Some(
            seen.as_str()
                .map(|s| s.to_string())
                .unwrap_or_else(|| seen.to_string()),
        )));
    }

    for field in dt.data_fields() {
        if field.is_virtual {
            continue;
        }
        assignments.push(format!("{} = ?", quote_ident(&field.fieldname)));
        match data.get(&field.fieldname) {
            Some(value) if !value.is_null() => values.push(json_to_value(field, value)),
            _ => values.push(Value::String(None)),
        }
    }
    values.push(Value::String(Some(name.to_string())));

    let sql = format!(
        "UPDATE {} SET {} WHERE \"name\" = ?",
        quote_ident(&dt.table()),
        assignments.join(", ")
    );
    tx.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        sql,
        values,
    ))
    .await?;
    Ok(())
}

async fn save_children(
    tx: &TursoTransaction,
    registry: &DocTypeRegistry,
    dt: &DocType,
    data: &mut Map<String, Json>,
    user: &UserContext,
    now: &str,
    options: &SaveOptions,
) -> EngineResult<()> {
    let tables: Vec<String> = dt.table_fields().map(|f| f.fieldname.clone()).collect();
    save_children_fields(tx, registry, dt, data, user, now, &tables, options).await
}

#[allow(clippy::too_many_arguments)]
async fn save_children_fields(
    tx: &TursoTransaction,
    registry: &DocTypeRegistry,
    dt: &DocType,
    data: &mut Map<String, Json>,
    user: &UserContext,
    now: &str,
    fieldnames: &[String],
    options: &SaveOptions,
) -> EngineResult<()> {
    let parent_name = map_str(data, "name");
    for fieldname in fieldnames {
        let Some(field) = dt.field(fieldname) else {
            continue;
        };
        let Some(value) = data.get(fieldname).cloned() else {
            continue;
        };
        let child_name = field.options.trim();
        let child = registry.get(child_name).ok_or_else(|| {
            EngineError::Validation(format!(
                "Child DocType '{}' referenced by {} is not loaded",
                child_name,
                field.label_or_name()
            ))
        })?;
        if !child.istable {
            return Err(EngineError::Validation(format!(
                "{} must reference a child DocType (istable)",
                field.label_or_name()
            )));
        }

        delete_children(tx, child_name, &parent_name).await?;

        let rows = match value {
            Json::Null => {
                data.insert(fieldname.clone(), Json::Array(Vec::new()));
                continue;
            }
            Json::Array(rows) => rows,
            _ => {
                return Err(EngineError::Validation(format!(
                    "{} must be a list of rows",
                    field.label_or_name()
                )))
            }
        };

        let mut normalized = Vec::with_capacity(rows.len());
        for (index, row) in rows.iter().enumerate() {
            let Json::Object(row_map) = row else {
                return Err(EngineError::Validation(format!(
                    "Row {} of {} is not an object",
                    index + 1,
                    field.label_or_name()
                )));
            };
            let requested = row_map
                .get("name")
                .and_then(Json::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            let mut child_data = Map::new();
            for (key, value) in row_map {
                if is_standard_property(key) {
                    continue;
                }
                if child.field(key).is_some() {
                    child_data.insert(key.clone(), value.clone());
                }
            }
            apply_defaults(&child, &mut child_data, user);

            let row_name = match requested {
                Some(name) => {
                    validate_name(&name)?;
                    name
                }
                None => naming::hash_name(),
            };

            child_data.insert("doctype".to_string(), Json::String(child.name.clone()));
            child_data.insert("name".to_string(), Json::String(row_name.clone()));
            child_data.insert("creation".to_string(), Json::String(now.to_string()));
            child_data.insert("modified".to_string(), Json::String(now.to_string()));
            child_data.insert("modified_by".to_string(), Json::String(user.email.clone()));
            child_data.insert("owner".to_string(), Json::String(user.email.clone()));
            child_data.insert("docstatus".to_string(), json!(0));
            child_data.insert("idx".to_string(), json!((index + 1) as i64));
            child_data.insert("parent".to_string(), Json::String(parent_name.clone()));
            child_data.insert("parenttype".to_string(), Json::String(dt.name.clone()));
            child_data.insert("parentfield".to_string(), Json::String(fieldname.clone()));

            validate_and_coerce(
                tx,
                registry,
                &child,
                &mut child_data,
                Some(&row_name),
                options,
            )
            .await?;
            insert_child_row(tx, &child, &child_data).await?;
            normalized.push(Json::Object(child_data));
        }
        data.insert(fieldname.clone(), Json::Array(normalized));
    }
    Ok(())
}

async fn insert_child_row(
    tx: &TursoTransaction,
    child: &DocType,
    data: &Map<String, Json>,
) -> EngineResult<()> {
    let mut columns: Vec<&str> = vec![
        "name",
        "creation",
        "modified",
        "modified_by",
        "owner",
        "docstatus",
        "idx",
        "parent",
        "parenttype",
        "parentfield",
    ];
    let mut values = vec![
        Value::String(Some(map_str(data, "name"))),
        Value::String(Some(map_str(data, "creation"))),
        Value::String(Some(map_str(data, "modified"))),
        Value::String(Some(map_str(data, "modified_by"))),
        Value::String(Some(map_str(data, "owner"))),
        Value::BigInt(Some(map_i64(data, "docstatus"))),
        Value::BigInt(Some(map_i64(data, "idx"))),
        Value::String(Some(map_str(data, "parent"))),
        Value::String(Some(map_str(data, "parenttype"))),
        Value::String(Some(map_str(data, "parentfield"))),
    ];

    for field in child.data_fields() {
        if field.is_virtual {
            continue;
        }
        let Some(value) = data.get(&field.fieldname) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        columns.push(field.fieldname.as_str());
        values.push(json_to_value(field, value));
    }

    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({})",
        quote_ident(&child.table()),
        columns
            .iter()
            .map(|c| quote_ident(c))
            .collect::<Vec<_>>()
            .join(", "),
        vec!["?"; columns.len()].join(", ")
    );
    tx.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        sql,
        values,
    ))
    .await?;
    Ok(())
}

async fn delete_children(
    tx: &TursoTransaction,
    child_doctype: &str,
    parent_name: &str,
) -> EngineResult<()> {
    tx.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        format!(
            "DELETE FROM {} WHERE \"parent\" = ?",
            quote_ident(&table_name(child_doctype))
        ),
        [Value::String(Some(parent_name.to_string()))],
    ))
    .await?;
    Ok(())
}

async fn write_version(
    tx: &TursoTransaction,
    doctype: &str,
    docname: &str,
    action: &str,
    user: &UserContext,
    data: Json,
) -> EngineResult<()> {
    // Audit-log rows are themselves write evidence; versioning them
    // would double the write cost of every audited operation.
    if matches!(doctype, "Activity Log" | "Access Log" | "Error Log") {
        return Ok(());
    }
    let name = format!("{}-{}", naming::hash_name(), naming::hash_name());
    let now = now_str();
    let mut payload = data;
    if let Json::Object(map) = &mut payload {
        map.insert("action".to_string(), Json::String(action.to_string()));
        map.insert("by".to_string(), Json::String(user.email.clone()));
    }
    tx.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "INSERT INTO \"tabVersion\" (\"name\", \"creation\", \"modified\", \"modified_by\", \
         \"owner\", \"docstatus\", \"idx\", \"ref_doctype\", \"docname\", \"data\") \
         VALUES (?, ?, ?, ?, ?, 0, 0, ?, ?, ?)",
        [
            Value::String(Some(name)),
            Value::String(Some(now.clone())),
            Value::String(Some(now)),
            Value::String(Some(user.email.clone())),
            Value::String(Some(user.email.clone())),
            Value::String(Some(doctype.to_string())),
            Value::String(Some(docname.to_string())),
            Value::String(Some(payload.to_string())),
        ],
    ))
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Row -> document conversion
// ---------------------------------------------------------------------------

fn col_string(row: &QueryResult, column: &str) -> Option<String> {
    row.try_get::<Option<String>>("", column).ok().flatten()
}

fn col_i64(row: &QueryResult, column: &str) -> Option<i64> {
    row.try_get::<Option<i64>>("", column)
        .ok()
        .flatten()
        .or_else(|| {
            row.try_get::<Option<f64>>("", column)
                .ok()
                .flatten()
                .map(|v| v as i64)
        })
        .or_else(|| col_string(row, column).and_then(|text| text.trim().parse::<i64>().ok()))
}

fn col_f64(row: &QueryResult, column: &str) -> Option<f64> {
    row.try_get::<Option<f64>>("", column)
        .ok()
        .flatten()
        .or_else(|| {
            row.try_get::<Option<i64>>("", column)
                .ok()
                .flatten()
                .map(|v| v as f64)
        })
        .or_else(|| col_string(row, column).and_then(|text| text.trim().parse::<f64>().ok()))
}

fn json_from_col(field: &DocField, row: &QueryResult) -> Option<Json> {
    match field.fieldtype.0.as_str() {
        "Check" => {
            col_i64(row, &field.fieldname).map(|value| json!(if value != 0 { 1 } else { 0 }))
        }
        "Int" => col_i64(row, &field.fieldname).map(|value| json!(value)),
        "Float" | "Currency" | "Percent" | "Rating" | "Duration" => {
            col_f64(row, &field.fieldname).map(|value| json!(value))
        }
        "JSON" => col_string(row, &field.fieldname)
            .map(|text| serde_json::from_str(&text).unwrap_or(Json::String(text))),
        _ => col_string(row, &field.fieldname).map(|s| Json::String(decrypt_if_password(field, s))),
    }
}

async fn fetch_full<C: ConnectionTrait>(
    conn: &C,
    dt: &DocType,
    name: &str,
) -> EngineResult<Option<Map<String, Json>>> {
    let rows = conn
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            format!(
                "SELECT * FROM {} WHERE \"name\" = ? LIMIT 1",
                quote_ident(&dt.table())
            ),
            [Value::String(Some(name.to_string()))],
        ))
        .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };

    let mut map = Map::new();
    map.insert("doctype".to_string(), Json::String(dt.name.clone()));
    map.insert("name".to_string(), Json::String(name.to_string()));
    for column in ["creation", "modified", "modified_by", "owner"] {
        if let Some(value) = col_string(row, column) {
            map.insert(column.to_string(), Json::String(value));
        }
    }
    map.insert(
        "docstatus".to_string(),
        json!(col_i64(row, "docstatus").unwrap_or(0)),
    );
    map.insert("idx".to_string(), json!(col_i64(row, "idx").unwrap_or(0)));
    for field in dt.data_fields() {
        if field.is_virtual {
            continue;
        }
        if let Some(value) = json_from_col(field, row) {
            map.insert(field.fieldname.clone(), value);
        }
    }
    if let Some(value) = col_string(row, "amended_from") {
        map.insert("amended_from".to_string(), Json::String(value));
    }
    if dt.is_tree {
        if let Some(lft) = col_i64(row, "lft") {
            map.insert("lft".to_string(), json!(lft));
        }
        if let Some(rgt) = col_i64(row, "rgt") {
            map.insert("rgt".to_string(), json!(rgt));
        }
    }
    if dt.track_seen {
        if let Some(seen) = col_string(row, "_seen") {
            let parsed: Json = serde_json::from_str(&seen).unwrap_or(Json::String(seen));
            map.insert("_seen".to_string(), parsed);
        }
    }
    Ok(Some(map))
}

/// Frappe `mask_field_value` patterns (model/utils/mask.py).
fn mask_value(field: &DocField, value: &Json) -> Json {
    let text = match value {
        Json::String(s) => s.clone(),
        Json::Number(n) => n.to_string(),
        Json::Bool(b) => b.to_string(),
        _ => return value.clone(),
    };
    if text.is_empty() {
        return value.clone();
    }
    let masked = match (field.fieldtype.as_str(), field.options.trim()) {
        ("Data", "Phone") => {
            if text.chars().count() > 3 {
                format!("{}XXXXXX", text.chars().take(3).collect::<String>())
            } else {
                "X".repeat(text.len())
            }
        }
        ("Data", "Email") => match text.split_once('@') {
            Some((_, domain)) => format!("XXXXXX@{domain}"),
            None => "XXXXXX".to_string(),
        },
        ("Date", _) => "XX-XX-XXXX".to_string(),
        ("Time", _) => "XX:XX".to_string(),
        ("Datetime", _) => "XX-XX-XXXX XX:XX".to_string(),
        _ => "XXXXXXXX".to_string(),
    };
    Json::String(masked)
}

fn masked_document(
    dt: &DocType,
    data: &Map<String, Json>,
    user: &UserContext,
    owner: Option<&str>,
) -> Document {
    let mut out = Map::new();
    for (key, value) in data {
        if let Some(field) = dt.field(key) {
            // Frappe get_masked_fields: a `mask` field is masked for every
            // reader who lacks Mask access at its permlevel — including
            // plain readable fields — and hidden (not masked) when the
            // reader has neither read nor mask access at that level.
            let mask_access =
                permissions::check(dt, user, Action::Mask, field.permlevel, owner).is_ok();
            if field.mask && !mask_access {
                out.insert(key.clone(), mask_value(field, value));
                continue;
            }
            if !permissions::can_read_field(dt, user, owner, field) {
                continue;
            }
        }
        out.insert(key.clone(), value.clone());
    }
    out.insert("doctype".to_string(), Json::String(dt.name.clone()));
    Document::from(out)
}

async fn load_children(
    conn: &TursoConnection,
    registry: &DocTypeRegistry,
    parent_dt: &DocType,
    parent_name: &str,
    owner: Option<&str>,
    user: &UserContext,
) -> EngineResult<Map<String, Json>> {
    let mut out = Map::new();
    for field in parent_dt.table_fields() {
        if !permissions::can_read_field(parent_dt, user, owner, field) {
            continue;
        }
        let Some(child) = registry.get(field.options.trim()) else {
            continue;
        };
        let rows = load_child_rows(
            conn,
            &child,
            parent_name,
            &field.fieldname,
            owner,
            Some(user),
        )
        .await?;
        out.insert(field.fieldname.clone(), Json::Array(rows));
    }
    Ok(out)
}

async fn load_child_rows<C: ConnectionTrait>(
    conn: &C,
    child: &DocType,
    parent_name: &str,
    parentfield: &str,
    owner: Option<&str>,
    user: Option<&UserContext>,
) -> EngineResult<Vec<Json>> {
    let fields: Vec<DocField> = child
        .data_fields()
        .filter(|field| match user {
            Some(user) => {
                child.permissions.is_empty()
                    || permissions::can_read_field(child, user, owner, field)
            }
            None => true,
        })
        .cloned()
        .collect();

    let mut columns: Vec<String> = vec![
        "name".to_string(),
        "idx".to_string(),
        "docstatus".to_string(),
    ];
    columns.extend(fields.iter().map(|f| f.fieldname.clone()));

    let sql = format!(
        "SELECT {} FROM {} WHERE \"parent\" = ? AND \"parentfield\" = ? ORDER BY \"idx\" ASC, \"name\" ASC",
        columns
            .iter()
            .map(|c| quote_ident(c))
            .collect::<Vec<_>>()
            .join(", "),
        quote_ident(&child.table())
    );
    let rows = conn
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            sql,
            [
                Value::String(Some(parent_name.to_string())),
                Value::String(Some(parentfield.to_string())),
            ],
        ))
        .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let mut map = Map::new();
        map.insert("doctype".to_string(), Json::String(child.name.clone()));
        if let Some(name) = col_string(row, "name") {
            map.insert("name".to_string(), Json::String(name));
        }
        if let Some(idx) = col_i64(row, "idx") {
            map.insert("idx".to_string(), json!(idx));
        }
        if let Some(docstatus) = col_i64(row, "docstatus") {
            map.insert("docstatus".to_string(), json!(docstatus));
        }
        for field in &fields {
            if let Some(value) = json_from_col(field, row) {
                map.insert(field.fieldname.clone(), value);
            }
        }
        out.push(Json::Object(map));
    }
    Ok(out)
}

fn row_to_list_json(dt: &DocType, row: &QueryResult, columns: &[String]) -> Json {
    let mut map = Map::new();
    map.insert("doctype".to_string(), Json::String(dt.name.clone()));
    for column in columns {
        if is_standard_field(column) {
            match column.as_str() {
                "docstatus" | "idx" => {
                    if let Some(value) = col_i64(row, column) {
                        map.insert(column.clone(), json!(value));
                    }
                }
                _ => {
                    if let Some(value) = col_string(row, column) {
                        map.insert(column.clone(), Json::String(value));
                    }
                }
            }
        } else if let Some(field) = dt.field(column) {
            if let Some(value) = json_from_col(field, row) {
                map.insert(column.clone(), value);
            }
        }
    }
    Json::Object(map)
}

fn select_columns(
    dt: &DocType,
    requested: &[String],
    user: &UserContext,
    owner: Option<&str>,
) -> Vec<String> {
    let mut candidates: Vec<String> = if requested.iter().any(|c| c == "*") {
        let mut all: Vec<String> = [
            "name",
            "owner",
            "creation",
            "modified",
            "modified_by",
            "docstatus",
            "idx",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        all.extend(dt.data_fields().map(|f| f.fieldname.clone()));
        all
    } else if requested.is_empty() {
        dt.list_fields()
    } else {
        requested.to_vec()
    };
    if !candidates.iter().any(|c| c == "name") {
        candidates.insert(0, "name".to_string());
    }

    let mut out: Vec<String> = Vec::new();
    for candidate in candidates {
        if is_standard_field(&candidate) {
            if !out.contains(&candidate) {
                out.push(candidate);
            }
            continue;
        }
        if let Some(field) = dt.field(&candidate) {
            if field.is_data() && permissions::can_read_field(dt, user, owner, field) {
                out.push(candidate);
            }
        }
    }
    if out.is_empty() {
        out.push("name".to_string());
    }
    out
}

fn order_clause(dt: &DocType, order_by: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for raw in order_by.split(',') {
        let token = raw.trim();
        if token.is_empty() {
            continue;
        }
        let token = token.replace(['`', '"'], "");
        let mut pieces = token.split_whitespace();
        let Some(field) = pieces.next() else { continue };
        let field = field.rsplit('.').next().unwrap_or(field);
        let direction = match pieces.next().map(|d| d.to_ascii_lowercase()) {
            Some(d) if d == "desc" => "DESC",
            _ => "ASC",
        };
        if is_standard_field(field) || dt.field(field).map(|f| f.is_data()).unwrap_or(false) {
            parts.push(format!("{} {}", quote_ident(field), direction));
        }
    }
    if parts.is_empty() {
        // Frappe default ordering from DocType sort_field/sort_order.
        let sf = dt.sort_field.trim();
        if !sf.is_empty()
            && (is_standard_field(sf) || dt.field(sf).map(|f| f.is_data()).unwrap_or(false))
        {
            let dir = if dt.sort_order.eq_ignore_ascii_case("desc") {
                "DESC"
            } else {
                "ASC"
            };
            return format!("{} {}", quote_ident(sf), dir);
        }
        "\"modified\" DESC, \"name\" ASC".to_string()
    } else {
        parts.join(", ")
    }
}

// ---------------------------------------------------------------------------
// Filters
// ---------------------------------------------------------------------------

fn filter_items(filters: &Json) -> EngineResult<Vec<Json>> {
    match filters {
        Json::Null => Ok(Vec::new()),
        Json::Array(rows) => Ok(rows.clone()),
        Json::Object(map) => {
            let mut out = Vec::new();
            for (field, value) in map {
                if field == "doctype" {
                    continue;
                }
                out.push(json!([field, "=", value]));
            }
            Ok(out)
        }
        Json::String(raw) => {
            let parsed: Json = serde_json::from_str(raw)
                .map_err(|err| EngineError::Validation(format!("Invalid filters: {err}")))?;
            match parsed {
                Json::Array(_) | Json::Object(_) => filter_items(&parsed),
                _ => Err(EngineError::Validation("Invalid filters".into())),
            }
        }
        _ => Err(EngineError::Validation("Invalid filters".into())),
    }
}

fn parse_filter_row(item: &Json) -> EngineResult<(String, String, Json)> {
    match item {
        Json::Array(items) if items.len() >= 2 => {
            let field = items[0].as_str().unwrap_or("").trim().to_string();
            let (operator, value) = if items.len() >= 3 {
                (
                    items[1].as_str().unwrap_or("=").trim().to_string(),
                    items[2].clone(),
                )
            } else {
                ("=".to_string(), items[1].clone())
            };
            Ok((field, operator, value))
        }
        Json::Object(map) => {
            let field = map
                .get("fieldname")
                .or_else(|| map.get("field"))
                .and_then(Json::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let operator = map
                .get("operator")
                .or_else(|| map.get("op"))
                .and_then(Json::as_str)
                .unwrap_or("=")
                .trim()
                .to_string();
            let value = map.get("value").cloned().unwrap_or(Json::Null);
            Ok((field, operator, value))
        }
        _ => Err(EngineError::Validation(
            "Each filter must be a [field, operator, value] list".into(),
        )),
    }
}

fn sql_value_for(field: Option<&DocField>, value: &Json) -> EngineResult<Value> {
    match value {
        Json::Null => Ok(Value::String(None)),
        Json::Bool(flag) => Ok(Value::BigInt(Some(if *flag { 1 } else { 0 }))),
        Json::Number(number) => {
            let numeric = field.map(|f| f.fieldtype.is_numeric()).unwrap_or(false);
            if numeric {
                if field
                    .map(|f| f.is_check() || f.fieldtype.0 == "Int")
                    .unwrap_or(false)
                {
                    Ok(Value::BigInt(Some(number.as_i64().unwrap_or(0))))
                } else {
                    Ok(Value::Double(Some(number.as_f64().unwrap_or(0.0))))
                }
            } else {
                Ok(Value::String(Some(number.to_string())))
            }
        }
        Json::String(text) => {
            if let Some(field) = field {
                if field.is_check() {
                    return Ok(Value::BigInt(Some(if truthy(value) { 1 } else { 0 })));
                }
                if field.fieldtype.0 == "Int" {
                    if let Some(value) = to_i64(&Json::String(text.clone())) {
                        return Ok(Value::BigInt(Some(value)));
                    }
                }
                if field.fieldtype.is_numeric() && field.fieldtype.0 != "Int" {
                    if let Some(value) = to_f64(&Json::String(text.clone())) {
                        return Ok(Value::Double(Some(value)));
                    }
                }
            }
            Ok(Value::String(Some(text.clone())))
        }
        other => Ok(Value::String(Some(other.to_string()))),
    }
}

fn build_where(dt: &DocType, filters: &Json) -> EngineResult<(String, Vec<Value>)> {
    let mut clauses: Vec<String> = Vec::new();
    let mut values: Vec<Value> = Vec::new();

    for item in filter_items(filters)? {
        let (field_name, operator, value) = parse_filter_row(&item)?;
        if field_name.is_empty() {
            continue;
        }
        let field_meta = dt.field(&field_name);
        if !is_standard_field(&field_name) && !field_meta.map(|f| f.is_data()).unwrap_or(false) {
            continue;
        }
        let column = quote_ident(&field_name);
        let op = operator.trim().to_ascii_lowercase();

        let clause = match op.as_str() {
            "=" | "==" | "equals" if value.is_null() => {
                format!("{column} IS NULL")
            }
            "!=" | "<>" | "not equals" | "ne" => {
                if value.is_null() {
                    format!("{column} IS NOT NULL")
                } else {
                    values.push(sql_value_for(field_meta, &value)?);
                    format!("{column} != ?")
                }
            }
            ">" | ">=" | "<" | "<=" => {
                values.push(sql_value_for(field_meta, &value)?);
                format!("{column} {operator} ?")
            }
            "like" => {
                values.push(Value::String(Some(as_text(&value))));
                format!("{column} LIKE ?")
            }
            "not like" => {
                values.push(Value::String(Some(as_text(&value))));
                format!("{column} NOT LIKE ?")
            }
            "in" | "not in" => {
                let items: Vec<Json> = match &value {
                    Json::Array(list) => list.clone(),
                    Json::String(text) => text
                        .split(',')
                        .map(|part| Json::String(part.trim().to_string()))
                        .collect(),
                    other => vec![other.clone()],
                };
                if items.is_empty() {
                    continue;
                }
                let placeholders = vec!["?"; items.len()].join(", ");
                for item in &items {
                    values.push(sql_value_for(field_meta, item)?);
                }
                format!(
                    "{column} {} ({placeholders})",
                    if op == "in" { "IN" } else { "NOT IN" }
                )
            }
            "is" => {
                let text = as_text(&value).to_ascii_lowercase();
                match text.as_str() {
                    "set" | "1" | "true" => format!("{column} IS NOT NULL"),
                    "not set" | "0" | "false" | "null" => format!("{column} IS NULL"),
                    _ => continue,
                }
            }
            "between" => {
                let Json::Array(items) = &value else {
                    continue;
                };
                if items.len() != 2 {
                    continue;
                }
                values.push(sql_value_for(field_meta, &items[0])?);
                values.push(sql_value_for(field_meta, &items[1])?);
                format!("{column} BETWEEN ? AND ?")
            }
            _ => {
                values.push(sql_value_for(field_meta, &value)?);
                format!("{column} = ?")
            }
        };
        clauses.push(clause);
    }

    Ok((
        if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        },
        values,
    ))
}

fn loose_eq(a: Option<&Json>, b: Option<&Json>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Json::Null), None) | (None, Some(Json::Null)) => true,
        (Some(left), Some(right)) => json_loose_eq(left, right),
        _ => false,
    }
}

fn json_loose_eq(left: &Json, right: &Json) -> bool {
    match (left, right) {
        (Json::Number(a), Json::Number(b)) => {
            (a.as_f64().unwrap_or(0.0) - b.as_f64().unwrap_or(0.0)).abs() < 1e-9
        }
        (Json::Number(a), Json::String(s)) | (Json::String(s), Json::Number(a)) => s
            .trim()
            .parse::<f64>()
            .map(|value| (a.as_f64().unwrap_or(0.0) - value).abs() < 1e-9)
            .unwrap_or(false),
        (Json::Bool(flag), Json::Number(number)) | (Json::Number(number), Json::Bool(flag)) => {
            number.as_f64().unwrap_or(-1.0) == if *flag { 1.0 } else { 0.0 }
        }
        (Json::Bool(a), Json::Bool(b)) => a == b,
        (Json::Null, Json::String(s)) | (Json::String(s), Json::Null) => s.is_empty(),
        _ => left == right,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(json_value: Json) -> Document {
        Document::from_value(json_value)
    }

    #[test]
    fn modified_match_and_mismatch() {
        let dt = DocType::new("ToDo", "Core");
        let patch = doc(json!({"modified": "2026-12-15 10:00:00.000001"}));
        assert!(check_modified(Some("2026-12-15 10:00:00.000001"), &patch, &dt, "ABC").is_ok());
        let err = check_modified(Some("2026-12-15 10:00:01.000001"), &patch, &dt, "ABC")
            .expect_err("stale modified must fail");
        assert!(matches!(err, EngineError::TimestampMismatch(_)), "{err}");
        assert!(
            err.to_string()
                .contains("modified after you have opened it"),
            "{err}"
        );
    }

    #[test]
    fn modified_check_skips_when_unsupplied_or_unknown() {
        let dt = DocType::new("ToDo", "Core");
        // No modified in patch (partial update): always passes.
        assert!(check_modified(
            Some("2026-12-15 10:00:00"),
            &doc(json!({"x": 1})),
            &dt,
            "ABC"
        )
        .is_ok());
        // Empty / non-string modified is treated as unsupplied.
        assert!(check_modified(
            Some("2026-12-15 10:00:00"),
            &doc(json!({"modified": ""})),
            &dt,
            "ABC"
        )
        .is_ok());
        assert!(check_modified(
            Some("2026-12-15 10:00:00"),
            &doc(json!({"modified": 42})),
            &dt,
            "ABC"
        )
        .is_ok());
        // No current timestamp (e.g. singles without a stored modified): skip.
        assert!(check_modified(None, &doc(json!({"modified": "2026-01-01"})), &dt, "ABC").is_ok());
        assert!(check_modified(
            Some(""),
            &doc(json!({"modified": "2026-01-01"})),
            &dt,
            "ABC"
        )
        .is_ok());
    }
}
