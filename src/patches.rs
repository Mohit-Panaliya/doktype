//! Patches runner (Frappe `frappe/modules/patch_handler.py` subset):
//! one-shot data migrations declared in a `patches.txt`, tracked in
//! `tabPatch Log`.
//!
//! Doktype has no Python app modules, so a patch body resolves to the
//! sandbox instead of an importable module:
//!
//! * `execute:<js>` lines run the snippet as JS with the `frappe.db`
//!   bridge (Frappe `exec`s Python here; the bridge calls are the same).
//! * Dotted lines (`myapp.patches.v1_0.fix_todos`) run the `Server Script`
//!   with `script_type = "Patch"` and that method_name, which defines
//!   `execute()` (an API script of the same name also qualifies).
//!
//! File format mirrors Frappe: INI sections `[pre_model_sync]` /
//! `[post_model_sync]`, or the legacy flat list (all pre-model-sync).
//! Full-line `#` comments and blanks are ignored; a trailing comment
//! (`app.mod.patch #2`) is part of the patch identity, so editing it
//! forces a re-run — exactly as in Frappe. `finally:` entries are
//! deferred to the very end. Executed patches (a `Patch Log` row with
//! `skipped = 0`) never re-run; `skipped = 1` rows (failures under
//! skip-failing) are retried on the next run.
//!
//! Sources, in order: the `file:` task argument, `DOKTYPE_PATCHES_FILE`,
//! then `./patches.txt` if present. A directory source (or `./patches.d/`)
//! aggregates every `*.txt` inside in filename order — doktype's analogue
//! of Frappe's per-app patches.txt aggregation for a single binary. Boot
//! runs the files when any are
//! configured (opt out with `DOKTYPE_SKIP_PATCHES=1`); a failing patch
//! aborts boot unless `DOKTYPE_PATCHES_SKIP_FAILING=1`. Patches listed
//! in `DOKTYPE_NEVER_SKIP_PATCHES` (comma-separated dotted paths) always
//! abort, even under skip-failing (Frappe's `never_skip_patches` hook);
//! `execute:` snippets are never skipped.
//!
//! Rollback: Frappe wraps each patch in a DB transaction. Doktype bridge
//! writes commit individually, so rollback is snapshot-based and opt-in:
//! the CLI task's `rollback:1` and boot's `DOKTYPE_PATCHES_ROLLBACK=1`
//! snapshot the DB files before the run and restore them on failure.
//! Safe because the process exits right after a failed boot / task run
//! without reading the restored files again.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use loco_rs::{app::AppContext, Error, Result};
use sea_orm::{ConnectionTrait, DbBackend, Statement, Value as SqlValue};
use serde::Serialize;

use crate::{scripts, shared};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    PreModelSync,
    PostModelSync,
}

impl Phase {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "pre_model_sync" => Some(Self::PreModelSync),
            "post_model_sync" => Some(Self::PostModelSync),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::PreModelSync => "pre_model_sync",
            Self::PostModelSync => "post_model_sync",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchKind {
    /// Dotted path; body is the Patch Server Script of this method_name.
    Module(String),
    /// `execute:<code>` snippet (JS in doktype, Python in Frappe).
    Execute(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchEntry {
    /// Full patches.txt line (trimmed), minus any `finally:` prefix.
    /// This is the identity stored in Patch Log, so a trailing `#2`
    /// rerun marker makes the entry a new patch, as in Frappe.
    pub identity: String,
    pub kind: PatchKind,
    pub phase: Phase,
    pub deferred: bool,
}

/// Parse `patches.txt` content (INI sections or the legacy flat list).
/// Sections run pre-then-post regardless of file order (Frappe
/// `run_all`); entries before the first header count as pre-model-sync.
pub fn parse_patches_txt(content: &str) -> Vec<PatchEntry> {
    let mut pre: Vec<PatchEntry> = Vec::new();
    let mut post: Vec<PatchEntry> = Vec::new();
    let mut current = Phase::PreModelSync;
    let mut in_known_section = true;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            match Phase::parse(&line[1..line.len() - 1]) {
                Some(phase) => {
                    current = phase;
                    in_known_section = true;
                }
                None => in_known_section = false,
            }
            continue;
        }
        if !in_known_section {
            continue;
        }
        let (deferred, body) = match line.strip_prefix("finally:") {
            Some(rest) => (true, rest.trim()),
            None => (false, line),
        };
        let kind = match body.strip_prefix("execute:") {
            Some(code) => PatchKind::Execute(code.trim().to_string()),
            None => PatchKind::Module(body.split_whitespace().next().unwrap_or(body).to_string()),
        };
        let entry = PatchEntry {
            identity: body.to_string(),
            kind,
            phase: current,
            deferred,
        };
        match current {
            Phase::PreModelSync => pre.push(entry),
            Phase::PostModelSync => post.push(entry),
        }
    }
    pre.into_iter().chain(post).collect()
}

/// Frappe `should_never_skip`: `execute:` lines are always skippable;
/// module patches consult the never-skip set (first token of the line).
pub fn is_never_skip(entry: &PatchEntry, never_skip: &HashSet<String>) -> bool {
    match &entry.kind {
        PatchKind::Execute(_) => false,
        PatchKind::Module(path) => never_skip.contains(path),
    }
}

fn never_skip_env() -> HashSet<String> {
    std::env::var("DOKTYPE_NEVER_SKIP_PATCHES")
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RunReport {
    pub executed: Vec<String>,
    pub already_executed: usize,
    /// Patches that failed under skip-failing (logged `skipped = 1`).
    pub skipped_failed: Vec<String>,
}

fn txt_files_in_dir(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_file()
                        && path
                            .extension()
                            .map(|ext| ext.eq_ignore_ascii_case("txt"))
                            .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

/// The patches files to run: explicit path (file or directory of *.txt),
/// then `DOKTYPE_PATCHES_FILE` (same forms), then `./patches.d/*.txt`
/// when that directory exists, then `./patches.txt` when present.
pub fn resolve_patches_files(explicit: Option<&str>) -> Vec<PathBuf> {
    let chosen = explicit
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or_else(|| {
            std::env::var("DOKTYPE_PATCHES_FILE")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.trim().to_string())
        });
    if let Some(path) = chosen {
        let path = PathBuf::from(path);
        if path.is_dir() {
            return txt_files_in_dir(&path);
        }
        return vec![path];
    }
    let patches_d = Path::new("patches.d");
    if patches_d.is_dir() {
        let files = txt_files_in_dir(patches_d);
        if !files.is_empty() {
            return files;
        }
    }
    let local = Path::new("patches.txt");
    if local.is_file() {
        return vec![local.to_path_buf()];
    }
    Vec::new()
}

fn col_text(row: &sea_orm::QueryResult, column: &str) -> String {
    row.try_get::<Option<String>>("", column)
        .ok()
        .flatten()
        .unwrap_or_default()
}

async fn executed_set(ctx: &AppContext) -> std::result::Result<HashSet<String>, String> {
    let db = shared::turso_db(ctx).map_err(|err| err.to_string())?;
    let rows = db
        .connection()
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT \"patch\" FROM \"tabPatch Log\" WHERE COALESCE(\"skipped\", 0) = 0",
        ))
        .await
        .map_err(|err| format!("read Patch Log: {err}"))?;
    Ok(rows.iter().map(|row| col_text(row, "patch")).collect())
}

async fn log_patch(
    ctx: &AppContext,
    identity: &str,
    skipped: bool,
    traceback: &str,
) -> std::result::Result<(), String> {
    let db = shared::turso_db(ctx).map_err(|err| err.to_string())?;
    let now = crate::naming::now_str();
    db.connection()
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO \"tabPatch Log\" (\"name\", \"patch\", \"skipped\", \"traceback\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES (?, ?, ?, ?, 'Administrator', ?, ?, 'Administrator', 0, 0)",
            [
                SqlValue::String(Some(uuid::Uuid::new_v4().simple().to_string())),
                SqlValue::String(Some(identity.to_string())),
                SqlValue::Int(Some(if skipped { 1 } else { 0 })),
                SqlValue::String(Some(traceback.to_string())),
                SqlValue::String(Some(now.clone())),
                SqlValue::String(Some(now)),
            ],
        ))
        .await
        .map_err(|err| format!("write Patch Log: {err}"))?;
    Ok(())
}

/// Run parsed entries in order (pre, post, then `finally:` deferred).
/// The script store must already be loaded (`scripts::reload`).
pub async fn run_entries(
    ctx: &AppContext,
    entries: &[PatchEntry],
    skip_failing: bool,
) -> std::result::Result<RunReport, String> {
    let mut done = executed_set(ctx).await?;
    let never_skip = never_skip_env();
    let mut report = RunReport::default();

    let mut ordered: Vec<&PatchEntry> = entries.iter().filter(|e| !e.deferred).collect();
    ordered.extend(entries.iter().filter(|e| e.deferred));

    for entry in ordered {
        if done.contains(&entry.identity) {
            report.already_executed += 1;
            continue;
        }
        let started = std::time::Instant::now();
        let outcome = match &entry.kind {
            PatchKind::Module(path) => scripts::run_patch(ctx, path).map(|_| ()),
            PatchKind::Execute(code) => scripts::run_patch_snippet(ctx, code).map(|_| ()),
        };
        match outcome {
            Ok(()) => {
                log_patch(ctx, &entry.identity, false, "").await?;
                done.insert(entry.identity.clone());
                report.executed.push(entry.identity.clone());
                tracing::info!(
                    patch = %entry.identity,
                    phase = entry.phase.as_str(),
                    secs = started.elapsed().as_secs_f64(),
                    "patch executed"
                );
            }
            Err(err) => {
                let message = err.to_string();
                if skip_failing && !is_never_skip(entry, &never_skip) {
                    tracing::warn!(patch = %entry.identity, error = %message, "patch failed; skipped (skip-failing)");
                    log_patch(ctx, &entry.identity, true, &message).await?;
                    report.skipped_failed.push(entry.identity.clone());
                    continue;
                }
                return Err(format!("patch '{}' failed: {message}", entry.identity));
            }
        }
    }
    Ok(report)
}

/// Load and run patches files in order, merging their reports.
/// `phase` restricts to one section when set.
const DB_SIDECARS: [&str; 3] = ["-wal", "-log", "-shm"];

fn db_files(ctx: &AppContext) -> Result<(PathBuf, Vec<PathBuf>), String> {
    let db = shared::turso_db(ctx).map_err(|err| err.to_string())?;
    let main = PathBuf::from(db.path());
    if main.to_string_lossy() == ":memory:" {
        return Err("rollback requires a file-backed database".to_string());
    }
    let base = main.to_string_lossy().to_string();
    let mut files = vec![main.clone()];
    for suffix in DB_SIDECARS {
        files.push(PathBuf::from(format!("{base}{suffix}")));
    }
    Ok((main, files))
}

/// Snapshot the database files (main + sidecars) into a temp directory
/// for opt-in rollback. Caller must not read the DB after `restore_db`
/// in the same process (cached pages would be stale) — the CLI task
/// exits right after restoring.
pub async fn snapshot_db(ctx: &AppContext) -> Result<PathBuf, String> {
    let db = shared::turso_db(ctx).map_err(|err| err.to_string())?;
    db.cacheflush()
        .await
        .map_err(|err| format!("cacheflush failed: {err}"))?;
    let stamp = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
    let dir = std::env::temp_dir().join(format!(
        "doktype-patch-rollback-{}-{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    let (_main, files) = db_files(ctx)?;
    for (index, file) in files.iter().enumerate() {
        if file.is_file() {
            std::fs::copy(file, dir.join(index.to_string())).map_err(|err| err.to_string())?;
        }
    }
    Ok(dir)
}

pub fn restore_db(ctx: &AppContext, snapshot: &Path) -> Result<(), String> {
    let (_main, files) = db_files(ctx)?;
    for (index, file) in files.iter().enumerate() {
        let saved = snapshot.join(index.to_string());
        if saved.is_file() {
            std::fs::copy(&saved, file).map_err(|err| err.to_string())?;
        } else if file.is_file() {
            std::fs::remove_file(file).map_err(|err| err.to_string())?;
        }
    }
    Ok(())
}

pub fn cleanup_snapshot(snapshot: &Path) {
    let _ = std::fs::remove_dir_all(snapshot);
}

pub async fn run_files(
    ctx: &AppContext,
    files: &[PathBuf],
    skip_failing: bool,
    phase: Option<Phase>,
) -> std::result::Result<RunReport, String> {
    let mut merged = RunReport::default();
    for file in files {
        let content = std::fs::read_to_string(file)
            .map_err(|err| format!("read patches file {}: {err}", file.display()))?;
        let mut entries = parse_patches_txt(&content);
        if let Some(phase) = phase {
            entries.retain(|e| e.phase == phase);
        }
        let report = run_entries(ctx, &entries, skip_failing).await?;
        merged.executed.extend(report.executed);
        merged.already_executed += report.already_executed;
        merged.skipped_failed.extend(report.skipped_failed);
    }
    Ok(merged)
}

fn env_flag(name: &str) -> bool {
    matches!(
        std::env::var(name).as_deref(),
        Ok("1" | "true" | "yes" | "on")
    )
}

/// Boot hook: run the configured patches.txt once (registry sync has
/// already happened in the initializer, so `pre_model_sync` runs
/// immediately before `post_model_sync` rather than straddling a
/// schema sync — doktype schemas are data, sync is idempotent DDL).
pub async fn run_at_boot(ctx: &AppContext) -> Result<()> {
    if env_flag("DOKTYPE_SKIP_PATCHES") {
        return Ok(());
    }
    let files = resolve_patches_files(None);
    if files.is_empty() {
        return Ok(());
    }
    let skip_failing = env_flag("DOKTYPE_PATCHES_SKIP_FAILING");
    let rollback = env_flag("DOKTYPE_PATCHES_ROLLBACK");
    let snapshot = if rollback {
        match snapshot_db(ctx).await {
            Ok(dir) => Some(dir),
            Err(err) => {
                return Err(Error::Message(format!(
                    "patch rollback snapshot failed: {err}"
                )))
            }
        }
    } else {
        None
    };
    match run_files(ctx, &files, skip_failing, None).await {
        Ok(report) => {
            if let Some(dir) = &snapshot {
                cleanup_snapshot(dir);
            }
            tracing::info!(
                files = files.len(),
                executed = report.executed.len(),
                already = report.already_executed,
                skipped_failed = report.skipped_failed.len(),
                "patches run at boot"
            );
            Ok(())
        }
        Err(message) => {
            let restored_note = match &snapshot {
                Some(dir) => {
                    let note = match restore_db(ctx, dir) {
                        Ok(()) => " (rolled back to pre-boot snapshot)",
                        Err(err) => {
                            return Err(Error::Message(format!(
                                "patches failed: {message}; rollback restore ALSO failed: {err}"
                            )))
                        }
                    };
                    cleanup_snapshot(dir);
                    note
                }
                None => "",
            };
            Err(Error::Message(format!(
                "patches from {} failed: {message}{restored_note}",
                files
                    .first()
                    .map(|f| f.display().to_string())
                    .unwrap_or_default()
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ini_sections_pre_then_post() {
        let entries = parse_patches_txt(
            "[post_model_sync]\napp.patches.post_one\n\n[pre_model_sync]\napp.patches.pre_one\napp.patches.pre_two #2\n",
        );
        let identities: Vec<&str> = entries.iter().map(|e| e.identity.as_str()).collect();
        assert_eq!(
            identities,
            [
                "app.patches.pre_one",
                "app.patches.pre_two #2",
                "app.patches.post_one"
            ]
        );
        assert_eq!(entries[0].phase, Phase::PreModelSync);
        assert_eq!(entries[2].phase, Phase::PostModelSync);
    }

    #[test]
    fn parses_legacy_flat_list_as_pre() {
        let entries =
            parse_patches_txt("# comment\n\napp.mod.one\nexecute:frappe.db.set_value('X', 'y')\n");
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|e| e.phase == Phase::PreModelSync));
        assert_eq!(
            entries[1].kind,
            PatchKind::Execute("frappe.db.set_value('X', 'y')".to_string())
        );
    }

    #[test]
    fn finally_is_deferred_and_stripped_from_identity() {
        let entries = parse_patches_txt(
            "[pre_model_sync]\nfinally:app.mod.last\napp.mod.first\nfinally:execute:1\n",
        );
        let first = entries
            .iter()
            .find(|e| e.identity == "app.mod.last")
            .unwrap();
        assert!(first.deferred);
        assert!(!entries[1].deferred);
        let fin_exec = entries.iter().find(|e| e.identity == "execute:1").unwrap();
        assert!(fin_exec.deferred);
        assert_eq!(fin_exec.kind, PatchKind::Execute("1".to_string()));
    }

    #[test]
    fn module_path_is_first_token_trailing_comment_kept_in_identity() {
        let entries = parse_patches_txt("app.mod.patch #01-07-2025 re-run-patch\n");
        assert_eq!(
            entries[0].identity,
            "app.mod.patch #01-07-2025 re-run-patch"
        );
        assert_eq!(
            entries[0].kind,
            PatchKind::Module("app.mod.patch".to_string())
        );
    }

    #[test]
    fn never_skip_rules() {
        let never: HashSet<String> = ["app.mod.critical".to_string()].into_iter().collect();
        let critical = parse_patches_txt("app.mod.critical #2\n")[0].clone();
        assert!(is_never_skip(&critical, &never));
        let snippet = parse_patches_txt("execute:boom()\n")[0].clone();
        assert!(!is_never_skip(&snippet, &never));
        let ordinary = parse_patches_txt("app.mod.other\n")[0].clone();
        assert!(!is_never_skip(&ordinary, &never));
    }
}
