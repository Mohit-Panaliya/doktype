//! Full-variant developer services: a small process supervisor driven from the
//! Desk UI, so long-running commands (dev servers, watchers, worker loops) can
//! be started and stopped without a terminal.
//!
//! Restricted to Administrator / System Manager. Spawning shell commands is
//! powerful by design; set `DOKTYPE_PROCESS_CONTROL=0` to disable the endpoints
//! entirely on a deployment that should not allow it.

use std::{
    collections::{HashMap, VecDeque},
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
};

use axum::http::StatusCode;
use chrono::Local;
use loco_rs::{controller::ErrorDetail, prelude::*};
use serde::Deserialize;
use serde_json::{json, Value as JsonValue};

use crate::{authz, permissions::UserContext};

const MAX_LOG_LINES: usize = 2000;

fn forbidden(message: impl Into<String>) -> Error {
    Error::CustomError(StatusCode::FORBIDDEN, ErrorDetail::with_reason(message))
}

fn is_admin(user: &UserContext) -> bool {
    user.is_admin() || user.has_role("System Manager")
}

fn control_enabled() -> bool {
    std::env::var("DOKTYPE_PROCESS_CONTROL")
        .map(|v| {
            !matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off"
            )
        })
        .unwrap_or(true)
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<VecDeque<String>>>);

impl LogBuffer {
    fn push(&self, line: String) {
        let mut lines = self.0.lock().unwrap();
        if lines.len() >= MAX_LOG_LINES {
            lines.pop_front();
        }
        lines.push_back(line);
    }

    fn tail(&self, limit: usize) -> Vec<String> {
        let lines = self.0.lock().unwrap();
        let skip = lines.len().saturating_sub(limit);
        lines.iter().skip(skip).cloned().collect()
    }
}

struct Managed {
    id: String,
    command: String,
    cwd: String,
    started_at: String,
    child: Child,
    exit_code: Option<i32>,
    logs: LogBuffer,
}

/// In-memory supervisor. Lives in Loco's shared store for the process
/// lifetime; intentional: dev processes should not outlive the server.
#[derive(Clone, Default)]
pub struct ProcessManager {
    inner: Arc<Mutex<HashMap<String, Managed>>>,
}

impl ProcessManager {
    pub fn new() -> Self {
        Self::default()
    }

    fn start(&self, id: String, command: &str, cwd: &str) -> Result<String, String> {
        if command.trim().is_empty() {
            return Err("command must not be empty".into());
        }
        if command.len() > 4096 {
            return Err("command is too long".into());
        }
        let cwd_path = std::path::Path::new(cwd);
        if !cwd_path.is_dir() {
            return Err(format!("working directory '{cwd}' does not exist"));
        }

        let mut managed = self.inner.lock().unwrap();
        if let Some(existing) = managed.get_mut(&id) {
            if existing.child.try_wait().ok().flatten().is_none() {
                return Err(format!("process '{id}' is already running"));
            }
            existing.exit_code = existing
                .child
                .try_wait()
                .ok()
                .flatten()
                .and_then(|s| s.code());
        }

        let mut cmd = shell_command(command);
        let mut child = cmd
            .current_dir(cwd_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("spawn '{command}': {err}"))?;

        let logs = LogBuffer::default();
        if let Some(stdout) = child.stdout.take() {
            pump_stream(stdout, logs.clone());
        }
        if let Some(stderr) = child.stderr.take() {
            pump_stream(stderr, logs.clone());
        }

        managed.insert(
            id.clone(),
            Managed {
                id: id.clone(),
                command: command.to_string(),
                cwd: cwd.to_string(),
                started_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                child,
                exit_code: None,
                logs,
            },
        );
        Ok(id)
    }

    fn stop(&self, id: &str) -> Result<(), String> {
        let mut managed = self.inner.lock().unwrap();
        let entry = managed
            .get_mut(id)
            .ok_or_else(|| format!("no process '{id}'"))?;
        if entry.child.try_wait().ok().flatten().is_some() {
            return Ok(());
        }
        terminate(&mut entry.child);
        if let Ok(status) = entry.child.wait() {
            entry.exit_code = status.code();
        }
        Ok(())
    }

    fn remove(&self, id: &str) -> Result<(), String> {
        self.stop(id).ok();
        self.inner.lock().unwrap().remove(id);
        Ok(())
    }

    /// (tracked, running) — for the health endpoint.
    pub fn summary(&self) -> (usize, usize) {
        let mut managed = self.inner.lock().unwrap();
        let total = managed.len();
        let mut running = 0;
        for entry in managed.values_mut() {
            if matches!(entry.child.try_wait(), Ok(None)) {
                running += 1;
            }
        }
        (total, running)
    }

    fn list(&self) -> Vec<JsonValue> {
        let mut managed = self.inner.lock().unwrap();
        managed
            .values_mut()
            .map(|entry| {
                let status = match entry.child.try_wait() {
                    Ok(Some(status)) => {
                        entry.exit_code = status.code();
                        "exited"
                    }
                    Ok(None) => "running",
                    Err(_) => "unknown",
                };
                json!({
                    "id": entry.id,
                    "command": entry.command,
                    "cwd": entry.cwd,
                    "pid": entry.child.id(),
                    "status": status,
                    "exit_code": entry.exit_code,
                    "started_at": entry.started_at,
                    "log_lines": entry.logs.0.lock().unwrap().len(),
                })
            })
            .collect()
    }

    fn logs(&self, id: &str, lines: usize) -> Option<Vec<String>> {
        let managed = self.inner.lock().unwrap();
        managed
            .get(id)
            .map(|entry| entry.logs.tail(lines.clamp(1, MAX_LOG_LINES)))
    }

    /// Best-effort cleanup when the server exits so dev processes do not leak.
    pub fn shutdown(&self) {
        let ids: Vec<String> = self.inner.lock().unwrap().keys().cloned().collect();
        for id in ids {
            let _ = self.stop(&id);
        }
    }
}

fn pump_stream<R: std::io::Read + Send + 'static>(stream: R, logs: LogBuffer) {
    std::thread::spawn(move || {
        for line in BufReader::new(stream).lines() {
            match line {
                Ok(line) => logs.push(line),
                Err(_) => break,
            }
        }
    });
}

#[cfg(windows)]
fn shell_command(command: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut cmd = Command::new("cmd");
    // raw_arg skips Rust's quote-escaping, which otherwise leaks stray quotes
    // into commands that already contain them (e.g. `node -e "..."`).
    cmd.arg("/C").raw_arg(command);
    cmd
}

#[cfg(not(windows))]
fn shell_command(command: &str) -> Command {
    let mut cmd = Command::new("sh");
    cmd.args(["-c", command]);
    cmd
}

fn terminate(child: &mut Child) {
    #[cfg(windows)]
    {
        // `Child::kill` only ends cmd.exe; taskkill takes the whole tree down.
        let _ = Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = child.kill();
    }
}

#[derive(Deserialize)]
struct StartRequest {
    command: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

fn manager(ctx: &AppContext) -> Result<ProcessManager> {
    ctx.shared_store
        .get::<ProcessManager>()
        .ok_or_else(|| Error::Message("process manager not initialized".into()))
}

async fn gate(ctx: &AppContext, user: &UserContext) -> Result<()> {
    if !control_enabled() {
        return Err(forbidden(
            "Process control is disabled (DOKTYPE_PROCESS_CONTROL=0)",
        ));
    }
    if !is_admin(user) {
        return Err(forbidden(
            "Only Administrator or System Manager can control processes",
        ));
    }
    if !crate::feature_flags::enabled(ctx, "process_supervisor").await {
        return Err(forbidden(
            "Process supervisor is disabled — enable it in Settings → Feature flags \
             (off by default in the lite edition)",
        ));
    }
    Ok(())
}

async fn list_processes(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    gate(&ctx, &user).await?;
    format::json(json!({ "data": manager(&ctx)?.list() }))
}

async fn start_process(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
    Json(body): Json<StartRequest>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    gate(&ctx, &user).await?;
    let prefix = std::env::var("DOKTYPE_WORKDIR")
        .ok()
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| {
            std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| ".".into())
        });
    let cwd = body.cwd.unwrap_or(prefix);
    let id = body
        .name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("proc-{}", &uuid::Uuid::new_v4().simple().to_string()[..6]));
    if id.len() > 64
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return bad_request("name must be 1-64 characters of letters, digits, '-' or '_'");
    }

    let id = match manager(&ctx)?.start(id, &body.command, &cwd) {
        Ok(id) => id,
        Err(message) => return bad_request(message),
    };
    format::json(json!({ "data": { "id": id, "status": "running" } }))
}

async fn stop_process(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
    Path(id): Path<String>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    gate(&ctx, &user).await?;
    if let Err(message) = manager(&ctx)?.stop(&id) {
        return bad_request(message);
    }
    format::json(json!({ "data": { "id": id, "status": "stopped" } }))
}

async fn remove_process(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
    Path(id): Path<String>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    gate(&ctx, &user).await?;
    if let Err(message) = manager(&ctx)?.remove(&id) {
        return bad_request(message);
    }
    format::json(json!({ "data": { "id": id, "deleted": true } }))
}

async fn process_logs(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
    Path(id): Path<String>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    gate(&ctx, &user).await?;
    let lines = query
        .get("lines")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(200);
    match manager(&ctx)?.logs(&id, lines) {
        Some(lines) => format::json(json!({ "data": { "id": id, "lines": lines } })),
        None => Err(Error::NotFound),
    }
}

fn add_routes(routes: Routes) -> Routes {
    routes
        .add("/processes", get(list_processes).post(start_process))
        .add("/processes/{id}", delete(remove_process))
        .add("/processes/{id}/stop", post(stop_process))
        .add("/processes/{id}/logs", get(process_logs))
}

pub fn routes() -> Routes {
    add_routes(Routes::new().prefix("/api/dev"))
}

pub fn admin_routes() -> Routes {
    add_routes(Routes::new().prefix("/admin/api/dev"))
}
