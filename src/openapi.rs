//! OpenAPI 3.1 generation from DocType metadata, plus a TypeScript client
//! generator driven by that spec.
//!
//! The spec is *derived*, never hand-maintained: DocTypes are runtime data,
//! so the document is rebuilt from the registry on every request (or by the
//! `openapi:export` task). Field types map to JSON Schema following Frappe's
//! vocabulary; child-table (`Table`) fields reference the child DocType's
//! schema, `Link` fields carry an `x-doktype-link-to` extension, and every
//! per-DocType schema carries `x-doktype-name` with the exact DocType name.

use serde_json::{json, Map, Value as Json};
use std::collections::BTreeMap;

use crate::doctype::{DocField, DocType, DocTypeRegistry};

/// Build the full OpenAPI document for every DocType in the registry.
pub fn build_spec(registry: &DocTypeRegistry) -> Json {
    let types = registry.list();
    let mut schema_names: BTreeMap<String, String> = BTreeMap::new();
    let mut taken: Vec<String> = Vec::new();
    for dt in &types {
        schema_names.insert(dt.name.clone(), unique_schema_name(dt, &mut taken));
    }

    let mut schemas = Map::new();
    schemas.insert(
        "DoktypeError".to_string(),
        json!({
            "type": "object",
            "description": "Frappe-shaped error envelope (fields vary by failure).",
            "additionalProperties": true,
            "properties": {
                "message": {"type": "string"},
                "error": {},
                "exc_type": {"type": "string"},
                "http_status_code": {"type": "integer"}
            }
        }),
    );
    for dt in &types {
        let name = schema_names[&dt.name].clone();
        schemas.insert(name, doctype_schema(dt, &schema_names));
    }

    let mut paths = Map::new();
    paths.insert(
        "/api/health".to_string(),
        json!({
            "get": operation(&dt_tags(&[]), "getHealth", "Service health, version and counters.", None,
                &[("200", object_response("Health report (fields vary by edition)."))])
        }),
    );
    paths.insert(
        "/api/auth/login".to_string(),
        json!({
            "post": operation(&dt_tags(&[]), "login", "Log in; returns a Bearer token plus sid/csrf cookies.", Some(json!({
                "type": "object",
                "required": ["email", "password"],
                "properties": {
                    "email": {"type": "string", "format": "email"},
                    "password": {"type": "string", "format": "password"}
                },
                "additionalProperties": true
            })), &[("200", object_response("Authenticated session."))])
        }),
    );
    paths.insert(
        "/api/doctype".to_string(),
        json!({
            "get": operation(&dt_tags(&[]), "listDocTypes", "List DocType metadata.", None,
                &[("200", object_response("All DocTypes."))]),
            "post": operation(&dt_tags(&[]), "saveDocType", "Create or update a DocType; creates/alters its table immediately.", Some(json!({"type": "object", "additionalProperties": true})),
                &[("200", object_response("Saved DocType summary."))])
        }),
    );
    paths.insert(
        "/api/doctype/{doctype}".to_string(),
        json!({
            "get": operation(&dt_tags(&[]), "getDocType", "Read one DocType's metadata.", None,
                &[("200", object_response("DocType metadata."))]),
            "delete": operation(&dt_tags(&[]), "deleteDocType", "Drop a DocType and its table.", None,
                &[("200", object_response("Deleted."))])
        }),
    );
    paths.insert(
        "/api/method/{method}".to_string(),
        json!({
            "post": operation(&dt_tags(&[]), "callMethod", "Call a whitelisted method (Frappe-style). Args via query string or JSON body; response is {\"message\": ...}.", Some(json!({"type": "object", "additionalProperties": true})),
                &[("200", object_response("Method result envelope."))])
        }),
    );

    let mut tags: Vec<Json> = Vec::new();
    for dt in &types {
        if dt.istable {
            continue;
        }
        let schema = schema_names[&dt.name].clone();
        let reference = format!("#/components/schemas/{schema}");
        tags.push(
            json!({"name": dt.name, "description": format!("Documents of DocType {}.", dt.name)}),
        );

        let base = format!("/api/resource/{}", dt.name);
        paths.insert(
            base.clone(),
            json!({
                "get": {
                    "tags": [dt.name],
                    "summary": format!("List {} documents", dt.name),
                    "operationId": format!("list{}", schema),
                    "parameters": list_parameters(),
                    "responses": {
                        "200": {
                            "description": "Documents and total count.",
                            "content": {"application/json": {"schema": {"type": "object", "properties": {
                                "data": {"type": "array", "items": {"$ref": reference}},
                                "total": {"type": "integer"}
                            }, "additionalProperties": true}}}
                        },
                        "401": error_response(), "403": error_response(), "404": error_response()
                    }
                },
                "post": operation(std::slice::from_ref(&dt.name), &format!("create{}", schema),
                    &format!("Create a {} document (autoname applied).", dt.name),
                    Some(json!({"$ref": reference})),
                    &[("200", ref_response(&reference))])
            }),
        );

        let one = format!("{base}/{{name}}");
        let name_param =
            json!([{"name": "name", "in": "path", "required": true, "schema": {"type": "string"}}]);
        paths.insert(
            one.clone(),
            json!({
                "get": operation(std::slice::from_ref(&dt.name), &format!("get{}", schema), &format!("Read one {} document.", dt.name), None, &[("200", ref_response(&reference))]),
                "put": operation(std::slice::from_ref(&dt.name), &format!("update{}", schema), &format!("Update a {} document.", dt.name), Some(json!({"$ref": reference})), &[("200", ref_response(&reference))]),
                "delete": operation(std::slice::from_ref(&dt.name), &format!("delete{}", schema), &format!("Soft-delete a {} document.", dt.name), None, &[("200", object_response("Deleted."))])
            }),
        );
        // Path-level parameter shared by every operation on {name}.
        if let Some(item) = paths.get_mut(&one) {
            item["parameters"] = json!(name_param);
        }
        for (action, verb) in [
            ("submit", "Submit"),
            ("cancel", "Cancel"),
            ("amend", "Amend"),
        ] {
            paths.insert(
                format!("{one}/{action}"),
                json!({
                    "post": {
                        "tags": [dt.name],
                        "summary": format!("{verb} a {} document", dt.name),
                        "operationId": format!("{}{}{}", action, schema, "Document"),
                        "responses": {
                            "200": ref_response(&reference),
                            "400": error_response(), "403": error_response(), "404": error_response()
                        }
                    }
                }),
            );
            if let Some(item) = paths.get_mut(&format!("{one}/{action}")) {
                item["parameters"] = json!(name_param);
            }
        }
    }

    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "doktype API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Frappe-compatible REST API generated from DocType metadata. DocTypes are data: this document changes whenever a DocType changes — no rebuild required."
        },
        "servers": [{"url": "/", "description": "This doktype instance"}],
        "tags": tags,
        "paths": paths,
        "components": {
            "schemas": schemas,
            "securitySchemes": {
                "bearerAuth": {"type": "http", "scheme": "bearer", "bearerFormat": "JWT"},
                "apiKeyAuth": {"type": "apiKey", "in": "header", "name": "Authorization", "description": "API key/secret pair, or the sid session cookie with X-Frappe-CSRF-Token."}
            }
        },
        "security": [{"bearerAuth": []}, {"apiKeyAuth": []}]
    })
}

fn dt_tags(names: &[String]) -> Vec<String> {
    names.to_vec()
}

fn operation(
    tags: &[String],
    operation_id: &str,
    summary: &str,
    request_schema: Option<Json>,
    responses: &[(&str, Json)],
) -> Json {
    let mut op = json!({
        "tags": tags,
        "summary": summary,
        "operationId": operation_id,
        "responses": responses.iter().map(|(code, body)| (code.to_string(), body.clone())).collect::<Map<_, _>>()
    });
    if let Some(schema) = request_schema {
        op["requestBody"] = json!({
            "required": true,
            "content": {"application/json": {"schema": schema}}
        });
    }
    // Error responses on every operation.
    let resp = op["responses"].as_object_mut().expect("responses object");
    for code in ["400", "401", "403", "404"] {
        resp.entry(code).or_insert_with(error_response);
    }
    op
}

fn object_response(description: &str) -> Json {
    json!({
        "description": description,
        "content": {"application/json": {"schema": {"type": "object", "additionalProperties": true}}}
    })
}

fn ref_response(reference: &str) -> Json {
    json!({
        "description": "OK",
        "content": {"application/json": {"schema": {"$ref": reference}}}
    })
}

fn error_response() -> Json {
    json!({
        "description": "Error (Frappe-shaped envelope).",
        "content": {"application/json": {"schema": {"$ref": "#/components/schemas/DoktypeError"}}}
    })
}

fn list_parameters() -> Json {
    json!([
        {"name": "filters", "in": "query", "schema": {"type": "string"}, "description": "JSON filters, Frappe-style."},
        {"name": "fields", "in": "query", "schema": {"type": "string"}, "description": "Comma-separated field list, or * for all fields."},
        {"name": "limit_start", "in": "query", "schema": {"type": "integer", "default": 0}},
        {"name": "limit_page_length", "in": "query", "schema": {"type": "integer"}},
        {"name": "order_by", "in": "query", "schema": {"type": "string"}}
    ])
}

/// Map a DocType name to a stable, valid schema identifier.
pub fn schema_name_for(dt_name: &str) -> String {
    let mut out: String = dt_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    while out.contains("__") {
        out = out.replace("__", "_");
    }
    let out = out.trim_matches('_').to_string();
    if out.is_empty() {
        "DocType".to_string()
    } else if out.starts_with(|c: char| c.is_ascii_digit()) {
        format!("_{out}")
    } else {
        out
    }
}

fn unique_schema_name(dt: &DocType, taken: &mut Vec<String>) -> String {
    let base = schema_name_for(&dt.name);
    let mut candidate = base.clone();
    let mut n = 2;
    while taken.contains(&candidate) {
        candidate = format!("{base}_{n}");
        n += 1;
    }
    taken.push(candidate.clone());
    candidate
}

fn doctype_schema(dt: &DocType, schema_names: &BTreeMap<String, String>) -> Json {
    let mut properties = Map::new();
    let std_props = [
        (
            "name",
            json!({"type": "string", "description": "Document name (primary key)."}),
        ),
        ("owner", json!({"type": "string"})),
        ("creation", json!({"type": "string", "format": "date-time"})),
        ("modified", json!({"type": "string", "format": "date-time"})),
        ("modified_by", json!({"type": "string"})),
        (
            "docstatus",
            json!({"type": "integer", "description": "0=draft, 1=submitted, 2=cancelled."}),
        ),
        ("idx", json!({"type": "integer"})),
    ];
    for (key, value) in std_props {
        properties.insert(key.to_string(), value);
    }

    let mut required: Vec<String> = Vec::new();
    for field in &dt.fields {
        if field.fieldname.trim().is_empty() || field.fieldtype.is_layout() {
            continue;
        }
        if field.reqd {
            required.push(field.fieldname.clone());
        }
        properties.insert(field.fieldname.clone(), field_schema(field, schema_names));
    }

    let mut schema = json!({
        "type": "object",
        "title": dt.name,
        "description": format!("Doktype {} documents.", dt.name),
        "x-doktype-name": dt.name,
        "properties": properties,
        "additionalProperties": true
    });
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    schema
}

fn field_schema(field: &DocField, schema_names: &BTreeMap<String, String>) -> Json {
    let kind = field.fieldtype.as_str();
    let mut schema = match kind {
        "Int" => json!({"type": "integer", "format": "int64"}),
        "Float" | "Currency" | "Percent" | "Rating" | "Duration" => {
            json!({"type": "number", "format": "double"})
        }
        "Check" => json!({"type": "boolean"}),
        "Date" => json!({"type": "string", "format": "date"}),
        "Datetime" => json!({"type": "string", "format": "date-time"}),
        "Time" => json!({"type": "string", "format": "time"}),
        "Password" => json!({"type": "string", "format": "password"}),
        "Select" => {
            let mut s = json!({"type": "string"});
            let options: Vec<Json> = field
                .options
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| json!(line))
                .collect();
            if !options.is_empty() {
                s["enum"] = json!(options);
            }
            s
        }
        "Table" | "Table MultiSelect" => {
            let child = field.options.trim();
            match schema_names.get(child) {
                Some(name) => json!({
                    "type": "array",
                    "items": {"$ref": format!("#/components/schemas/{name}")},
                    "x-doktype-child-type": child
                }),
                None => {
                    json!({"type": "array", "items": {"type": "object", "additionalProperties": true}})
                }
            }
        }
        "Link" | "Dynamic Link" => {
            let mut s = json!({"type": "string"});
            if !field.options.trim().is_empty() {
                s["x-doktype-link-to"] = json!(field.options.trim());
                s["description"] = json!(format!("Link to {}.", field.options.trim()));
            }
            s
        }
        "JSON" => json!({"description": "Arbitrary JSON value."}),
        _ => json!({"type": "string"}),
    };
    let label = if field.description.trim().is_empty() {
        field.label_or_name().to_string()
    } else {
        field.description.trim().to_string()
    };
    if schema.get("description").is_none() && !label.is_empty() {
        schema["description"] = json!(label);
    }
    if let Some(default) = &field.default {
        schema["default"] = default.clone();
    }
    schema
}

// ---------------------------------------------------------------------------
// TypeScript client generation
// ---------------------------------------------------------------------------

/// Generate a TypeScript client (interfaces + CRUD helpers) from a spec
/// produced by [`build_spec`]. Deterministic: schemas and properties are
/// emitted in sorted order.
pub fn generate_ts_client(spec: &Json) -> String {
    let mut out = String::new();
    out.push_str("// Generated by doktype from its OpenAPI spec. Do not edit by hand.\n");
    out.push_str(
        "// Regenerate with: cargo run task openapi:export to:openapi.json ts:doktype-client.ts\n",
    );
    out.push_str("// or fetch GET /openapi.ts from a running instance.\n\n");
    out.push_str("export type JsonValue = string | number | boolean | null | JsonValue[] | { [key: string]: JsonValue };\n\n");

    let empty = Map::new();
    let schemas = spec
        .get("components")
        .and_then(|c| c.get("schemas"))
        .and_then(|s| s.as_object())
        .unwrap_or(&empty);
    let mut names: Vec<&String> = schemas.keys().collect();
    names.sort();

    let mut doc_types: Vec<(String, String)> = Vec::new(); // (doctype name, schema name)
    for name in &names {
        let schema = &schemas[*name];
        if let Some(dt) = schema.get("x-doktype-name").and_then(|v| v.as_str()) {
            doc_types.push((dt.to_string(), (*name).clone()));
        }
        out.push_str(&ts_interface(name, schema));
        out.push('\n');
    }

    out.push_str("export class DoktypeClient {\n");
    out.push_str("  constructor(private baseUrl: string = \"\", private token?: string) {}\n\n");
    out.push_str("  private headers(): Record<string, string> {\n");
    out.push_str(
        "    const h: Record<string, string> = { \"Content-Type\": \"application/json\" };\n",
    );
    out.push_str("    if (this.token) h[\"Authorization\"] = `Bearer ${this.token}`;\n");
    out.push_str("    return h;\n  }\n\n");
    out.push_str("  private async request<T>(path: string, init?: RequestInit): Promise<T> {\n");
    out.push_str("    const res = await fetch(`${this.baseUrl}${path}`, { ...init, headers: { ...this.headers(), ...(init?.headers as Record<string, string> | undefined) } });\n");
    out.push_str(
        "    if (!res.ok) throw new Error(`doktype request failed: ${res.status} ${path}`);\n",
    );
    out.push_str("    return res.json() as Promise<T>;\n  }\n");
    for (dt_name, schema) in &doc_types {
        let enc_dt = format!("\"{}\"", dt_name.replace('"', "\\\""));
        out.push_str(&format!(
            "\n  list{n}(query = \"\"): Promise<{{ data: {n}[]; total: number }}>\n    {{ return this.request(`/api/resource/${{{enc_dt}}}` + (query ? `?${{query}}` : \"\")); }}\n\n  get{n}(name: string): Promise<{n}>\n    {{ return this.request(`/api/resource/${{{enc_dt}}}/${{encodeURIComponent(name)}}`); }}\n\n  create{n}(doc: {n}): Promise<{n}>\n    {{ return this.request(`/api/resource/${{{enc_dt}}}`, {{ method: \"POST\", body: JSON.stringify(doc) }}); }}\n\n  update{n}(name: string, doc: Partial<{n}>): Promise<{n}>\n    {{ return this.request(`/api/resource/${{{enc_dt}}}/${{encodeURIComponent(name)}}`, {{ method: \"PUT\", body: JSON.stringify(doc) }}); }}\n\n  delete{n}(name: string): Promise<unknown>\n    {{ return this.request(`/api/resource/${{{enc_dt}}}/${{encodeURIComponent(name)}}`, {{ method: \"DELETE\" }}); }}\n",
            n = schema
        ));
    }
    out.push_str("}\n");
    out
}

fn ts_interface(name: &str, schema: &Json) -> String {
    let mut out = format!("export interface {name} {{\n");
    let required: Vec<&str> = schema
        .get("required")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let empty = Map::new();
    let props = schema
        .get("properties")
        .and_then(|p| p.as_object())
        .unwrap_or(&empty);
    let mut keys: Vec<&String> = props.keys().collect();
    keys.sort();
    for key in keys {
        let optional = if required.contains(&key.as_str()) {
            ""
        } else {
            "?"
        };
        out.push_str(&format!(
            "  \"{}\"{optional}: {};\n",
            key.replace('"', "\\\""),
            ts_type(&props[key])
        ));
    }
    if schema.get("additionalProperties") == Some(&json!(true)) {
        out.push_str("  [key: string]: unknown;\n");
    }
    out.push_str("}\n");
    out
}

fn ts_type(schema: &Json) -> String {
    if let Some(reference) = schema.get("$ref").and_then(|v| v.as_str()) {
        return reference
            .rsplit('/')
            .next()
            .unwrap_or("unknown")
            .to_string();
    }
    match schema.get("type").and_then(|v| v.as_str()) {
        Some("string") => "string".to_string(),
        Some("integer") | Some("number") => "number".to_string(),
        Some("boolean") => "boolean".to_string(),
        Some("array") => match schema.get("items") {
            Some(items) => format!("Array<{}>", ts_type(items)),
            None => "unknown[]".to_string(),
        },
        Some("object") => "Record<string, unknown>".to_string(),
        _ => {
            if schema.get("properties").is_some() {
                "Record<string, unknown>".to_string()
            } else {
                "JsonValue".to_string()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(json_value: Json) -> DocField {
        serde_json::from_value(json_value).expect("valid DocField")
    }

    fn sample_registry() -> DocTypeRegistry {
        let registry = DocTypeRegistry::new();
        let mut child = DocType::new("ToDo Item", "Core");
        child.istable = true;
        child.fields = vec![
            field(json!({"fieldname": "item", "fieldtype": "Data", "reqd": 1})),
            field(json!({"fieldname": "qty", "fieldtype": "Int"})),
        ];
        let mut todo = DocType::new("ToDo", "Core");
        todo.fields = vec![
            field(json!({"fieldname": "description", "fieldtype": "Text", "reqd": 1})),
            field(
                json!({"fieldname": "status", "fieldtype": "Select", "options": "Open\nClosed", "default": "Open"}),
            ),
            field(json!({"fieldname": "due", "fieldtype": "Date"})),
            field(json!({"fieldname": "items", "fieldtype": "Table", "options": "ToDo Item"})),
            field(json!({"fieldname": "detail", "fieldtype": "Section Break"})),
        ];
        registry.insert(child);
        registry.insert(todo);
        registry
    }

    #[test]
    fn spec_has_resource_paths_and_schemas() {
        let spec = build_spec(&sample_registry());
        let paths = spec["paths"].as_object().expect("paths");
        assert!(
            paths.contains_key("/api/resource/ToDo"),
            "list path missing"
        );
        assert!(
            paths.contains_key("/api/resource/ToDo/{name}"),
            "document path missing"
        );
        assert!(paths.contains_key("/api/resource/ToDo/{name}/submit"));
        assert!(
            !paths.contains_key("/api/resource/ToDo Item"),
            "child tables are not resources"
        );
        let schemas = spec["components"]["schemas"].as_object().expect("schemas");
        assert!(schemas.contains_key("ToDo"));
        assert!(
            schemas.contains_key("ToDo_Item"),
            "sanitized child schema name"
        );
        assert_eq!(spec["openapi"], "3.1.0");
    }

    #[test]
    fn spec_maps_field_types_and_required() {
        let spec = build_spec(&sample_registry());
        let todo = &spec["components"]["schemas"]["ToDo"];
        let props = todo["properties"].as_object().expect("properties");
        assert_eq!(props["description"]["type"], "string");
        assert_eq!(props["due"]["format"], "date");
        assert_eq!(props["status"]["enum"], json!(["Open", "Closed"]));
        assert_eq!(props["status"]["default"], "Open");
        assert_eq!(
            props["items"]["items"]["$ref"],
            "#/components/schemas/ToDo_Item"
        );
        assert!(!props.contains_key("detail"), "layout fields are skipped");
        assert_eq!(todo["required"], json!(["description"]));
        assert_eq!(todo["x-doktype-name"], "ToDo");
    }

    #[test]
    fn ts_client_generates_interfaces_and_methods() {
        let ts = generate_ts_client(&build_spec(&sample_registry()));
        assert!(ts.contains("export interface ToDo {"), "{ts}");
        assert!(ts.contains("\"description\": string;"), "{ts}");
        assert!(ts.contains("\"qty\"?: number;"), "{ts}");
        assert!(ts.contains("createToDo(doc: ToDo)"), "{ts}");
        assert!(
            ts.contains("updateToDo(name: string, doc: Partial<ToDo>)"),
            "{ts}"
        );
        assert!(ts.contains("listToDo("), "{ts}");
        assert!(ts.contains("export class DoktypeClient"), "{ts}");
    }
}
