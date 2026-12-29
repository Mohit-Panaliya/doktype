//! MCP (Model Context Protocol) server over Streamable HTTP.
//!
//! Stateless POST-only transport: `POST /mcp` accepts JSON-RPC 2.0 requests
//! (`initialize`, `ping`, `server/discover`, `resources/list`, `tools/list`,
//! `tools/call`); notifications get an empty 200. Authentication is the normal
//! doktype one (Bearer token or API key via the `authz` extractor), and every
//! tool call runs through the same document service + permission checks as
//! the REST API — there is no separate, weaker code path for agents.
//!
//! Tool surface parity with Frappe's `frappe.mcp` (v16): the 13 Frappe tools
//! (`search_doctypes`, `get_doctype_schema`, `search_methods`,
//! `get_method_schema`, `list_document_methods`, `list_documents`,
//! `get_document`, `count_documents`, `create_document`, `update_document`,
//! `delete_document`, `call_method`, `call_document_method`) with Frappe
//! argument shapes, result envelopes and annotations. Method tools are
//! System-Manager-only, exactly as in Frappe's registry (hidden from
//! `tools/list` and refused when called by other roles). Two doktype legacy
//! tools (`list_doctypes`, `describe_doctype`) remain as aliases, and the
//! handlers accept their argument spellings (`doc` for `data`, `offset` for
//! `start`) so existing doktype MCP clients keep working.
//!
//! Documented divergences from `frappe.mcp`: the Skills extension reads
//! from `$DOKTYPE_SKILLS_DIR` (default `./skills`) instead of installed
//! app packages; `call_method` reaches `frappe.ping`, session helpers,
//! the `frappe.client.*` CRUD/lifecycle methods and `script.*` API
//! Server Scripts (the full `/api/method` dispatch is HTTP-handler-bound);
//! `get_method_schema` has no per-method argument lists/docstrings for
//! built-in methods (Rust match arms carry none to introspect);
//! document methods are the lifecycle trio (submit/cancel/amend) plus
//! DocType Server Actions rather than arbitrary controller methods; the
//! endpoint-level role gate
//! (`additional_mcp_roles`) is not implemented — document tools rely on the
//! same per-document permissions as REST.

use axum::http::HeaderMap;
use loco_rs::prelude::*;
use serde_json::{json, Value};

use crate::document_service::{self, ListOptions};
use crate::permissions::{self, Access, Action, UserContext};
use crate::{authz, doctype::Document, shared};

/// Tools only System Managers may see or call (Frappe `registry()` hides the
/// method tools from every other role).
const METHOD_TOOLS: &[&str] = &[
    "search_methods",
    "get_method_schema",
    "list_document_methods",
    "call_method",
    "call_document_method",
];

/// Built-in whitelisted methods dispatched by `/api/method` (mirrors the
/// match arms in `controllers/method.rs`; keep in sync when adding arms).
const BUILTIN_METHODS: &[&str] = &[
    "frappe.add_user_permission",
    "frappe.auth.get_logged_user",
    "frappe.automation.doctype.auto_repeat.auto_repeat.make_auto_repeat",
    "frappe.cache.clear",
    "frappe.cache.delete_value",
    "frappe.cache.get_value",
    "frappe.cache.invalidate",
    "frappe.cache.set_value",
    "frappe.cache.stats",
    "frappe.client.add_tag",
    "frappe.client.bulk_update",
    "frappe.client.cancel",
    "frappe.client.delete",
    "frappe.client.get",
    "frappe.client.get_count",
    "frappe.client.get_list",
    "frappe.client.insert",
    "frappe.client.remove_tag",
    "frappe.client.rename_doc",
    "frappe.client.save",
    "frappe.client.set_value",
    "frappe.client.submit",
    "frappe.client.update",
    "frappe.client.validate_link_and_fetch",
    "frappe.core.doctype.background_task.background_task.get_recent_tasks",
    "frappe.core.doctype.data_import.data_import.import_file",
    "frappe.core.doctype.session_default_settings.session_default_settings.get_session_default_values",
    "frappe.core.doctype.user.user.change_password",
    "frappe.core.doctype.user.user.update_password",
    "frappe.core.doctype.user_permission.user_permission.get_current_user_permissions",
    "frappe.delete_file",
    "frappe.desk.desktop.get_desktop_page",
    "frappe.desk.doctype.tag.tag.add_tag",
    "frappe.desk.doctype.tag.tag.remove_tag",
    "frappe.desk.form.assign_to.add",
    "frappe.desk.form.assign_to.remove",
    "frappe.desk.form.load.get_docinfo",
    "frappe.desk.form.load.getdoc",
    "frappe.desk.form.load.getdoctype",
    "frappe.desk.form.save.cancel",
    "frappe.desk.form.save.savedocs",
    "frappe.desk.form.save.submit",
    "frappe.desk.listview.delete_filter",
    "frappe.desk.listview.get_saved_filters",
    "frappe.desk.listview.save_filter",
    "frappe.desk.query_report.run",
    "frappe.desk.query_report.save_report",
    "frappe.desk.reportview.bulk_update",
    "frappe.desk.reportview.export_query",
    "frappe.desk.reportview.get",
    "frappe.desk.search.search_link",
    "frappe.email.queue.flush",
    "frappe.get_roles",
    "frappe.get_user_permissions",
    "frappe.model.utils.user_settings.get",
    "frappe.model.utils.user_settings.save",
    "frappe.model.workflow.apply_workflow",
    "frappe.model.workflow.get_transitions",
    "frappe.permissions.add_user_permission",
    "frappe.permissions.remove_user_permission",
    "frappe.ping",
    "frappe.remove_user_permission",
    "frappe.schema.migration_status",
    "frappe.scripts.reload",
    "frappe.share.add",
    "frappe.share.get_users",
    "frappe.share.remove",
    "frappe.translate.get_boot_translations",
    "frappe.translate.get_translation_dict",
    "frappe.translate.translate",
    "frappe.typst.download_pdf",
    "frappe.utils.global_search.search",
    "frappe.utils.log_error",
    "frappe.utils.now",
    "frappe.utils.print_format.download_pdf",
];

/// Layout-only fieldtypes excluded from `get_doctype_schema` (Frappe
/// `NO_VALUE_FIELDS` minus Table/Table MultiSelect, which carry data).
const LAYOUT_FIELDTYPES: &[&str] = &[
    "Section Break",
    "Column Break",
    "Tab Break",
    "Attachment Gallery",
    "HTML",
    "Button",
    "Image",
    "Fold",
    "Heading",
    "Vue Component",
];

const DOC_METHOD_DESCRIPTIONS: &[(&str, &str)] = &[
    (
        "submit",
        "Submit a submittable document (docstatus 0 to 1).",
    ),
    ("cancel", "Cancel a submitted document (docstatus 1 to 2)."),
    ("amend", "Create an amended copy of a cancelled document."),
];

/// The full tool catalog: the 13 Frappe tools plus the two doktype legacy
/// aliases. Generic over DocType, so the list stays small no matter how many
/// DocTypes exist.
/// Frappe `frappe.mcp.access.allows`: System Managers always may use MCP;
/// other roles only when listed in the site's additional MCP roles
/// (doktype: `DOKTYPE_ADDITIONAL_MCP_ROLES`, comma-separated — the
/// analogue of System Settings `additional_mcp_roles`).
pub fn allows_mcp(user: &UserContext) -> bool {
    if user.has_role("System Manager") {
        return true;
    }
    let extra = std::env::var("DOKTYPE_ADDITIONAL_MCP_ROLES").unwrap_or_default();
    extra
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .any(|role| user.roles.iter().any(|r| r.eq_ignore_ascii_case(role)))
}

pub fn tools_catalog() -> Value {
    json!([
        {
            "name": "search_doctypes",
            "description": "Search DocType names that contain the query string, or any of a list of them. Returns up to limit names (default 50), without child tables.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"description": "Substring, or list of substrings (matches any)."},
                    "limit": {"type": "integer", "default": 50}
                },
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "get_doctype_schema",
            "description": "Get fields and permissions of a DocType.",
            "inputSchema": {
                "type": "object",
                "required": ["doctype"],
                "properties": {"doctype": {"type": "string"}},
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "search_methods",
            "description": "Search whitelisted methods and document methods.",
            "inputSchema": {
                "type": "object",
                "required": ["query"],
                "properties": {"query": {"type": "string"}},
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "get_method_schema",
            "description": "Get arguments and docstring of a whitelisted method by dotted path, or by method name with doctype.",
            "inputSchema": {
                "type": "object",
                "required": ["method"],
                "properties": {
                    "method": {"type": "string"},
                    "doctype": {"type": "string"}
                },
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "list_document_methods",
            "description": "List whitelisted document methods of a DocType.",
            "inputSchema": {
                "type": "object",
                "required": ["doctype"],
                "properties": {"doctype": {"type": "string"}},
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "list_documents",
            "description": "List documents like frappe.get_list.",
            "inputSchema": {
                "type": "object",
                "required": ["doctype"],
                "properties": {
                    "doctype": {"type": "string"},
                    "filters": {"description": "Object map or [field, operator, value] triples."},
                    "fields": {"type": "array", "items": {"type": "string"}},
                    "order_by": {"type": "string"},
                    "start": {"type": "integer", "default": 0},
                    "limit": {"type": "integer", "default": 20}
                },
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "get_document",
            "description": "Get one document with its child tables.",
            "inputSchema": {
                "type": "object",
                "required": ["doctype", "name"],
                "properties": {
                    "doctype": {"type": "string"},
                    "name": {"description": "Document name (string; integers are coerced)."}
                },
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "count_documents",
            "inputSchema": {
                "type": "object",
                "required": ["doctype"],
                "properties": {
                    "doctype": {"type": "string"},
                    "filters": {"description": "Object map or [field, operator, value] triples."}
                },
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "create_document",
            "inputSchema": {
                "type": "object",
                "required": ["doctype", "data"],
                "properties": {
                    "doctype": {"type": "string"},
                    "data": {"type": "object", "description": "Field values keyed by fieldname."}
                },
                "additionalProperties": false
            },
            "annotations": {"destructiveHint": false}
        },
        {
            "name": "update_document",
            "inputSchema": {
                "type": "object",
                "required": ["doctype", "name", "data"],
                "properties": {
                    "doctype": {"type": "string"},
                    "name": {"description": "Document name (string; integers are coerced)."},
                    "data": {"type": "object", "description": "Field values to merge."}
                },
                "additionalProperties": false
            },
            "annotations": {"destructiveHint": true}
        },
        {
            "name": "delete_document",
            "inputSchema": {
                "type": "object",
                "required": ["doctype", "name"],
                "properties": {
                    "doctype": {"type": "string"},
                    "name": {"description": "Document name (string; integers are coerced)."}
                },
                "additionalProperties": false
            },
            "annotations": {"destructiveHint": true}
        },
        {
            "name": "call_method",
            "description": "Call a whitelisted method by dotted path, or an API Server Script by name.",
            "inputSchema": {
                "type": "object",
                "required": ["method"],
                "properties": {
                    "method": {"type": "string"},
                    "args": {"type": "object", "default": {}}
                },
                "additionalProperties": false
            },
            "annotations": {"destructiveHint": true}
        },
        {
            "name": "call_document_method",
            "description": "Call a whitelisted method of one document, such as submit or cancel.",
            "inputSchema": {
                "type": "object",
                "required": ["doctype", "name", "method"],
                "properties": {
                    "doctype": {"type": "string"},
                    "name": {"description": "Document name (string; integers are coerced)."},
                    "method": {"type": "string"},
                    "args": {"type": "object", "default": {}}
                },
                "additionalProperties": false
            },
            "annotations": {"destructiveHint": true}
        },
        {
            "name": "list_doctypes",
            "description": "List every DocType available on this doktype instance, with module and kind (standard / child table / single). Doktype legacy alias of search_doctypes without query support.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "describe_doctype",
            "description": "Get one DocType's full metadata (fields, types, required flags, permissions). Doktype legacy alias of get_doctype_schema with the raw definition. Call this before creating or updating documents.",
            "inputSchema": {
                "type": "object",
                "required": ["doctype"],
                "properties": {"doctype": {"type": "string"}},
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        }
    ])
}

/// Catalog as visible to one caller: method tools are hidden unless the
/// caller is a System Manager (Frappe `registry()` gating).
pub fn tools_catalog_for(user: &UserContext) -> Value {
    let all = tools_catalog();
    if user.has_role("System Manager") {
        return all;
    }
    let filtered: Vec<Value> = all
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|tool| !METHOD_TOOLS.contains(&tool["name"].as_str().unwrap_or_default()))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    Value::Array(filtered)
}

const LATEST_VERSION: &str = "2026-07-28";
const LEGACY_VERSION: &str = "2025-11-25";

/// Negotiated protocol version: `_meta`, then header, then the
/// initialize `protocolVersion` param (Frappe transport order).
fn request_version(params: &Value, headers: &HeaderMap) -> String {
    if let Some(v) = params
        .get("_meta")
        .and_then(|meta| meta.get("io.modelcontextprotocol/protocolVersion"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        return v.to_string();
    }
    if let Some(v) = headers
        .get("mcp-protocol-version")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
    {
        return v.to_string();
    }
    params
        .get("protocolVersion")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(LEGACY_VERSION)
        .to_string()
}

fn rpc_result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// Frappe `result_envelope`: latest-version results gain resultType and
/// _meta serverInfo; legacy envelopes drop ttlMs/cacheScope.
fn rpc_result_versioned(id: &Value, result: Value, version: &str) -> Value {
    let mut result = result;
    if version == LATEST_VERSION {
        if let Some(obj) = result.as_object_mut() {
            obj.insert("resultType".to_string(), json!("complete"));
            let meta = obj.entry("_meta".to_string()).or_insert_with(|| json!({}));
            if let Some(meta_obj) = meta.as_object_mut() {
                meta_obj.insert(
                    "io.modelcontextprotocol/serverInfo".to_string(),
                    server_info(),
                );
            }
        }
    } else if let Some(obj) = result.as_object_mut() {
        obj.remove("ttlMs");
        obj.remove("cacheScope");
    }
    rpc_result(id, result)
}

fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn server_info() -> Value {
    json!({"name": "doktype", "version": env!("CARGO_PKG_VERSION")})
}

fn capabilities() -> Value {
    json!({
        "tools": {"listChanged": false},
        "resources": {},
        "extensions": {crate::skills::SKILLS_EXTENSION: {"directoryRead": true}}
    })
}

fn skill_rpc(id: &Value, result: Result<Value, String>, version: &str) -> Value {
    match result {
        Ok(value) => rpc_result_versioned(id, value, version),
        Err(message) => rpc_error(id, -32602, &message),
    }
}

fn server_instructions(user: &UserContext) -> String {
    format!(
        "Doktype MCP: call search_doctypes, then get_doctype_schema for a DocType's fields, then list/get/create/update/delete documents. Tool arguments take the same values as the matching REST endpoints. You are connected as {}. All calls run with the caller's doktype permissions.",
        user.email
    )
}

fn initialize_result(version: &str, user: &UserContext) -> Value {
    json!({
        "protocolVersion": version,
        "capabilities": capabilities(),
        "serverInfo": server_info(),
        "instructions": server_instructions(user)
    })
}

/// Frappe legacy handshake validation: string protocolVersion, object
/// capabilities, and clientInfo{name, version} strings are required.
fn valid_initialize_params(params: &Value) -> bool {
    let version_ok = params
        .get("protocolVersion")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.is_empty());
    let caps_ok = params.get("capabilities").is_some_and(|v| v.is_object());
    let client_ok = params
        .get("clientInfo")
        .and_then(|v| v.as_object())
        .is_some_and(|info| {
            info.get("name").and_then(|v| v.as_str()).is_some()
                && info.get("version").and_then(|v| v.as_str()).is_some()
        });
    version_ok && caps_ok && client_ok
}

fn discover_result(user: &UserContext) -> Value {
    json!({
        "supportedVersions": ["2026-07-28", "2025-11-25"],
        "capabilities": capabilities(),
        "serverInfo": server_info(),
        "instructions": server_instructions(user),
        "ttlMs": 3600000,
        "cacheScope": "private"
    })
}

fn arg_str(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| format!("'{key}' is required and must be a string"))
}

/// Frappe `DocumentName`: autoincrement names arrive as integers and are
/// coerced to strings, as REST URLs give them.
fn arg_name(args: &Value, key: &str) -> Result<String, String> {
    match args.get(key) {
        Some(Value::String(s)) if !s.is_empty() => Ok(s.clone()),
        Some(Value::Number(n)) => Ok(n.to_string()),
        _ => Err(format!(
            "'{key}' is required and must be a string or integer"
        )),
    }
}

fn arg_i64(args: &Value, key: &str, default: i64) -> i64 {
    args.get(key).and_then(|v| v.as_i64()).unwrap_or(default)
}

/// Create/update payload: Frappe calls it `data`; doktype's legacy MCP
/// spelling was `doc`. Both are accepted.
fn arg_doc(args: &Value) -> Result<Value, String> {
    args.get("data")
        .or_else(|| args.get("doc"))
        .filter(|v| v.is_object())
        .cloned()
        .ok_or_else(|| "'data' is required and must be an object".to_string())
}

/// Per-tool argument contract (Frappe validates strictly with
/// `extra="forbid"`): required keys present, unknown keys rejected.
fn validate_arguments(name: &str, args: &Value) -> Result<(), String> {
    let (required, allowed): (&[&str], &[&str]) = match name {
        "search_doctypes" => (&[], &["query", "limit"]),
        "get_doctype_schema" | "describe_doctype" | "list_document_methods" => {
            (&["doctype"], &["doctype"])
        }
        "search_methods" => (&["query"], &["query"]),
        "get_method_schema" => (&["method"], &["method", "doctype"]),
        "list_documents" => (
            &["doctype"],
            &[
                "doctype", "filters", "fields", "order_by", "start", "limit", "offset",
            ],
        ),
        "get_document" | "delete_document" => (&["doctype", "name"], &["doctype", "name", "force"]),
        "count_documents" => (&["doctype"], &["doctype", "filters"]),
        "create_document" => (&["doctype"], &["doctype", "data", "doc"]),
        "update_document" => (&["doctype", "name"], &["doctype", "name", "data", "doc"]),
        "call_method" => (&["method"], &["method", "args"]),
        "call_document_method" => (
            &["doctype", "name", "method"],
            &["doctype", "name", "method", "args"],
        ),
        "list_doctypes" => (&[], &[]),
        _ => return Ok(()),
    };
    let obj = args
        .as_object()
        .ok_or_else(|| "Invalid tool arguments: arguments must be an object".to_string())?;
    let mut issues: Vec<String> = Vec::new();
    for key in required {
        if !obj.contains_key(*key) {
            issues.push(format!("{key}: field required"));
        }
    }
    if name == "create_document" && !obj.contains_key("data") && !obj.contains_key("doc") {
        issues.push("data: field required".to_string());
    }
    if name == "update_document" && !obj.contains_key("data") && !obj.contains_key("doc") {
        issues.push("data: field required".to_string());
    }
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            issues.push(format!("{key}: Extra inputs are not permitted"));
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(format!("Invalid tool arguments: {}", issues.join("; ")))
    }
}

fn document_method_descriptions(dt: &crate::doctype::DocType) -> Vec<Value> {
    let mut out: Vec<Value> = if dt.is_submittable {
        DOC_METHOD_DESCRIPTIONS
            .iter()
            .map(|(method, description)| json!({"method": method, "description": description}))
            .collect()
    } else {
        Vec::new()
    };
    for action in dt.actions() {
        if action.hidden
            || !action.action_type.eq_ignore_ascii_case("Server Action")
            || action.action.trim().is_empty()
        {
            continue;
        }
        let description = if action.label.trim().is_empty() {
            "Server Action".to_string()
        } else {
            action.label.clone()
        };
        out.push(json!({"method": action.action.trim(), "description": description}));
    }
    out
}

/// Argument contracts for the built-in methods MCP can dispatch
/// (mirrors the REST arms in controllers/method.rs).
const METHOD_ARGUMENTS: &[(&str, &[(&str, bool)])] = &[
    ("frappe.ping", &[]),
    ("frappe.auth.get_logged_user", &[]),
    ("frappe.get_roles", &[]),
    ("frappe.utils.now", &[]),
    (
        "frappe.client.get_list",
        &[
            ("doctype", true),
            ("fields", false),
            ("filters", false),
            ("order_by", false),
            ("limit_start", false),
            ("limit_page_length", false),
        ],
    ),
    (
        "frappe.client.get_count",
        &[("doctype", true), ("filters", false)],
    ),
    ("frappe.client.get", &[("doctype", true), ("name", true)]),
    ("frappe.client.insert", &[("doc", true)]),
    (
        "frappe.client.update",
        &[("doc", true), ("doctype", false), ("name", false)],
    ),
    (
        "frappe.client.save",
        &[("doc", true), ("doctype", false), ("name", false)],
    ),
    (
        "frappe.client.set_value",
        &[
            ("doctype", true),
            ("name", true),
            ("fieldname", true),
            ("value", false),
        ],
    ),
    (
        "frappe.client.delete",
        &[("doctype", true), ("name", true), ("force", false)],
    ),
    ("frappe.client.submit", &[("doctype", true), ("name", true)]),
    ("frappe.client.cancel", &[("doctype", true), ("name", true)]),
];

fn method_arguments(method: &str) -> Option<Value> {
    METHOD_ARGUMENTS
        .iter()
        .find(|(name, _)| *name == method)
        .map(|(_, params)| {
            json!({
                "description": "Whitelisted method dispatched by /api/method; callable over MCP call_method.",
                "arguments": params
                    .iter()
                    .map(|(name, required)| json!({"name": name, "required": required}))
                    .collect::<Vec<_>>(),
            })
        })
}

/// Dispatch a whitelisted method callable over MCP (shared by the
/// `call_method` tool and DocType Server Actions). Returns the
/// `{"result": ...}` envelope value.
async fn dispatch_call_method(
    ctx: &AppContext,
    user: &UserContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &crate::doctype::DocTypeRegistry,
    method: &str,
    a: Value,
) -> Result<Value, String> {
    let a_str = |key: &str| a.get(key).and_then(|v| v.as_str()).map(str::to_string);
    let a_name = |key: &str| -> Result<String, String> { arg_name(&a, key) };
    match method {
                "frappe.ping" => Ok(json!({"result": "pong"})),
                "frappe.auth.get_logged_user" => Ok(json!({"result": user.email})),
                "frappe.get_roles" => Ok(json!({"result": user.roles})),
                "frappe.utils.now" => Ok(json!({"result": chrono::Utc::now()
                    .naive_utc()
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string()})),
                "frappe.client.get_list" | "frappe.client.get_count" => {
                    let doctype = a_str("doctype")
                        .ok_or_else(|| "'doctype' is required".to_string())?;
                    let fields: Vec<String> = match a.get("fields") {
                        Some(Value::Array(items)) => items
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect(),
                        Some(Value::String(csv)) => csv
                            .split(',')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect(),
                        _ => vec!["*".to_string()],
                    };
                    let start = a
                        .get("limit_start")
                        .or_else(|| a.get("start"))
                        .or_else(|| a.get("offset"))
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0)
                        .max(0);
                    let is_count = method.ends_with("get_count");
                    let limit = if is_count {
                        1
                    } else {
                        a.get("limit_page_length")
                            .or_else(|| a.get("limit"))
                            .and_then(|v| v.as_i64())
                            .unwrap_or(20)
                            .max(1)
                    };
                    let options = ListOptions {
                        limit_start: start,
                        limit,
                        order_by: a_str("order_by").unwrap_or_default(),
                        fields: if fields.is_empty() {
                            vec!["*".to_string()]
                        } else {
                            fields
                        },
                        filters: a.get("filters").cloned().unwrap_or(Value::Null),
                    };
                    let (docs, total) = document_service::list_with_ctx(
                        db,
                        registry,
                        &doctype,
                        user,
                        &options,
                        Some(ctx),
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                    if is_count {
                        Ok(json!({"result": total}))
                    } else {
                        Ok(json!({"result": docs}))
                    }
                }
                "frappe.client.get" => {
                    let doctype = a_str("doctype")
                        .ok_or_else(|| "'doctype' is required".to_string())?;
                    let doc_name = a_name("name")?;
                    let doc = document_service::get_with_ctx(
                        db,
                        registry,
                        &doctype,
                        &doc_name,
                        user,
                        Some(ctx),
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                    Ok(json!({"result": doc.as_json()}))
                }
                "frappe.client.insert" => {
                    let doc_value = a
                        .get("doc")
                        .filter(|v| v.is_object())
                        .cloned()
                        .ok_or_else(|| "'doc' is required and must be an object".to_string())?;
                    let doctype = doc_value
                        .get("doctype")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .or_else(|| a_str("doctype"))
                        .ok_or_else(|| "'doctype' is required".to_string())?;
                    let created = document_service::create(
                        ctx,
                        db,
                        registry,
                        &doctype,
                        Document::from_value(doc_value),
                        user,
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                    Ok(json!({"result": created.as_json()}))
                }
                "frappe.client.update" | "frappe.client.save" => {
                    let doc_value = a
                        .get("doc")
                        .filter(|v| v.is_object())
                        .cloned()
                        .ok_or_else(|| "'doc' is required and must be an object".to_string())?;
                    let doctype = doc_value
                        .get("doctype")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .or_else(|| a_str("doctype"))
                        .ok_or_else(|| "'doctype' is required".to_string())?;
                    let doc_name = arg_name(&doc_value, "name")
                        .or_else(|_| a_name("name"))?;
                    let updated = document_service::update(
                        ctx,
                        db,
                        registry,
                        &doctype,
                        &doc_name,
                        Document::from_value(doc_value),
                        user,
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                    Ok(json!({"result": updated.as_json()}))
                }
                "frappe.client.set_value" => {
                    let doctype = a_str("doctype")
                        .ok_or_else(|| "'doctype' is required".to_string())?;
                    let doc_name = a_name("name")?;
                    let patch = match a.get("fieldname") {
                        Some(Value::Object(map)) => {
                            Document::from_value(Value::Object(map.clone()))
                        }
                        Some(Value::String(field)) => {
                            let mut doc = Document::new();
                            doc.set(
                                field,
                                a.get("value").cloned().unwrap_or(Value::Null),
                            );
                            doc
                        }
                        _ => {
                            return Err(
                                "'fieldname' is required and must be a string or object"
                                    .to_string(),
                            )
                        }
                    };
                    let updated = document_service::update(
                        ctx,
                        db,
                        registry,
                        &doctype,
                        &doc_name,
                        patch,
                        user,
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                    Ok(json!({"result": updated.as_json()}))
                }
                "frappe.client.delete" => {
                    let doctype = a_str("doctype")
                        .ok_or_else(|| "'doctype' is required".to_string())?;
                    let doc_name = a_name("name")?;
                    document_service::delete(
                        ctx,
                        db,
                        registry,
                        &doctype,
                        &doc_name,
                        user,
                        a.get("force").and_then(|v| v.as_bool()).unwrap_or(false),
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                    Ok(json!({"result": Value::Null}))
                }
                "frappe.client.submit" | "frappe.client.cancel" => {
                    let doctype = a_str("doctype")
                        .ok_or_else(|| "'doctype' is required".to_string())?;
                    let doc_name = a_name("name")?;
                    let doc = if method.ends_with("submit") {
                        document_service::submit(
                            ctx,
                            db,
                            registry,
                            &doctype,
                            &doc_name,
                            user,
                        )
                        .await
                    } else {
                        document_service::cancel(
                            ctx,
                            db,
                            registry,
                            &doctype,
                            &doc_name,
                            user,
                        )
                        .await
                    }
                    .map_err(|err| err.to_string())?;
                    Ok(json!({"result": doc.as_json()}))
                }
                _ if method.starts_with("script.") => {
                    let name = &method["script.".len()..];
                    let result = crate::scripts::run_method(ctx, name, a)
                        .map_err(|err| err.to_string())?;
                    Ok(json!({"result": result}))
                }
                _ => Err(format!(
                    "method '{method}' is not callable over MCP (supported: frappe.ping, frappe.auth.get_logged_user, frappe.get_roles, frappe.utils.now, frappe.client.get_list/get_count/get/insert/update/save/set_value/delete/submit/cancel, script.*; use the REST /api/method endpoint for others)"
                )),
            }
}

/// Tool dispatch entry point for the Flow harness (same validation,
/// gating and document service as tools/call).
pub async fn call_tool_for_flow(
    ctx: &AppContext,
    user: &UserContext,
    name: &str,
    args: &Value,
) -> Result<Value, String> {
    call_tool(ctx, user, name, args).await
}

async fn call_tool(
    ctx: &AppContext,
    user: &UserContext,
    name: &str,
    args: &Value,
) -> Result<Value, String> {
    if METHOD_TOOLS.contains(&name) && !user.has_role("System Manager") {
        return Err(format!("Unknown MCP tool: {name}"));
    }
    validate_arguments(name, args)?;
    let db = shared::turso_db(ctx).map_err(|err| err.to_string())?;
    let registry = crate::initializers::doctype::ensure_registry(ctx)
        .await
        .map_err(|err| err.to_string())?;
    match name {
        "search_doctypes" => {
            let queries: Vec<String> = match args.get("query") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::String(s)) => vec![s.clone()],
                Some(Value::Array(items)) => items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect(),
                Some(_) => {
                    return Err(
                        "Invalid tool arguments: query must be a string or list of strings"
                            .to_string(),
                    )
                }
            };
            let limit = arg_i64(args, "limit", 50).max(1) as usize;
            let mut names: Vec<String> = registry
                .list()
                .iter()
                .filter(|dt| !dt.istable)
                .map(|dt| dt.name.clone())
                .filter(|n| {
                    queries.is_empty()
                        || queries
                            .iter()
                            .any(|q| n.to_lowercase().contains(&q.to_lowercase()))
                })
                .collect();
            names.sort();
            names.truncate(limit);
            Ok(json!({"result": names}))
        }
        "list_doctypes" => {
            let out: Vec<Value> = registry
                .list()
                .iter()
                .map(|dt| {
                    json!({
                        "name": dt.name,
                        "module": dt.module,
                        "istable": dt.istable,
                        "issingle": dt.issingle,
                        "autoname": dt.autoname
                    })
                })
                .collect();
            Ok(Value::Array(out))
        }
        "describe_doctype" => {
            let doctype = arg_str(args, "doctype")?;
            let dt = registry
                .get(&doctype)
                .ok_or_else(|| format!("DocType '{doctype}' not found"))?;
            serde_json::to_value(&dt).map_err(|err| err.to_string())
        }
        "get_doctype_schema" => {
            let doctype = arg_str(args, "doctype")?;
            let dt = registry
                .get(&doctype)
                .ok_or_else(|| format!("DocType '{doctype}' not found"))?;
            let allowed = |action: Action| {
                !dt.istable && permissions::access(&dt, user, action, 0) != Access::Deny
            };
            let fields: Vec<Value> = dt
                .fields
                .iter()
                .filter(|f| !LAYOUT_FIELDTYPES.contains(&f.fieldtype.as_str()))
                .map(|f| {
                    let mut entry = json!({
                        "fieldname": f.fieldname,
                        "fieldtype": f.fieldtype,
                        "label": f.label,
                        "reqd": f.reqd,
                        "read_only": f.read_only,
                        "permlevel": f.permlevel,
                    });
                    if !f.options.is_empty() {
                        entry["options"] = json!(f.options);
                    }
                    entry
                })
                .collect();
            Ok(json!({
                "module": dt.module,
                "is_submittable": dt.is_submittable,
                "is_single": dt.issingle,
                "is_child_table": dt.istable,
                "title_field": dt.title_field(),
                "fields": fields,
                "permissions": {
                    "read": allowed(Action::Read),
                    "write": allowed(Action::Write),
                    "create": allowed(Action::Create),
                    "delete": allowed(Action::Delete),
                    "submit": allowed(Action::Submit),
                    "cancel": allowed(Action::Cancel),
                    "amend": allowed(Action::Amend),
                }
            }))
        }
        "list_documents" => {
            let doctype = arg_str(args, "doctype")?;
            let start = arg_i64(args, "start", arg_i64(args, "offset", 0)).max(0);
            let fields: Vec<String> = args
                .get("fields")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .filter(|v: &Vec<String>| !v.is_empty())
                .unwrap_or_else(|| vec!["*".to_string()]);
            let options = ListOptions {
                limit_start: start,
                limit: arg_i64(args, "limit", 20).max(1),
                order_by: args
                    .get("order_by")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                fields,
                filters: args.get("filters").cloned().unwrap_or(Value::Null),
            };
            let (docs, total) = document_service::list_with_ctx(
                db.connection(),
                &registry,
                &doctype,
                user,
                &options,
                Some(ctx),
            )
            .await
            .map_err(|err| err.to_string())?;
            let has_next = start + (docs.len() as i64) < total;
            Ok(json!({
                "documents": docs,
                "has_next_page": has_next,
                "data": docs,
                "total": total
            }))
        }
        "count_documents" => {
            let doctype = arg_str(args, "doctype")?;
            let options = ListOptions {
                limit: 1,
                fields: vec!["name".to_string()],
                filters: args.get("filters").cloned().unwrap_or(Value::Null),
                ..Default::default()
            };
            let (_, total) = document_service::list_with_ctx(
                db.connection(),
                &registry,
                &doctype,
                user,
                &options,
                Some(ctx),
            )
            .await
            .map_err(|err| err.to_string())?;
            Ok(json!({"result": total}))
        }
        "get_document" => {
            let doctype = arg_str(args, "doctype")?;
            let doc_name = arg_name(args, "name")?;
            let doc = document_service::get_with_ctx(
                db.connection(),
                &registry,
                &doctype,
                &doc_name,
                user,
                Some(ctx),
            )
            .await
            .map_err(|err| err.to_string())?;
            Ok(doc.as_json())
        }
        "create_document" => {
            let doctype = arg_str(args, "doctype")?;
            let created = document_service::create(
                ctx,
                db.connection(),
                &registry,
                &doctype,
                Document::from_value(arg_doc(args)?),
                user,
            )
            .await
            .map_err(|err| err.to_string())?;
            Ok(created.as_json())
        }
        "update_document" => {
            let doctype = arg_str(args, "doctype")?;
            let doc_name = arg_name(args, "name")?;
            let updated = document_service::update(
                ctx,
                db.connection(),
                &registry,
                &doctype,
                &doc_name,
                Document::from_value(arg_doc(args)?),
                user,
            )
            .await
            .map_err(|err| err.to_string())?;
            Ok(updated.as_json())
        }
        "delete_document" => {
            let doctype = arg_str(args, "doctype")?;
            let doc_name = arg_name(args, "name")?;
            document_service::delete(
                ctx,
                db.connection(),
                &registry,
                &doctype,
                &doc_name,
                user,
                args.get("force").and_then(|v| v.as_bool()).unwrap_or(false),
            )
            .await
            .map_err(|err| err.to_string())?;
            Ok(json!({"deleted": doc_name, "doctype": doctype}))
        }
        "search_methods" => {
            let query = arg_str(args, "query")?;
            if query.is_empty() {
                return Err(
                    "Invalid tool arguments: query: String should have at least 1 character"
                        .to_string(),
                );
            }
            let needle = query.to_lowercase();
            let mut entries: Vec<Value> = Vec::new();
            for method in BUILTIN_METHODS {
                if method.to_lowercase().contains(&needle) {
                    entries.push(json!({"method": method, "kind": "whitelisted"}));
                }
            }
            for name in crate::scripts::api_method_names(ctx) {
                let full = format!("script.{name}");
                if full.to_lowercase().contains(&needle) {
                    entries.push(json!({"method": full, "kind": "api_script"}));
                }
            }
            for dt in registry.list() {
                if dt.is_submittable {
                    for (method, _) in DOC_METHOD_DESCRIPTIONS {
                        if method.to_lowercase().contains(&needle) {
                            entries.push(json!({
                                "method": method,
                                "kind": "document",
                                "doctype": dt.name,
                            }));
                        }
                    }
                }
                for action in dt.actions() {
                    if action.hidden
                        || !action.action_type.eq_ignore_ascii_case("Server Action")
                        || action.action.trim().is_empty()
                    {
                        continue;
                    }
                    if action.action.to_lowercase().contains(&needle) {
                        entries.push(json!({
                            "method": action.action.trim(),
                            "kind": "document",
                            "doctype": dt.name,
                        }));
                    }
                }
            }
            entries.truncate(100);
            Ok(json!({"result": entries}))
        }
        "get_method_schema" => {
            let method = arg_str(args, "method")?;
            if let Some(doctype) = args.get("doctype").and_then(|v| v.as_str()) {
                let dt = registry
                    .get(doctype)
                    .ok_or_else(|| format!("DocType '{doctype}' not found"))?;
                let mut entry = document_method_descriptions(&dt)
                    .into_iter()
                    .find(|entry| entry["method"] == method)
                    .ok_or_else(|| {
                        format!("document method '{method}' not found on '{doctype}'")
                    })?;
                entry["arguments"] = json!([
                    {"name": "doctype", "required": true},
                    {"name": "name", "required": true},
                    {"name": "args", "required": false},
                ]);
                return Ok(entry);
            }
            if let Some(name) = method.strip_prefix("script.") {
                if crate::scripts::has_method(ctx, name) {
                    return Ok(json!({
                        "description": "API Server Script method",
                        "script": name,
                    }));
                }
            }
            if let Some(schema) = method_arguments(&method) {
                return Ok(schema);
            }
            if BUILTIN_METHODS.contains(&method.as_str()) {
                return Ok(json!({
                    "description": "Whitelisted method dispatched by /api/method; arguments follow the REST method contract.",
                }));
            }
            Err(format!("method '{method}' not found"))
        }
        "list_document_methods" => {
            let doctype = arg_str(args, "doctype")?;
            let dt = registry
                .get(&doctype)
                .ok_or_else(|| format!("DocType '{doctype}' not found"))?;
            Ok(json!({"result": document_method_descriptions(&dt)}))
        }
        "call_method" => {
            let method = arg_str(args, "method")?;
            let call_args = args.get("args").cloned().unwrap_or_else(|| json!({}));
            dispatch_call_method(ctx, user, db.connection(), &registry, &method, call_args).await
        }
        "call_document_method" => {
            let doctype = arg_str(args, "doctype")?;
            let doc_name = arg_name(args, "name")?;
            let method = arg_str(args, "method")?;
            let doc = match method.as_str() {
                "submit" => {
                    document_service::submit(ctx, db.connection(), &registry, &doctype, &doc_name, user)
                        .await
                }
                "cancel" => {
                    document_service::cancel(ctx, db.connection(), &registry, &doctype, &doc_name, user)
                        .await
                }
                "amend" => {
                    document_service::amend(ctx, db.connection(), &registry, &doctype, &doc_name, user)
                        .await
                }
                other => {
                    // DocType Server Action: dispatch its whitelisted
                    // method with {doc} (Frappe execute_action semantics).
                    let Some(dt) = registry.get(&doctype) else {
                        return Err(format!("DocType '{doctype}' not found"));
                    };
                    let Some(action) = dt.actions().into_iter().find(|action| {
                        !action.hidden
                            && action.action_type.eq_ignore_ascii_case("Server Action")
                            && action.action.trim() == other
                    }) else {
                        return Err(format!(
                            "document method '{other}' not found on '{doctype}' (submit, cancel, amend, or a Server Action)"
                        ));
                    };
                    let current = document_service::get_with_ctx(
                        db.connection(),
                        &registry,
                        &doctype,
                        &doc_name,
                        user,
                        Some(ctx),
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                    let mut merged = args
                        .get("args")
                        .and_then(|v| v.as_object())
                        .cloned()
                        .unwrap_or_default();
                    merged.insert("doc".to_string(), current.as_json());
                    let action_method = action.action.trim().to_string();
                    let result = dispatch_call_method(
                        ctx,
                        user,
                        db.connection(),
                        &registry,
                        &action_method,
                        Value::Object(merged),
                    )
                    .await?;
                    let refreshed = document_service::get_with_ctx(
                        db.connection(),
                        &registry,
                        &doctype,
                        &doc_name,
                        user,
                        Some(ctx),
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                    return Ok(json!({
                        "result": result.get("result").cloned().unwrap_or(Value::Null),
                        "document": refreshed.as_json()
                    }));
                }
            }
            .map_err(|err| err.to_string())?;
            Ok(json!({"result": doc.as_json(), "document": doc.as_json()}))
        }
        other => Err(format!("unknown tool '{other}'")),
    }
}

async fn handle(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let method = body.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = body.get("params").cloned().unwrap_or(json!({}));
    // Endpoint gate (Frappe transport): only System Managers (or roles in
    // DOKTYPE_ADDITIONAL_MCP_ROLES) may use MCP at all.
    if !allows_mcp(&user) {
        let id = body.get("id").cloned().unwrap_or(Value::Null);
        let error_body = rpc_error(&id, -32600, "Your roles do not allow MCP access");
        let resp = Response::builder()
            .status(axum::http::StatusCode::FORBIDDEN)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(
                serde_json::to_string(&error_body).unwrap_or_default(),
            ))
            .map_err(|err| Error::Message(err.to_string()))?;
        return Ok(resp);
    }
    let Some(id) = body.get("id").cloned() else {
        // Notification (e.g. notifications/initialized): acknowledge silently.
        return format::empty_json();
    };
    let version = request_version(&params, &headers);
    let response = match method {
        "initialize" => {
            if !valid_initialize_params(&params) {
                rpc_error(
                    &id,
                    -32602,
                    "initialize requires protocolVersion, capabilities and clientInfo",
                )
            } else {
                let negotiated = if version == LATEST_VERSION {
                    LATEST_VERSION
                } else {
                    LEGACY_VERSION
                };
                rpc_result_versioned(&id, initialize_result(negotiated, &user), &version)
            }
        }
        "ping" => rpc_result_versioned(&id, json!({}), &version),
        "server/discover" => {
            if version != LATEST_VERSION {
                rpc_error(&id, -32601, "Unknown MCP method: server/discover")
            } else {
                rpc_result_versioned(&id, discover_result(&user), &version)
            }
        }
        "resources/list" => rpc_result_versioned(&id, json!({"resources": []}), &version),
        "skills/list" => {
            let catalog = crate::skills::SkillCatalog::discover();
            let cursor = params.get("cursor").and_then(|v| v.as_str());
            skill_rpc(&id, catalog.list_skills(cursor), &version)
        }
        "skills/get" => {
            let catalog = crate::skills::SkillCatalog::discover();
            match params.get("uri").and_then(|v| v.as_str()) {
                Some(uri) => skill_rpc(&id, catalog.get_skill(uri), &version),
                None => rpc_error(&id, -32602, "A skill URI is required"),
            }
        }
        "resources/read" => {
            let catalog = crate::skills::SkillCatalog::discover();
            match params.get("uri").and_then(|v| v.as_str()) {
                Some(uri) => skill_rpc(&id, catalog.read_resource(uri), &version),
                None => rpc_error(&id, -32602, "A skill URI is required"),
            }
        }
        "resources/directory/read" => {
            let catalog = crate::skills::SkillCatalog::discover();
            match params.get("uri").and_then(|v| v.as_str()) {
                Some(uri) => {
                    let cursor = params.get("cursor").and_then(|v| v.as_str());
                    skill_rpc(&id, catalog.read_directory(uri, cursor), &version)
                }
                None => rpc_error(&id, -32602, "A skill URI is required"),
            }
        }
        "tools/list" => rpc_result_versioned(
            &id,
            json!({
                "tools": tools_catalog_for(&user),
                "ttlMs": 3600000,
                "cacheScope": "private"
            }),
            &version,
        ),
        "tools/call" => {
            let tool_name = params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match call_tool(&ctx, &user, &tool_name, &arguments).await {
                Ok(value) => rpc_result_versioned(
                    &id,
                    json!({
                        "content": [{"type": "text", "text": serde_json::to_string(&value).unwrap_or_default()}],
                        "structuredContent": value,
                        "isError": false
                    }),
                    &version,
                ),
                Err(message) => rpc_result_versioned(
                    &id,
                    json!({
                        "content": [{"type": "text", "text": message}],
                        "isError": true
                    }),
                    &version,
                ),
            }
        }
        _ => rpc_error(&id, -32601, &format!("method '{method}' not found")),
    };
    format::json(response)
}

async fn info() -> Result<Response> {
    let tools: Vec<String> = tools_catalog()
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|tool| tool["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    format::json(json!({
        "name": "doktype",
        "transport": "MCP Streamable HTTP (stateless POST, JSON-RPC 2.0)",
        "protocolVersion": LEGACY_VERSION,
        "endpoint": "POST /mcp",
        "tools": tools
    }))
}

fn add_routes(routes: Routes) -> Routes {
    routes.add("/mcp", get(info).post(handle))
}

pub fn routes() -> Routes {
    add_routes(Routes::new())
}

pub fn admin_routes() -> Routes {
    add_routes(Routes::new().prefix("/admin"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> UserContext {
        UserContext::new("manager@example.com", vec!["System Manager".to_string()])
    }

    fn plain_user() -> UserContext {
        UserContext::new("user@example.com", vec!["All".to_string()])
    }

    #[test]
    fn initialize_result_shape() {
        let user = manager();
        let result = initialize_result("2025-06-18", &user);
        assert_eq!(result["protocolVersion"], "2025-06-18");
        assert_eq!(result["serverInfo"]["name"], "doktype");
        assert_eq!(result["capabilities"]["tools"]["listChanged"], false);
        assert_eq!(result["capabilities"]["resources"], json!({}));
        assert!(valid_initialize_params(&json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": {"name": "x", "version": "1"}
        })));
        assert!(!valid_initialize_params(
            &json!({"protocolVersion": "2025-11-25"})
        ));
        assert!(!valid_initialize_params(&json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": {"name": "x"}
        })));
    }

    #[test]
    fn versioned_envelope_latest_and_legacy() {
        let latest =
            rpc_result_versioned(&json!(1), json!({"tools": [], "ttlMs": 5}), LATEST_VERSION);
        assert_eq!(latest["result"]["resultType"], json!("complete"));
        assert_eq!(
            latest["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
            json!("doktype")
        );
        assert_eq!(latest["result"]["ttlMs"], json!(5));
        let legacy = rpc_result_versioned(
            &json!(1),
            json!({"tools": [], "ttlMs": 5, "cacheScope": "private"}),
            LEGACY_VERSION,
        );
        assert!(legacy["result"].get("ttlMs").is_none());
        assert!(legacy["result"].get("cacheScope").is_none());
        assert!(legacy["result"].get("resultType").is_none());
    }

    #[test]
    fn catalog_has_frappe_tools_with_required_params() {
        let catalog = tools_catalog();
        let arr = catalog.as_array().expect("catalog array");
        let names: Vec<&str> = arr.iter().filter_map(|t| t["name"].as_str()).collect();
        for expected in [
            "search_doctypes",
            "get_doctype_schema",
            "search_methods",
            "get_method_schema",
            "list_document_methods",
            "list_documents",
            "get_document",
            "count_documents",
            "create_document",
            "update_document",
            "delete_document",
            "call_method",
            "call_document_method",
            "list_doctypes",
            "describe_doctype",
        ] {
            assert!(names.contains(&expected), "missing tool {expected}");
        }
        let list_docs = arr
            .iter()
            .find(|t| t["name"] == "list_documents")
            .expect("list_documents tool");
        assert_eq!(list_docs["inputSchema"]["required"], json!(["doctype"]));
        assert_eq!(list_docs["annotations"]["readOnlyHint"], json!(true));
        let create = arr
            .iter()
            .find(|t| t["name"] == "create_document")
            .expect("create_document tool");
        assert_eq!(
            create["inputSchema"]["required"],
            json!(["doctype", "data"])
        );
        let delete = arr
            .iter()
            .find(|t| t["name"] == "delete_document")
            .expect("delete_document tool");
        assert_eq!(delete["annotations"]["destructiveHint"], json!(true));
    }

    #[test]
    fn method_tools_hidden_from_non_managers() {
        let visible: Vec<String> = tools_catalog_for(&plain_user())
            .as_array()
            .expect("array")
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect();
        for tool in METHOD_TOOLS {
            assert!(
                !visible.iter().any(|n| n == tool),
                "{tool} leaked to plain user"
            );
        }
        assert!(visible.contains(&"list_documents".to_string()));
        let manager_visible = tools_catalog_for(&manager());
        assert_eq!(
            manager_visible.as_array().expect("array").len(),
            tools_catalog().as_array().expect("array").len()
        );
    }

    #[test]
    fn validate_arguments_rejects_missing_and_extra() {
        assert!(validate_arguments("get_document", &json!({"doctype": "ToDo"})).is_err());
        let extra = validate_arguments(
            "get_document",
            &json!({"doctype": "ToDo", "name": "x", "bogus": 1}),
        )
        .unwrap_err();
        assert!(extra.contains("Invalid tool arguments"), "{extra}");
        assert!(extra.contains("bogus"), "{extra}");
        assert!(
            validate_arguments("create_document", &json!({"doctype": "ToDo", "data": {}})).is_ok()
        );
        // Legacy doktype spelling still validates.
        assert!(
            validate_arguments("create_document", &json!({"doctype": "ToDo", "doc": {}})).is_ok()
        );
        assert!(validate_arguments("create_document", &json!({"doctype": "ToDo"})).is_err());
    }

    #[test]
    fn arg_name_coerces_integers() {
        assert_eq!(arg_name(&json!({"name": 42}), "name").unwrap(), "42");
        assert_eq!(arg_name(&json!({"name": "abc"}), "name").unwrap(), "abc");
        assert!(arg_name(&json!({}), "name").is_err());
    }

    #[test]
    fn discover_shape() {
        let result = discover_result(&manager());
        assert!(result["supportedVersions"].as_array().is_some());
        assert_eq!(result["ttlMs"], json!(3600000));
        assert_eq!(result["cacheScope"], json!("private"));
    }

    #[test]
    fn allows_mcp_env_roles() {
        let editor = UserContext::new("e@example.com", vec!["Editor".to_string()]);
        assert!(!allows_mcp(&editor));
        std::env::set_var("DOKTYPE_ADDITIONAL_MCP_ROLES", "Editor, Viewer");
        assert!(allows_mcp(&editor));
        std::env::remove_var("DOKTYPE_ADDITIONAL_MCP_ROLES");
        assert!(!allows_mcp(&editor));
        // System Managers always pass.
        assert!(allows_mcp(&manager()));
    }

    #[test]
    fn request_version_sniffing() {
        let headers = HeaderMap::new();
        let with_meta = json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}});
        assert_eq!(request_version(&with_meta, &headers), LATEST_VERSION);
        let with_param = json!({"protocolVersion": "2025-11-25"});
        assert_eq!(request_version(&with_param, &headers), LEGACY_VERSION);
        assert_eq!(request_version(&json!({}), &headers), LEGACY_VERSION);
    }

    #[test]
    fn rpc_error_shape() {
        let err = rpc_error(&json!(7), -32601, "nope");
        assert_eq!(err["jsonrpc"], "2.0");
        assert_eq!(err["id"], 7);
        assert_eq!(err["error"]["code"], -32601);
        assert_eq!(err["error"]["message"], "nope");
    }
}
