//! Server-side JavaScript: user scripts stored as `Server Script` documents are
//! executed inside an in-process QuickJS sandbox. Two flavours are supported:
//!
//! * DocType hooks (`script_type = "DocType Event"`): the script receives the
//!   `doc` global, may mutate it and throw to veto the operation.
//! * Whitelisted API methods (`script_type = "API"`): served at
//!   `/api/method/script.<method_name>`, the script defines `run(args)`.
//!
//! Every execution gets a fresh runtime with a memory ceiling, a stack ceiling
//! and a wall-clock deadline enforced through QuickJS' interrupt handler.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use loco_rs::prelude::*;
use rquickjs::{Context, Runtime};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde_json::{json, Map, Value as Json};

use crate::doctype::{DocTypeRegistry, Document};
use crate::error::EngineError;
use crate::shared;
use sea_orm_turso::TursoConnection;

const MEMORY_LIMIT: usize = 32 * 1024 * 1024;
const STACK_LIMIT: usize = 512 * 1024;
const TIMEOUT: Duration = Duration::from_millis(750);

#[derive(Debug, Clone)]
pub struct Hook {
    pub name: String,
    pub source: String,
}

#[derive(Debug, Default)]
pub struct ScriptStore {
    /// (reference_doctype, event) -> scripts in stable order.
    hooks: HashMap<(String, String), Vec<Hook>>,
    /// method_name -> script
    apis: HashMap<String, Hook>,
    /// method_name (dotted patch path) -> patch script (`script_type = "Patch"`)
    patches: HashMap<String, Hook>,
}

fn store(ctx: &AppContext) -> Arc<ScriptStore> {
    match ctx.shared_store.get::<Arc<ScriptStore>>() {
        Some(store) => store,
        None => {
            let store = Arc::new(ScriptStore::default());
            ctx.shared_store.insert(store.clone());
            store
        }
    }
}

fn text(row: &sea_orm::QueryResult, column: &str) -> String {
    row.try_get::<Option<String>>("", column)
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Rebuild the in-memory script index from `tabServer Script`.
pub async fn reload(ctx: &AppContext) -> Result<()> {
    if !crate::feature_flags::enabled(ctx, "server_scripts").await {
        ctx.shared_store.insert(Arc::new(ScriptStore::default()));
        return Ok(());
    }
    let db = shared::turso_db(ctx)?;
    let rows = db
        .connection()
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT \"name\", \"script_type\", \"reference_doctype\", \"doctype_event\", \
                    \"method_name\", \"script\" FROM \"tabServer Script\" \
             WHERE COALESCE(\"disabled\", 0) = 0",
        ))
        .await
        .unwrap_or_default();

    let mut next = ScriptStore::default();
    for row in &rows {
        let name = text(row, "name");
        let source = text(row, "script");
        if source.trim().is_empty() {
            continue;
        }
        let hook = Hook {
            name: name.clone(),
            source,
        };
        match text(row, "script_type").as_str() {
            "API" => {
                let method = text(row, "method_name");
                if !method.trim().is_empty() {
                    next.apis.insert(method.trim().to_string(), hook);
                }
            }
            "Patch" => {
                let method = text(row, "method_name");
                if !method.trim().is_empty() {
                    next.patches.insert(method.trim().to_string(), hook);
                }
            }
            _ => {
                let doctype = text(row, "reference_doctype");
                let event = text(row, "doctype_event");
                if !doctype.is_empty() && !event.is_empty() {
                    next.hooks.entry((doctype, event)).or_default().push(hook);
                }
            }
        }
    }
    ctx.shared_store.insert(Arc::new(next));
    Ok(())
}

/// Called after a `Server Script` document is created/updated/deleted.
pub async fn maybe_reload(ctx: &AppContext, doctype: &str) -> Result<()> {
    if doctype.eq_ignore_ascii_case("Server Script") {
        reload(ctx).await?;
    }
    Ok(())
}

/// Server-side DB access for scripts (`frappe.db.*`, `frappe.get_*`).
/// Scripts are trusted admin-authored code, so the bridge runs as the
/// Administrator user. The synchronous QuickJS sandbox drives async
/// Turso work via `block_in_place` + `Handle::block_on` (multi-thread
/// runtime only; nested calls from the blocking thread skip the second
/// `block_in_place`), depth-guarded against hook recursion.
#[derive(Clone)]
pub struct DbBridge {
    ctx: AppContext,
}

thread_local! {
    static DB_BRIDGE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn block_on_bridge<F>(fut: F) -> Result<F::Output, String>
where
    F: std::future::Future + Send,
    F::Output: Send,
{
    let depth = DB_BRIDGE_DEPTH.with(|d| d.get());
    if depth >= 3 {
        return Err("frappe.db bridge recursion limit exceeded".to_string());
    }
    let handle = tokio::runtime::Handle::try_current()
        .map_err(|_| "frappe.db bridge requires a Tokio runtime".to_string())?;
    let nested = depth > 0;
    if !nested && handle.runtime_flavor() != tokio::runtime::RuntimeFlavor::MultiThread {
        return Err("frappe.db bridge requires the multi-thread Tokio runtime".to_string());
    }
    DB_BRIDGE_DEPTH.with(|d| d.set(depth + 1));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if nested {
            // Already on a blocking thread inside an outer block_on:
            // re-entering Handle::block_on panics, so drive the future
            // by polling (IO completes on runtime workers meanwhile).
            let mut fut = std::pin::pin!(fut);
            let waker = std::task::Waker::noop();
            let mut cx = std::task::Context::from_waker(waker);
            loop {
                match fut.as_mut().poll(&mut cx) {
                    std::task::Poll::Ready(v) => break v,
                    std::task::Poll::Pending => {
                        std::thread::sleep(std::time::Duration::from_millis(1))
                    }
                }
            }
        } else {
            tokio::task::block_in_place(|| handle.block_on(fut))
        }
    }));
    DB_BRIDGE_DEPTH.with(|d| d.set(depth));
    match result {
        Ok(v) => Ok(v),
        Err(e) => std::panic::resume_unwind(e),
    }
}

fn register_bridge(ctx: &rquickjs::Ctx<'_>, bridge: &DbBridge) -> Result<(), String> {
    use rquickjs::Function;
    // NOTE: do not capture `Ctx` in the closure — a captured Ctx keeps
    // the JS heap alive past Runtime drop and trips QuickJS's gc
    // assertion on free. Errors travel back as sentinel strings and the
    // PRELUDE wrapper rethrows them as JS Errors.
    let bridge = bridge.clone();
    let func = Function::new(
        ctx.clone(),
        move |name: String, args_json: String| -> Result<String, rquickjs::Error> {
            let args: Vec<Json> = serde_json::from_str(&args_json).unwrap_or_default();
            let b = bridge.clone();
            let fut = async move { b.dispatch(&name, args).await };
            match block_on_bridge(fut) {
                Ok(Ok(v)) => Ok(serde_json::to_string(&v).unwrap_or_else(|_| "null".to_string())),
                Ok(Err(msg)) => Ok(format!("__doktype_error__:{msg}")),
                Err(msg) => Ok(format!("__doktype_error__:{msg}")),
            }
        },
    )
    .map_err(|e| e.to_string())?;
    ctx.globals()
        .set("__doktype_bridge", func)
        .map_err(|e| e.to_string())
}

impl DbBridge {
    pub fn new(ctx: &AppContext) -> Self {
        Self { ctx: ctx.clone() }
    }

    fn user(&self) -> crate::permissions::UserContext {
        crate::permissions::UserContext {
            email: "Administrator".to_string(),
            roles: Vec::new(),
            is_admin: true,
        }
    }

    async fn dispatch(&self, name: &str, args: Vec<Json>) -> Result<Json, String> {
        match name {
            "get_value" => self.get_value(&args).await,
            "set_value" => self.set_value(&args).await,
            "exists" => self.exists(&args).await,
            "count" => self.count(&args).await,
            "get_list" | "get_all" => self.get_list(&args).await,
            "get_doc" => self.get_doc(&args).await,
            "sql" => self.sql(&args).await,
            "delete_doc" => self.delete_doc(&args).await,
            "insert" => self.insert(&args).await,
            "publish_realtime" => self.publish_realtime(&args).await,
            other => Err(format!("unknown db bridge method {other}")),
        }
    }

    fn parts(&self) -> Result<(crate::turso_db::TursoDb, crate::doctype::SharedRegistry), String> {
        let db = shared::turso_db(&self.ctx).map_err(|e| e.to_string())?;
        let registry = shared::registry(&self.ctx).map_err(|e| e.to_string())?;
        Ok((db, registry))
    }

    fn arg_str(args: &[Json], i: usize) -> Result<String, String> {
        args.get(i)
            .and_then(Json::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("argument {i} must be a string"))
    }

    fn extract_field(doc: &Json, field: &Option<Json>, as_dict: bool) -> Json {
        match field {
            None => doc.clone(),
            Some(Json::Array(fields)) => {
                if as_dict {
                    let mut obj = serde_json::Map::new();
                    for f in fields {
                        if let Some(fname) = f.as_str() {
                            obj.insert(
                                fname.to_string(),
                                doc.get(fname).cloned().unwrap_or(Json::Null),
                            );
                        }
                    }
                    Json::Object(obj)
                } else {
                    Json::Array(
                        fields
                            .iter()
                            .map(|f| {
                                f.as_str()
                                    .and_then(|fname| doc.get(fname))
                                    .cloned()
                                    .unwrap_or(Json::Null)
                            })
                            .collect(),
                    )
                }
            }
            Some(Json::String(fname)) => doc.get(fname).cloned().unwrap_or(Json::Null),
            Some(_) => Json::Null,
        }
    }

    async fn resolve_doc(&self, args: &[Json]) -> Result<Json, String> {
        let (db, registry) = self.parts()?;
        let user = self.user();
        let dt = Self::arg_str(args, 0)?;
        match args.get(1) {
            Some(Json::String(name)) => {
                let doc =
                    crate::document_service::get(db.connection(), &registry, &dt, name, &user)
                        .await
                        .map_err(|e| e.to_string())?;
                Ok(doc.as_json())
            }
            Some(filters) => {
                let options = crate::document_service::ListOptions {
                    fields: vec!["*".to_string()],
                    filters: filters.clone(),
                    limit: 1,
                    ..Default::default()
                };
                let (rows, _) =
                    crate::document_service::list(db.connection(), &registry, &dt, &user, &options)
                        .await
                        .map_err(|e| e.to_string())?;
                Ok(rows.into_iter().next().unwrap_or(Json::Null))
            }
            _ => Err("expected document name or filters".to_string()),
        }
    }

    async fn get_value(&self, args: &[Json]) -> Result<Json, String> {
        let doc = self.resolve_doc(args).await?;
        if doc.is_null() {
            return Ok(Json::Null);
        }
        let field = args.get(2).cloned();
        let as_dict = args.get(3).and_then(Json::as_bool).unwrap_or(false);
        Ok(Self::extract_field(&doc, &field, as_dict))
    }

    async fn get_doc(&self, args: &[Json]) -> Result<Json, String> {
        let doc = self.resolve_doc(args).await?;
        if doc.is_null() {
            let dt = Self::arg_str(args, 0).unwrap_or_default();
            let dn = args.get(1).and_then(Json::as_str).unwrap_or("");
            return Err(format!("{dt} {dn} not found"));
        }
        Ok(doc)
    }

    async fn set_value(&self, args: &[Json]) -> Result<Json, String> {
        let (db, registry) = self.parts()?;
        let user = self.user();
        let dt = Self::arg_str(args, 0)?;
        let name = match args.get(1) {
            Some(Json::String(n)) => n.clone(),
            Some(filters) => {
                let options = crate::document_service::ListOptions {
                    fields: vec!["name".to_string()],
                    filters: filters.clone(),
                    limit: 1,
                    ..Default::default()
                };
                let (rows, _) =
                    crate::document_service::list(db.connection(), &registry, &dt, &user, &options)
                        .await
                        .map_err(|e| e.to_string())?;
                rows.first()
                    .and_then(|r| r.get("name"))
                    .and_then(Json::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| "no document matches filters".to_string())?
            }
            _ => return Err("set_value needs a document name or filters".to_string()),
        };
        let mut patch = crate::doctype::Document::new();
        match args.get(2) {
            Some(Json::Object(map)) => {
                for (k, v) in map {
                    patch.set(k, v.clone());
                }
            }
            Some(Json::String(field)) => {
                let value = args.get(3).cloned().unwrap_or(Json::Null);
                patch.set(field, value);
            }
            _ => return Err("set_value needs a fieldname or an object of fields".to_string()),
        }
        crate::document_service::update(
            &self.ctx,
            db.connection(),
            &registry,
            &dt,
            &name,
            patch,
            &user,
        )
        .await
        .map_err(|e| e.to_string())?;
        Ok(Json::String(name))
    }

    async fn exists(&self, args: &[Json]) -> Result<Json, String> {
        match self.resolve_doc(args).await {
            Ok(doc) => Ok(Json::Bool(!doc.is_null())),
            Err(_) => Ok(Json::Bool(false)),
        }
    }

    async fn count(&self, args: &[Json]) -> Result<Json, String> {
        let (db, registry) = self.parts()?;
        let user = self.user();
        let dt = Self::arg_str(args, 0)?;
        let options = crate::document_service::ListOptions {
            fields: vec!["name".to_string()],
            filters: args.get(1).cloned().unwrap_or(Json::Null),
            limit: 1,
            ..Default::default()
        };
        let (_, total) =
            crate::document_service::list(db.connection(), &registry, &dt, &user, &options)
                .await
                .map_err(|e| e.to_string())?;
        Ok(json!(total))
    }

    async fn get_list(&self, args: &[Json]) -> Result<Json, String> {
        let (db, registry) = self.parts()?;
        let user = self.user();
        let dt = Self::arg_str(args, 0)?;
        let mut filters = Json::Null;
        let mut fields: Vec<String> = vec!["*".to_string()];
        let mut order_by = String::new();
        let mut start: i64 = 0;
        let mut limit: i64 = 0;
        let parse_fields = |v: &Json, out: &mut Vec<String>| match v {
            Json::String(s) => {
                *out = s
                    .split(',')
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect()
            }
            Json::Array(arr) => {
                *out = arr
                    .iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            }
            _ => {}
        };
        match args.get(1) {
            Some(obj @ Json::Object(map))
                if map.contains_key("fields")
                    || map.contains_key("filters")
                    || map.contains_key("limit_page_length")
                    || map.contains_key("limit_start")
                    || map.contains_key("order_by") =>
            {
                filters = obj.get("filters").cloned().unwrap_or(Json::Null);
                if let Some(f) = obj.get("fields") {
                    parse_fields(f, &mut fields);
                }
                order_by = obj
                    .get("order_by")
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .to_string();
                start = obj.get("limit_start").and_then(Json::as_i64).unwrap_or(0);
                limit = obj
                    .get("limit_page_length")
                    .or_else(|| obj.get("limit"))
                    .and_then(Json::as_i64)
                    .unwrap_or(0);
            }
            Some(other) => {
                filters = other.clone();
                if let Some(f) = args.get(2) {
                    parse_fields(f, &mut fields);
                }
            }
            None => {}
        }
        if fields.is_empty() {
            fields = vec!["*".to_string()];
        }
        let options = crate::document_service::ListOptions {
            fields,
            filters,
            order_by,
            limit_start: start,
            limit,
        };
        let (rows, _) =
            crate::document_service::list(db.connection(), &registry, &dt, &user, &options)
                .await
                .map_err(|e| e.to_string())?;
        Ok(Json::Array(rows))
    }

    async fn sql(&self, args: &[Json]) -> Result<Json, String> {
        let (db, registry) = self.parts()?;
        let _ = registry;
        let query = Self::arg_str(args, 0)?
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
            return Err("db.sql allows a single SELECT statement only".to_string());
        }
        let values: Vec<sea_orm::Value> = args
            .get(1)
            .and_then(Json::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|v| match v {
                        Json::Null => sea_orm::Value::String(None),
                        Json::Bool(b) => sea_orm::Value::Bool(Some(*b)),
                        Json::Number(n) => {
                            if let Some(i) = n.as_i64() {
                                sea_orm::Value::BigInt(Some(i))
                            } else if let Some(f) = n.as_f64() {
                                sea_orm::Value::Double(Some(f))
                            } else {
                                sea_orm::Value::String(Some(n.to_string()))
                            }
                        }
                        Json::String(s) => sea_orm::Value::String(Some(s.clone())),
                        other => sea_orm::Value::String(Some(other.to_string())),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let rows = db
            .connection()
            .query_all_raw(Statement::from_sql_and_values(
                sea_orm::DbBackend::Sqlite,
                query,
                values,
            ))
            .await
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in &rows {
            let mut obj = serde_json::Map::new();
            for column in row.column_names() {
                let value = if let Ok(Some(n)) = row.try_get::<Option<i64>>("", &column) {
                    json!(n)
                } else if let Ok(Some(f)) = row.try_get::<Option<f64>>("", &column) {
                    json!(f)
                } else if let Ok(Some(s)) = row.try_get::<Option<String>>("", &column) {
                    json!(s)
                } else {
                    Json::Null
                };
                obj.insert(column, value);
            }
            out.push(Json::Object(obj));
        }
        Ok(Json::Array(out))
    }

    async fn delete_doc(&self, args: &[Json]) -> Result<Json, String> {
        let (db, registry) = self.parts()?;
        let user = self.user();
        let dt = Self::arg_str(args, 0)?;
        let name = Self::arg_str(args, 1)?;
        crate::document_service::delete(
            &self.ctx,
            db.connection(),
            &registry,
            &dt,
            &name,
            &user,
            false,
        )
        .await
        .map_err(|e| e.to_string())?;
        Ok(Json::String(name))
    }

    async fn insert(&self, args: &[Json]) -> Result<Json, String> {
        let (db, registry) = self.parts()?;
        let user = self.user();
        let Some(doc_obj) = args.first().and_then(Json::as_object) else {
            return Err("insert needs a document object".to_string());
        };
        let dt = doc_obj
            .get("doctype")
            .and_then(Json::as_str)
            .map(str::to_string)
            .ok_or_else(|| "document has no doctype".to_string())?;
        let created = crate::document_service::create(
            &self.ctx,
            db.connection(),
            &registry,
            &dt,
            crate::doctype::Document::from_value(Json::Object(doc_obj.clone())),
            &user,
        )
        .await
        .map_err(|e| e.to_string())?;
        Ok(created.as_json())
    }

    async fn publish_realtime(&self, args: &[Json]) -> Result<Json, String> {
        let event = args
            .first()
            .and_then(Json::as_str)
            .unwrap_or("progress")
            .trim()
            .to_string();
        if event.is_empty() || event == "doc_update" || event == "notification" {
            return Err(
                "invalid realtime event name (doc_update/notification are reserved)".to_string(),
            );
        }
        let mut payload = serde_json::Map::new();
        payload.insert("event".to_string(), Json::String(event));
        match args.get(1) {
            Some(Json::Object(extra)) => {
                for (k, v) in extra {
                    payload.insert(k.clone(), v.clone());
                }
            }
            Some(other) => {
                payload.insert("message".to_string(), other.clone());
            }
            None => {}
        }
        crate::realtime::publish_custom(&self.ctx, Json::Object(payload));
        Ok(Json::Bool(true))
    }
}

const PRELUDE: &str = r#"
var console = {
  log: function () {},
  error: function () {},
  warn: function () {},
  info: function () {}
};
var frappe = {
  throw: function (message) {
    var text = typeof message === "string"
      ? message
      : (message && message.message) || JSON.stringify(message);
    throw new Error(text);
  },
  msgprint: function () {},
  utils: {
    now: function () {
      return new Date().toISOString().slice(0, 19).replace("T", " ");
    }
  }
};
function __doktype_rpc(name, args) {
  var raw = __doktype_bridge(name, JSON.stringify(args));
  if (typeof raw === "string" && raw.indexOf("__doktype_error__:") === 0) {
    throw new Error(raw.slice("__doktype_error__:".length));
  }
  return JSON.parse(raw);
}
function __doktype_args(args) { return Array.prototype.slice.call(args); }
frappe.db = {
  get_value: function () { return __doktype_rpc("get_value", __doktype_args(arguments)); },
  set_value: function () { return __doktype_rpc("set_value", __doktype_args(arguments)); },
  exists: function () { return __doktype_rpc("exists", __doktype_args(arguments)); },
  count: function () { return __doktype_rpc("count", __doktype_args(arguments)); },
  get_list: function () { return __doktype_rpc("get_list", __doktype_args(arguments)); },
  get_all: function () { return __doktype_rpc("get_all", __doktype_args(arguments)); },
  sql: function () { return __doktype_rpc("sql", __doktype_args(arguments)); }
};
frappe.get_doc = function (dt, dn) { return __doktype_rpc("get_doc", [dt, dn]); };
frappe.get_cached_doc = frappe.get_doc;
frappe.get_list = frappe.db.get_list;
frappe.get_all = frappe.db.get_all;
frappe.delete_doc = function (dt, dn) { return __doktype_rpc("delete_doc", [dt, dn]); };
frappe.insert = function (doc) { return __doktype_rpc("insert", [doc]); };
frappe.new_doc = function (dt) { return { doctype: dt }; };
frappe.publish_realtime = function () { return __doktype_rpc("publish_realtime", __doktype_args(arguments)); };
"#;

fn json_literal(value: &Json) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

/// JSON text rendered as a JS/JSON string literal, ready for `JSON.parse(...)`.
fn js_json_text(value: &Json) -> String {
    serde_json::to_string(&json_literal(value)).unwrap_or_else(|_| "\"null\"".to_string())
}

fn extract_exception(ctx: &rquickjs::Ctx<'_>) -> String {
    let caught = ctx.catch();
    if let Some(exception) = caught.as_exception() {
        if let Some(message) = exception.message() {
            if !message.is_empty() {
                return message;
            }
        }
    }
    if let Some(text) = caught.as_string() {
        if let Ok(text) = text.to_string() {
            if !text.is_empty() {
                return text;
            }
        }
    }
    "script error".to_string()
}

/// Run `source` in a sandbox. The program must end with an expression that
/// evaluates to a JSON string; the parsed value is returned.
fn execute(source: &str, globals: &[(&str, Json)]) -> Result<Json, String> {
    execute_with_bridge(source, globals, None)
}

fn execute_with_bridge(
    source: &str,
    globals: &[(&str, Json)],
    bridge: Option<&DbBridge>,
) -> Result<Json, String> {
    let runtime = Runtime::new().map_err(|err| format!("sandbox start: {err}"))?;
    runtime.set_memory_limit(MEMORY_LIMIT);
    runtime.set_max_stack_size(STACK_LIMIT);
    let deadline = Instant::now() + TIMEOUT;
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));

    let context = Context::full(&runtime).map_err(|err| format!("sandbox start: {err}"))?;
    context.with(|ctx| {
        let mut program = String::with_capacity(PRELUDE.len() + source.len() + 256);
        program.push_str(PRELUDE);
        for (name, value) in globals {
            program.push_str(&format!(
                "var {} = JSON.parse({});\n",
                name,
                js_json_text(value)
            ));
        }
        program.push_str(source);
        program.push_str("\n;");
        if let Some(bridge) = bridge {
            if let Err(err) = register_bridge(&ctx, bridge) {
                return Err(format!("db bridge register: {err}"));
            }
        }
        let out = match ctx.eval::<String, _>(program.as_bytes()) {
            Ok(out) => out,
            Err(err) => {
                let message = extract_exception(&ctx);
                if message == "script error" {
                    return Err(format!("{err}"));
                }
                return Err(message);
            }
        };
        serde_json::from_str(&out).map_err(|err| format!("script returned invalid JSON: {err}"))
    })
}

/// Hooks for one event: exact-doctype scripts first, then `"*"` wildcard
/// scripts (mirrors Frappe's `doc_events` merge of doctype + `"*"` handlers).
fn hooks_for<'a>(store: &'a ScriptStore, doctype: &str, event: &str) -> Vec<&'a Hook> {
    let exact = store
        .hooks
        .get(&(doctype.to_string(), event.to_string()))
        .into_iter()
        .flatten();
    let wildcard = store
        .hooks
        .get(&("*".to_string(), event.to_string()))
        .into_iter()
        .flatten();
    exact.chain(wildcard).collect()
}

/// Run a document hook and replace `doc` with whatever the script left behind.
pub fn before(
    ctx: &AppContext,
    doctype: &str,
    event: &str,
    doc: &mut Document,
) -> Result<(), EngineError> {
    let store = store(ctx);
    let hooks = hooks_for(&store, doctype, event);
    if hooks.is_empty() {
        return Ok(());
    }
    let mut value = doc.as_json();
    let bridge = DbBridge::new(ctx);
    for hook in hooks {
        value = run_doc_hook(hook, value, Some(&bridge)).map_err(|err| {
            EngineError::Validation(format!(
                "Server Script '{}' ({} on {}): {}",
                hook.name, event, doctype, err
            ))
        })?;
    }
    *doc = Document::from_value(value);
    Ok(())
}

fn run_doc_hook(hook: &Hook, value: Json, bridge: Option<&DbBridge>) -> Result<Json, String> {
    let program = format!(
        "{source}\nJSON.stringify(doc === undefined ? null : doc)",
        source = hook.source
    );
    let globals = vec![("doc", value)];
    execute_with_bridge(&program, &globals, bridge)
}

/// Update flow needs the merged document (Frappe hooks see the full doc, not
/// only the patch), so pull the existing record first when it is readable.
pub async fn before_update(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
    name: &str,
    patch: &mut Document,
    user: &crate::permissions::UserContext,
) -> Result<(), EngineError> {
    let store = store(ctx);
    if hooks_for(&store, doctype, "before_save").is_empty() {
        return Ok(());
    }
    match crate::document_service::get(db, registry, doctype, name, user).await {
        Ok(existing) => {
            let mut merged = existing.as_json();
            if let (Some(target), Json::Object(source)) = (merged.as_object_mut(), patch.as_json())
            {
                for (key, value) in source {
                    target.insert(key, value);
                }
            }
            let mut doc = Document::from_value(merged);
            before(ctx, doctype, "before_save", &mut doc)?;
            *patch = doc;
        }
        Err(_) => before(ctx, doctype, "before_save", patch)?,
    }
    Ok(())
}

/// Fire-and-forget hook; failures are logged because the write is committed.
pub fn after(ctx: &AppContext, doctype: &str, event: &str, doc: &Document) {
    let store = store(ctx);
    let hooks = hooks_for(&store, doctype, event);
    if hooks.is_empty() {
        return;
    }
    let value = doc.as_json();
    let bridge = DbBridge::new(ctx);
    for hook in hooks {
        if let Err(err) = run_doc_hook(hook, value.clone(), Some(&bridge)) {
            tracing::warn!(
                script = %hook.name,
                event,
                doctype,
                error = %err,
                "server script hook failed"
            );
        }
    }
}

/// Run a whitelisted `script.<name>` method.
pub fn run_method(ctx: &AppContext, method: &str, args: Json) -> Result<Json, EngineError> {
    let store = store(ctx);
    let Some(hook) = store.apis.get(method) else {
        return Err(EngineError::NotFound(format!(
            "Unknown server script method '{method}'"
        )));
    };
    let program = format!(
        "{source}\nJSON.stringify(typeof run === \"function\" ? run(args) : null)",
        source = hook.source
    );
    execute_with_bridge(&program, &[("args", args)], Some(&DbBridge::new(ctx)))
        .map_err(|err| EngineError::Validation(format!("Server Script '{}': {}", hook.name, err)))
}

/// System Console eval: run an ad-hoc snippet in the same sandbox +
/// `frappe.db` bridge as a Server Script API method, with an empty `args`.
/// The caller (console method) is responsible for the admin gate.
pub fn eval_snippet(ctx: &AppContext, source: &str) -> Result<Json, EngineError> {
    let program =
        format!("{source}\nJSON.stringify(typeof run === \"function\" ? run(args) : null)");
    execute_with_bridge(&program, &[("args", json!({}))], Some(&DbBridge::new(ctx)))
        .map_err(|err| EngineError::Validation(format!("Console script: {err}")))
}

pub fn has_method(ctx: &AppContext, method: &str) -> bool {
    store(ctx).apis.contains_key(method)
}

/// Names of registered API Server Scripts (`script.<name>` methods), sorted.
/// Used by MCP method discovery (`search_methods`).
pub fn api_method_names(ctx: &AppContext) -> Vec<String> {
    let mut names: Vec<String> = store(ctx).apis.keys().cloned().collect();
    names.sort();
    names
}

/// Run a patch body (`patches.txt` dotted path): a `script_type = "Patch"`
/// Server Script (falling back to an API script of the same method_name)
/// that defines `execute()` — Frappe patch modules define `execute()` —
/// or, failing that, `run(args)`.
pub fn run_patch(ctx: &AppContext, dotted_path: &str) -> Result<Json, EngineError> {
    let store = store(ctx);
    let Some(hook) = store
        .patches
        .get(dotted_path)
        .or_else(|| store.apis.get(dotted_path))
    else {
        return Err(EngineError::NotFound(format!(
            "no Patch Server Script registered for '{dotted_path}' (create one with Script Type = Patch and Method Name = {dotted_path})"
        )));
    };
    let hook = hook.clone();
    let program = format!(
        "{source}\nJSON.stringify((function () {{ var r = typeof execute === \"function\" ? execute() : (typeof run === \"function\" ? run(args) : null); return r === undefined ? null : r; }})())",
        source = hook.source
    );
    execute_with_bridge(&program, &[("args", json!({}))], Some(&DbBridge::new(ctx)))
        .map_err(|err| EngineError::Validation(format!("Patch '{}': {}", hook.name, err)))
}

/// Run a Web Page `context_script` (Frappe evaluates Python to build the
/// template context; doktype runs JS defining `run(args)` returning an
/// object, or a `context` object literal, merged into the context).
pub fn run_context_script(ctx: &AppContext, source: &str, args: Json) -> Result<Json, EngineError> {
    let program = format!(
        "{source}\nJSON.stringify((function () {{ var r = typeof run === \"function\" ? run(args) : (typeof context !== \"undefined\" ? context : null); return r === undefined ? null : r; }})())"
    );
    execute_with_bridge(&program, &[("args", args)], Some(&DbBridge::new(ctx)))
        .map_err(|err| EngineError::Validation(format!("Web Page context script: {err}")))
}

/// Run an `execute:` patches.txt snippet (Frappe execs the line's code;
/// doktype runs it as JS in the same sandbox + `frappe.db` bridge).
pub fn run_patch_snippet(ctx: &AppContext, source: &str) -> Result<Json, EngineError> {
    let program = format!("{source}\nJSON.stringify(null)");
    execute_with_bridge(&program, &[("args", json!({}))], Some(&DbBridge::new(ctx)))
        .map_err(|err| EngineError::Validation(format!("Patch execute snippet: {err}")))
}

/// Collects request arguments (query string + JSON body) as a plain object.
pub fn args_object(params: &HashMap<String, String>, body: Option<&Map<String, Json>>) -> Json {
    let mut out = Map::new();
    for (key, value) in params {
        out.insert(key.clone(), Json::String(value.clone()));
    }
    if let Some(body) = body {
        for (key, value) in body {
            out.insert(key.clone(), value.clone());
        }
    }
    Json::Object(out)
}

/// Frappe `permission_query_conditions` app-hook equivalent: Server Scripts
/// registered for `permission_query_conditions` (exact doctype or `"*"`)
/// return a SQL fragment string, AND-ed into list queries in
/// `document_service::list`. Scripts are trusted admin-authored code (same
/// trust level as hooks), so the fragment is spliced verbatim.
pub fn permission_query(ctx: &AppContext, doctype: &str, user_email: &str) -> Option<String> {
    let store = store(ctx);
    let bridge = DbBridge::new(ctx);
    let hooks = hooks_for(&store, doctype, "permission_query_conditions");
    if hooks.is_empty() {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    for hook in hooks {
        let program = format!(
            "{}\nJSON.stringify(typeof permission_query_conditions === 'function' ? permission_query_conditions(doctype, user) : (typeof result === 'string' ? result : ''))",
            hook.source
        );
        match execute_with_bridge(
            &program,
            &[
                ("doctype", serde_json::json!(doctype)),
                ("user", serde_json::json!(user_email)),
            ],
            Some(&bridge),
        ) {
            Ok(Json::String(s)) if !s.trim().is_empty() => parts.push(s),
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(script = %hook.name, error = %e, "permission_query_conditions script failed")
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" AND "))
    }
}

/// Frappe `get_query` hook equivalent for link searches: a Server Script
/// registered for `link_query` on the target DocType receives
/// `(doctype, txt, filters)` and may return additional filters (array of
/// triples or a filters object) merged into the search.
pub fn link_query(ctx: &AppContext, doctype: &str, txt: &str, filters: &Json) -> Option<Json> {
    let store = store(ctx);
    let bridge = DbBridge::new(ctx);
    let hooks = hooks_for(&store, doctype, "link_query");
    if hooks.is_empty() {
        return None;
    }
    for hook in hooks {
        let program = format!(
            "{}\nJSON.stringify(typeof link_query === 'function' ? link_query(doctype, txt, filters) : (typeof result === 'undefined' ? null : result))",
            hook.source
        );
        match execute_with_bridge(
            &program,
            &[
                ("doctype", serde_json::json!(doctype)),
                ("txt", serde_json::json!(txt)),
                ("filters", filters.clone()),
            ],
            Some(&bridge),
        ) {
            Ok(v) if !v.is_null() => return Some(v),
            Ok(_) => {}
            Err(e) => tracing::warn!(script = %hook.name, error = %e, "link_query script failed"),
        }
    }
    None
}

/// Virtual DocType list provider (Frappe controller `get_list`
/// equivalent): a Server Script registered for `virtual_get_list` on the
/// virtual DocType receives `(doctype, user, args)` and returns an array
/// of row objects (or `{data, total}`). First non-null result wins.
pub fn virtual_get_list(
    ctx: &AppContext,
    doctype: &str,
    user_email: &str,
    args: &Json,
) -> Result<Option<Json>, EngineError> {
    let store = store(ctx);
    let bridge = DbBridge::new(ctx);
    let hooks = hooks_for(&store, doctype, "virtual_get_list");
    for hook in hooks {
        let program = format!(
            "{}\nJSON.stringify(typeof virtual_get_list === 'function' ? virtual_get_list(args) : (typeof result === 'undefined' ? null : result))",
            hook.source
        );
        match execute_with_bridge(
            &program,
            &[
                ("doctype", serde_json::json!(doctype)),
                ("user", serde_json::json!(user_email)),
                ("args", args.clone()),
            ],
            Some(&bridge),
        ) {
            Ok(v) if !v.is_null() => return Ok(Some(v)),
            Ok(_) => {}
            Err(e) => {
                return Err(EngineError::Validation(format!(
                    "Server Script '{}' (virtual_get_list on {}): {}",
                    hook.name,
                    doctype,
                    err_text(e)
                )))
            }
        }
    }
    Ok(None)
}

/// Virtual DocType single-doc provider (Frappe controller `get_doc`
/// equivalent): `virtual_get_doc(name)` returns the document object.
pub fn virtual_get_doc(
    ctx: &AppContext,
    doctype: &str,
    user_email: &str,
    name: &str,
) -> Result<Option<Json>, EngineError> {
    let store = store(ctx);
    let bridge = DbBridge::new(ctx);
    let hooks = hooks_for(&store, doctype, "virtual_get_doc");
    for hook in hooks {
        let program = format!(
            "{}\nJSON.stringify(typeof virtual_get_doc === 'function' ? virtual_get_doc(name) : (typeof result === 'undefined' ? null : result))",
            hook.source
        );
        match execute_with_bridge(
            &program,
            &[
                ("doctype", serde_json::json!(doctype)),
                ("user", serde_json::json!(user_email)),
                ("name", serde_json::json!(name)),
            ],
            Some(&bridge),
        ) {
            Ok(v) if !v.is_null() => return Ok(Some(v)),
            Ok(_) => {}
            Err(e) => {
                return Err(EngineError::Validation(format!(
                    "Server Script '{}' (virtual_get_doc on {}): {}",
                    hook.name,
                    doctype,
                    err_text(e)
                )))
            }
        }
    }
    Ok(None)
}

fn err_text(e: String) -> String {
    e
}

/// Evaluate a Frappe `condition` expression (Notification/Webhook) against
/// a document with the QuickJS sandbox. Frappe conditions are Python
/// snippets evaluated with `doc` in scope; the JS-subset used by most
/// conditions (`doc.status == 'Open'`, boolean/&&/|| logic) works as-is.
/// Anything unsupported or throwing evaluates to false.
pub fn eval_condition(expr: &str, doc: &Json) -> bool {
    let e = expr.trim();
    let e = e.strip_prefix("eval:").unwrap_or(e).trim();
    if e.is_empty() {
        return true;
    }
    let program = format!("JSON.stringify(!!({e}))");
    matches!(
        execute(&program, &[("doc", doc.clone())]),
        Ok(Json::Bool(true))
    )
}
