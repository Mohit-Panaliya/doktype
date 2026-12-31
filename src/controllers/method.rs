use std::collections::HashMap;

use axum::{
    body::{Body, Bytes},
    http::{header, HeaderMap, Method, StatusCode},
};
use loco_rs::{controller::ErrorDetail, prelude::*};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde_json::{json, Map, Value as JsonValue};

use crate::{
    authz,
    doctype::Document,
    document_service::{self, ListOptions},
    error::EngineError,
    permissions::{self, Action, UserContext},
    shared, shares,
};

fn engine_error(error: EngineError) -> Error {
    match error {
        EngineError::Validation(message) => Error::BadRequest(message),
        EngineError::Permission(message) => {
            Error::CustomError(StatusCode::FORBIDDEN, ErrorDetail::with_reason(message))
        }
        EngineError::NotFound(message) => {
            Error::CustomError(StatusCode::NOT_FOUND, ErrorDetail::with_reason(message))
        }
        EngineError::Duplicate(message) => {
            Error::CustomError(StatusCode::CONFLICT, ErrorDetail::with_reason(message))
        }
        EngineError::TimestampMismatch(message) => Error::CustomError(
            StatusCode::EXPECTATION_FAILED,
            ErrorDetail::with_reason(message),
        ),
        EngineError::LinkExists(message) => Error::CustomError(
            StatusCode::EXPECTATION_FAILED,
            ErrorDetail::with_reason(message),
        ),
        EngineError::Db(err) => {
            tracing::error!("method database error: {err}");
            crate::sentry::capture_db_error(&err.to_string());
            Error::InternalServerError
        }
    }
}

/// Frappe `permissions.can_export`: System Manager, or the `export` bit.
fn can_export(user: &UserContext, dt: &crate::doctype::DocType) -> bool {
    user.is_admin()
        || user.has_role("System Manager")
        || permissions::check(dt, user, Action::Export, 0, None).is_ok()
}

/// Frappe `can_export(is_owner=True)`: the `export` bit on an if_owner row.
fn can_export_owner(user: &UserContext, dt: &crate::doctype::DocType) -> bool {
    permissions::check(dt, user, Action::Export, 0, Some(&user.email)).is_ok()
}

/// Frappe `permissions.can_import`: System Manager, or the `import` bit.
fn can_import(user: &UserContext, dt: &crate::doctype::DocType) -> bool {
    user.is_admin()
        || user.has_role("System Manager")
        || permissions::check(dt, user, Action::Import, 0, None).is_ok()
}

fn message(value: JsonValue) -> Result<Response> {
    format::json(json!({ "message": value }))
}

/// Frappe's `_server_messages` wire format: a JSON array of JSON strings.
fn alert_messages(text: &str, indicator: &str) -> String {
    let entry = json!({ "message": text, "indicator": indicator, "alert": 1 }).to_string();
    serde_json::to_string(&vec![entry]).unwrap_or_default()
}

fn report_cell(row: &sea_orm::QueryResult, column: &str) -> JsonValue {
    if let Ok(Some(number)) = row.try_get::<Option<i64>>("", column) {
        return json!(number);
    }
    if let Ok(Some(number)) = row.try_get::<Option<f64>>("", column) {
        return json!(number);
    }
    match row.try_get::<Option<String>>("", column) {
        Ok(Some(text)) => json!(text),
        _ => JsonValue::Null,
    }
}

fn humanize_column(name: &str) -> String {
    name.split(['_', ' '])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Link field of a saved custom column: an object
/// (`{"fieldname": ..., "names": [...]}`) in current Frappe, a bare string
/// in legacy custom reports (`add_custom_column_data` compat).
fn custom_column_link_field(column: &JsonValue) -> Option<String> {
    match column.get("link_field") {
        Some(JsonValue::Object(link)) => link
            .get("fieldname")
            .and_then(JsonValue::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        Some(JsonValue::String(fieldname)) if !fieldname.is_empty() => Some(fieldname.clone()),
        _ => None,
    }
}

fn custom_column_text<'a>(column: &'a JsonValue, key: &str) -> Option<&'a str> {
    column
        .get(key)
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
}

/// Frappe Custom Report transforms (core/doctype/report + desk/query_report:
/// `get_report_doc` + `add_custom_column_data` +
/// `get_data_for_custom_report`). The saved `json` is
/// `{"columns": [...], "filters": {...}}`. Saved entries whose fieldname is
/// a base column form the visible column selection (saved order, saved
/// label/width winning); entries carrying `doctype` + `link_field` are
/// lookup columns fetched from the linked DocType by each row's link value
/// (`get_data_for_custom_field`: read permission + `name in [...]`) and
/// inserted at `insert_after_index + 1`. Chained lookups — a link field
/// produced by another custom column — resolve iteratively until no
/// column makes progress, exactly like Frappe's pending loop.
async fn apply_custom_report_transforms(
    db: &sea_orm_turso::TursoConnection,
    registry: &crate::doctype::DocTypeRegistry,
    user: &UserContext,
    transforms: &JsonValue,
    columns_meta: &mut Vec<JsonValue>,
    result: &mut [JsonValue],
) -> Result<(), Error> {
    let saved: Vec<JsonValue> = transforms
        .get("columns")
        .and_then(JsonValue::as_array)
        .cloned()
        .unwrap_or_default();
    if saved.is_empty() {
        return Ok(());
    }
    let base_fieldnames: Vec<String> = columns_meta
        .iter()
        .filter_map(|c| {
            c.get("fieldname")
                .and_then(JsonValue::as_str)
                .map(str::to_string)
        })
        .collect();

    // Visible base columns: the saved selection (entries matching a base
    // column, in saved order) when present, else every base column.
    let mut selection: Vec<JsonValue> = Vec::new();
    let mut added: Vec<JsonValue> = Vec::new();
    for entry in &saved {
        let Some(fieldname) = custom_column_text(entry, "fieldname") else {
            continue;
        };
        if custom_column_text(entry, "doctype").is_some()
            && custom_column_link_field(entry).is_some()
        {
            added.push(entry.clone());
        } else if base_fieldnames.iter().any(|f| f == fieldname)
            && !selection
                .iter()
                .any(|c| c.get("fieldname").and_then(JsonValue::as_str) == Some(fieldname))
        {
            selection.push(entry.clone());
        }
        // Entries matching neither are stale (base report changed since
        // the custom report was saved) and drop out, as in Frappe.
    }
    if !selection.is_empty() {
        let mut chosen: Vec<JsonValue> = Vec::new();
        for entry in &selection {
            let fieldname = custom_column_text(entry, "fieldname").unwrap_or("");
            if let Some(base) = columns_meta
                .iter()
                .find(|c| c.get("fieldname").and_then(JsonValue::as_str) == Some(fieldname))
            {
                let mut merged = base.clone();
                if let (Some(target), Some(saved_map)) = (merged.as_object_mut(), entry.as_object())
                {
                    for (key, value) in saved_map {
                        target.insert(key.clone(), value.clone());
                    }
                }
                chosen.push(merged);
            }
        }
        *columns_meta = chosen;
    }

    // Insert lookup columns at their saved positions.
    for entry in &added {
        let after = entry
            .get("insert_after_index")
            .and_then(JsonValue::as_i64)
            .unwrap_or(columns_meta.len() as i64 - 1);
        let index = (after + 1).clamp(0, columns_meta.len() as i64) as usize;
        columns_meta.insert(index, entry.clone());
    }

    // Stamp lookup values onto rows, resolving chains iteratively.
    let mut pending: Vec<JsonValue> = added;
    while !pending.is_empty() {
        let mut progressed = false;
        let mut unresolved: Vec<JsonValue> = Vec::new();
        for column in &pending {
            let resolved = stamp_custom_column(db, registry, user, column, result).await?;
            if resolved {
                progressed = true;
            } else {
                unresolved.push(column.clone());
            }
        }
        if !progressed {
            break;
        }
        pending = unresolved;
    }
    Ok(())
}

/// One lookup column: collect the distinct link values from the rows,
/// fetch `field` from `doctype` for those names (read-permission gated via
/// the document list API, mirroring `get_data_for_custom_field`), and stamp
/// each row. Returns false when nothing could be resolved yet (no link
/// values present — a chained column whose link field another custom
/// column has not produced yet).
async fn stamp_custom_column(
    db: &sea_orm_turso::TursoConnection,
    registry: &crate::doctype::DocTypeRegistry,
    user: &UserContext,
    column: &JsonValue,
    result: &mut [JsonValue],
) -> Result<bool, Error> {
    let Some(fieldname) = custom_column_text(column, "fieldname") else {
        return Ok(false);
    };
    let Some(doctype) = custom_column_text(column, "doctype") else {
        return Ok(false);
    };
    let Some(link_field) = custom_column_link_field(column) else {
        return Ok(false);
    };
    // A fieldname clashing with a base column is saved as
    // `<field>-<scrubbed doctype>`; the stored field drops the suffix.
    let stored_field = fieldname.split('-').next().unwrap_or(fieldname);

    let mut names: Vec<String> = Vec::new();
    for row in result.iter() {
        if let Some(value) = row.get(&link_field) {
            let key = match value {
                JsonValue::String(text) if !text.is_empty() => text.clone(),
                JsonValue::Number(number) => number.to_string(),
                _ => continue,
            };
            if !names.contains(&key) {
                names.push(key);
            }
        }
    }
    if names.is_empty() {
        return Ok(false);
    }
    let options = ListOptions {
        limit_start: 0,
        limit: names.len().max(1) as i64,
        order_by: String::new(),
        fields: vec!["name".to_string(), stored_field.to_string()],
        filters: json!([["name", "in", names]]),
    };
    let (docs, _) = document_service::list(db, registry, doctype, user, &options)
        .await
        .map_err(engine_error)?;
    let mut by_name: HashMap<String, JsonValue> = HashMap::new();
    for doc in &docs {
        if let Some(name) = doc.get("name").and_then(JsonValue::as_str) {
            by_name.insert(
                name.to_string(),
                doc.get(stored_field).cloned().unwrap_or(JsonValue::Null),
            );
        }
    }
    for row in result.iter_mut() {
        let key = match row.get(&link_field) {
            Some(JsonValue::String(text)) if !text.is_empty() => text.clone(),
            Some(JsonValue::Number(number)) => number.to_string(),
            _ => continue,
        };
        if let Some(value) = by_name.get(&key) {
            if let Some(map) = row.as_object_mut() {
                map.insert(fieldname.to_string(), value.clone());
            }
        }
    }
    Ok(true)
}

fn flag(args: &Args, key: &str, fallback: bool) -> bool {
    match args.json(key) {
        Some(JsonValue::Bool(value)) => value,
        Some(JsonValue::Number(value)) => value.as_i64().unwrap_or(0) != 0,
        Some(JsonValue::String(text)) => matches!(text.as_str(), "1" | "true" | "True"),
        _ => fallback,
    }
}

fn addresses_arg(args: &Args, key: &str) -> Vec<String> {
    match args.json(key) {
        Some(JsonValue::Array(items)) => {
            let mut out = Vec::new();
            for item in items {
                match item {
                    JsonValue::String(s) => {
                        for part in s.split(',') {
                            let part = part.trim();
                            if !part.is_empty() && !out.iter().any(|x| x == part) {
                                out.push(part.to_string());
                            }
                        }
                    }
                    JsonValue::Object(map) => {
                        for field in ["recipient", "email", "email_id"] {
                            if let Some(s) = map.get(field).and_then(|v| v.as_str()) {
                                let s = s.trim();
                                if !s.is_empty() && !out.iter().any(|x| x == s) {
                                    out.push(s.to_string());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            out
        }
        Some(JsonValue::String(s)) => s
            .split(',')
            .map(|part| part.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => args
            .str(key)
            .map(|s| {
                s.split(',')
                    .map(|part| part.trim().to_string())
                    .filter(|part| !part.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn mail_attachments_arg(args: &Args) -> Vec<crate::mail::AttachmentSpec> {
    let mut out = Vec::new();
    if let Some(JsonValue::Array(items)) = args.json("attachments") {
        for item in items {
            match item {
                JsonValue::String(s) => out.push(crate::mail::AttachmentSpec {
                    fid: Some(s),
                    ..Default::default()
                }),
                JsonValue::Object(map) => {
                    let text =
                        |key: &str| map.get(key).and_then(|v| v.as_str()).map(str::to_string);
                    out.push(crate::mail::AttachmentSpec {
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
            }
        }
    } else if let Some(JsonValue::String(s)) = args.json("attachments") {
        if let Ok(JsonValue::Array(items)) = serde_json::from_str::<JsonValue>(&s) {
            for item in items {
                if let JsonValue::String(fid) = item {
                    out.push(crate::mail::AttachmentSpec {
                        fid: Some(fid),
                        ..Default::default()
                    });
                }
            }
        }
    }
    out
}

fn forbidden(reason: &str) -> Error {
    Error::CustomError(StatusCode::FORBIDDEN, ErrorDetail::with_reason(reason))
}

fn missing(param: &str) -> Error {
    Error::BadRequest(format!("Missing required argument '{param}'"))
}

/// Frappe merges query strings and JSON/form bodies into one argument bag.
struct Args {
    params: HashMap<String, String>,
    body: Option<Map<String, JsonValue>>,
}

impl Args {
    fn new(mut params: HashMap<String, String>, raw: Bytes) -> Self {
        if raw.is_empty() {
            return Self { params, body: None };
        }
        let body = serde_json::from_slice::<JsonValue>(&raw)
            .ok()
            .and_then(|value| match value {
                JsonValue::Object(map) => Some(map),
                _ => None,
            });
        if let Some(map) = &body {
            for (key, value) in map {
                if params.contains_key(key) {
                    continue;
                }
                match value {
                    JsonValue::Null => {}
                    JsonValue::String(text) => {
                        params.insert(key.clone(), text.clone());
                    }
                    other => {
                        params.insert(key.clone(), other.to_string());
                    }
                }
            }
        }
        Self { params, body }
    }

    fn str(&self, key: &str) -> Option<&str> {
        self.params
            .get(key)
            .map(String::as_str)
            .filter(|value| !value.is_empty())
    }

    fn json(&self, key: &str) -> Option<JsonValue> {
        if let Some(value) = self.body.as_ref().and_then(|body| body.get(key)) {
            return Some(value.clone());
        }
        self.params
            .get(key)
            .map(|raw| serde_json::from_str(raw).unwrap_or_else(|_| JsonValue::String(raw.clone())))
    }
}

fn as_document(value: JsonValue) -> Option<Document> {
    match value {
        JsonValue::Object(_) => Some(Document::from_value(value)),
        JsonValue::String(text) => serde_json::from_str::<JsonValue>(&text)
            .ok()
            .map(Document::from_value),
        _ => None,
    }
}

/// Frappe sends `assign_to` either as a JSON string, a real array, or a
/// single email.
fn parse_emails(value: Option<JsonValue>) -> Vec<String> {
    match value {
        Some(JsonValue::Array(items)) => items
            .into_iter()
            .filter_map(|item| item.as_str().map(str::trim).map(str::to_string))
            .filter(|value| !value.is_empty())
            .collect(),
        Some(JsonValue::String(text)) => {
            let text = text.trim();
            if text.is_empty() {
                return Vec::new();
            }
            serde_json::from_str::<Vec<String>>(text).unwrap_or_else(|_| vec![text.to_string()])
        }
        _ => Vec::new(),
    }
}

fn parse_field_list(value: Option<JsonValue>) -> Vec<String> {
    let split = |text: &str| -> Vec<String> {
        text.split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    };
    match value {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str())
            .flat_map(split)
            .collect(),
        Some(JsonValue::String(text)) => serde_json::from_str::<Vec<String>>(&text)
            .map(|items| items.iter().flat_map(|item| split(item)).collect())
            .unwrap_or_else(|_| split(&text)),
        _ => Vec::new(),
    }
}

fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

fn csv_cell(value: Option<&JsonValue>) -> String {
    match value {
        None | Some(JsonValue::Null) => String::new(),
        Some(JsonValue::String(text)) => text.clone(),
        Some(JsonValue::Bool(flag)) => (if *flag { "1" } else { "0" }).to_string(),
        Some(JsonValue::Number(number)) => number.to_string(),
        Some(other) => other.to_string(),
    }
}

/// Minimal RFC 4180 reader: quoted cells, doubled quotes, CRLF or LF rows.
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            match ch {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    cell.push('"');
                }
                '"' => in_quotes = false,
                other => cell.push(other),
            }
            continue;
        }
        match ch {
            '"' => in_quotes = true,
            ',' => row.push(std::mem::take(&mut cell)),
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            other => cell.push(other),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows.retain(|cells| cells.iter().any(|cell| !cell.trim().is_empty()));
    rows
}

async fn user_from_headers(
    ctx: &AppContext,
    headers: &HeaderMap,
    method: &Method,
) -> Result<UserContext> {
    let auth = authz::authenticate(ctx, headers, method).await?;
    authz::user_context(ctx, &auth).await
}

async fn call(
    State(ctx): State<AppContext>,
    Path(method): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    http_method: Method,
    body: Bytes,
) -> Result<Response> {
    let args = Args::new(query, body);
    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;

    match method.as_str() {
        "frappe.ping" => message(json!("pong")),

        // Desk boot helpers: the desk calls these unconditionally.
        "frappe.translate.get_boot_translations" => message(json!({})),
        "frappe.core.doctype.session_default_settings.session_default_settings.get_session_default_values" => {
            message(json!("[]"))
        }
        "frappe.core.doctype.user_permission.user_permission.get_current_user_permissions" => {
            message(json!({}))
        }
        "frappe.core.doctype.background_task.background_task.get_recent_tasks" => {
            message(json!([]))
        }

        // Workspace companion data: shortcuts (and other widget lists) for the
        // page the workspace view is drawing.
        "frappe.desk.desktop.get_desktop_page" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let page_name = args
                .json("page")
                .and_then(|page| {
                    page.get("name")
                        .and_then(JsonValue::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "Home".to_string());
            if !page_name.eq_ignore_ascii_case("home") {
                return message(json!({}));
            }
            let mut shortcuts = Vec::new();
            for dt in registry.list() {
                if matches!(
                    permissions::access(&dt, &user, Action::Read, 0),
                    permissions::Access::Deny
                ) {
                    continue;
                }
                let icon = if dt.name.to_ascii_lowercase().contains("settings") {
                    "settings"
                } else {
                    "file"
                };
                shortcuts.push(json!({
                    "name": dt.name,
                    "label": dt.name,
                    "type": "DocType",
                    "link_to": dt.name,
                    "doc_view": "List",
                    "icon": icon,
                    "color": "Grey",
                    "format": "",
                    "stats_filter": "",
                    "restrict_to_domain": "",
                }));
            }
            message(json!({
                "charts": { "items": [] },
                "shortcuts": { "items": shortcuts },
                "cards": { "items": [] },
                "onboardings": { "items": [] },
                "quick_lists": { "items": [] },
                "number_cards": { "items": [] },
                "custom_blocks": { "items": [] },
            }))
        }

        // Client meta bundle: `frappe.desk.form.load.getdoctype`.
        "frappe.desk.form.load.getdoctype" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let dt = registry
                .get(doctype)
                .ok_or_else(|| engine_error(EngineError::NotFound(format!("DocType '{doctype}' not found"))))?;
            if matches!(
                permissions::access(&dt, &user, Action::Read, 0),
                permissions::Access::Deny
            ) {
                return Err(engine_error(EngineError::Permission(format!(
                    "Not permitted to read {doctype}"
                ))));
            }
            let mut docs = vec![crate::desk::meta_doc(&dt)];
            for field in dt.table_fields() {
                if let Some(child) = registry.get(field.options.trim()) {
                    docs.push(crate::desk::meta_doc(&child));
                }
            }
            format::json(json!({
                "docs": docs,
                "user_settings": "{}",
            }))
        }

        // Single document loader for the form view.
        "frappe.desk.form.load.getdoc" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let name = args.str("name").ok_or_else(|| missing("name"))?;
            let doc = document_service::get_with_ctx(db.connection(), &registry, doctype, name, &user, Some(&ctx))
                .await
                .map_err(engine_error)?;
            let info = crate::comments::docinfo(db.connection(), &registry, &user, doctype, name)
                .await
                .map_err(engine_error)?;
            format::json(json!({
                "docs": [doc.as_json()],
                "docinfo": info,
                "user_settings": "{}",
            }))
        }

        // Link field search.
        "frappe.client.validate_link_and_fetch" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let docname = args
                .str("docname")
                .or_else(|| args.str("name"))
                .ok_or_else(|| missing("docname"))?;
            let source_doc =
                document_service::get_with_ctx(db.connection(), &registry, doctype, docname, &user, Some(&ctx))
                    .await
                    .map_err(engine_error)?;
            let mut out = Map::new();
            let wanted = args.json("fields_to_fetch").unwrap_or_else(|| json!([]));
            let items: Vec<JsonValue> = match &wanted {
                JsonValue::Array(a) => a.clone(),
                JsonValue::String(s) => serde_json::from_str(s.as_str()).unwrap_or_default(),
                _ => Vec::new(),
            };
            for item in &items {
                let (target_field, source_field) = match item {
                    JsonValue::String(s) => match s.split_once('.') {
                        Some((t, src)) => (t.to_string(), src.to_string()),
                        None => continue,
                    },
                    JsonValue::Object(map) => {
                        let t = map.get("fieldname").and_then(|v| v.as_str()).unwrap_or("");
                        let src = map
                            .get("source_fieldname")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        (t.to_string(), src.to_string())
                    }
                    _ => continue,
                };
                if target_field.is_empty() || source_field.is_empty() {
                    continue;
                }
                if let Some(v) = source_doc.get(&source_field) {
                    out.insert(target_field, v.clone());
                }
            }
            message(JsonValue::Object(out))
        }

        "frappe.desk.search.search_link" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let txt = args.str("txt").unwrap_or("");
            let page_length = args
                .str("page_length")
                .and_then(|value| value.trim().parse::<i64>().ok())
                .filter(|value| *value > 0)
                .unwrap_or(20);
            let searchfield = args.str("searchfield").unwrap_or("name").to_string();
            let dt_meta = document_service::meta(&registry, doctype).map_err(engine_error)?;
            let mut filter_items: Vec<JsonValue> = Vec::new();
            match args.json("filters") {
                Some(JsonValue::Array(items)) => filter_items.extend(items.clone()),
                Some(JsonValue::Object(map)) => {
                    for (k, v) in map {
                        if let Some(pair) = v.as_array() {
                            if pair.len() == 2 {
                                filter_items.push(json!([k, pair[0], pair[1]]));
                                continue;
                            }
                        }
                        filter_items.push(json!([k, "=", v]));
                    }
                }
                Some(JsonValue::String(raw)) => {
                    if let Ok(parsed) = serde_json::from_str::<JsonValue>(&raw) {
                        match parsed {
                            JsonValue::Array(items) => filter_items.extend(items),
                            JsonValue::Object(map) => {
                                for (k, v) in map {
                                    filter_items.push(json!([k, "=", v]));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            // `link_query` Server Script hook (Frappe get_query equivalent):
            // scripts on the target DocType may return extra filters.
            if let Some(extra) = crate::scripts::link_query(
                &ctx,
                doctype,
                txt,
                &args.json("filters").unwrap_or(JsonValue::Null),
            ) {
                match extra {
                    JsonValue::Array(items) => filter_items.extend(items),
                    JsonValue::Object(map) => {
                        for (k, v) in map {
                            if let Some(pair) = v.as_array() {
                                if pair.len() == 2 {
                                    filter_items.push(json!([k, pair[0], pair[1]]));
                                    continue;
                                }
                            }
                            filter_items.push(json!([k, "=", v]));
                        }
                    }
                    _ => {}
                }
            }
            let mut fields = vec!["name".to_string()];
            if !dt_meta.title_field.is_empty() && dt_meta.title_field != "name" {
                fields.push(dt_meta.title_field.clone());
            }
            if !dt_meta.image_field.is_empty() && !fields.contains(&dt_meta.image_field) {
                fields.push(dt_meta.image_field.clone());
            }
            for sf in dt_meta
                .search_fields
                .split(',')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                if !fields.iter().any(|f| f == sf) {
                    fields.push(sf.to_string());
                }
            }
            let options = ListOptions {
                limit: page_length,
                fields,
                filters: JsonValue::Array(filter_items),
                ..Default::default()
            };
            let (mut docs, _) = document_service::list_with_ctx(db.connection(), &registry, doctype, &user, &options, Some(&ctx))
                .await
                .map_err(engine_error)?;
            if !txt.is_empty() {
                // Frappe search matches txt across name/title/search_fields
                // (OR), while structured filters AND on top. Our filter DSL
                // is AND-only, so the text match happens in-memory here.
                let needle = txt.to_ascii_lowercase();
                let mut hay_fields = vec![searchfield.clone()];
                if !dt_meta.title_field.is_empty() {
                    hay_fields.push(dt_meta.title_field.clone());
                }
                for sf in dt_meta
                    .search_fields
                    .split(',')
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                {
                    if !hay_fields.iter().any(|f| f == sf) {
                        hay_fields.push(sf.to_string());
                    }
                }
                docs.retain(|row| {
                    hay_fields.iter().any(|f| {
                        row.get(f)
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_ascii_lowercase().contains(&needle))
                            .unwrap_or(false)
                    })
                });
                docs.truncate(page_length.max(0) as usize);
            }
            let title_field = dt_meta.title_field.clone();
            let image_field = dt_meta.image_field.clone();
            let results: Vec<JsonValue> = docs
                .iter()
                .map(|row| {
                    let value = row.get("name").and_then(JsonValue::as_str).unwrap_or("");
                    let label = if title_field.is_empty() {
                        value
                    } else {
                        row.get(&title_field)
                            .and_then(JsonValue::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(value)
                    };
                    // Frappe build_for_autosuggest: description joins the
                    // title/search field values (deduped, non-empty).
                    let mut parts: Vec<String> = Vec::new();
                    let mut push = |v: Option<&str>| {
                        if let Some(text) = v.map(str::trim).filter(|s| !s.is_empty()) {
                            if text != label && text != value && !parts.iter().any(|p| p == text) {
                                parts.push(text.to_string());
                            }
                        }
                    };
                    if !title_field.is_empty() {
                        push(row.get(&title_field).and_then(JsonValue::as_str));
                    }
                    for sf in dt_meta.search_fields.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        push(row.get(sf).and_then(JsonValue::as_str));
                    }
                    let mut item = json!({
                        "label": label,
                        "value": value,
                        "description": parts.join(", "),
                    });
                    if !image_field.is_empty() {
                        if let Some(img) = row
                            .get(&image_field)
                            .and_then(JsonValue::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            item["image"] = json!(img);
                        }
                    }
                    item
                })
                .collect();
            message(JsonValue::Array(results))
        }

        // Frappe ping (public): the canonical liveness method.
        "ping" => message(json!("pong")),

        "frappe.auth.get_logged_user" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            message(json!(user.email))
        }

        "frappe.utils.now" => {
            let now = chrono::Utc::now()
                .naive_utc()
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            message(json!(now))
        }

        "frappe.client.get_list" | "frappe.client.get_count" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let mut options = ListOptions::from_query(&args.params).map_err(engine_error)?;
            if method.ends_with("get_count") {
                options.limit = 1;
            }
            let (docs, total) =
                document_service::list_with_ctx(db.connection(), &registry, doctype, &user, &options, Some(&ctx))
                    .await
                    .map_err(engine_error)?;
            if method.ends_with("get_count") {
                message(json!(total))
            } else {
                message(JsonValue::Array(docs))
            }
        }

        "frappe.utils.global_search.search" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let text = args.str("text").unwrap_or("");
            let start = args
                .str("start")
                .and_then(|value| value.trim().parse().ok())
                .unwrap_or(0);
            let limit = args
                .str("limit")
                .and_then(|value| value.trim().parse().ok())
                .unwrap_or(20);
            let hits = crate::search::global(db.connection(), &registry, &user, text, start, limit)
                .await
                .map_err(engine_error)?;
            message(hits)
        }

        "frappe.utils.log_error" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let error = args
                .str("message")
                .or_else(|| args.str("error"))
                .unwrap_or("");
            let method = args
                .str("method")
                .or_else(|| args.str("title"))
                .unwrap_or("");
            crate::audit::record_error(&ctx, method, error, &user.email).await;
            message(JsonValue::Null)
        }

        "frappe.client.get" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let name = args.str("name").ok_or_else(|| missing("name"))?;
            let doc = document_service::get_with_ctx(db.connection(), &registry, doctype, name, &user, Some(&ctx))
                .await
                .map_err(engine_error)?;
            message(doc.as_json())
        }

        "frappe.client.insert" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let mut doc = args
                .json("doc")
                .and_then(as_document)
                .ok_or_else(|| missing("doc"))?;
            let doctype = doc
                .get_str("doctype")
                .map(str::to_string)
                .or_else(|| args.str("doctype").map(str::to_string))
                .ok_or_else(|| missing("doctype"))?;
            let is_user = doctype.eq_ignore_ascii_case("User");
            if is_user {
                crate::users_sync::validate_create(&doc)?;
            }
            crate::comments::prepare_create(db.connection(), &registry, &user, &doctype, &mut doc)
                .await
                .map_err(engine_error)?;
            let source = doc.clone();
            let created =
                document_service::create(&ctx, db.connection(), &registry, &doctype, doc, &user)
                    .await
                    .map_err(engine_error)?;
            crate::cache::touch(&ctx, &doctype, created.get_str("name").unwrap_or_default());
            crate::realtime::publish(
                &ctx,
                "create",
                &doctype,
                created.get_str("name").unwrap_or_default(),
                Some(&created.as_json()),
            );
            if is_user {
                let mut merged = created.clone();
                if let Some(password) = source.get_str("new_password") {
                    merged.set("new_password", password);
                }
                crate::users_sync::finish_create(&ctx, &merged).await?;
            }
            message(created.as_json())
        }

        "frappe.client.update" | "frappe.client.save" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doc = args
                .json("doc")
                .and_then(as_document)
                .ok_or_else(|| missing("doc"))?;
            let doctype = doc
                .get_str("doctype")
                .map(str::to_string)
                .or_else(|| args.str("doctype").map(str::to_string))
                .ok_or_else(|| missing("doctype"))?;
            let name = doc
                .get_str("name")
                .map(str::to_string)
                .or_else(|| args.str("name").map(str::to_string))
                .ok_or_else(|| missing("name"))?;
            let is_user = doctype.eq_ignore_ascii_case("User");
            let source = doc.clone();
            let updated =
                document_service::update(&ctx, db.connection(), &registry, &doctype, &name, doc, &user)
                    .await
                    .map_err(engine_error)?;
            crate::cache::touch(&ctx, &doctype, &name);
            crate::realtime::publish(&ctx, "update", &doctype, &name, Some(&updated.as_json()));
            if is_user {
                crate::users_sync::finish_update(&ctx, &name, &source).await?;
            }
            message(updated.as_json())
        }

        "frappe.client.set_value" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let name = args.str("name").ok_or_else(|| missing("name"))?;
            let mut patch = match args.json("fieldname") {
                Some(JsonValue::Object(map)) => Document::from_value(JsonValue::Object(map)),
                Some(JsonValue::String(field)) => {
                    let mut patch = Document::new();
                    patch.set(&field, args.json("value").unwrap_or(JsonValue::Null));
                    patch
                }
                _ => Document::new(),
            };
            if let Some(JsonValue::Object(values)) = args.json("values") {
                for (field, value) in values {
                    patch.set(&field, value);
                }
            }
            if patch.is_empty() {
                return Err(missing("fieldname"));
            }
            let is_user = doctype.eq_ignore_ascii_case("User");
            let source = patch.clone();
            let updated =
                document_service::update(&ctx, db.connection(), &registry, doctype, name, patch, &user)
                    .await
                    .map_err(engine_error)?;
            crate::cache::touch(&ctx, doctype, name);
            crate::realtime::publish(&ctx, "update", doctype, name, Some(&updated.as_json()));
            if is_user {
                crate::users_sync::finish_update(&ctx, name, &source).await?;
            }
            message(updated.as_json())
        }

        "frappe.client.delete" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let name = args.str("name").ok_or_else(|| missing("name"))?;
            let is_user = doctype.eq_ignore_ascii_case("User");
            if is_user {
                crate::users_sync::guard_delete(name, &user.email)?;
            }
            let blob = crate::controllers::files::blob_url(&ctx, doctype, name).await;
            let force = flag(&args, "force", false);
            document_service::delete(&ctx, db.connection(), &registry, doctype, name, &user, force)
                .await
                .map_err(engine_error)?;
            crate::cache::touch(&ctx, doctype, name);
            crate::realtime::publish(&ctx, "delete", doctype, name, None);
            if let Some(url) = blob {
                crate::controllers::files::remove_url(&ctx, &url).await;
            }
            if is_user {
                crate::users_sync::finish_delete(&ctx, name).await?;
            }
            message(JsonValue::Null)
        }

        "frappe.delete_file" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let name = args
                .str("file_name")
                .or_else(|| args.str("name"))
                .ok_or_else(|| missing("file_name"))?;
            let blob = crate::controllers::files::blob_url(&ctx, "File", name).await;
            document_service::delete(&ctx, db.connection(), &registry, "File", name, &user, false)
                .await
                .map_err(engine_error)?;
            if let Some(url) = blob {
                crate::controllers::files::remove_url(&ctx, &url).await;
            }
            message(JsonValue::Null)
        }

        "frappe.client.submit" | "frappe.client.cancel" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let name = args.str("name").ok_or_else(|| missing("name"))?;
            let submit = method.ends_with("submit");

            let doc = if submit {
                document_service::submit(&ctx, db.connection(), &registry, doctype, name, &user).await
            } else {
                document_service::cancel(&ctx, db.connection(), &registry, doctype, name, &user).await
            }
            .map_err(engine_error)?;
            crate::cache::touch(&ctx, doctype, name);
            crate::realtime::publish(
                &ctx,
                if submit { "submit" } else { "cancel" },
                doctype,
                name,
                Some(&doc.as_json()),
            );
            message(doc.as_json())
        }

        "frappe.client.rename_doc" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let old_name = args.str("old_name").ok_or_else(|| missing("old_name"))?;
            let new_name = args.str("new_name").ok_or_else(|| missing("new_name"))?;
            document_service::rename(
                db.connection(),
                &registry,
                doctype,
                old_name,
                new_name,
                &user,
            )
            .await
            .map_err(engine_error)?;
            crate::cache::touch(&ctx, doctype, old_name);
            crate::cache::touch(&ctx, doctype, new_name);
            crate::realtime::publish(&ctx, "rename", doctype, new_name, None);
            // Frappe's frappe.client.rename_doc returns the new name.
            message(json!(new_name))
        }

        "frappe.core.doctype.user.user.change_password"
        | "frappe.core.doctype.user.user.update_password" => {
            let caller = user_from_headers(&ctx, &headers, &http_method).await?;
            let new_password = args
                .str("new_password")
                .ok_or_else(|| missing("new_password"))?;
            if new_password.chars().count() < 8 {
                return Err(Error::BadRequest(
                    "Password must be at least 8 characters".into(),
                ));
            }
            let target = args
                .str("user")
                .filter(|email| !email.is_empty() && *email != caller.email)
                .map(str::to_string);
            if let Some(target) = target {
                // Resetting somebody else's password is an administrator action.
                if !caller.is_admin() {
                    return Err(Error::CustomError(
                        StatusCode::FORBIDDEN,
                        ErrorDetail::with_reason("Not permitted to update another user's password"),
                    ));
                }
                let user = crate::models::users::Model::find_by_email(&ctx.db, &target)
                    .await
                    .map_err(|_| Error::BadRequest(format!("User {target} not found")))?;
                user.into_active_model()
                    .reset_password(&ctx.db, new_password)
                    .await?;
                let _ = crate::sessions::remove_for_user(&ctx, &target, None).await;
                return message(json!("Password updated"));
            }

            let user = crate::models::users::Model::find_by_email(&ctx.db, &caller.email)
                .await
                .map_err(|_| Error::Unauthorized("Invalid session".into()))?;
            if method.ends_with("change_password") {
                let old_password = args
                    .str("old_password")
                    .ok_or_else(|| missing("old_password"))?;
                if !user.verify_password(old_password) {
                    return Err(Error::BadRequest("Old password is incorrect".into()));
                }
            }
            user.into_active_model()
                .reset_password(&ctx.db, new_password)
                .await?;
            message(json!("Password updated"))
        }

        "frappe.share.add" | "frappe.share.remove" | "frappe.share.get_users" => {
            let caller = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let name = args.str("name").ok_or_else(|| missing("name"))?;
            let dt = registry.get(doctype).ok_or_else(|| {
                Error::CustomError(
                    StatusCode::NOT_FOUND,
                    ErrorDetail::with_reason(format!("DocType {doctype} not found")),
                )
            })?;
            let allowed = caller.is_admin()
                || permissions::has_action(&dt, &caller, Action::Share)
                || shares::can_share(db.connection(), &dt.name, name, &caller)
                    .await
                    .map_err(engine_error)?;
            if !allowed {
                return Err(forbidden("Not permitted to share this document"));
            }

            if method == "frappe.share.get_users" {
                return message(JsonValue::Array(
                    shares::list_for_doc(&ctx, &dt.name, name).await?,
                ));
            }
            if method == "frappe.share.remove" {
                let who = args.str("user").ok_or_else(|| missing("user"))?;
                shares::remove(&ctx, &dt.name, name, who).await?;
                return message(JsonValue::Null);
            }

            let target = shares::ShareTarget {
                user_email: args.str("user").unwrap_or("").to_string(),
                role: args.str("role").unwrap_or("").to_string(),
                everyone: flag(&args, "everyone", false),
                read: flag(&args, "read", true),
                write: flag(&args, "write", false),
                share: flag(&args, "share", false),
            };
            shares::add(&ctx, &dt.name, name, &target).await?;
            message(json!({
                "doctype": "DocShare",
                "share_doctype": dt.name,
                "docname": name,
                "user": target.user_email,
            }))
        }

        "frappe.add_user_permission"
        | "frappe.permissions.add_user_permission"
        | "frappe.remove_user_permission"
        | "frappe.permissions.remove_user_permission" => {
            let caller = user_from_headers(&ctx, &headers, &http_method).await?;
            let allow = args.str("allow").ok_or_else(|| missing("allow"))?;
            let for_value = args.str("for_value").ok_or_else(|| missing("for_value"))?;
            let applicable_for = args.str("applicable_for").unwrap_or("");
            let email = args.str("user").unwrap_or(&caller.email).to_string();
            if !email.eq_ignore_ascii_case(&caller.email) && !caller.is_admin() {
                return Err(forbidden(
                    "Not permitted to change another user's permissions",
                ));
            }
            if method.ends_with("remove_user_permission") {
                crate::user_permissions::remove(&ctx, &email, allow, for_value, applicable_for)
                    .await?;
                message(json!({ "message": "User Permission removed" }))
            } else {
                crate::user_permissions::add(&ctx, &email, allow, for_value, applicable_for)
                    .await?;
                message(json!({ "message": "User Permission added" }))
            }
        }

        "frappe.get_user_permissions" => {
            let caller = user_from_headers(&ctx, &headers, &http_method).await?;
            let rows = crate::user_permissions::list(&ctx, &caller.email).await?;
            let mut grouped = Map::new();
            for row in rows {
                let Some(allow) = row.get("allow").and_then(JsonValue::as_str) else {
                    continue;
                };
                let values = grouped
                    .entry(allow.to_string())
                    .or_insert_with(|| JsonValue::Array(Vec::new()));
                if let (JsonValue::Array(values), Some(value)) =
                    (values, row.get("for_value").cloned())
                {
                    values.push(value);
                }
            }
            message(json!({ "user_permissions": grouped }))
        }

        "frappe.get_roles" => {
            let caller = user_from_headers(&ctx, &headers, &http_method).await?;
            message(JsonValue::Array(
                caller
                    .roles
                    .iter()
                    .map(|role| json!(role))
                    .collect::<Vec<_>>(),
            ))
        }

        // Translations (Frappe frappe.translate.*): the Desk loads the dict
        // for the user's language at boot and resolves strings through __().
        // v1: dictionary lookup only (no plural forms, context keys or
        // .po import/export).
        "frappe.translate.get_translation_dict" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let language = match args.str("language") {
                Some(l) => l.to_string(),
                None => document_service::get(db.connection(), &registry, "User", &user.email, &user)
                    .await
                    .ok()
                    .and_then(|u| u.get_str("language").map(str::to_string))
                    .unwrap_or_else(|| "en".to_string()),
            };
            let opts = ListOptions {
                limit: 5000,
                fields: vec![
                    "source_text".to_string(),
                    "translated_text".to_string(),
                    "context".to_string(),
                ],
                filters: json!([["language", "=", language]]),
                ..Default::default()
            };
            let (rows, _) =
                document_service::list(db.connection(), &registry, "Translation", &user, &opts)
                    .await
                    .map_err(engine_error)?;
            let mut dict = Map::new();
            for row in rows {
                if let (Some(src), Some(dst)) = (
                    row.get("source_text").and_then(JsonValue::as_str),
                    row.get("translated_text").and_then(JsonValue::as_str),
                ) {
                    let context = row
                        .get("context")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("");
                    if context.is_empty() {
                        dict.insert(src.to_string(), json!(dst));
                    } else {
                        dict.insert(format!("{src}:{context}"), json!(dst));
                    }
                }
            }
            message(json!({ "language": language, "dict": JsonValue::Object(dict) }))
        }

        "frappe.translate.translate" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let text = args.str("text").ok_or_else(|| missing("text"))?;
            let language = args
                .str("language")
                .unwrap_or("en")
                .to_string();
            if language == "en" {
                return message(json!(text));
            }
            let opts = ListOptions {
                limit: 1,
                fields: vec!["translated_text".to_string()],
                filters: json!([
                    ["language", "=", language],
                    ["source_text", "=", text],
                ]),
                ..Default::default()
            };
            let (rows, _) =
                document_service::list(db.connection(), &registry, "Translation", &user, &opts)
                    .await
                    .map_err(engine_error)?;
            let translated = rows
                .first()
                .and_then(|r| r.get("translated_text"))
                .and_then(JsonValue::as_str)
                .unwrap_or(text);
            message(json!(translated))
        }

        // PO import/export (Frappe syncs per-app .po files into
        // tabTranslation; doktype carries the PO text over the API).
        // Admin-gated, like the translations workspace.
        "doktype.translate.export_po" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Exporting translations requires an administrator"));
            }
            let language = args
                .str("language")
                .ok_or_else(|| missing("language"))?
                .to_string();
            let opts = ListOptions {
                limit: 5000,
                fields: vec!["*".to_string()],
                filters: json!([["language", "=", language]]),
                ..Default::default()
            };
            let (rows, _) =
                document_service::list(db.connection(), &registry, "Translation", &user, &opts)
                    .await
                    .map_err(engine_error)?;
            let mut entries = Vec::new();
            for row in rows {
                let context = row
                    .get("context")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let plural_src = row
                    .get("source_text_plural")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let mut msgstrs = vec![row
                    .get("translated_text")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_string()];
                if let Some(list) = row
                    .get("translated_text_plural")
                    .and_then(JsonValue::as_str)
                    .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
                {
                    msgstrs.extend(list);
                }
                entries.push(crate::translate_po::PoEntry {
                    context: (!context.is_empty()).then_some(context),
                    msgid: row
                        .get("source_text")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("")
                        .to_string(),
                    msgid_plural: (!plural_src.is_empty()).then_some(plural_src),
                    msgstrs,
                });
            }
            let po = crate::translate_po::render_po(&entries, &language);
            message(json!({ "language": language, "po": po, "count": entries.len() }))
        }

        "doktype.translate.import_po" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Importing translations requires an administrator"));
            }
            let language = args
                .str("language")
                .ok_or_else(|| missing("language"))?
                .to_string();
            let po_text = args.str("po").ok_or_else(|| missing("po"))?.to_string();
            let entries = crate::translate_po::parse_po(&po_text)
                .map_err(Error::BadRequest)?;
            let opts = ListOptions {
                limit: 5000,
                fields: vec![
                    "name".to_string(),
                    "source_text".to_string(),
                    "context".to_string(),
                ],
                filters: json!([["language", "=", language]]),
                ..Default::default()
            };
            let (rows, _) =
                document_service::list(db.connection(), &registry, "Translation", &user, &opts)
                    .await
                    .map_err(engine_error)?;
            let mut existing: std::collections::HashMap<(String, String), String> =
                std::collections::HashMap::new();
            for row in rows {
                if let (Some(name), Some(src)) = (
                    row.get("name").and_then(JsonValue::as_str),
                    row.get("source_text").and_then(JsonValue::as_str),
                ) {
                    let context = row
                        .get("context")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("")
                        .to_string();
                    existing.insert((src.to_string(), context), name.to_string());
                }
            }
            let (mut imported, mut updated, mut skipped) = (0i64, 0i64, 0i64);
            for entry in entries {
                let singular = entry.msgstrs.first().cloned().unwrap_or_default();
                if entry.msgid.is_empty() || singular.is_empty() {
                    skipped += 1;
                    continue;
                }
                let context = entry.context.clone().unwrap_or_default();
                let mut doc = serde_json::Map::new();
                let mut put = |k: &str, v: &str| {
                    doc.insert(k.to_string(), json!(v));
                };
                put("language", &language);
                put("source_text", &entry.msgid);
                put("translated_text", &singular);
                put("context", &context);
                put(
                    "source_text_plural",
                    entry.msgid_plural.as_deref().unwrap_or(""),
                );
                let plural_rest = if entry.msgstrs.len() > 1 {
                    serde_json::to_string(&entry.msgstrs[1..]).unwrap_or_default()
                } else {
                    String::new()
                };
                put("translated_text_plural", &plural_rest);
                let key = (entry.msgid.clone(), context);
                let document = Document::from_value(JsonValue::Object(doc));
                match existing.get(&key) {
                    Some(name) => {
                        document_service::update(
                            &ctx,
                            db.connection(),
                            &registry,
                            "Translation",
                            name,
                            document,
                            &user,
                        )
                        .await
                        .map_err(engine_error)?;
                        updated += 1;
                    }
                    None => {
                        let created = document_service::create(
                            &ctx,
                            db.connection(),
                            &registry,
                            "Translation",
                            document,
                            &user,
                        )
                        .await
                        .map_err(engine_error)?;
                        if let Some(name) = created.name() {
                            existing.insert(key, name.to_string());
                        }
                        imported += 1;
                    }
                }
            }
            message(json!({
                "language": language,
                "imported": imported,
                "updated": updated,
                "skipped": skipped,
            }))
        }

        "doktype.automation.run_flow" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Running automation flows requires an administrator"));
            }
            let flow_name = args.str("flow").ok_or_else(|| missing("flow"))?.to_string();
            let doc_type = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let doc_name = args.str("name").ok_or_else(|| missing("name"))?;
            let doc = document_service::get(db.connection(), &registry, doc_type, doc_name, &user)
                .await
                .map_err(engine_error)?;
            let result = crate::automation_engine::run_flow_now(
                &ctx,
                db.connection(),
                &registry,
                &flow_name,
                &doc.as_json(),
                &user.email,
            )
            .await
            .map_err(Error::BadRequest)?;
            message(result)
        }

        "doktype.automation.emit" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Emitting automation events requires an administrator"));
            }
            let event = args.str("event").ok_or_else(|| missing("event"))?.to_string();
            let payload = args.json("payload").unwrap_or_else(|| json!({}));
            let result = crate::automation_engine::emit_event(
                &ctx,
                db.connection(),
                &registry,
                &event,
                &payload,
                &user.email,
            )
            .await
            .map_err(Error::BadRequest)?;
            message(result)
        }

        "doktype.automation.capabilities" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Automation capabilities require an administrator"));
            }
            message(json!({
                "triggers": [
                    "Doc Created", "Doc Updated", "Field Value Changed",
                    "Doc Deleted", "Doc Submitted", "Doc Cancelled",
                    "Date Based", "Scheduled", "Custom Event", "Manual",
                ],
                "actions": [
                    {"action_type": "SetFieldValue", "label": "Set Field Value"},
                    {"action_type": "CreateDocument", "label": "Create Document"},
                    {"action_type": "IncrementFieldValue", "label": "Increment Field Value"},
                    {"action_type": "SendNotification", "label": "Send Notification"},
                    {"action_type": "AssignToUser", "label": "Assign To User"},
                    {"action_type": "CallWebhook", "label": "Call Webhook"},
                    {"action_type": "RunScript", "label": "Run Script"},
                ],
                "step_types": ["Action", "Wait", "WaitForEvent", "If"],
            }))
        }

        "doktype.integrations.fetch" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Integration requests require an administrator"));
            }
            let url = args.str("url").ok_or_else(|| missing("url"))?.to_string();
            let spec = crate::integrations::FetchSpec {
                service: args.str("service").unwrap_or("HTTP").to_string(),
                method: args.str("method").unwrap_or("GET").to_string(),
                url,
                headers: crate::integrations::header_map_from(args.json("headers").as_ref()),
                body: args.json("data"),
                timeout_secs: args
                    .str("timeout")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(30),
                reference_doctype: args.str("reference_doctype").map(str::to_string),
                reference_docname: args.str("reference_docname").map(str::to_string),
                description: args.str("description").map(str::to_string),
            };
            let outcome = crate::integrations::fetch(&ctx, db.connection(), &registry, &spec)
                .await
                .map_err(Error::BadRequest)?;
            message(json!({
                "status": outcome.status,
                "headers": outcome.headers,
                "data": outcome.body_json,
                "text": outcome.body_text,
                "request_id": outcome.request_id,
            }))
        }

        "doktype.integrations.geocode" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Geocoding requires an administrator"));
            }
            let query = args.str("query").ok_or_else(|| missing("query"))?.to_string();
            let result = crate::integrations::geocode(&ctx, db.connection(), &registry, &query)
                .await
                .map_err(Error::BadRequest)?;
            message(result)
        }

        "doktype.integrations.capabilities" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Integration capabilities require an administrator"));
            }
            message(crate::integrations::capabilities())
        }

        // LDAP directory authentication (LDAP Settings single): resolves
        // the user DN and binds as the user. Admin-gated for now; the
        // login-page wiring calls the same service function in-process.
        "doktype.integrations.ldap_authenticate" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("LDAP authentication requires an administrator"));
            }
            let username = args.str("username").ok_or_else(|| missing("username"))?.to_string();
            let password = args.str("password").unwrap_or("").to_string();
            let outcome =
                crate::integrations::ldap_authenticate(db.connection(), &registry, &username, &password)
                    .await;
            message(outcome)
        }

        "doktype.flow.new_session" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let agent = args.str("agent").ok_or_else(|| missing("agent"))?.to_string();
            let result = crate::flow::new_session(
                &ctx,
                db.connection(),
                &registry,
                &agent,
                args.str("model"),
                args.str("title"),
                args.str("source").unwrap_or("Manual"),
                &user,
            )
            .await
            .map_err(Error::BadRequest)?;
            message(result)
        }

        "doktype.flow.chat" => {
            let user = match user_from_headers(&ctx, &headers, &http_method).await {
                Ok(u) => u,
                Err(_) => crate::permissions::UserContext::new("Guest", vec!["All".to_string()]),
            };
            let session = args.str("session").ok_or_else(|| missing("session"))?.to_string();
            let text = args.str("message").ok_or_else(|| missing("message"))?.to_string();
            let result = crate::flow::chat_as(
                &ctx,
                db.connection(),
                &registry,
                &session,
                &text,
                &user,
                args.str("guest_token"),
            )
            .await
            .map_err(Error::BadRequest)?;
            message(result)
        }

        // Approval gating resume: execute (or reject) the tool calls a
        // Confirm-mode run parked on, then continue the model loop.
        // Owner/System Manager/admin gate lives in flow::approve.
        "doktype.flow.approve" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let session = args.str("session").ok_or_else(|| missing("session"))?.to_string();
            let approved = matches!(
                args.str("approved").map(str::trim),
                Some("true") | Some("1") | Some("True") | Some("yes")
            );
            let result = crate::flow::approve(
                &ctx,
                db.connection(),
                &registry,
                &session,
                args.str("run"),
                approved,
                &user,
            )
            .await
            .map_err(Error::BadRequest)?;
            message(result)
        }

        "doktype.flow.guest_session" => {
            let agent = args.str("agent").ok_or_else(|| missing("agent"))?.to_string();
            let result = crate::flow::guest_session(&ctx, db.connection(), &registry, &agent)
                .await
                .map_err(Error::BadRequest)?;
            message(result)
        }

        "doktype.flow.enabled" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let _ = user;
            message(json!({ "enabled": crate::flow::enabled() }))
        }

        // Website template gallery: list Tailwind starter templates and
        // instantiate one as a published Web Page in one call.
        "doktype.website.templates" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Website templates require an administrator"));
            }
            message(JsonValue::Array(crate::website::website_templates()))
        }

        "doktype.website.apply_template" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Website templates require an administrator"));
            }
            let template = args.str("template").ok_or_else(|| missing("template"))?.to_string();
            let route = args.str("route").ok_or_else(|| missing("route"))?.to_string();
            let created = crate::website::apply_template(
                &ctx,
                db.connection(),
                &registry,
                &user,
                &template,
                &route,
                args.str("title"),
            )
            .await
            .map_err(Error::BadRequest)?;
            message(created)
        }

        "doktype.studio.app_boot" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let app_name = args.str("app").ok_or_else(|| missing("app"))?.to_string();
            let boot = crate::studio::app_boot(&ctx, db.connection(), &registry, &app_name, &user)
                .await
                .map_err(Error::BadRequest)?;
            message(boot)
        }

        "doktype.studio.publish_page" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Publishing studio pages requires an administrator"));
            }
            let page_name = args.str("page").ok_or_else(|| missing("page"))?.to_string();
            let published = args.str("published").map(|s| s == "1" || s.eq_ignore_ascii_case("true")).unwrap_or(true);
            let mut patch = Document::new();
            patch.set("published", json!(if published { 1 } else { 0 }));
            document_service::update_with_options(
                &ctx,
                db.connection(),
                &registry,
                "Studio Page",
                &page_name,
                patch,
                &user,
                document_service::SaveOptions {
                    ignore_permissions: true,
                    ..Default::default()
                },
            )
            .await
            .map_err(engine_error)?;
            message(json!({ "page": page_name, "published": published }))
        }

        "doktype.integrations.slack" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Slack notifications require an administrator"));
            }
            let webhook = args.str("webhook").ok_or_else(|| missing("webhook"))?.to_string();
            let text = args.str("text").ok_or_else(|| missing("text"))?.to_string();
            let fields = args.json("fields");
            let outcome = crate::integrations::slack_notify(
                &ctx,
                db.connection(),
                &registry,
                &webhook,
                &text,
                fields.as_ref().and_then(|v| v.as_object()).cloned().as_ref().unwrap_or(&serde_json::Map::new()),
            )
            .await
            .map_err(Error::BadRequest)?;
            message(json!({ "status": outcome.status, "request_id": outcome.request_id }))
        }

        // Mail-to-doc (Frappe email account append_to + receive.py
        // _create_reference_document): an inbound email creates a document of
        // an `email_append_to` DocType, deriving subject/sender/account
        // fields from the DocType meta, and links a Communication.
        // v1: no IMAP pulling (mail is handed in by the mail system) and no
        // subject-matching against existing documents (always creates).
        "doktype.email.receive" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Receiving email requires an administrator"));
            }
            let doctype = args
                .str("doctype")
                .ok_or_else(|| missing("doctype"))?
                .to_string();
            let meta = document_service::meta(&registry, &doctype).map_err(engine_error)?;
            if !meta.email_append_to {
                return Err(Error::BadRequest(format!(
                    "DocType {doctype} does not allow email append (email_append_to)"
                )));
            }
            let subject = args.str("subject").unwrap_or("").to_string();
            let sender = args
                .str("sender")
                .ok_or_else(|| missing("sender"))?
                .to_string();
            let mut data = Map::new();
            if !meta.subject_field.is_empty() {
                // Frappe truncates the subject to 140 chars for the title.
                data.insert(
                    meta.subject_field.clone(),
                    json!(subject.chars().take(140).collect::<String>()),
                );
            }
            if !meta.sender_field.is_empty() {
                data.insert(meta.sender_field.clone(), json!(sender));
            }
            if !meta.sender_name_field.is_empty() {
                if let Some(name) = args.str("sender_name") {
                    data.insert(meta.sender_name_field.clone(), json!(name));
                }
            }
            if !meta.recipient_account_field.is_empty() {
                if let Some(account) = args.str("email_account") {
                    data.insert(meta.recipient_account_field.clone(), json!(account));
                }
            }
            // Frappe sets ignore_mandatory for mail-created docs.
            let saved = document_service::create_with_options(
                &ctx,
                db.connection(),
                &registry,
                &doctype,
                Document::from_value(JsonValue::Object(data)),
                &user,
                document_service::SaveOptions {
                    ignore_mandatory: true,
                    ..Default::default()
                },
            )
            .await
            .map_err(engine_error)?;
            let saved_name = saved.name().unwrap_or("").to_string();
            let comm = Document::from_value(json!({
                "subject": subject,
                "sender": args.str("sender").unwrap_or(""),
                "content": args.str("content").unwrap_or(""),
                "communication_medium": "Email",
                "communication_type": "Communication",
                "sent_or_received": "Received",
                "reference_doctype": doctype,
                "reference_name": saved_name,
                "message_id": args.str("message_id").unwrap_or(""),
                "email_account": args.str("email_account").unwrap_or(""),
            }));
            let communication =
                document_service::create(&ctx, db.connection(), &registry, "Communication", comm, &user)
                    .await
                    .map_err(engine_error)?;
            message(json!({
                "document": saved_name,
                "communication": communication.name().unwrap_or(""),
            }))
        }

        // HTML/Jinja print formats for preview + browser print (Frappe needs
        // an external wkhtmltopdf/Chrome for HTML->PDF; doktype keeps Typst
        // for server-side PDF and executes HTML here for the browser).
        "doktype.print.render_html" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let name = args.str("name").ok_or_else(|| missing("name"))?;
            let doc = document_service::get_with_ctx(
                db.connection(),
                &registry,
                doctype,
                name,
                &user,
                Some(&ctx),
            )
            .await
            .map_err(engine_error)?;
            let dt = document_service::meta(&registry, doctype).map_err(engine_error)?;

            let mut fmt_doc = None;
            if let Some(format_name) = args.str("print_format").or_else(|| args.str("format")) {
                let fmt = document_service::get(
                    db.connection(),
                    &registry,
                    "Print Format",
                    format_name,
                    &user,
                )
                .await
                .map_err(engine_error)?;
                if fmt.get_i64("disabled").unwrap_or(0) != 0 {
                    return Err(Error::BadRequest(format!(
                        "Print Format {format_name} is disabled"
                    )));
                }
                if let Some(target) = fmt.get_str("doc_type") {
                    if !target.is_empty() && !target.eq_ignore_ascii_case(doctype) {
                        return Err(Error::BadRequest(format!(
                            "Print Format {format_name} is for {target}, not {doctype}"
                        )));
                    }
                }
                if !fmt
                    .get_str("print_format_type")
                    .unwrap_or("Typst")
                    .eq_ignore_ascii_case("Jinja")
                {
                    return Err(Error::BadRequest(format!(
                        "Print Format {format_name} is a Typst format: use the PDF download"
                    )));
                }
                fmt_doc = Some(fmt);
            } else {
                let opts = ListOptions {
                    fields: vec!["*".to_string()],
                    filters: json!([
                        ["doc_type", "=", doctype],
                        ["disabled", "=", 0],
                        ["print_format_type", "=", "Jinja"],
                    ]),
                    limit: 1,
                    ..Default::default()
                };
                if let Ok((rows, _)) = document_service::list(
                    db.connection(),
                    &registry,
                    "Print Format",
                    &user,
                    &opts,
                )
                .await
                {
                    fmt_doc = rows
                        .first()
                        .cloned()
                        .map(Document::from_value);
                }
            }

            let doc_json = doc.as_json();
            let mut context = doc_json.as_object().cloned().unwrap_or_default();
            context.insert("doc".to_string(), doc_json.clone());
            context.insert("doctype".to_string(), json!(dt.name));
            context.insert("print_letterhead".to_string(), json!(true));
            context.insert(
                "frappe".to_string(),
                json!({
                    "session": { "user": user.email },
                    "utils": { "nowdate": chrono::Local::now().format("%Y-%m-%d").to_string() },
                }),
            );

            // Letterhead markup (HTML source only in v1).
            let mut letterhead_html = String::new();
            let mut letterhead_footer = String::new();
            let wanted_lh = fmt_doc
                .as_ref()
                .and_then(|f| f.get_str("letterhead"))
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
            let lh_name = match wanted_lh {
                Some(n) => Some(n),
                None => {
                    let opts = ListOptions {
                        fields: vec!["name".to_string()],
                        filters: json!([["is_default", "=", 1], ["disabled", "!=", 1]]),
                        limit: 1,
                        ..Default::default()
                    };
                    document_service::list(db.connection(), &registry, "Letter Head", &user, &opts)
                        .await
                        .ok()
                        .and_then(|(rows, _)| {
                            rows.first()
                                .and_then(|r| r.get("name"))
                                .and_then(JsonValue::as_str)
                                .map(str::to_string)
                        })
                }
            };
            if let Some(lh_name) = lh_name {
                if let Ok(lh) = document_service::get_unchecked(
                    db.connection(),
                    &registry,
                    "Letter Head",
                    &lh_name,
                )
                .await
                {
                    if lh.get_i64("disabled").unwrap_or(0) == 0
                        && lh.get_str("source").unwrap_or("HTML").eq_ignore_ascii_case("HTML")
                    {
                        letterhead_html = lh.get_str("content").unwrap_or("").to_string();
                        letterhead_footer = lh.get_str("footer").unwrap_or("").to_string();
                    }
                }
            }

            let (html_source, css) = match &fmt_doc {
                Some(fmt) => (
                    fmt.get_str("html").unwrap_or("").to_string(),
                    fmt.get_str("css").unwrap_or("").to_string(),
                ),
                None => {
                    // No HTML format configured: a plain field table.
                    let mut body = "<h2>{{ doctype }} {{ name }}</h2><table class=\"doktype-print\"><tbody>"
                        .to_string();
                    for field in dt.data_fields() {
                        if field.hidden || field.is_table() {
                            continue;
                        }
                        let label = if field.label.is_empty() {
                            field.fieldname.clone()
                        } else {
                            field.label.clone()
                        };
                        body.push_str(&format!(
                            "<tr><th>{{{{ \"{label}\" | e }}}}</th><td>{{{{ doc.\"{fname}\" | default(\"\", true) | e }}}}</td></tr>",
                            label = label,
                            fname = field.fieldname
                        ));
                    }
                    body.push_str("</tbody></table>");
                    (body, String::new())
                }
            };

            let rendered = {
                let mut env = minijinja::Environment::new();
                env.add_template("print", &html_source)
                    .map_err(|err| Error::BadRequest(format!("Invalid print template: {err}")))?;
                let template = env
                    .get_template("print")
                    .map_err(|err| Error::BadRequest(format!("Invalid print template: {err}")))?;
                template
                    .render(minijinja::Value::from_serialize(JsonValue::Object(context)))
                    .map_err(|err| Error::BadRequest(format!("Print template failed: {err}")))?
            };

            let page = format!(
                "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title} {name}</title><style>body{{font-family:system-ui,sans-serif;margin:24px;color:#171717}} .doktype-print{{border-collapse:collapse;width:100%}} .doktype-print th,.doktype-print td{{border:1px solid #d4d4d4;padding:4px 8px;text-align:left;font-size:13px}} .doktype-print th{{background:#f5f5f5;width:30%}} {css}</style></head><body>{lh}{body}{lhf}</body></html>",
                title = dt.name,
                name = name,
                css = css,
                lh = letterhead_html,
                body = rendered,
                lhf = letterhead_footer,
            );
            message(json!({ "html": page }))
        }

        "frappe.utils.print_format.download_pdf" | "frappe.typst.download_pdf" => {
            if !crate::feature_flags::enabled(&ctx, "pdf_generation").await {
                return Err(Error::BadRequest(
                    "PDF generation is disabled (Settings → Feature flags)".to_string(),
                ));
            }
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let name = args.str("name").ok_or_else(|| missing("name"))?;
            let dt = registry
                .get(doctype)
                .ok_or_else(|| Error::BadRequest(format!("Unknown DocType '{doctype}'")))?;
            // Frappe validate_print_permission: Read OR Print may print.
            let doc = match document_service::get_with_ctx(db.connection(), &registry, doctype, name, &user, Some(&ctx))
                .await
            {
                Ok(doc) => doc,
                Err(EngineError::Permission(msg)) => {
                    permissions::check(&dt, &user, Action::Print, 0, None)
                        .map_err(|_| engine_error(EngineError::Permission(msg)))?;
                    document_service::get_unchecked(db.connection(), &registry, doctype, name)
                        .await
                        .map_err(engine_error)?
                }
                Err(err) => return Err(engine_error(err)),
            };
            // Frappe printview guard (submittable docs only): draft prints
            // need Print Settings.allow_print_for_draft, cancelled prints
            // need allow_print_for_cancelled (defaults 1/0).
            if dt.is_submittable {
                let status = doc.docstatus();
                if status == 0 || status == 2 {
                    let settings = document_service::get(
                        db.connection(),
                        &registry,
                        "Print Settings",
                        "Print Settings",
                        &user,
                    )
                    .await
                    .ok();
                    let allow_draft = settings
                        .as_ref()
                        .and_then(|s| s.get_i64("allow_print_for_draft"))
                        .unwrap_or(1)
                        != 0;
                    let allow_cancelled = settings
                        .as_ref()
                        .and_then(|s| s.get_i64("allow_print_for_cancelled"))
                        .unwrap_or(0)
                        != 0;
                    if status == 0 && !allow_draft {
                        return Err(engine_error(EngineError::Permission(
                            "Not allowed to print draft documents".into(),
                        )));
                    }
                    if status == 2 && !allow_cancelled {
                        return Err(engine_error(EngineError::Permission(
                            "Not allowed to print cancelled documents".into(),
                        )));
                    }
                }
            }
            let selected_format = args
                .str("print_format")
                .or_else(|| args.str("format"))
                .map(str::to_string)
                .or_else(|| {
                    let dpf = dt.default_print_format.trim();
                    if dpf.is_empty() {
                        None
                    } else {
                        Some(dpf.to_string())
                    }
                });

            let mut pairs: Vec<(String, String)> = Vec::new();
            let mut rows: Vec<(String, String)> = vec![
                ("DocType".to_string(), dt.name.clone()),
                ("Name".to_string(), name.to_string()),
            ];
            for field in dt.data_fields() {
                if field.hidden || field.is_table() {
                    continue;
                }
                let value = match doc.get(&field.fieldname) {
                    None | Some(JsonValue::Null) => String::new(),
                    Some(JsonValue::String(text)) => text.clone(),
                    Some(other) => other.to_string(),
                };
                let ph = field.extra.get("print_hide");
                let print_hidden = matches!(ph, Some(JsonValue::Bool(true)))
                    || matches!(ph, Some(JsonValue::Number(n)) if n.as_i64().map(|v| v != 0).unwrap_or(false));
                let phnv = field.extra.get("print_hide_if_no_value");
                let hide_no_value = matches!(phnv, Some(JsonValue::Bool(true)))
                    || matches!(phnv, Some(JsonValue::Number(n)) if n.as_i64().map(|v| v != 0).unwrap_or(false));
                if print_hidden || (hide_no_value && value.trim().is_empty()) {
                    continue;
                }
                let label = if field.label.is_empty() {
                    field.fieldname.clone()
                } else {
                    field.label.clone()
                };
                pairs.push((field.fieldname.clone(), value.clone()));
                rows.push((label, value));
            }
            if let Some(owner) = doc.owner() {
                rows.push(("Owner".to_string(), owner.to_string()));
            }
            if dt.is_submittable {
                let status = match doc.docstatus() {
                    1 => "Submitted",
                    2 => "Cancelled",
                    _ => "Draft",
                };
                rows.push(("Status".to_string(), status.to_string()));
            }

            let title = dt.name.clone();
            let mut letterhead_name: Option<String> = None;
            let source = if let Some(format_name) = selected_format {
                let fmt_doc = document_service::get(
                    db.connection(),
                    &registry,
                    "Print Format",
                    &format_name,
                    &user,
                )
                .await
                .map_err(engine_error)?;
                if fmt_doc.get_i64("disabled").unwrap_or(0) != 0 {
                    return Err(Error::BadRequest(format!(
                        "Print Format {format_name} is disabled"
                    )));
                }
                if let Some(target) = fmt_doc.get_str("doc_type") {
                    if !target.is_empty() && !target.eq_ignore_ascii_case(doctype) {
                        return Err(Error::BadRequest(format!(
                            "Print Format {format_name} is for {target}, not {doctype}"
                        )));
                    }
                }
                if fmt_doc
                    .get_str("print_format_type")
                    .unwrap_or("Typst")
                    .eq_ignore_ascii_case("Jinja")
                {
                    // HTML/Jinja server-side PDF via the optional Chrome
                    // sidecar (full edition only; Typst stays the default
                    // engine and the shipped binary embeds no browser).
                    #[cfg(feature = "full")]
                    if crate::pdf::find_chrome().is_some() {
                        let doc_json = doc.as_json();
                        let mut context =
                            doc_json.as_object().cloned().unwrap_or_default();
                        context.insert("doc".to_string(), doc_json.clone());
                        context.insert("doctype".to_string(), json!(dt.name));
                        context.insert("print_letterhead".to_string(), json!(true));
                        context.insert(
                            "frappe".to_string(),
                            json!({
                                "session": { "user": user.email },
                                "utils": { "nowdate": chrono::Local::now().format("%Y-%m-%d").to_string() },
                            }),
                        );
                        let mut env = minijinja::Environment::new();
                        env.add_template("print", fmt_doc.get_str("html").unwrap_or(""))
                            .map_err(|err| {
                                Error::BadRequest(format!("Invalid print template: {err}"))
                            })?;
                        let template = env.get_template("print").map_err(|err| {
                            Error::BadRequest(format!("Invalid print template: {err}"))
                        })?;
                        let rendered = template
                            .render(minijinja::Value::from_serialize(JsonValue::Object(
                                context,
                            )))
                            .map_err(|err| {
                                Error::BadRequest(format!("Print template failed: {err}"))
                            })?;
                        // Letterhead (HTML source), format-pinned or default.
                        let mut lh_header = String::new();
                        let mut lh_footer = String::new();
                        let wanted_lh = fmt_doc
                            .get_str("letterhead")
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_string);
                        let lh_name = match wanted_lh {
                            Some(n) => Some(n),
                            None => {
                                let opts = ListOptions {
                                    fields: vec!["name".to_string()],
                                    filters: json!([
                                        ["is_default", "=", 1],
                                        ["disabled", "!=", 1]
                                    ]),
                                    limit: 1,
                                    ..Default::default()
                                };
                                document_service::list(
                                    db.connection(),
                                    &registry,
                                    "Letter Head",
                                    &user,
                                    &opts,
                                )
                                .await
                                .ok()
                                .and_then(|(rows, _)| {
                                    rows.first()
                                        .and_then(|r| r.get("name"))
                                        .and_then(JsonValue::as_str)
                                        .map(str::to_string)
                                })
                            }
                        };
                        if let Some(lh_name) = lh_name {
                            if let Ok(lh) = document_service::get_unchecked(
                                db.connection(),
                                &registry,
                                "Letter Head",
                                &lh_name,
                            )
                            .await
                            {
                                if lh.get_i64("disabled").unwrap_or(0) == 0
                                    && lh
                                        .get_str("source")
                                        .unwrap_or("HTML")
                                        .eq_ignore_ascii_case("HTML")
                                {
                                    lh_header = lh.get_str("content").unwrap_or("").to_string();
                                    lh_footer = lh.get_str("footer").unwrap_or("").to_string();
                                }
                            }
                        }
                        let css = fmt_doc.get_str("css").unwrap_or("");
                        let page = format!(
                            "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title} {name}</title><style>body{{font-family:system-ui,sans-serif;margin:24px;color:#171717}} {css}</style></head><body>{lh}{body}{lhf}</body></html>",
                            title = dt.name,
                            name = name,
                            css = css,
                            lh = lh_header,
                            body = rendered,
                            lhf = lh_footer,
                        );
                        let bytes = crate::pdf::render_pdf_via_chrome(&page).await.map_err(
                            |err| {
                                Error::BadRequest(format!(
                                    "Chrome sidecar PDF failed: {err}"
                                ))
                            },
                        )?;
                        let safe = |text: &str| -> String {
                            text.chars()
                                .map(|c| {
                                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                                        c
                                    } else {
                                        '-'
                                    }
                                })
                                .collect()
                        };
                        let filename = format!("{}-{}.pdf", safe(&dt.name), safe(name));
                        return Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_TYPE, "application/pdf")
                            .header(
                                header::CONTENT_DISPOSITION,
                                format!("attachment; filename=\"{filename}\""),
                            )
                            .header(header::CACHE_CONTROL, "no-store")
                            .body(Body::from(bytes))
                            .map_err(|err| Error::Message(err.to_string()));
                    }
                    return Err(Error::BadRequest(format!(
                        "Print Format {format_name} is an HTML/Jinja format: use Preview and print from the browser, or install a Chrome/Chromium sidecar (set DOKTYPE_CHROME_BIN; full edition only) for server-side PDF (Typst formats always render server-side)"
                    )));
                }
                letterhead_name = fmt_doc
                    .get_str("letterhead")
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_string);
                let template = fmt_doc.get_str("template").unwrap_or("").trim();
                if template.is_empty() {
                    return Err(Error::BadRequest(format!(
                        "Print Format {format_name} has no template"
                    )));
                }
                crate::pdf::format_template(doctype, name, &pairs, template)
            } else {
                crate::pdf::document_template(&title, &format!("{} · {}", dt.name, name), &rows)
            };
            // Letterhead: format-pinned, else the default Letter Head.
            let resolved_lh = 'lh: {
                let mut wanted: Option<String> = letterhead_name;
                if wanted.is_none() && registry.contains("Letter Head") {
                    let opts = document_service::ListOptions {
                        fields: vec!["name".to_string()],
                        filters: json!([["is_default", "=", 1], ["disabled", "!=", 1]]),
                        limit: 1,
                        ..Default::default()
                    };
                    if let Ok((rows, _)) = document_service::list(
                        db.connection(),
                        &registry,
                        "Letter Head",
                        &user,
                        &opts,
                    )
                    .await
                    {
                        wanted = rows
                            .first()
                            .and_then(|r| r.get("name"))
                            .and_then(JsonValue::as_str)
                            .map(str::to_string);
                    }
                }
                let Some(lh_name) = wanted else { break 'lh None };
                let Ok(lh_doc) = document_service::get_unchecked(
                    db.connection(),
                    &registry,
                    "Letter Head",
                    &lh_name,
                )
                .await
                else {
                    break 'lh None;
                };
                if lh_doc.get_i64("disabled").unwrap_or(0) != 0 {
                    break 'lh None;
                }
                let src_type = lh_doc.get_str("source").unwrap_or("HTML").to_string();
                let align = lh_doc.get_str("align").unwrap_or("Left").to_string();
                let header = crate::pdf::letterhead_markup(
                    lh_doc.get_str("content").unwrap_or(""),
                    &src_type,
                    &align,
                );
                let footer = crate::pdf::letterhead_markup(
                    lh_doc.get_str("footer").unwrap_or(""),
                    &src_type,
                    &align,
                );
                Some((header, footer))
            };
            let source = match &resolved_lh {
                Some((header, footer)) => crate::pdf::apply_letterhead(&source, header, footer),
                None => source,
            };
            let bytes = crate::pdf::render_pdf(&source)?;
            let safe = |text: &str| -> String {
                text.chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                            c
                        } else {
                            '-'
                        }
                    })
                    .collect()
            };
            let filename = format!("{}-{}.pdf", safe(&dt.name), safe(name));
            Ok(Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/pdf")
                .header(
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{filename}\""),
                )
                .header(header::CACHE_CONTROL, "no-store")
                .body(Body::from(bytes))
                .map_err(|err| Error::Message(err.to_string()))?)
        }

        "frappe.desk.form.save.savedocs" | "frappe.desk.form.save.submit" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let mut doc = args
                .json("doc")
                .and_then(as_document)
                .ok_or_else(|| missing("doc"))?;
            let action = args
                .str("action")
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if method.ends_with("submit") {
                        "Submit".to_string()
                    } else {
                        "Save".to_string()
                    }
                });
            let doctype = doc
                .get_str("doctype")
                .map(str::to_string)
                .ok_or_else(|| missing("doctype"))?;
            let original_name = doc.name().map(str::to_string);
            let is_local = doc
                .get_i64("__islocal")
                .map(|value| value != 0)
                .unwrap_or(false)
                || original_name
                    .as_deref()
                    .map(|name| name.starts_with("new-"))
                    .unwrap_or(true);
            let is_user = doctype.eq_ignore_ascii_case("User");
            let localname = if is_local {
                original_name.clone()
            } else {
                None
            };

            let saved = if is_local {
                doc.remove("name");
                doc.remove("__islocal");
                doc.set("docstatus", json!(0));
                if is_user {
                    crate::users_sync::validate_create(&doc)?;
                }
                crate::comments::prepare_create(
                    db.connection(),
                    &registry,
                    &user,
                    &doctype,
                    &mut doc,
                )
                .await
                .map_err(engine_error)?;
                let source = doc.clone();
                let created =
                    document_service::create(&ctx, db.connection(), &registry, &doctype, doc, &user)
                        .await
                        .map_err(engine_error)?;
                if is_user {
                    let mut merged = created.clone();
                    if let Some(password) = source.get_str("new_password") {
                        merged.set("new_password", password);
                    }
                    crate::users_sync::finish_create(&ctx, &merged).await?;
                }
                created
            } else {
                let name = original_name.clone().ok_or_else(|| missing("name"))?;
                let source = doc.clone();
                let updated =
                    document_service::update(&ctx, db.connection(), &registry, &doctype, &name, doc, &user)
                        .await
                        .map_err(engine_error)?;
                if is_user {
                    crate::users_sync::finish_update(&ctx, &name, &source).await?;
                }
                updated
            };

            let final_doc = match action.as_str() {
                "Submit" => {
                    let name = saved.name().unwrap_or_default().to_string();
                    document_service::submit(&ctx, db.connection(), &registry, &doctype, &name, &user)
                        .await
                        .map_err(engine_error)?
                }
                "Cancel" => {
                    let name = saved.name().unwrap_or_default().to_string();
                    document_service::cancel(&ctx, db.connection(), &registry, &doctype, &name, &user)
                        .await
                        .map_err(engine_error)?
                }
                _ => saved,
            };

            let docname = final_doc.name().unwrap_or_default().to_string();
            crate::cache::touch(&ctx, &doctype, &docname);
            crate::realtime::publish(
                &ctx,
                "update",
                &doctype,
                &docname,
                Some(&final_doc.as_json()),
            );
            let info = crate::comments::docinfo(db.connection(), &registry, &user, &doctype, &docname)
                .await
                .unwrap_or(JsonValue::Null);
            let mut out = final_doc.as_json();
            if let (Some(map), Some(local)) = (out.as_object_mut(), localname) {
                map.insert("localname".to_string(), json!(local));
            }
            let status = if action == "Submit" { "Submitted" } else { "Saved" };
            let indicator = "green";
            format::json(json!({
                "docs": [out],
                "docinfo": info,
                "user_settings": "{}",
                "_server_messages": alert_messages(status, indicator),
            }))
        }

        "frappe.desk.form.save.cancel" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let name = args.str("name").ok_or_else(|| missing("name"))?;
            let cancelled =
                document_service::cancel(&ctx, db.connection(), &registry, doctype, name, &user)
                    .await
                    .map_err(engine_error)?;
            let info = crate::comments::docinfo(db.connection(), &registry, &user, doctype, name)
                .await
                .unwrap_or(JsonValue::Null);
            format::json(json!({
                "docs": [cancelled.as_json()],
                "docinfo": info,
                "_server_messages": alert_messages("Cancelled", "red"),
            }))
        }

        "frappe.desk.form.load.get_docinfo" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let name = args.str("name").ok_or_else(|| missing("name"))?;
            let info = crate::comments::docinfo(db.connection(), &registry, &user, doctype, name)
                .await
                .map_err(engine_error)?;
            format::json(json!({
                "message": info,
                "docinfo": info,
                "docs": [],
            }))
        }

        "frappe.desk.form.assign_to.add" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args
                .str("doctype")
                .ok_or_else(|| missing("doctype"))?
                .to_string();
            let name = args.str("name").ok_or_else(|| missing("name"))?.to_string();
            document_service::get_with_ctx(db.connection(), &registry, &doctype, &name, &user, Some(&ctx))
                .await
                .map_err(engine_error)?;
            let emails = parse_emails(args.json("assign_to"));
            if emails.is_empty() {
                return Err(missing("assign_to"));
            }
            let description = args
                .str("description")
                .map(str::to_string)
                .unwrap_or_else(|| format!("Assignment for {doctype} {name}"));
            let priority = args.str("priority").unwrap_or("Medium").to_string();
            let date = args.str("date").unwrap_or("").to_string();
            let mut created = Vec::new();
            for email in &emails {
                let todo = Document::from_value(json!({
                    "description": description,
                    "status": "Open",
                    "priority": priority,
                    "date": date,
                    "allocated_to": email,
                    "reference_type": doctype,
                    "reference_name": name,
                }));
                let saved =
                    document_service::create(&ctx, db.connection(), &registry, "ToDo", todo, &user)
                        .await
                        .map_err(engine_error)?;
                if let Some(todo_name) = saved.name() {
                    created.push(JsonValue::String(todo_name.to_string()));
                }
                let mut note = Document::from_value(json!({
                    "comment_type": "Assignment",
                    "content": format!("{} assigned via {}", email, user.email),
                    "reference_doctype": doctype,
                    "reference_name": name,
                }));
                crate::comments::prepare_create(
                    db.connection(),
                    &registry,
                    &user,
                    "Comment",
                    &mut note,
                )
                .await
                .map_err(engine_error)?;
                let _ =
                    document_service::create(&ctx, db.connection(), &registry, "Comment", note, &user)
                        .await;
                let subject = format!("Assignment: {doctype} {name}");
                crate::mail::notify(
                    &ctx,
                    std::slice::from_ref(email),
                    &subject,
                    &format!("{description}\n\nAssigned by {}", user.email),
                    Some((&doctype, &name)),
                )
                .await;
            }
            message(JsonValue::Array(created))
        }

        "frappe.desk.form.assign_to.remove" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args
                .str("doctype")
                .ok_or_else(|| missing("doctype"))?
                .to_string();
            let name = args.str("name").ok_or_else(|| missing("name"))?.to_string();
            let emails = parse_emails(args.json("assign_to"));
            if emails.is_empty() {
                return Err(missing("assign_to"));
            }
            let options = ListOptions {
                limit: 200,
                fields: vec!["name".to_string(), "allocated_to".to_string()],
                filters: json!([
                    ["reference_type", "=", doctype],
                    ["reference_name", "=", name],
                ]),
                ..Default::default()
            };
            let (rows, _) =
                document_service::list(db.connection(), &registry, "ToDo", &user, &options)
                    .await
                    .map_err(engine_error)?;
            let mut removed = Vec::new();
            for row in rows {
                let allocated = row.get("allocated_to").and_then(|v| v.as_str());
                if !emails.is_empty()
                    && !allocated
                        .map(|email| emails.iter().any(|e| e == email))
                        .unwrap_or(false)
                {
                    continue;
                }
                if let Some(todo_name) = row.get("name").and_then(|v| v.as_str()) {
                    document_service::delete(&ctx, db.connection(), &registry, "ToDo", todo_name, &user, false)
                        .await
                        .map_err(engine_error)?;
                    removed.push(JsonValue::String(todo_name.to_string()));
                }
            }
            message(JsonValue::Array(removed))
        }

        "frappe.client.add_tag" | "frappe.desk.doctype.tag.tag.add_tag" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let tag = args.str("tag").ok_or_else(|| missing("tag"))?.to_string();
            let doctype = args
                .str("dt")
                .or_else(|| args.str("doctype"))
                .ok_or_else(|| missing("dt"))?
                .to_string();
            let name = args
                .str("dn")
                .or_else(|| args.str("docname"))
                .ok_or_else(|| missing("dn"))?
                .to_string();
            document_service::get_with_ctx(db.connection(), &registry, &doctype, &name, &user, Some(&ctx))
                .await
                .map_err(engine_error)?;
            let link = Document::from_value(json!({
                "tag": tag,
                "document_type": doctype,
                "document_name": name,
            }));
            document_service::create(&ctx, db.connection(), &registry, "Tag Link", link, &user)
                .await
                .map_err(engine_error)?;
            let tags = crate::comments::docinfo(db.connection(), &registry, &user, &doctype, &name)
                .await
                .map_err(engine_error)?;
            message(tags.get("tags").cloned().unwrap_or_else(|| json!([])))
        }

        "frappe.client.remove_tag" | "frappe.desk.doctype.tag.tag.remove_tag" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let tag = args.str("tag").ok_or_else(|| missing("tag"))?.to_string();
            let doctype = args
                .str("dt")
                .or_else(|| args.str("doctype"))
                .ok_or_else(|| missing("dt"))?
                .to_string();
            let name = args
                .str("dn")
                .or_else(|| args.str("docname"))
                .ok_or_else(|| missing("dn"))?
                .to_string();
            let options = ListOptions {
                limit: 200,
                fields: vec!["name".to_string()],
                filters: json!([
                    ["tag", "=", tag],
                    ["document_type", "=", doctype],
                    ["document_name", "=", name],
                ]),
                ..Default::default()
            };
            let (rows, _) =
                document_service::list(db.connection(), &registry, "Tag Link", &user, &options)
                    .await
                    .map_err(engine_error)?;
            for row in rows {
                if let Some(link_name) = row.get("name").and_then(|v| v.as_str()) {
                    document_service::delete(&ctx,
                        db.connection(),
                        &registry,
                        "Tag Link",
                        link_name,
                        &user,
                        false,
                    )
                    .await
                    .map_err(engine_error)?;
                }
            }
            let tags = crate::comments::docinfo(db.connection(), &registry, &user, &doctype, &name)
                .await
                .map_err(engine_error)?;
            message(tags.get("tags").cloned().unwrap_or_else(|| json!([])))
        }

        "doktype.report.preview_query" => {
            // Report Builder preview: same SELECT-only + report-permission
            // gates as query_report.run, over an ad-hoc query string.
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let query = args
                .str("query")
                .ok_or_else(|| missing("query"))?
                .trim()
                .trim_end_matches(';')
                .trim()
                .to_string();
            let ref_doctype = args.str("ref_doctype").unwrap_or("").trim().to_string();
            if ref_doctype.is_empty() {
                if !user.is_admin() {
                    return Err(Error::BadRequest("ref_doctype is required".into()));
                }
            } else {
                let ref_dt =
                    document_service::meta(&registry, &ref_doctype).map_err(engine_error)?;
                permissions::check(&ref_dt, &user, Action::Report, 0, None)
                    .map_err(|msg| engine_error(EngineError::Permission(msg)))?;
            }
            let first = query
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_uppercase();
            if !(first == "SELECT" || first == "WITH") || query.contains(';') {
                return Err(Error::BadRequest(
                    "Preview queries must be a single SELECT statement".into(),
                ));
            }
            let rows = db
                .connection()
                .query_all_raw(Statement::from_string(DbBackend::Sqlite, query))
                .await
                .map_err(|err| {
                    tracing::error!("report preview failed: {err}");
                    Error::BadRequest(format!("Query failed: {err}"))
                })?;
            let columns = rows
                .first()
                .map(|row| row.column_names())
                .unwrap_or_default();
            let result: Vec<JsonValue> = rows
                .iter()
                .take(2000)
                .map(|row| {
                    let mut obj = Map::new();
                    for column in &columns {
                        obj.insert(column.clone(), report_cell(row, column));
                    }
                    JsonValue::Object(obj)
                })
                .collect();
            let columns_meta: Vec<JsonValue> = columns
                .iter()
                .map(|column| {
                    json!({
                        "label": humanize_column(column),
                        "fieldname": column,
                        "fieldtype": "Data",
                    })
                })
                .collect();
            message(json!({"columns": columns_meta, "result": result}))
        }

        "frappe.desk.query_report.run" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let report_name = args
                .str("report_name")
                .or_else(|| args.str("name"))
                .ok_or_else(|| missing("report_name"))?
                .to_string();
            let mut report =
                document_service::get(db.connection(), &registry, "Report", &report_name, &user)
                    .await
                    .map_err(engine_error)?;
            if report.get_i64("disabled").unwrap_or(0) != 0 {
                return Err(Error::BadRequest(format!(
                    "Report {report_name} is disabled"
                )));
            }
            // Custom Report resolution (Frappe get_report_doc +
            // get_reference_report): the transforms come from the
            // requested custom doc's `json`; execution runs the ultimate
            // base report at the end of the reference_report chain.
            let mut custom_transforms: Option<JsonValue> = None;
            if report
                .get_str("report_type")
                .unwrap_or("")
                .eq_ignore_ascii_case("Custom Report")
            {
                custom_transforms = report
                    .get_str("json")
                    .and_then(|raw| serde_json::from_str::<JsonValue>(raw).ok());
                let mut hops = 0;
                while report
                    .get_str("report_type")
                    .unwrap_or("")
                    .eq_ignore_ascii_case("Custom Report")
                {
                    hops += 1;
                    if hops > 10 {
                        return Err(Error::BadRequest(
                            "Custom Report reference chain is too deep (cycle?)".to_string(),
                        ));
                    }
                    let reference = report
                        .get_str("reference_report")
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if reference.is_empty() {
                        return Err(Error::BadRequest(format!(
                            "Custom Report {report_name} has no reference_report"
                        )));
                    }
                    report = document_service::get(
                        db.connection(),
                        &registry,
                        "Report",
                        &reference,
                        &user,
                    )
                    .await
                    .map_err(engine_error)?;
                }
                if report.get_i64("disabled").unwrap_or(0) != 0 {
                    return Err(Error::BadRequest(format!(
                        "Report {} is disabled",
                        report.get_str("name").unwrap_or(&report_name)
                    )));
                }
            }
            let custom_filters = custom_transforms
                .as_ref()
                .and_then(|t| t.get("filters").cloned())
                .unwrap_or(JsonValue::Null);
            let kind = report.get_str("report_type").unwrap_or("Query Report").to_string();
            if !kind.eq_ignore_ascii_case("Query Report")
                && !kind.eq_ignore_ascii_case("Script Report")
            {
                return Err(Error::BadRequest(format!(
                    "Report type '{kind}' is not supported; use a Query Report, Script Report or Custom Report"
                )));
            }
            // Frappe query_report.run: the caller needs the `report` DocPerm
            // bit on the report's ref_doctype.
            let ref_doctype = report.get_str("ref_doctype").unwrap_or("").to_string();
            if ref_doctype.is_empty() {
                return Err(Error::BadRequest("Report has no ref_doctype".into()));
            }
            let ref_dt =
                document_service::meta(&registry, &ref_doctype).map_err(engine_error)?;
            permissions::check(&ref_dt, &user, Action::Report, 0, None)
                .map_err(|msg| engine_error(EngineError::Permission(msg)))?;
            let mut chart_value: Option<JsonValue> = None;
            // Script Reports: a Server Script API method returns
            // {columns, result} (or [columns, rows]); filters pass through.
            let (mut columns_meta, mut result): (Vec<JsonValue>, Vec<JsonValue>) =
                if kind.eq_ignore_ascii_case("Script Report") {
                let script_name = report
                    .get_str("script")
                    .unwrap_or("")
                    .trim()
                    .trim_start_matches("script.")
                    .trim()
                    .to_string();
                if script_name.is_empty() {
                    return Err(Error::BadRequest(format!(
                        "Script Report {report_name} has no script method"
                    )));
                }
                let filters = args
                    .json("filters")
                    .filter(|v| !v.is_null())
                    .unwrap_or_else(|| custom_filters.clone());
                let out = crate::scripts::run_method(
                    &ctx,
                    &script_name,
                    json!({ "filters": filters }),
                )
                .map_err(engine_error)?;
                let (columns_raw, rows_raw) = match &out {
                    JsonValue::Object(map) => (
                        map.get("columns").cloned().unwrap_or(JsonValue::Null),
                        map.get("result")
                            .or_else(|| map.get("data"))
                            .cloned()
                            .unwrap_or(JsonValue::Null),
                    ),
                    JsonValue::Array(pair) if pair.len() >= 2 => {
                        (pair[0].clone(), pair[1].clone())
                    }
                    _ => {
                        return Err(Error::BadRequest(
                            "Script Report must return {columns, result}".to_string(),
                        ))
                    }
                };
                // Frappe tuple returns carry [columns, result, message?,
                // chart?, ...]: pass the chart object through untouched.
                chart_value = match &out {
                    JsonValue::Object(map) => map.get("chart").cloned(),
                    JsonValue::Array(pair) => pair
                        .iter()
                        .skip(2)
                        .find(|v| v.is_object())
                        .cloned(),
                    _ => None,
                };
                let columns_arr = columns_raw.as_array().cloned().unwrap_or_default();
                let fieldnames: Vec<String> = columns_arr
                    .iter()
                    .map(|c| match c {
                        JsonValue::String(s) => s.clone(),
                        JsonValue::Object(o) => o
                            .get("fieldname")
                            .and_then(JsonValue::as_str)
                            .unwrap_or("")
                            .to_string(),
                        _ => String::new(),
                    })
                    .collect();
                let columns_meta: Vec<JsonValue> = columns_arr
                    .iter()
                    .zip(fieldnames.iter())
                    .filter(|(_, f)| !f.is_empty())
                    .map(|(c, f)| match c {
                        JsonValue::Object(_) => c.clone(),
                        _ => json!({"fieldname": f, "label": f, "fieldtype": "Data"}),
                    })
                    .collect();
                let rows_arr = rows_raw.as_array().cloned().unwrap_or_default();
                let result: Vec<JsonValue> = rows_arr
                    .iter()
                    .map(|row| match row {
                        JsonValue::Object(_) => row.clone(),
                        JsonValue::Array(cells) => {
                            let mut obj = Map::new();
                            for (i, fname) in fieldnames.iter().enumerate() {
                                if !fname.is_empty() {
                                    obj.insert(
                                        fname.clone(),
                                        cells.get(i).cloned().unwrap_or(JsonValue::Null),
                                    );
                                }
                            }
                            JsonValue::Object(obj)
                        }
                        _ => JsonValue::Object(Map::new()),
                    })
                    .collect();
                (columns_meta, result)
            } else {
            let query = report
                .get_str("query")
                .unwrap_or("")
                .trim()
                .trim_end_matches(';')
                .trim()
                .to_string();
            let first = query
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_uppercase();
            if !(first == "SELECT" || first == "WITH") || query.contains(';') {
                return Err(Error::BadRequest(
                    "Query reports must be a single SELECT statement".into(),
                ));
            }
            let rows = db
                .connection()
                .query_all_raw(Statement::from_string(DbBackend::Sqlite, query))
                .await
                .map_err(|err| {
                    tracing::error!("query report {report_name} failed: {err}");
                    Error::BadRequest(format!("Query failed: {err}"))
                })?;
            let columns = rows
                .first()
                .map(|row| row.column_names())
                .unwrap_or_default();
            let result: Vec<JsonValue> = rows
                .iter()
                .take(2000)
                .map(|row| {
                    let mut obj = Map::new();
                    for column in &columns {
                        obj.insert(column.clone(), report_cell(row, column));
                    }
                    JsonValue::Object(obj)
                })
                .collect();
            let columns_meta: Vec<JsonValue> = columns
                .iter()
                .map(|column| {
                    json!({
                        "label": humanize_column(column),
                        "fieldname": column,
                        "fieldtype": "Data",
                    })
                })
                .collect();
                (columns_meta, result)
            };
            // Custom Report transforms over the base result (Frappe
            // generate_report_result custom_columns handling).
            if let Some(transforms) = &custom_transforms {
                apply_custom_report_transforms(
                    db.connection(),
                    &registry,
                    &user,
                    transforms,
                    &mut columns_meta,
                    &mut result,
                )
                .await?;
            }
            let mut payload = Map::new();
            payload.insert("report_name".to_string(), json!(report_name));
            payload.insert("columns".to_string(), JsonValue::Array(columns_meta));
            payload.insert("result".to_string(), JsonValue::Array(result));
            if custom_transforms.is_some() {
                payload.insert("custom_filters".to_string(), custom_filters);
            }
            if let Some(chart) = chart_value {
                payload.insert("chart".to_string(), chart);
            }
            message(JsonValue::Object(payload))
        }

        // Frappe auto_repeat.make_auto_repeat (whitelisted): create an
        // Auto Repeat for a document from the Desk form button.
        "frappe.automation.doctype.auto_repeat.auto_repeat.make_auto_repeat" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args
                .str("doctype")
                .ok_or_else(|| missing("doctype"))?
                .to_string();
            let docname = args
                .str("docname")
                .ok_or_else(|| missing("docname"))?
                .to_string();
            let frequency = args.str("frequency").unwrap_or("Daily").to_string();
            let start_date = args
                .str("start_date")
                .map(str::to_string)
                .unwrap_or_else(|| chrono::Local::now().format("%Y-%m-%d").to_string());
            let mut doc = json!({
                "reference_doctype": doctype,
                "reference_document": docname,
                "frequency": frequency,
                "start_date": start_date,
                "next_schedule_date": start_date,
                "status": "Active",
            });
            if let Some(end_date) = args.str("end_date") {
                doc["end_date"] = json!(end_date);
            }
            let created = document_service::create(
                &ctx,
                db.connection(),
                &registry,
                "Auto Repeat",
                Document::from_value(doc),
                &user,
            )
            .await
            .map_err(engine_error)?;
            message(created.as_json())
        }

        // System Console eval (Frappe executes Python here; doktype runs
        // the same sandboxed JS as Server Scripts, admin-gated server-side
        // and behind the server_scripts feature flag).
        "doktype.console.eval" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("System Console is restricted to administrators"));
            }
            if !crate::feature_flags::enabled(&ctx, "server_scripts").await {
                return Err(Error::BadRequest(
                    "Server Scripts are disabled (Settings → Feature flags)".to_string(),
                ));
            }
            let code = args
                .str("code")
                .ok_or_else(|| missing("code"))?
                .to_string();
            let out = crate::scripts::eval_snippet(&ctx, &code).map_err(engine_error)?;
            message(out)
        }

        // Schema graph for the Desk ERD (borrowed from TrailBase's ERD):
        // every DocType as a node with its fields, every Link / Table
        // field as a typed edge. System Manager-gated like the console.
        "doktype.db.erd" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Database tools are restricted to administrators"));
            }
            let defs = registry.list();
            let known: std::collections::HashSet<String> =
                defs.iter().map(|d| d.name.clone()).collect();
            let mut edges = Vec::new();
            let mut doctypes = Vec::new();
            for dt in &defs {
                let fields: Vec<JsonValue> = dt
                    .fields
                    .iter()
                    .filter(|f| !f.fieldname.is_empty() && !f.is_layout())
                    .map(|f| {
                        json!({
                            "fieldname": f.fieldname,
                            "fieldtype": f.fieldtype.as_str(),
                            "label": f.label_or_name(),
                            "options": f.options.trim(),
                        })
                    })
                    .collect();
                for f in dt.fields.iter().filter(|f| !f.fieldname.is_empty()) {
                    let (kind, to) = if f.fieldtype.0 == "Link" {
                        ("link", f.options.trim().to_string())
                    } else if f.fieldtype.is_table() {
                        ("table", f.options.trim().to_string())
                    } else if f.fieldtype.0 == "Dynamic Link" {
                        ("dynamic_link", String::new())
                    } else {
                        continue;
                    };
                    if kind == "link" && !known.contains(&to) {
                        continue;
                    }
                    if kind == "table" && !known.contains(&to) {
                        continue;
                    }
                    edges.push(json!({
                        "from": dt.name,
                        "field": f.fieldname,
                        "to": to,
                        "kind": kind,
                    }));
                }
                doctypes.push(json!({
                    "name": dt.name,
                    "table": dt.table(),
                    "module": dt.module,
                    "istable": dt.istable,
                    "issingle": dt.issingle,
                    "is_virtual": dt.is_virtual,
                    "fields": fields,
                }));
            }
            message(json!({ "doctypes": doctypes, "edges": edges }))
        }

        // Read-only SQL console (TrailBase-style): a single SELECT / WITH /
        // PRAGMA / EXPLAIN statement, row-capped. The Desk System Console
        // SQL tab is the only intended caller; System Manager-gated.
        "doktype.db.query" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Database tools are restricted to administrators"));
            }
            let sql = args
                .str("sql")
                .ok_or_else(|| missing("sql"))?
                .trim()
                .trim_end_matches(';')
                .trim()
                .to_string();
            if sql.is_empty() {
                return Err(Error::BadRequest("sql is required".into()));
            }
            if sql.contains(';') {
                return Err(Error::BadRequest(
                    "Only a single SQL statement is allowed".into(),
                ));
            }
            let first = sql
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_uppercase();
            if !matches!(first.as_str(), "SELECT" | "WITH" | "PRAGMA" | "EXPLAIN") {
                return Err(Error::BadRequest(
                    "Only SELECT, WITH, PRAGMA or EXPLAIN queries are allowed".into(),
                ));
            }
            // Reject data-modifying keywords outside string literals
            // (a WITH ... SELECT stays read-only; SQLite has no
            // data-modifying CTEs, but SELECT ... INTO-style slips do not
            // exist here either — this is defense in depth).
            {
                let mut bare = String::with_capacity(sql.len());
                let mut chars = sql.chars().peekable();
                while let Some(c) = chars.next() {
                    if c == '\'' || c == '"' {
                        // skip the quoted literal ('' / "" are escapes)
                        while let Some(q) = chars.next() {
                            if q == c {
                                if chars.peek() == Some(&c) {
                                    chars.next();
                                } else {
                                    break;
                                }
                            }
                        }
                        bare.push(' ');
                    } else {
                        bare.push(c);
                    }
                }
                const FORBIDDEN_SQL: [&str; 10] = [
                    "INSERT", "UPDATE", "DELETE", "DROP", "ALTER", "CREATE", "REPLACE",
                    "VACUUM", "ATTACH", "DETACH",
                ];
                for token in bare
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .filter(|t| !t.is_empty())
                {
                    if FORBIDDEN_SQL.contains(&token.to_ascii_uppercase().as_str()) {
                        return Err(Error::BadRequest(
                            "Only read-only queries are allowed in the SQL console".into(),
                        ));
                    }
                }
            }
            let limit: i64 = args
                .str("limit")
                .and_then(|v| v.parse().ok())
                .unwrap_or(100)
                .clamp(1, 500);
            let effective = if first == "SELECT" || first == "WITH" {
                format!("SELECT * FROM ({sql}) LIMIT {}", limit + 1)
            } else {
                sql.clone()
            };
            let rows = db
                .connection()
                .query_all_raw(Statement::from_string(DbBackend::Sqlite, effective))
                .await
                .map_err(|err| Error::BadRequest(format!("Query failed: {err}")))?;
            let columns = rows
                .first()
                .map(|row| row.column_names())
                .unwrap_or_default();
            let truncated = rows.len() > limit as usize;
            let out_rows: Vec<JsonValue> = rows
                .iter()
                .take(limit as usize)
                .map(|row| {
                    JsonValue::Array(
                        columns.iter().map(|c| report_cell(row, c)).collect(),
                    )
                })
                .collect();
            message(json!({
                "columns": columns,
                "rows": out_rows,
                "row_count": out_rows.len(),
                "truncated": truncated,
            }))
        }

        // Link-integrity audit: doktype enforces Link targets at write
        // time in the document engine, but rows can still dangle after a
        // forced delete or a direct SQL edit. This scan reports them
        // (capped per field) instead of pretending DB-level FKs exist.
        "doktype.db.integrity" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Database tools are restricted to administrators"));
            }
            let conn = db.connection();
            let mut orphans: Vec<JsonValue> = Vec::new();
            let mut checked_fields = 0usize;
            let mut truncated = false;
            for dt in registry.list() {
                if dt.is_virtual || dt.issingle {
                    continue;
                }
                for field in dt.data_fields() {
                    let ftype = field.fieldtype.0.as_str();
                    if ftype != "Link" && ftype != "Dynamic Link" {
                        continue;
                    }
                    checked_fields += 1;
                    let table =
                        crate::doctype::quote_ident(&crate::doctype::table_name(&dt.name));
                    let column = crate::doctype::quote_ident(&field.fieldname);
                    if ftype == "Link" {
                        let target = field.options.trim().to_string();
                        if target.is_empty() {
                            continue;
                        }
                        if target.eq_ignore_ascii_case("DocType") {
                            let rows = conn
                                .query_all_raw(Statement::from_string(
                                    DbBackend::Sqlite,
                                    format!(
                                        "SELECT \"name\" AS doc, {column} AS val FROM {table} \
                                         WHERE {column} IS NOT NULL AND {column} <> '' LIMIT 501"
                                    ),
                                ))
                                .await
                                .unwrap_or_default();
                            for row in &rows {
                                let val = row
                                    .try_get::<String>("", "val")
                                    .unwrap_or_default();
                                if val != "*" && !registry.contains(&val) {
                                    if orphans.len() >= 100 {
                                        truncated = true;
                                    } else {
                                        orphans.push(json!({
                                            "doctype": dt.name, "field": field.fieldname,
                                            "doc": row.try_get::<String>("", "doc").unwrap_or_default(),
                                            "value": val, "target": target, "kind": "link",
                                        }));
                                    }
                                }
                            }
                            continue;
                        }
                        let Some(target_dt) = registry.get(&target) else {
                            continue;
                        };
                        if target_dt.is_virtual || target_dt.issingle {
                            continue;
                        }
                        let target_table = crate::doctype::quote_ident(
                            &crate::doctype::table_name(&target),
                        );
                        let rows = conn
                            .query_all_raw(Statement::from_string(
                                DbBackend::Sqlite,
                                format!(
                                    "SELECT c.\"name\" AS doc, c.{column} AS val FROM {table} c \
                                     LEFT JOIN {target_table} p ON p.\"name\" = c.{column} \
                                     WHERE c.{column} IS NOT NULL AND c.{column} <> '' \
                                       AND p.\"name\" IS NULL LIMIT 20"
                                ),
                            ))
                            .await
                            .unwrap_or_default();
                        for row in &rows {
                            if orphans.len() >= 100 {
                                truncated = true;
                                break;
                            }
                            orphans.push(json!({
                                "doctype": dt.name, "field": field.fieldname,
                                "doc": row.try_get::<String>("", "doc").unwrap_or_default(),
                                "value": row.try_get::<String>("", "val").unwrap_or_default(),
                                "target": target, "kind": "link",
                            }));
                        }
                    } else {
                        // Dynamic Link: the target DocType comes from the
                        // row's own pointer field, so check per row.
                        let pointer = field.options.trim();
                        if pointer.is_empty() {
                            continue;
                        }
                        let pointer_col = crate::doctype::quote_ident(pointer);
                        let rows = conn
                            .query_all_raw(Statement::from_string(
                                DbBackend::Sqlite,
                                format!(
                                    "SELECT \"name\" AS doc, {column} AS val, {pointer_col} AS ptr \
                                     FROM {table} WHERE {column} IS NOT NULL AND {column} <> '' \
                                     LIMIT 1000"
                                ),
                            ))
                            .await
                            .unwrap_or_default();
                        let mut cache: std::collections::HashMap<(String, String), bool> =
                            std::collections::HashMap::new();
                        for row in &rows {
                            let val = row.try_get::<String>("", "val").unwrap_or_default();
                            let ptr = row.try_get::<String>("", "ptr").unwrap_or_default();
                            let ok = if ptr.is_empty() {
                                false
                            } else if ptr.eq_ignore_ascii_case("DocType") {
                                val == "*" || registry.contains(&val)
                            } else {
                                match registry.get(&ptr) {
                                    None => false,
                                    Some(tdt) if tdt.is_virtual || tdt.issingle => true,
                                    Some(_) => {
                                        let key = (ptr.clone(), val.clone());
                                        match cache.get(&key) {
                                            Some(v) => *v,
                                            None => {
                                                let found = conn
                                                    .query_all_raw(
                                                        Statement::from_sql_and_values(
                                                            DbBackend::Sqlite,
                                                            format!(
                                                                "SELECT 1 FROM {} WHERE \"name\" = ? LIMIT 1",
                                                                crate::doctype::quote_ident(
                                                                    &crate::doctype::table_name(&ptr)
                                                                )
                                                            ),
                                                            [sea_orm::Value::String(Some(
                                                                val.clone(),
                                                            ))],
                                                        ),
                                                    )
                                                    .await
                                                    .map(|r| !r.is_empty())
                                                    .unwrap_or(false);
                                                cache.insert(key, found);
                                                found
                                            }
                                        }
                                    }
                                }
                            };
                            if !ok {
                                if orphans.len() >= 100 {
                                    truncated = true;
                                    break;
                                }
                                orphans.push(json!({
                                    "doctype": dt.name, "field": field.fieldname,
                                    "doc": row.try_get::<String>("", "doc").unwrap_or_default(),
                                    "value": val, "target": ptr, "kind": "dynamic_link",
                                }));
                            }
                        }
                    }
                }
            }
            message(json!({
                "orphans": orphans,
                "orphan_count": orphans.len(),
                "checked_fields": checked_fields,
                "truncated": truncated,
            }))
        }

        // Per-user DocType settings (Frappe frappe.model.utils.user_settings):
        // one JSON blob per (user, doctype) in the User Settings DocType.
        // `get` returns the JSON string (Frappe's wire shape; JS parses it),
        // `save` upserts and returns the stored object.
        "frappe.model.utils.user_settings.get" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args
                .str("doctype")
                .ok_or_else(|| missing("doctype"))?
                .to_string();
            let rows = document_service::list(
                db.connection(),
                &registry,
                "User Settings",
                &user,
                &ListOptions {
                    limit_start: 0,
                    limit: 1,
                    order_by: String::new(),
                    fields: vec!["settings".to_string()],
                    filters: json!([
                        ["user", "=", user.email],
                        ["reference_doctype", "=", doctype],
                    ]),
                },
            )
            .await
            .map_err(engine_error)?
            .0;
            let text = rows
                .first()
                .and_then(|row| row.get("settings"))
                .and_then(JsonValue::as_str)
                .unwrap_or("{}")
                .to_string();
            message(json!(text))
        }
        "frappe.model.utils.user_settings.save" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args
                .str("doctype")
                .ok_or_else(|| missing("doctype"))?
                .to_string();
            let settings_value = args.json("user_settings").unwrap_or(json!({}));
            let text = settings_value.to_string();
            let existing = document_service::list(
                db.connection(),
                &registry,
                "User Settings",
                &user,
                &ListOptions {
                    limit_start: 0,
                    limit: 1,
                    order_by: String::new(),
                    fields: vec!["name".to_string()],
                    filters: json!([
                        ["user", "=", user.email],
                        ["reference_doctype", "=", doctype],
                    ]),
                },
            )
            .await
            .map_err(engine_error)?
            .0
            .first()
            .and_then(|row| row.get("name").and_then(JsonValue::as_str).map(str::to_string));
            match existing {
                Some(name) => {
                    document_service::update(
                        &ctx,
                        db.connection(),
                        &registry,
                        "User Settings",
                        &name,
                        Document::from_value(json!({ "settings": text })),
                        &user,
                    )
                    .await
                    .map_err(engine_error)?;
                }
                None => {
                    document_service::create(
                        &ctx,
                        db.connection(),
                        &registry,
                        "User Settings",
                        Document::from_value(json!({
                            "user": user.email,
                            "reference_doctype": doctype,
                            "settings": text,
                        })),
                        &user,
                    )
                    .await
                    .map_err(engine_error)?;
                }
            }
            message(settings_value)
        }

        "frappe.desk.query_report.save_report" => {
            // Frappe save_report: create-or-update a Custom Report over a
            // reference report, storing the compact
            // {"columns": ..., "filters": ...} json. Find-by identity is
            // report_name + is_standard No + report_type Custom Report.
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let reference_report = args
                .str("reference_report")
                .ok_or_else(|| missing("reference_report"))?
                .to_string();
            let custom_name = args
                .str("report_name")
                .ok_or_else(|| missing("report_name"))?
                .to_string();
            let columns = args.json("columns").unwrap_or(JsonValue::Null);
            let filters = args.json("filters").unwrap_or(JsonValue::Null);
            // Resolve the reference (chains allowed) to copy ref_doctype,
            // mirroring get_report_doc(reference_report).
            let mut reference =
                document_service::get(db.connection(), &registry, "Report", &reference_report, &user)
                    .await
                    .map_err(engine_error)?;
            let mut hops = 0;
            while reference
                .get_str("report_type")
                .unwrap_or("")
                .eq_ignore_ascii_case("Custom Report")
            {
                hops += 1;
                if hops > 10 {
                    return Err(Error::BadRequest(
                        "Custom Report reference chain is too deep (cycle?)".to_string(),
                    ));
                }
                let next = reference
                    .get_str("reference_report")
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if next.is_empty() {
                    return Err(Error::BadRequest(format!(
                        "Custom Report {reference_report} has no reference_report"
                    )));
                }
                reference =
                    document_service::get(db.connection(), &registry, "Report", &next, &user)
                        .await
                        .map_err(engine_error)?;
            }
            let ref_doctype = reference.get_str("ref_doctype").unwrap_or("").to_string();
            let transforms = json!({ "columns": columns, "filters": filters });
            let json_text = transforms.to_string();
            let existing = document_service::list(
                db.connection(),
                &registry,
                "Report",
                &user,
                &ListOptions {
                    limit_start: 0,
                    limit: 1,
                    order_by: String::new(),
                    fields: vec!["name".to_string()],
                    filters: json!([
                        ["report_name", "=", custom_name],
                        ["is_standard", "=", "No"],
                        ["report_type", "=", "Custom Report"],
                    ]),
                },
            )
            .await
            .map_err(engine_error)?
            .0
            .first()
            .and_then(|doc| doc.get("name").and_then(JsonValue::as_str).map(str::to_string));
            let saved_name = match existing {
                Some(name) => {
                    document_service::update(
                        &ctx,
                        db.connection(),
                        &registry,
                        "Report",
                        &name,
                        Document::from_value(json!({ "json": json_text })),
                        &user,
                    )
                    .await
                    .map_err(engine_error)?;
                    name
                }
                None => {
                    let created = document_service::create(
                        &ctx,
                        db.connection(),
                        &registry,
                        "Report",
                        Document::from_value(json!({
                            "report_name": custom_name,
                            "ref_doctype": ref_doctype,
                            "is_standard": "No",
                            "report_type": "Custom Report",
                            "reference_report": reference_report,
                            "json": json_text,
                        })),
                        &user,
                    )
                    .await
                    .map_err(engine_error)?;
                    created.get_str("name").unwrap_or_default().to_string()
                }
            };
            message(json!(saved_name))
        }

        // Classic list query (frappe.desk.reportview.get): keys/values/
        // user_info shape over the list engine. v1 returns uncompressed
        // values (Frappe compresses repeated link values) and no with_total.
        "frappe.desk.reportview.get" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args
                .str("doctype")
                .ok_or_else(|| missing("doctype"))?
                .to_string();
            let fields: Vec<String> = match args.json("fields") {
                Some(JsonValue::Array(items)) => items
                    .iter()
                    .filter_map(JsonValue::as_str)
                    .map(|s| s.split(':').next().unwrap_or(s).trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
                Some(JsonValue::String(raw)) => raw
                    .split(',')
                    .map(|s| s.split(':').next().unwrap_or(s).trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
                _ => Vec::new(),
            };
            let fields = if fields.is_empty() {
                vec!["name".to_string()]
            } else {
                fields
            };
            let mut options = ListOptions::from_query(&args.params).map_err(engine_error)?;
            if let Some(filters) = args.json("filters") {
                options.filters = filters;
            }
            if let Some(order) = args.str("order_by") {
                options.order_by = order.to_string();
            }
            if let Some(limit) = args.str("limit_page_length").or_else(|| args.str("limit")) {
                options.limit = limit.trim().parse().unwrap_or(options.limit);
            }
            if let Some(start) = args.str("limit_start") {
                options.limit_start = start.trim().parse().unwrap_or(0);
            }
            options.fields = fields.clone();
            let (rows, _) = document_service::list_with_ctx(
                db.connection(),
                &registry,
                &doctype,
                &user,
                &options,
                Some(&ctx),
            )
            .await
            .map_err(engine_error)?;
            let values: Vec<JsonValue> = rows
                .iter()
                .map(|row| {
                    JsonValue::Array(
                        fields
                            .iter()
                            .map(|f| row.get(f).cloned().unwrap_or(JsonValue::Null))
                            .collect(),
                    )
                })
                .collect();
            message(json!({
                "keys": fields,
                "values": values,
                "user_info": {},
            }))
        }

        "frappe.desk.listview.get_saved_filters" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args
                .str("doctype")
                .ok_or_else(|| missing("doctype"))?
                .to_string();
            let options = ListOptions {
                limit: 100,
                fields: vec![
                    "name".to_string(),
                    "reference_doctype".to_string(),
                    "user".to_string(),
                    "filter_name".to_string(),
                    "filters".to_string(),
                ],
                filters: json!([
                    ["reference_doctype", "=", doctype],
                    ["user", "=", user.email],
                ]),
                ..Default::default()
            };
            let (rows, _) =
                document_service::list(db.connection(), &registry, "List Filter", &user, &options)
                    .await
                    .map_err(engine_error)?;
            message(JsonValue::Array(rows))
        }

        "frappe.desk.listview.save_filter" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args
                .str("doctype")
                .ok_or_else(|| missing("doctype"))?
                .to_string();
            if registry.get(&doctype).is_none() {
                return Err(Error::BadRequest(format!("Unknown DocType '{doctype}'")));
            }
            let raw = args.json("filters").unwrap_or_else(|| json!([]));
            let filters = match raw {
                JsonValue::String(text) => serde_json::from_str::<JsonValue>(&text)
                    .map_err(|_| Error::BadRequest("filters must be a JSON array".into()))?,
                other => other,
            };
            if !filters.is_array() {
                return Err(Error::BadRequest("filters must be a JSON array".into()));
            }
            let filter_name = args.str("filter_name").unwrap_or("").to_string();
            let doc = Document::from_value(json!({
                "reference_doctype": doctype,
                "user": user.email,
                "filter_name": filter_name,
                "filters": filters.to_string(),
            }));
            let saved =
                document_service::create(&ctx, db.connection(), &registry, "List Filter", doc, &user)
                    .await
                    .map_err(engine_error)?;
            message(saved.as_json())
        }

        "frappe.desk.listview.delete_filter" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let name = args
                .str("name")
                .or_else(|| args.str("filter"))
                .ok_or_else(|| missing("name"))?
                .to_string();
            document_service::get(db.connection(), &registry, "List Filter", &name, &user)
                .await
                .map_err(engine_error)?;
            document_service::delete(&ctx, db.connection(), &registry, "List Filter", &name, &user, false)
                .await
                .map_err(engine_error)?;
            message(json!({"name": name, "deleted": true}))
        }

        "frappe.desk.reportview.export_query" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let dt = document_service::meta(&registry, doctype).map_err(engine_error)?;
            let export_all = can_export(&user, &dt);
            let export_owner_only = !export_all && can_export_owner(&user, &dt);
            if !export_all && !export_owner_only {
                return Err(engine_error(EngineError::Permission(format!(
                    "You are not allowed to export {doctype} doctype"
                ))));
            }
            let mut options = ListOptions::from_query(&args.params).map_err(engine_error)?;
            let mut fields = parse_field_list(args.json("fields"));
            if fields.is_empty() {
                fields = vec!["name".to_string()];
            }
            options.fields = fields.clone();
            options.limit_start = 0;
            let bounded =
                args.params.contains_key("limit_page_length") || args.params.contains_key("limit");
            options.limit = if bounded {
                options.limit.min(10_000)
            } else {
                10_000
            };
            let (rows, _) =
                document_service::list(db.connection(), &registry, doctype, &user, &options)
                    .await
                    .map_err(engine_error)?;
            if export_owner_only {
                // Frappe: if_owner export is allowed only when every exported
                // row belongs to the caller (post-query owner check).
                for row in &rows {
                    if row.get("owner").and_then(|v| v.as_str()) != Some(user.email.as_str()) {
                        return Err(engine_error(EngineError::Permission(format!(
                            "You are not allowed to export {doctype} doctype"
                        ))));
                    }
                }
            }
            let mut csv = String::new();
            let header: Vec<String> = fields.iter().map(|field| csv_field(field)).collect();
            csv.push_str(&header.join(","));
            csv.push('\n');
            for row in &rows {
                let cells: Vec<String> = fields
                    .iter()
                    .map(|field| csv_field(&csv_cell(row.get(field))))
                    .collect();
                csv.push_str(&cells.join(","));
                csv.push('\n');
            }
            let file_name = format!(
                "{}-{}.csv",
                doctype,
                chrono::Utc::now().format("%Y%m%d-%H%M%S")
            );
            let file_url =
                super::files::store_private_file(&ctx, &user, &file_name, csv.as_bytes()).await?;
            message(json!({
                "file_url": file_url,
                "file_name": file_name,
                "rows": rows.len(),
            }))
        }

        "frappe.core.doctype.data_import.data_import.import_file" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args
                .str("doctype")
                .ok_or_else(|| missing("doctype"))?
                .to_string();
            if doctype.eq_ignore_ascii_case("User") {
                return Err(Error::BadRequest(
                    "Importing User records is not supported; create users through the Desk".into(),
                ));
            }
            let dt = document_service::meta(&registry, &doctype).map_err(engine_error)?;
            if dt.istable {
                return Err(Error::BadRequest(
                    "Child tables cannot be imported on their own".into(),
                ));
            }
            if !dt.allow_import {
                return Err(Error::BadRequest(format!(
                    "Data Import is not allowed for {doctype}. Enable 'Allow Import' in DocType settings."
                )));
            }
            if !can_import(&user, &dt) {
                return Err(engine_error(EngineError::Permission(format!(
                    "You are not allowed to import: {doctype}"
                ))));
            }
            let content = args.str("content").ok_or_else(|| missing("content"))?;
            if content.len() > 8 * 1024 * 1024 {
                return Err(Error::BadRequest(
                    "CSV payload is too large (limit 8 MB)".into(),
                ));
            }
            let mut grid = parse_csv(content);
            if grid.is_empty() {
                return Err(Error::BadRequest("CSV is empty".into()));
            }
            let header = grid.remove(0);
            let mut ignored: Vec<String> = Vec::new();
            let columns: Vec<(usize, String)> = header
                .iter()
                .enumerate()
                .filter_map(|(idx, raw)| {
                    let fieldname = raw.trim().to_string();
                    if fieldname.is_empty() {
                        return None;
                    }
                    match dt.field(&fieldname) {
                        Some(_) => Some((idx, fieldname)),
                        None => {
                            ignored.push(fieldname);
                            None
                        }
                    }
                })
                .collect();
            if columns.is_empty() {
                return Err(Error::BadRequest(
                    "CSV header does not match any field of the DocType".into(),
                ));
            }
            let mut success = 0u32;
            let mut errors: Vec<JsonValue> = Vec::new();
            for (offset, row) in grid.iter().take(5000).enumerate() {
                let mut doc = Document::new();
                doc.set("doctype", json!(doctype));
                for (idx, fieldname) in &columns {
                    if let Some(value) = row.get(*idx) {
                        let value = value.trim();
                        if !value.is_empty() {
                            doc.set(fieldname, json!(value));
                        }
                    }
                }
                let outcome = async {
                    crate::comments::prepare_create(
                        db.connection(),
                        &registry,
                        &user,
                        &doctype,
                        &mut doc,
                    )
                    .await?;
                    let created =
                        document_service::create(&ctx, db.connection(), &registry, &doctype, doc, &user)
                            .await?;
                    crate::cache::touch(
                        &ctx,
                        &doctype,
                        created.get_str("name").unwrap_or_default(),
                    );
                    crate::realtime::publish(
                        &ctx,
                        "create",
                        &doctype,
                        created.get_str("name").unwrap_or_default(),
                        Some(&created.as_json()),
                    );
                    Ok::<_, EngineError>(())
                }
                .await;
                match outcome {
                    Ok(()) => success += 1,
                    Err(err) => errors.push(json!({
                        "row": offset + 2,
                        "error": err.to_string(),
                    })),
                }
            }
            message(json!({
                "doctype": doctype,
                "success": success,
                "failed": errors.len(),
                "errors": errors,
                "ignored_columns": ignored,
            }))
        }

        "frappe.model.workflow.get_transitions" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let docname = args.str("docname").or_else(|| args.str("name"));
            let result =
                crate::workflow::transitions(db.connection(), &registry, &user, doctype, docname)
                    .await
                    .map_err(engine_error)?;
            message(result)
        }

        "frappe.model.workflow.apply_workflow" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
            let name = args
                .str("docname")
                .or_else(|| args.str("name"))
                .ok_or_else(|| missing("docname"))?;
            let action = args.str("action").ok_or_else(|| missing("action"))?;
            let doc = crate::workflow::apply(
                &ctx,
                db.connection(),
                &registry,
                &user,
                doctype,
                name,
                action,
            )
            .await
            .map_err(engine_error)?;
            message(doc)
        }

        "frappe.client.bulk_update" | "frappe.desk.reportview.bulk_update" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let doctype = args
                .str("doctype")
                .ok_or_else(|| missing("doctype"))?
                .to_string();
            let fieldname = args
                .str("fieldname")
                .or_else(|| args.str("field"))
                .ok_or_else(|| missing("fieldname"))?
                .to_string();
            let value = args.json("value").unwrap_or(JsonValue::Null);
            let names = parse_emails(args.json("docnames").or_else(|| args.json("docs")));
            if names.is_empty() {
                return Err(missing("docnames"));
            }
            let mut updated = 0u32;
            let mut errors: Vec<JsonValue> = Vec::new();
            for name in &names {
                let mut patch = Document::new();
                patch.set(&fieldname, value.clone());
                match document_service::update(&ctx,
                    db.connection(),
                    &registry,
                    &doctype,
                    name,
                    patch,
                    &user,
                )
                .await
                {
                    Ok(doc) => {
                        updated += 1;
                        crate::cache::touch(&ctx, &doctype, name);
                        crate::realtime::publish(
                            &ctx,
                            "update",
                            &doctype,
                            name,
                            Some(&doc.as_json()),
                        );
                    }
                    Err(err) => errors.push(json!({
                        "name": name,
                        "error": err.to_string(),
                    })),
                }
            }
            message(json!({
                "updated": updated,
                "failed": errors.len(),
                "errors": errors,
            }))
        }

        "doktype.scheduler.run_job" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() {
                return Err(forbidden("Only administrators can run scheduled jobs"));
            }
            let name = args
                .str("scheduled_job_type")
                .or_else(|| args.str("name"))
                .ok_or_else(|| missing("scheduled_job_type"))?;
            let result = crate::scheduler::run_named(&ctx, name)
                .await
                .map_err(engine_error)?;
            message(result)
        }

        "doktype.queue.enqueue" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() {
                return Err(forbidden("Only administrators can enqueue jobs"));
            }
            let method = args.str("method").ok_or_else(|| missing("method"))?;
            let job_args = args.json("args").unwrap_or_else(|| json!({}));
            let max_retries = args
                .str("max_retries")
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(3);
            let delay = args
                .str("delay")
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(0);
            let queue = args.str("queue").unwrap_or("default");
            let job =
                crate::scheduler::enqueue_in(&ctx, method, job_args, max_retries, delay, queue)
                .await
                .map_err(engine_error)?;
            message(job)
        }

        "doktype.queue.run_job" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() {
                return Err(forbidden("Only administrators can run jobs"));
            }
            let name = args
                .str("job")
                .or_else(|| args.str("name"))
                .ok_or_else(|| missing("job"))?;
            let result = crate::scheduler::run_queued(&ctx, name)
                .await
                .map_err(engine_error)?;
            message(result)
        }

        "doktype.email.enqueue" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() {
                return Err(forbidden("Only administrators can queue email"));
            }
            let recipients = addresses_arg(&args, "recipients");
            if recipients.is_empty() {
                return Err(missing("recipients"));
            }
            let subject = args.str("subject").unwrap_or("").to_string();
            let body = args
                .str("message")
                .or_else(|| args.str("content"))
                .unwrap_or_default()
                .to_string();
            let reference = match (args.str("reference_doctype"), args.str("reference_name")) {
                (Some(doctype), Some(name)) => Some((doctype.to_string(), name.to_string())),
                _ => None,
            };
            let mut spec = crate::mail::SendSpec {
                recipients,
                cc: addresses_arg(&args, "cc"),
                bcc: addresses_arg(&args, "bcc"),
                sender: args.str("sender").map(str::to_string),
                sender_full_name: args.str("sender_full_name").map(str::to_string),
                subject,
                message: body,
                message_html: args.str("message_html").map(str::to_string),
                text_content: args.str("text_content").map(str::to_string),
                reply_to: args.str("reply_to").map(str::to_string),
                in_reply_to: args.str("in_reply_to").map(str::to_string),
                message_id: args.str("message_id").map(str::to_string),
                attachments: mail_attachments_arg(&args),
                reference_doctype: reference.as_ref().map(|(d, _)| d.clone()),
                reference_name: reference.as_ref().map(|(_, n)| n.clone()),
                send_after: args.str("send_after").map(str::to_string),
                priority: args
                    .json("priority")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(1),
                expose_recipients: args.str("expose_recipients").map(str::to_string),
                email_account: args.str("email_account").map(str::to_string),
                communication: args.str("communication").map(str::to_string),
                raw_html: flag(&args, "raw_html", false),
            };
            let queued = crate::mail::enqueue_spec(&ctx, &mut spec)
                .await
                .map_err(engine_error)?;
            message(queued)
        }

        "frappe.sendmail" => {
            // Frappe compatibility alias with the same structured spec.
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Only administrators can queue email"));
            }
            let mut spec = crate::mail::SendSpec {
                recipients: addresses_arg(&args, "recipients"),
                cc: addresses_arg(&args, "cc"),
                bcc: addresses_arg(&args, "bcc"),
                sender: args.str("sender").map(str::to_string),
                subject: args.str("subject").unwrap_or("No Subject").to_string(),
                message: args
                    .str("message")
                    .or_else(|| args.str("content"))
                    .unwrap_or("No Message")
                    .to_string(),
                message_html: args.str("message_html").map(str::to_string),
                reply_to: args.str("reply_to").map(str::to_string),
                in_reply_to: args.str("in_reply_to").map(str::to_string),
                message_id: args.str("message_id").map(str::to_string),
                attachments: mail_attachments_arg(&args),
                reference_doctype: args
                    .str("reference_doctype")
                    .or_else(|| args.str("doctype"))
                    .map(str::to_string),
                reference_name: args
                    .str("reference_name")
                    .or_else(|| args.str("name"))
                    .map(str::to_string),
                send_after: args.str("send_after").map(str::to_string),
                priority: args
                    .json("send_priority")
                    .and_then(|v| v.as_i64())
                    .or_else(|| args.json("priority").and_then(|v| v.as_i64()))
                    .unwrap_or(1),
                email_account: args.str("email_account").map(str::to_string),
                communication: args.str("communication").map(str::to_string),
                ..Default::default()
            };
            let queued = crate::mail::enqueue_spec(&ctx, &mut spec)
                .await
                .map_err(engine_error)?;
            let now = flag(&args, "now", false);
            if now {
                if let Some(name) = queued.get("name").and_then(|v| v.as_str()) {
                    let _ = crate::mail::send_named(&ctx, name).await;
                }
            }
            message(queued)
        }

        "doktype.email.send" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() {
                return Err(forbidden("Only administrators can send email"));
            }
            let name = args
                .str("name")
                .or_else(|| args.str("email_queue"))
                .ok_or_else(|| missing("name"))?;
            let result = crate::mail::send_named(&ctx, name)
                .await
                .map_err(engine_error)?;
            message(result)
        }

        "doktype.email.test_connection" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() && !user.roles.iter().any(|r| r == "System Manager") {
                return Err(forbidden("Only administrators can test email connections"));
            }
            let account_name = args
                .str("email_account")
                .ok_or_else(|| missing("email_account"))?
                .to_string();
            let result = crate::mail::test_connection(&ctx, &account_name)
                .await
                .map_err(Error::BadRequest)?;
            message(result)
        }

        "doktype.email.retry" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() {
                return Err(forbidden("Only administrators can retry email"));
            }
            let names = addresses_arg(&args, "queues");
            let names = if names.is_empty() {
                args.str("name")
                    .map(|s| vec![s.to_string()])
                    .unwrap_or_default()
            } else {
                names
            };
            let mut retried = Vec::new();
            for name in &names {
                if crate::mail::retry_named(&ctx, name).await.is_ok() {
                    retried.push(json!({ "name": name }));
                }
            }
            message(json!({ "retried": retried }))
        }

        "doktype.realtime.publish" => {
            let _user = user_from_headers(&ctx, &headers, &http_method).await?;
            let event = args.str("event").unwrap_or("progress").trim().to_string();
            if event.is_empty()
                || event == "doc_update"
                || event == "notification"
                || !event
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return Err(Error::BadRequest(
                    "Invalid realtime event name (doc_update/notification are reserved)".into(),
                ));
            }
            let mut payload = json!({
                "event": event,
                "message": args.str("message").unwrap_or(""),
            });
            if let Some(d) = args.str("doctype").filter(|s| !s.is_empty()) {
                payload["doctype"] = json!(d);
            }
            if let Some(n) = args.str("name").filter(|s| !s.is_empty()) {
                payload["name"] = json!(n);
            }
            if let Some(p) = args.json("progress") {
                payload["progress"] = p;
            }
            crate::realtime::publish_custom(&ctx, payload);
            message(json!({ "published": true }))
        }

        "doktype.email.render_template" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            let template_name = args
                .str("template_name")
                .ok_or_else(|| missing("template_name"))?
                .to_string();
            let doc_arg = args.json("doc").unwrap_or(JsonValue::Null);
            let tpl = document_service::get(
                db.connection(),
                &registry,
                "Email Template",
                &template_name,
                &user,
            )
            .await
            .map_err(engine_error)?;
            let rendered_subject = crate::notifications::render_template(
                tpl.get_str("subject").unwrap_or(""),
                &doc_arg,
            );
            let rendered_message = crate::notifications::render_template(
                tpl.get_str("response").unwrap_or(""),
                &doc_arg,
            );
            let rendered_html = if tpl.get_i64("use_html").unwrap_or(0) != 0 {
                Some(crate::notifications::render_template(
                    tpl.get_str("response_html").unwrap_or(""),
                    &doc_arg,
                ))
            } else {
                None
            };
            message(json!({"subject": rendered_subject, "message": rendered_message, "message_html": rendered_html}))
        }

        "frappe.email.queue.flush" => {
            let user = user_from_headers(&ctx, &headers, &http_method).await?;
            if !user.is_admin() {
                return Err(forbidden("Only administrators can flush the email queue"));
            }
            let result = crate::mail::flush(&ctx).await.map_err(engine_error)?;
            message(result)
        }

        "frappe.schema.migration_status" => {
            let caller = user_from_headers(&ctx, &headers, &http_method).await?;
            if !(caller.is_admin() || caller.has_role("System Manager")) {
                return Err(forbidden(
                    "Only System Manager can inspect schema migrations",
                ));
            }
            message(crate::schema_migrations::status(&db).await?)
        }

        "frappe.cache.get_value" => {
            let caller = user_from_headers(&ctx, &headers, &http_method).await?;
            let key = args.str("key").ok_or_else(|| missing("key"))?;
            message(crate::cache::get(&ctx, &caller.email, key).unwrap_or(JsonValue::Null))
        }

        "frappe.cache.set_value" => {
            let caller = user_from_headers(&ctx, &headers, &http_method).await?;
            let key = args.str("key").ok_or_else(|| missing("key"))?;
            let value = args.json("value").unwrap_or(JsonValue::Null);
            let ttl = crate::cache::ttl_from(&args.params);
            let tags = crate::cache::tags_for(args.str("doctype"), args.str("docname"));
            crate::cache::set(&ctx, &caller.email, key, value, ttl, tags);
            message(json!(true))
        }

        "frappe.cache.delete_value" => {
            let caller = user_from_headers(&ctx, &headers, &http_method).await?;
            let key = args.str("key").ok_or_else(|| missing("key"))?;
            message(json!(crate::cache::delete(&ctx, &caller.email, key)))
        }

        "frappe.cache.stats" | "frappe.cache.clear" | "frappe.cache.invalidate" => {
            let caller = user_from_headers(&ctx, &headers, &http_method).await?;
            if !(caller.is_admin() || caller.has_role("System Manager")) {
                return Err(forbidden(
                    "Only System Manager can inspect or flush the cache",
                ));
            }
            if method.ends_with("stats") {
                message(crate::cache::stats(&ctx))
            } else if method.ends_with("clear") {
                message(json!(crate::cache::clear(&ctx)))
            } else {
                let doctype = args.str("doctype").ok_or_else(|| missing("doctype"))?;
                let removed = match args.str("name") {
                    Some(name) => crate::cache::invalidate_doc(&ctx, doctype, name),
                    None => crate::cache::invalidate_doctype(&ctx, doctype),
                };
                message(json!(removed))
            }
        }

        "frappe.scripts.reload" => {
            let caller = user_from_headers(&ctx, &headers, &http_method).await?;
            if !(caller.is_admin() || caller.has_role("System Manager")) {
                return Err(forbidden("Only System Manager can reload server scripts"));
            }
            crate::scripts::reload(&ctx).await?;
            message(json!({ "reloaded": true }))
        }

        other if other.starts_with("script.") => {
            user_from_headers(&ctx, &headers, &http_method).await?;
            let name = &other["script.".len()..];
            let payload = crate::scripts::args_object(&args.params, args.body.as_ref());
            let result = crate::scripts::run_method(&ctx, name, payload).map_err(engine_error)?;
            message(result)
        }

        other => Err(Error::CustomError(
            StatusCode::NOT_FOUND,
            ErrorDetail::with_reason(format!("Unknown method '{other}'")),
        )),
    }
}

fn add_routes(routes: Routes) -> Routes {
    routes.add("/{*method}", get(call).post(call))
}

pub fn routes() -> Routes {
    add_routes(Routes::new().prefix("/api/method"))
}

/// The embedded Desk calls the API under its own base path (`/admin/api`).
pub fn admin_routes() -> Routes {
    add_routes(Routes::new().prefix("/admin/api/method"))
}
