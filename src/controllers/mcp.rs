//! Minimal MCP (Model Context Protocol) server over Streamable HTTP.
//!
//! Stateless POST-only transport: `POST /mcp` accepts JSON-RPC 2.0 requests
//! (`initialize`, `ping`, `tools/list`, `tools/call`); notifications get an
//! empty 200. Authentication is the normal doktype one (Bearer token or API
//! key via the `authz` extractor), and every tool call runs through the same
//! document service + permission checks as the REST API — there is no
//! separate, weaker code path for agents.

use loco_rs::prelude::*;
use serde_json::{json, Value};

use crate::document_service::{self, ListOptions};
use crate::permissions::UserContext;
use crate::{authz, doctype::Document, shared};

/// The tool catalog: generic document operations parameterized by DocType,
/// so the list stays small no matter how many DocTypes exist.
pub fn tools_catalog() -> Value {
    json!([
        {
            "name": "list_doctypes",
            "description": "List every DocType available on this doktype instance, with module and kind (standard / child table / single).",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        },
        {
            "name": "describe_doctype",
            "description": "Get one DocType's full metadata (fields, types, required flags, permissions). Call this before creating or updating documents.",
            "inputSchema": {
                "type": "object",
                "required": ["doctype"],
                "properties": {"doctype": {"type": "string", "description": "DocType name, e.g. ToDo"}},
                "additionalProperties": false
            }
        },
        {
            "name": "list_documents",
            "description": "List documents of a DocType with optional filters (Frappe-style: object or [[field, op, value], ...]), paging and ordering.",
            "inputSchema": {
                "type": "object",
                "required": ["doctype"],
                "properties": {
                    "doctype": {"type": "string"},
                    "limit": {"type": "integer", "default": 20},
                    "offset": {"type": "integer", "default": 0},
                    "order_by": {"type": "string"},
                    "filters": {"description": "Object map or [field, operator, value] triples."}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "get_document",
            "description": "Read one document by DocType and name.",
            "inputSchema": {
                "type": "object",
                "required": ["doctype", "name"],
                "properties": {
                    "doctype": {"type": "string"},
                    "name": {"type": "string"}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "create_document",
            "description": "Create a document of a DocType. Field values are validated/coerced server-side; naming/autoname applies as in the REST API.",
            "inputSchema": {
                "type": "object",
                "required": ["doctype", "doc"],
                "properties": {
                    "doctype": {"type": "string"},
                    "doc": {"type": "object", "description": "Field values keyed by fieldname."}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "update_document",
            "description": "Patch fields of an existing document.",
            "inputSchema": {
                "type": "object",
                "required": ["doctype", "name", "doc"],
                "properties": {
                    "doctype": {"type": "string"},
                    "name": {"type": "string"},
                    "doc": {"type": "object", "description": "Field values to merge."}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "delete_document",
            "description": "Delete one document by DocType and name.",
            "inputSchema": {
                "type": "object",
                "required": ["doctype", "name"],
                "properties": {
                    "doctype": {"type": "string"},
                    "name": {"type": "string"}
                },
                "additionalProperties": false
            }
        }
    ])
}

fn rpc_result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn initialize_result(params: &Value) -> Value {
    let protocol_version = params
        .get("protocolVersion")
        .and_then(|v| v.as_str())
        .unwrap_or("2025-03-26");
    json!({
        "protocolVersion": protocol_version,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": "doktype", "version": env!("CARGO_PKG_VERSION")},
        "instructions": "Doktype MCP: call list_doctypes, then describe_doctype for a DocType's fields, then list/get/create/update/delete documents. All calls run with the caller's doktype permissions."
    })
}

fn arg_str(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| format!("'{key}' is required and must be a string"))
}

fn arg_i64(args: &Value, key: &str, default: i64) -> i64 {
    args.get(key).and_then(|v| v.as_i64()).unwrap_or(default)
}

async fn call_tool(
    ctx: &AppContext,
    user: &UserContext,
    name: &str,
    args: &Value,
) -> Result<Value, String> {
    let db = shared::turso_db(ctx).map_err(|err| err.to_string())?;
    let registry = crate::initializers::doctype::ensure_registry(ctx)
        .await
        .map_err(|err| err.to_string())?;
    match name {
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
        "list_documents" => {
            let doctype = arg_str(args, "doctype")?;
            let options = ListOptions {
                limit_start: arg_i64(args, "offset", 0).max(0),
                limit: arg_i64(args, "limit", 20).max(1),
                order_by: args
                    .get("order_by")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                fields: vec!["*".to_string()],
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
            Ok(json!({"data": docs, "total": total}))
        }
        "get_document" => {
            let doctype = arg_str(args, "doctype")?;
            let doc_name = arg_str(args, "name")?;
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
            let doc_value = args
                .get("doc")
                .cloned()
                .ok_or_else(|| "'doc' is required and must be an object".to_string())?;
            let created = document_service::create(
                ctx,
                db.connection(),
                &registry,
                &doctype,
                Document::from_value(doc_value),
                user,
            )
            .await
            .map_err(|err| err.to_string())?;
            Ok(created.as_json())
        }
        "update_document" => {
            let doctype = arg_str(args, "doctype")?;
            let doc_name = arg_str(args, "name")?;
            let doc_value = args
                .get("doc")
                .cloned()
                .ok_or_else(|| "'doc' is required and must be an object".to_string())?;
            let updated = document_service::update(
                ctx,
                db.connection(),
                &registry,
                &doctype,
                &doc_name,
                Document::from_value(doc_value),
                user,
            )
            .await
            .map_err(|err| err.to_string())?;
            Ok(updated.as_json())
        }
        "delete_document" => {
            let doctype = arg_str(args, "doctype")?;
            let doc_name = arg_str(args, "name")?;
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
        other => Err(format!("unknown tool '{other}'")),
    }
}

async fn handle(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
    Json(body): Json<Value>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let method = body.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = body.get("params").cloned().unwrap_or(json!({}));
    let Some(id) = body.get("id").cloned() else {
        // Notification (e.g. notifications/initialized): acknowledge silently.
        return format::empty_json();
    };
    let response = match method {
        "initialize" => rpc_result(&id, initialize_result(&params)),
        "ping" => rpc_result(&id, json!({})),
        "tools/list" => rpc_result(&id, json!({"tools": tools_catalog()})),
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
                Ok(value) => rpc_result(
                    &id,
                    json!({
                        "content": [{"type": "text", "text": serde_json::to_string(&value).unwrap_or_default()}],
                        "structuredContent": value,
                        "isError": false
                    }),
                ),
                Err(message) => rpc_result(
                    &id,
                    json!({
                        "content": [{"type": "text", "text": message}],
                        "isError": true
                    }),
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
        "protocolVersion": "2025-03-26",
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

    #[test]
    fn initialize_result_shape() {
        let result = initialize_result(&json!({"protocolVersion": "2025-06-18"}));
        assert_eq!(result["protocolVersion"], "2025-06-18");
        assert_eq!(result["serverInfo"]["name"], "doktype");
        assert_eq!(result["capabilities"]["tools"]["listChanged"], false);
        let fallback = initialize_result(&json!({}));
        assert_eq!(fallback["protocolVersion"], "2025-03-26");
    }

    #[test]
    fn catalog_has_core_tools_with_required_params() {
        let catalog = tools_catalog();
        let arr = catalog.as_array().expect("catalog array");
        let names: Vec<&str> = arr.iter().filter_map(|t| t["name"].as_str()).collect();
        for expected in [
            "list_doctypes",
            "describe_doctype",
            "list_documents",
            "get_document",
            "create_document",
            "update_document",
            "delete_document",
        ] {
            assert!(names.contains(&expected), "missing tool {expected}");
        }
        let list_docs = arr
            .iter()
            .find(|t| t["name"] == "list_documents")
            .expect("list_documents tool");
        assert_eq!(list_docs["inputSchema"]["required"], json!(["doctype"]));
        let create = arr
            .iter()
            .find(|t| t["name"] == "create_document")
            .expect("create_document tool");
        assert_eq!(create["inputSchema"]["required"], json!(["doctype", "doc"]));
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
