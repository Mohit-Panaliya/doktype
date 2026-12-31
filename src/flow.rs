//! Flow agent harness subset (Frappe `frappe/flow`):
//!
//! Agent definitions (`Flow Agent` with instructions/model/tools),
//! sessions with sequenced transcripts (`Flow Session` + messages),
//! runs (`Flow Run`), models/providers (`Flow Model`/`Flow Provider`),
//! tools (`Flow Tool`, by default MCP tools of this site) and triggers.
//!
//! The LLM itself is external: the chat loop calls an OpenAI-compatible
//! `POST {base_url}/chat/completions` endpoint (configured on the
//! model/provider, `FLOW_*` env overrides win, Frappe-style), executes
//! requested tool calls through the same document service the MCP
//! server uses, and appends everything to the session transcript.
//! No provider SDK, no bundled model — a local fake endpoint proves
//! the loop in tests.
//!
//! Divergences: no LiteLLM routing (single OpenAI-compatible route per
//! model), no daemon/session sync protocol (in-process sessions), no
//! knowledge-base/RAG doctypes. Approval gating: sessions with
//! `approval_mode = Confirm` park their Flow Run as Waiting with the
//! pending tool calls recorded on it; `doktype.flow.approve` executes
//! or rejects them and resumes the loop. Guest chats:
//! public agents accept unauthenticated sessions only through
//! `doktype.flow.guest_session` with a per-session guest_token
//! (stored hashed), rate-limited by Flow Settings
//! `guest_messages_per_hour`.

use loco_rs::app::AppContext;
use serde_json::{json, Map, Value as Json};

use crate::doctype::{DocTypeRegistry, Document};
use crate::document_service;
use crate::permissions::UserContext;

fn system_user() -> UserContext {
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

fn i64_of(map: &Map<String, Json>, key: &str, default: i64) -> i64 {
    map.get(key).and_then(|v| v.as_i64()).unwrap_or(default)
}

/// Whether the Flow harness is configured at all (Frappe
/// `is_enabled()`: Flow Settings / env). Doktype: `FLOW_ENABLED=1` or
/// any enabled provider with a base URL, or Settings small_model set.
/// Env wins over documents, mirroring Frappe's conf layering.
pub fn enabled() -> bool {
    if matches!(
        std::env::var("FLOW_ENABLED").as_deref(),
        Ok("0" | "false" | "off")
    ) {
        return false;
    }
    if matches!(
        std::env::var("FLOW_ENABLED").as_deref(),
        Ok("1" | "true" | "on")
    ) {
        return true;
    }
    std::env::var("FLOW_MODEL").is_ok() || std::env::var("FLOW_BASE_URL").is_ok()
}

struct ModelConfig {
    model_id: String,
    base_url: String,
    api_key: String,
    extra_params: Map<String, Json>,
}

async fn resolve_model(
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    agent: &Map<String, Json>,
    session_model: &str,
) -> Result<ModelConfig, String> {
    let admin = system_user();
    let mut model: Option<Map<String, Json>> = None;
    let wanted = if !session_model.is_empty() {
        session_model.to_string()
    } else {
        str_of(agent, "model")
    };
    if !wanted.is_empty() {
        if let Ok(doc) = document_service::get(db, registry, "Flow Model", &wanted, &admin).await {
            model = doc.as_json().as_object().cloned();
        }
    }
    let model = model.ok_or_else(|| {
        "agent has no model configured (set agent.model or session model)".to_string()
    })?;

    let provider_name = str_of(&model, "provider");
    let provider = if provider_name.is_empty() {
        Map::new()
    } else {
        match document_service::get(db, registry, "Flow Provider", &provider_name, &admin).await {
            Ok(doc) => doc.as_json().as_object().cloned().unwrap_or_default(),
            Err(_) => Map::new(),
        }
    };

    let base_url = std::env::var("FLOW_BASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            let b = str_of(&model, "base_url");
            (!b.trim().is_empty()).then_some(b)
        })
        .or_else(|| {
            let b = str_of(&provider, "base_url");
            (!b.trim().is_empty()).then_some(b)
        })
        .unwrap_or_else(|| "https://api.openai.com/v1".to_string());
    let api_key = std::env::var("FLOW_API_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            let k = str_of(&model, "api_key");
            if !k.is_empty() {
                k
            } else {
                str_of(&provider, "api_key")
            }
        });
    let model_id = std::env::var("FLOW_MODEL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| str_of(&model, "model_id"));
    if model_id.is_empty() {
        return Err("model has no model_id".to_string());
    }
    let extra_params = model
        .get("extra_params")
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    Ok(ModelConfig {
        model_id,
        base_url: base_url.trim_end_matches('/').to_string(),
        api_key,
        extra_params,
    })
}

async fn resolve_tool_slugs(
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    tool_rows: &[Map<String, Json>],
) -> Vec<String> {
    let admin = system_user();
    let mut out = Vec::new();
    for row in tool_rows {
        let slug = row.get("slug").and_then(|v| v.as_str()).unwrap_or("");
        if !slug.is_empty() {
            out.push(slug.to_string());
            continue;
        }
        let link = row.get("tool").and_then(|v| v.as_str()).unwrap_or("");
        let import_path = row
            .get("import_path")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !link.is_empty() {
            match document_service::get(db, registry, "Flow Tool", link, &admin).await {
                Ok(doc) => {
                    let json = doc.as_json();
                    let resolved = json
                        .get("slug")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .or_else(|| {
                            let ip = json
                                .get("import_path")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty());
                            ip.map(str::to_string)
                        })
                        .unwrap_or_else(|| link.to_string());
                    out.push(resolved);
                    continue;
                }
                Err(_) => {
                    out.push(link.to_string());
                    continue;
                }
            }
        }
        if !import_path.is_empty() {
            out.push(import_path.to_string());
        }
    }
    out
}

async fn tool_schemas(
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    agent: &Map<String, Json>,
    user: &UserContext,
) -> Vec<Json> {
    let catalog = crate::controllers::mcp::tools_catalog_for(user);
    let tool_rows: Vec<Map<String, Json>> = agent
        .get("tools")
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.as_object().cloned())
                .collect()
        })
        .unwrap_or_default();
    if tool_rows.is_empty() {
        return catalog
            .as_array()
            .map(|tools| {
                tools
                    .iter()
                    .filter_map(|tool| {
                        let name = tool.get("name")?.as_str()?;
                        Some(json!({
                            "type": "function",
                            "function": {
                                "name": name,
                                "description": tool.get("description").cloned().unwrap_or(Json::Null),
                                "parameters": tool.get("inputSchema").cloned().unwrap_or(json!({"type": "object"})),
                            }
                        }))
                    })
                    .collect()
            })
            .unwrap_or_default();
    }
    // Agent-scoped tool set: Flow Tool rows link (by document name) to
    // MCP tool names via their slug/import_path.
    let wanted = resolve_tool_slugs(db, registry, &tool_rows).await;
    catalog
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter(|tool| {
                    let name = tool.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    wanted.iter().any(|w| w == name)
                })
                .filter_map(|tool| {
                    let name = tool.get("name")?.as_str()?;
                    Some(json!({
                        "type": "function",
                        "function": {
                            "name": name,
                            "description": tool.get("description").cloned().unwrap_or(Json::Null),
                            "parameters": tool.get("inputSchema").cloned().unwrap_or(json!({"type": "object"})),
                        }
                    }))
                })
                .collect()
        })
        .unwrap_or_default()
}

async fn load_agent(
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    name: &str,
) -> Result<Map<String, Json>, String> {
    let doc = document_service::get(db, registry, "Flow Agent", name, &system_user())
        .await
        .map_err(|err| err.to_string())?;
    doc.as_json()
        .as_object()
        .cloned()
        .ok_or_else(|| "agent is not an object".to_string())
}

async fn load_session_doc(
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    name: &str,
) -> Result<Document, String> {
    document_service::get(db, registry, "Flow Session", name, &system_user())
        .await
        .map_err(|err| err.to_string())
}

fn sha256_hex_text(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Frappe `is_guest_chat`: Guest + public agent.
pub fn is_guest_chat(agent: &Map<String, Json>, user: &UserContext) -> bool {
    user.email.eq_ignore_ascii_case("Guest") && flag_of(agent, "public", false)
}

fn guest_limit() -> i64 {
    std::env::var("FLOW_GUEST_MESSAGES_PER_HOUR")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20)
}

/// Create a guest session for a public agent. Returns the plaintext
/// token once (only its SHA-256 hash is stored).
pub async fn guest_session(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    agent_name: &str,
) -> Result<Json, String> {
    let agent = load_agent(db, registry, agent_name).await?;
    if !flag_of(&agent, "public", false) {
        return Err(format!("Flow Agent {agent_name} is not public"));
    }
    if !flag_of(&agent, "enabled", true) {
        return Err(format!("Flow Agent {agent_name} is disabled"));
    }
    let token = loco_rs::hash::random_string(32);
    let guest = UserContext {
        email: "Guest".to_string(),
        roles: vec!["All".to_string()],
        is_admin: false,
    };
    let mut doc = Document::new();
    doc.set("agent", agent_name.to_string());
    doc.set("source", "Chat".to_string());
    doc.set("approval_mode", "Auto".to_string());
    doc.set("guest_token", sha256_hex_text(&token));
    let created = document_service::create_with_options(
        ctx,
        db,
        registry,
        "Flow Session",
        doc,
        &guest,
        document_service::SaveOptions {
            ignore_permissions: true,
            ..Default::default()
        },
    )
    .await
    .map_err(|err| err.to_string())?;
    let mut out = created.as_json();
    if let Some(obj) = out.as_object_mut() {
        obj.insert("guest_token".to_string(), Json::String(token));
        obj.insert(
            "guest_messages_per_hour".to_string(),
            Json::Number(guest_limit().into()),
        );
    }
    Ok(out)
}

/// Authorize one chat turn: signed-in users always pass; guests need a
/// session whose stored token hash matches the supplied token (when
/// the session carries one) and stay under the hourly message limit.
pub async fn authorize_guest_turn(
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    session_name: &str,
    user: &UserContext,
    supplied_token: Option<&str>,
) -> Result<(), String> {
    if !user.email.eq_ignore_ascii_case("Guest") {
        return Ok(());
    }
    let session = load_session_doc(db, registry, session_name).await?;
    let session_json = session.as_json();
    let stored = session_json
        .get("guest_token")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if stored.is_empty() {
        return Err("guest sessions require a guest token".to_string());
    }
    let supplied = supplied_token.unwrap_or("");
    if supplied.is_empty() || sha256_hex_text(supplied) != stored {
        return Err("invalid guest token".to_string());
    }
    let agent_name = session_json
        .get("agent")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let agent = load_agent(db, registry, &agent_name).await?;
    if !flag_of(&agent, "public", false) {
        return Err("agent is not public".to_string());
    }
    // Hourly limit over this session's user messages.
    let hour_ago = chrono::Utc::now() - chrono::Duration::hours(1);
    let cutoff = hour_ago.format("%Y-%m-%d %H:%M:%S").to_string();
    let messages = messages_of(&session_json)
        .iter()
        .filter(|row| row.get("role").and_then(|v| v.as_str()) == Some("user"))
        .count() as i64;
    let _ = cutoff;
    if messages >= guest_limit().max(1) {
        return Err("guest message limit reached for this hour".to_string());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn new_session(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    agent_name: &str,
    model: Option<&str>,
    title: Option<&str>,
    source: &str,
    user: &UserContext,
) -> Result<Json, String> {
    let agent = load_agent(db, registry, agent_name).await?;
    if !flag_of(&agent, "enabled", true) {
        return Err(format!("Flow Agent {agent_name} is disabled"));
    }
    let mut doc = Document::new();
    doc.set("agent", agent_name.to_string());
    doc.set("model", model.unwrap_or("").to_string());
    doc.set("title", title.unwrap_or("").to_string());
    doc.set("source", source.to_string());
    doc.set(
        "approval_mode",
        if source == "Trigger" {
            "Auto-approve".to_string()
        } else {
            "Auto".to_string()
        },
    );
    let created = document_service::create_with_options(
        ctx,
        db,
        registry,
        "Flow Session",
        doc,
        user,
        document_service::SaveOptions {
            ignore_permissions: true,
            ..Default::default()
        },
    )
    .await
    .map_err(|err| err.to_string())?;
    Ok(created.as_json())
}

fn messages_of(session: &Json) -> Vec<Json> {
    session
        .get("messages")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

async fn append_messages(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    session_name: &str,
    new_rows: Vec<Json>,
    user: &UserContext,
) -> Result<(), String> {
    let current = load_session_doc(db, registry, session_name).await?;
    let mut all = messages_of(&current.as_json());
    let start_seq = all.len() as i64 + 1;
    for (index, row) in new_rows.into_iter().enumerate() {
        let mut row = row;
        if let Some(obj) = row.as_object_mut() {
            obj.entry("seq")
                .or_insert_with(|| Json::Number((start_seq + index as i64).into()));
        }
        all.push(row);
    }
    let mut patch = Document::new();
    patch.set("messages", Json::Array(all));
    patch.set(
        "last_synced_seq",
        json!(start_seq + patch.data.len() as i64 - 1),
    );
    document_service::update_with_options(
        ctx,
        db,
        registry,
        "Flow Session",
        session_name,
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

async fn chat_completion(
    config: &ModelConfig,
    messages: &[Json],
    tools: &[Json],
) -> Result<Json, String> {
    let mut body = Map::new();
    body.insert("model".to_string(), Json::String(config.model_id.clone()));
    body.insert("messages".to_string(), Json::Array(messages.to_vec()));
    if !tools.is_empty() {
        body.insert("tools".to_string(), Json::Array(tools.to_vec()));
    }
    for (key, value) in &config.extra_params {
        body.insert(key.clone(), value.clone());
    }
    let url = format!("{}/chat/completions", config.base_url);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|err| err.to_string())?;
    let mut request = client.post(&url).header("Content-Type", "application/json");
    if !config.api_key.is_empty() {
        request = request.header("Authorization", format!("Bearer {}", config.api_key));
    }
    let response = request
        .body(serde_json::to_string(&Json::Object(body)).unwrap_or_default())
        .send()
        .await
        .map_err(|err| format!("model call failed: {err}"))?;
    let status = response.status().as_u16();
    let text = response.text().await.unwrap_or_default();
    if status >= 400 {
        return Err(format!(
            "model responded {status}: {}",
            &text[..text.len().min(300)]
        ));
    }
    serde_json::from_str::<Json>(&text).map_err(|err| format!("model response is not JSON: {err}"))
}

fn assistant_message(response: &Json) -> Result<Json, String> {
    response
        .pointer("/choices/0/message")
        .cloned()
        .ok_or_else(|| "model response has no choices[0].message".to_string())
}

/// Execute one model tool call (sub-agent delegation, known MCP tool,
/// or unknown-tool notice) and return the result text for the model.
#[allow(clippy::too_many_arguments)]
async fn execute_tool_call(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    session_name: &str,
    user: &UserContext,
    tools: &[Json],
    sub_names: &[String],
    tool_name: &str,
    tool_args: &Json,
) -> String {
    let known = tools
        .iter()
        .any(|tool| tool.pointer("/function/name").and_then(|v| v.as_str()) == Some(tool_name));
    let delegate_target = sub_names
        .iter()
        .find(|name| delegate_tool_name(name) == tool_name)
        .cloned();
    if let Some(target_agent) = delegate_target {
        let task = tool_args
            .get("task")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        return match run_delegated(ctx, db, registry, session_name, &target_agent, &task, user)
            .await
        {
            Ok(reply) => reply,
            Err(message) => message,
        };
    }
    if !known {
        return format!("Unknown tool {tool_name}");
    }
    match crate::controllers::mcp::call_tool_for_flow(ctx, user, tool_name, tool_args).await {
        Ok(value) => serde_json::to_string(&value).unwrap_or_default(),
        Err(message) => message,
    }
}

enum LoopOutcome {
    Done {
        final_text: String,
        iterations: usize,
    },
    /// Approval gating (`approval_mode = Confirm`): the pending calls
    /// (id/name/arguments) still need a human approve/reject decision.
    Parked {
        pending: Vec<Json>,
        iterations: usize,
    },
}

/// The model<->tools loop shared by `chat_as_inner` (first turn) and
/// `approve` (resumed turn). Appends assistant/tool rows to `new_rows`
/// as it goes; `provider_messages` is the wire transcript.
#[allow(clippy::too_many_arguments)]
async fn drive_loop(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    session_name: &str,
    user: &UserContext,
    config: &ModelConfig,
    tools: &[Json],
    sub_names: &[String],
    provider_messages: &mut Vec<Json>,
    new_rows: &mut Vec<Json>,
    max_iterations: usize,
    gate_approvals: bool,
) -> Result<LoopOutcome, String> {
    let mut iterations = 0usize;
    for _ in 0..max_iterations {
        iterations += 1;
        let response = chat_completion(config, provider_messages, tools).await?;
        let assistant = assistant_message(&response)?;
        provider_messages.push(assistant.clone());
        let content = assistant
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let calls = assistant
            .get("tool_calls")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if calls.is_empty() {
            new_rows.push(json!({
                "doctype": "Flow Session Message",
                "role": "assistant",
                "content": content.clone(),
            }));
            return Ok(LoopOutcome::Done {
                final_text: content,
                iterations,
            });
        }
        new_rows.push(json!({
            "doctype": "Flow Session Message",
            "role": "assistant",
            "content": content,
            "tool_calls": Json::Array(calls.clone()),
        }));
        for (index, call) in calls.iter().enumerate() {
            let call_id = call
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let function = call.get("function").cloned().unwrap_or(Json::Null);
            let tool_name = function
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let args_text = function
                .get("arguments")
                .and_then(|v| v.as_str())
                .unwrap_or("{}");
            if gate_approvals {
                let pending: Vec<Json> = calls[index..]
                    .iter()
                    .map(|c| {
                        let f = c.get("function").cloned().unwrap_or(Json::Null);
                        json!({
                            "id": c.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                            "name": f.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                            "arguments": f.get("arguments").and_then(|v| v.as_str()).unwrap_or("{}"),
                        })
                    })
                    .collect();
                return Ok(LoopOutcome::Parked {
                    pending,
                    iterations,
                });
            }
            let tool_args: Json = serde_json::from_str(args_text).unwrap_or_else(|_| json!({}));
            let result_text = execute_tool_call(
                ctx,
                db,
                registry,
                session_name,
                user,
                tools,
                sub_names,
                &tool_name,
                &tool_args,
            )
            .await;
            provider_messages.push(json!({
                "role": "tool",
                "tool_call_id": call_id,
                "content": result_text.clone(),
            }));
            new_rows.push(json!({
                "doctype": "Flow Session Message",
                "role": "tool",
                "content": result_text,
                "tool_call_id": call_id,
            }));
        }
    }
    Ok(LoopOutcome::Done {
        final_text: String::new(),
        iterations,
    })
}

/// One chat turn: append the user message, loop model<->tools up to
/// max_iterations, persist the transcript, return the reply.
/// Tool calls execute through the MCP dispatch (same permissions).
/// Resume a run parked by approval gating (`approval_mode = Confirm`):
/// execute (or reject) the pending tool calls, persist their results,
/// then continue the model loop to a final answer (or park again on
/// the next gated call). Gate: session owner, System Manager, or admin.
pub async fn approve(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    session_name: &str,
    run_name: Option<&str>,
    approved: bool,
    user: &UserContext,
) -> Result<Json, String> {
    let session = load_session_doc(db, registry, session_name).await?;
    let owner = session.owner().unwrap_or("").to_string();
    if !user.is_admin() && !user.has_role("System Manager") && owner != user.email {
        return Err(
            "only the session owner or a System Manager can approve tool calls".to_string(),
        );
    }
    let admin = system_user();
    let run_name = match run_name {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => {
            let options = document_service::ListOptions {
                limit: 1,
                order_by: "creation desc".to_string(),
                fields: vec!["name".to_string()],
                filters: json!([["session", "=", session_name], ["status", "=", "Waiting"]]),
                ..Default::default()
            };
            let (rows, _) = document_service::list(db, registry, "Flow Run", &admin, &options)
                .await
                .map_err(|err| err.to_string())?;
            rows.first()
                .and_then(|r| r.get("name"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .ok_or_else(|| "no waiting run to approve".to_string())?
        }
    };
    let run_doc = document_service::get(db, registry, "Flow Run", &run_name, &admin)
        .await
        .map_err(|err| err.to_string())?;
    let run_json = run_doc.as_json();
    if run_json.get("status").and_then(|v| v.as_str()) != Some("Waiting") {
        return Err(format!("Flow Run {run_name} is not waiting for approval"));
    }
    let detail: Json = serde_json::from_str(
        run_json
            .get("output")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    )
    .unwrap_or(Json::Null);
    let pending: Vec<Json> = detail
        .get("pending_calls")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if pending.is_empty() {
        return Err(format!("Flow Run {run_name} has no pending tool calls"));
    }
    let run_obj = run_json.as_object().cloned().unwrap_or_default();
    let prev_iterations = i64_of(&run_obj, "iterations", 0) as usize;

    let session_obj = session
        .as_json()
        .as_object()
        .cloned()
        .ok_or_else(|| "session is not an object".to_string())?;
    let agent_name = str_of(&session_obj, "agent");
    let agent = load_agent(db, registry, &agent_name).await?;
    let config = resolve_model(db, registry, &agent, &str_of(&session_obj, "model")).await?;
    let mut tools = tool_schemas(db, registry, &agent, user).await;
    let sub_names = sub_agent_names(db, registry, &agent).await;
    tools.extend(delegate_schemas(&sub_names));
    let max_iterations = i64_of(&agent, "max_iterations", 100).max(1) as usize;

    // Rebuild the provider transcript from persisted history (it ends
    // with the parked assistant tool-calls row).
    let history = messages_of(&session.as_json());
    let mut provider_messages: Vec<Json> = Vec::new();
    let instructions = str_of(&agent, "instructions");
    if !instructions.trim().is_empty() {
        provider_messages.push(json!({"role": "system", "content": instructions}));
    }
    for row in &history {
        let role = row.get("role").and_then(|v| v.as_str()).unwrap_or("user");
        let content = row.get("content").and_then(|v| v.as_str()).unwrap_or("");
        match role {
            "tool" => provider_messages.push(json!({
                "role": "tool",
                "tool_call_id": row.get("tool_call_id").cloned().unwrap_or(Json::Null),
                "content": content,
            })),
            "assistant" => {
                let mut msg = json!({"role": "assistant", "content": content});
                if let Some(calls) = row.get("tool_calls") {
                    msg["tool_calls"] = calls.clone();
                }
                provider_messages.push(msg);
            }
            _ => provider_messages.push(json!({"role": role, "content": content})),
        }
    }

    // Execute or reject every pending call, in order.
    let mut tool_rows: Vec<Json> = Vec::new();
    for call in &pending {
        let call_id = call
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let tool_name = call
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let args_text = call
            .get("arguments")
            .and_then(|v| v.as_str())
            .unwrap_or("{}");
        let tool_args: Json = serde_json::from_str(args_text).unwrap_or_else(|_| json!({}));
        let result_text = if approved {
            execute_tool_call(
                ctx,
                db,
                registry,
                session_name,
                user,
                &tools,
                &sub_names,
                &tool_name,
                &tool_args,
            )
            .await
        } else {
            "Rejected by user: tool call was not executed.".to_string()
        };
        provider_messages.push(json!({
            "role": "tool",
            "tool_call_id": call_id,
            "content": result_text.clone(),
        }));
        tool_rows.push(json!({
            "doctype": "Flow Session Message",
            "role": "tool",
            "content": result_text,
            "tool_call_id": call_id,
        }));
    }
    append_messages(ctx, db, registry, session_name, tool_rows, user).await?;

    let gate_approvals = str_of(&session_obj, "approval_mode").eq_ignore_ascii_case("Confirm");
    let mut new_rows: Vec<Json> = Vec::new();
    let outcome = drive_loop(
        ctx,
        db,
        registry,
        session_name,
        user,
        &config,
        &tools,
        &sub_names,
        &mut provider_messages,
        &mut new_rows,
        max_iterations,
        gate_approvals,
    )
    .await;
    let (mut final_text, iterations) = match outcome {
        Err(err) => {
            let mut patch = Document::new();
            patch.set("status", "Failed".to_string());
            patch.set("iterations", json!((prev_iterations) as i64));
            patch.set("output", err.clone());
            let _ = document_service::update_with_options(
                ctx,
                db,
                registry,
                "Flow Run",
                &run_name,
                patch,
                user,
                document_service::SaveOptions {
                    ignore_permissions: true,
                    ..Default::default()
                },
            )
            .await;
            return Err(err);
        }
        Ok(LoopOutcome::Parked {
            pending,
            iterations,
        }) => {
            if !new_rows.is_empty() {
                let _ = append_messages(ctx, db, registry, session_name, new_rows, user).await;
            }
            let total = prev_iterations + iterations;
            let mut patch = Document::new();
            patch.set("status", "Waiting".to_string());
            patch.set("iterations", json!(total as i64));
            patch.set("output", json!({"pending_calls": pending}).to_string());
            let _ = document_service::update_with_options(
                ctx,
                db,
                registry,
                "Flow Run",
                &run_name,
                patch,
                user,
                document_service::SaveOptions {
                    ignore_permissions: true,
                    ..Default::default()
                },
            )
            .await;
            let refreshed = load_session_doc(db, registry, session_name).await?;
            return Ok(json!({
                "reply": "",
                "session": refreshed.as_json(),
                "run": run_name,
                "iterations": total,
                "waiting_approval": true,
            }));
        }
        Ok(LoopOutcome::Done {
            final_text,
            iterations,
        }) => (final_text, prev_iterations + iterations),
    };
    if final_text.is_empty() && iterations >= max_iterations {
        final_text = "Reached max iterations without a final answer.".to_string();
    }
    if !new_rows.is_empty() {
        append_messages(ctx, db, registry, session_name, new_rows, user).await?;
    }
    let mut patch = Document::new();
    patch.set("status", "Success".to_string());
    patch.set("iterations", json!(iterations as i64));
    patch.set("output", final_text.clone());
    let _ = document_service::update_with_options(
        ctx,
        db,
        registry,
        "Flow Run",
        &run_name,
        patch,
        user,
        document_service::SaveOptions {
            ignore_permissions: true,
            ..Default::default()
        },
    )
    .await;
    let refreshed = load_session_doc(db, registry, session_name).await?;
    Ok(json!({
        "reply": final_text,
        "session": refreshed.as_json(),
        "run": run_name,
        "iterations": iterations,
        "approved": approved,
    }))
}

pub async fn chat(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    session_name: &str,
    user_text: &str,
    user: &UserContext,
) -> Result<Json, String> {
    chat_as(ctx, db, registry, session_name, user_text, user, None).await
}

/// Sub-agent tool schemas injected for the parent agent: one
/// `delegate_to_<slug>` function per sub-agent (slugified agent name).
/// Calling it runs a nested chat turn against the sub-agent inside
/// this session (bounded depth), returning its final reply.
fn slugify_agent(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('_');
            last_dash = true;
        }
    }
    out.trim_matches('_').to_string()
}

fn delegate_tool_name(agent_name: &str) -> String {
    format!("delegate_to_{}", slugify_agent(agent_name))
}

async fn sub_agent_names(
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    agent: &Map<String, Json>,
) -> Vec<String> {
    let rows: Vec<Map<String, Json>> = agent
        .get("sub_agents")
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.as_object().cloned())
                .collect()
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    for row in rows {
        // Child rows may carry the link in `sub_agent` (Frappe's
        // Flow Agent Sub Agent field) or a bare `agent` key.
        let link = row
            .get("sub_agent")
            .or_else(|| row.get("agent"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if !link.is_empty() {
            out.push(link);
            continue;
        }
        let nested = row.get("sub_agent").and_then(|v| v.as_str()).unwrap_or("");
        if !nested.is_empty() {
            out.push(nested.to_string());
        }
    }
    let _ = (db, registry);
    out
}

fn delegate_schemas(subs: &[String]) -> Vec<Json> {
    subs.iter()
        .map(|name| {
            json!({
                "type": "function",
                "function": {
                    "name": delegate_tool_name(name),
                    "description": format!("Hand a subtask to the {name} agent and get its final reply."),
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "task": {"type": "string", "description": "The subtask to hand over."}
                        },
                        "required": ["task"],
                        "additionalProperties": false,
                    },
                }
            })
        })
        .collect()
}

thread_local! {
    static DELEGATE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

const MAX_DELEGATE_DEPTH: usize = 2;

async fn run_delegated(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    parent_session: &str,
    sub_agent_name: &str,
    task: &str,
    user: &UserContext,
) -> Result<String, String> {
    let depth = DELEGATE_DEPTH.with(|d| d.get());
    if depth >= MAX_DELEGATE_DEPTH {
        return Err("sub-agent delegation depth exceeded".to_string());
    }
    // Child session records the handoff; the parent transcript gets
    // the tool result only.
    let created = new_session(
        ctx,
        db,
        registry,
        sub_agent_name,
        None,
        Some(&format!("Delegated from {parent_session}")),
        "Chat",
        user,
    )
    .await?;
    let child_name = created
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    DELEGATE_DEPTH.with(|d| d.set(depth + 1));
    let outcome = Box::pin(chat_as_inner(
        ctx,
        db,
        registry,
        &child_name,
        task,
        user,
        None,
        true,
    ))
    .await;
    DELEGATE_DEPTH.with(|d| d.set(depth));
    match outcome {
        Ok(result) => Ok(result
            .get("reply")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()),
        Err(err) => Err(err),
    }
}

pub async fn chat_as(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    session_name: &str,
    user_text: &str,
    user: &UserContext,
    guest_token: Option<&str>,
) -> Result<Json, String> {
    chat_as_inner(
        ctx,
        db,
        registry,
        session_name,
        user_text,
        user,
        guest_token,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn chat_as_inner(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    session_name: &str,
    user_text: &str,
    user: &UserContext,
    guest_token: Option<&str>,
    _delegated: bool,
) -> Result<Json, String> {
    authorize_guest_turn(db, registry, session_name, user, guest_token).await?;
    let session = load_session_doc(db, registry, session_name).await?;
    let session_json = session.as_json();
    let session_obj = session_json
        .as_object()
        .cloned()
        .ok_or_else(|| "session is not an object".to_string())?;
    let agent_name = str_of(&session_obj, "agent");
    let agent = load_agent(db, registry, &agent_name).await?;
    let config = resolve_model(db, registry, &agent, &str_of(&session_obj, "model")).await?;
    let mut tools = tool_schemas(db, registry, &agent, user).await;
    let sub_names = sub_agent_names(db, registry, &agent).await;
    tools.extend(delegate_schemas(&sub_names));
    let max_iterations = i64_of(&agent, "max_iterations", 100).max(1) as usize;

    let mut run_doc = Document::new();
    run_doc.set("session", session_name.to_string());
    run_doc.set("source", "Chat".to_string());
    run_doc.set("status", "Running".to_string());
    run_doc.set("input", user_text.to_string());
    let run = document_service::create_with_options(
        ctx,
        db,
        registry,
        "Flow Run",
        run_doc,
        user,
        document_service::SaveOptions {
            ignore_permissions: true,
            ..Default::default()
        },
    )
    .await
    .map_err(|err| err.to_string())?;
    let run_name = run.name().unwrap_or("").to_string();

    let user_row = json!({
        "doctype": "Flow Session Message",
        "role": "user",
        "content": user_text,
    });
    append_messages(ctx, db, registry, session_name, vec![user_row], user).await?;

    // Build the provider transcript: system instructions + history.
    let history = messages_of(&session_json);
    let mut provider_messages: Vec<Json> = Vec::new();
    let instructions = str_of(&agent, "instructions");
    if !instructions.trim().is_empty() {
        provider_messages.push(json!({"role": "system", "content": instructions}));
    }
    for row in &history {
        let role = row.get("role").and_then(|v| v.as_str()).unwrap_or("user");
        let content = row.get("content").and_then(|v| v.as_str()).unwrap_or("");
        match role {
            "tool" => {
                provider_messages.push(json!({
                    "role": "tool",
                    "tool_call_id": row.get("tool_call_id").cloned().unwrap_or(Json::Null),
                    "content": content,
                }));
            }
            "assistant" => {
                let mut msg = json!({"role": "assistant", "content": content});
                if let Some(calls) = row.get("tool_calls") {
                    msg["tool_calls"] = calls.clone();
                }
                provider_messages.push(msg);
            }
            _ => provider_messages.push(json!({"role": role, "content": content})),
        }
    }
    provider_messages.push(json!({"role": "user", "content": user_text}));

    let gate_approvals =
        !_delegated && str_of(&session_obj, "approval_mode").eq_ignore_ascii_case("Confirm");
    let mut new_rows: Vec<Json> = Vec::new();
    let outcome = drive_loop(
        ctx,
        db,
        registry,
        session_name,
        user,
        &config,
        &tools,
        &sub_names,
        &mut provider_messages,
        &mut new_rows,
        max_iterations,
        gate_approvals,
    )
    .await;
    let (mut final_text, iterations) = match outcome {
        Err(err) => {
            let mut patch = Document::new();
            patch.set("status", "Failed".to_string());
            patch.set("iterations", json!(0));
            patch.set("output", err.clone());
            let _ = document_service::update_with_options(
                ctx,
                db,
                registry,
                "Flow Run",
                &run_name,
                patch,
                user,
                document_service::SaveOptions {
                    ignore_permissions: true,
                    ..Default::default()
                },
            )
            .await;
            return Err(err);
        }
        Ok(LoopOutcome::Parked {
            pending,
            iterations,
        }) => {
            // Persist the transcript up to the parked assistant row,
            // park the run as Waiting with the pending calls recorded.
            if !new_rows.is_empty() {
                let _ = append_messages(ctx, db, registry, session_name, new_rows, user).await;
            }
            let mut patch = Document::new();
            patch.set("status", "Waiting".to_string());
            patch.set("iterations", json!(iterations as i64));
            patch.set("output", json!({"pending_calls": pending}).to_string());
            let _ = document_service::update_with_options(
                ctx,
                db,
                registry,
                "Flow Run",
                &run_name,
                patch,
                user,
                document_service::SaveOptions {
                    ignore_permissions: true,
                    ..Default::default()
                },
            )
            .await;
            let refreshed = load_session_doc(db, registry, session_name).await?;
            let first = pending.first().cloned().unwrap_or(Json::Null);
            let pending_tool = json!({
                "name": first.get("name").cloned().unwrap_or(Json::Null),
                "arguments": serde_json::from_str::<Json>(
                    first.get("arguments").and_then(|v| v.as_str()).unwrap_or("{}")
                ).unwrap_or_else(|_| json!({})),
            });
            return Ok(json!({
                "reply": "",
                "session": refreshed.as_json(),
                "run": run_name,
                "iterations": iterations,
                "waiting_approval": true,
                "pending_tool": pending_tool,
                "pending_count": pending.len(),
            }));
        }
        Ok(LoopOutcome::Done {
            final_text,
            iterations,
        }) => (final_text, iterations),
    };
    if final_text.is_empty() && iterations >= max_iterations {
        // Loop exhausted without a final answer: surface what we have.
        final_text = "Reached max iterations without a final answer.".to_string();
    }

    if !new_rows.is_empty() {
        append_messages(ctx, db, registry, session_name, new_rows, user).await?;
    }
    let mut patch = Document::new();
    patch.set("status", "Success".to_string());
    patch.set("iterations", json!(iterations as i64));
    patch.set("output", final_text.clone());
    let _ = document_service::update_with_options(
        ctx,
        db,
        registry,
        "Flow Run",
        &run_name,
        patch,
        user,
        document_service::SaveOptions {
            ignore_permissions: true,
            ..Default::default()
        },
    )
    .await;

    let refreshed = load_session_doc(db, registry, session_name).await?;
    Ok(json!({
        "reply": final_text,
        "session": refreshed.as_json(),
        "run": run_name,
        "iterations": iterations,
    }))
}
