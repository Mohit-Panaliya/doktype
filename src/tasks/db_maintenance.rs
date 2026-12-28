use std::io::Read;
use std::path::{Path, PathBuf};

use loco_rs::prelude::*;
use sea_orm::{ConnectionTrait, DbBackend, Statement};

use crate::{shared, turso_db::TursoDb};

const SIDECARS: [&str; 3] = ["-wal", "-log", "-shm"];

fn db(app_context: &AppContext) -> Result<TursoDb> {
    shared::turso_db(app_context)
}

fn human(bytes: u64) -> String {
    match bytes {
        b if b >= 1024 * 1024 => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
        b if b >= 1024 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{b} B"),
    }
}

pub struct BackupOutcome {
    pub path: PathBuf,
    pub bytes: u64,
    pub encrypted: bool,
}

/// Snapshot the database to `dest` (plus MVCC sidecars): flush, copy, and
/// seal with the backup-encryption key when one is configured. Shared by
/// the `db:backup` task and the scheduled `doktype.db.backup` job.
/// Refuses to overwrite an existing destination.
pub async fn backup_to(
    ctx: &AppContext,
    dest: &Path,
) -> std::result::Result<BackupOutcome, String> {
    let db = db(ctx).map_err(|err| err.to_string())?;
    let src = db.path();
    if src == ":memory:" {
        return Err("cannot back up an in-memory database".to_string());
    }
    let src_path = Path::new(&src);
    if !src_path.is_file() {
        return Err(format!("database file '{src}' not found"));
    }
    if dest.exists() {
        return Err(format!(
            "refusing to overwrite existing '{}'",
            dest.display()
        ));
    }
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
    }
    db.cacheflush()
        .await
        .map_err(|err| format!("cacheflush failed: {err}"))?;
    let encrypted = crate::password_crypto::backup_encryption_enabled();
    if encrypted {
        let plain = std::fs::read(src_path).map_err(|err| err.to_string())?;
        let sealed = crate::password_crypto::encrypt_backup(&plain)
            .ok_or_else(|| "backup encryption key vanished".to_string())?;
        std::fs::write(dest, &sealed).map_err(|err| err.to_string())?;
    } else {
        std::fs::copy(src_path, dest).map_err(|err| err.to_string())?;
    }
    let mut total = std::fs::metadata(dest)
        .map_err(|err| err.to_string())?
        .len();
    let src_str = src_path.to_string_lossy();
    let dest_str = dest.to_string_lossy();
    for suffix in SIDECARS {
        let from = PathBuf::from(format!("{src_str}{suffix}"));
        if !from.is_file() {
            continue;
        }
        let too = PathBuf::from(format!("{dest_str}{suffix}"));
        std::fs::copy(&from, &too).map_err(|err| err.to_string())?;
        total += std::fs::metadata(&too)
            .map_err(|err| err.to_string())?
            .len();
    }
    Ok(BackupOutcome {
        path: dest.to_path_buf(),
        bytes: total,
        encrypted,
    })
}

pub struct DbBackup;
#[async_trait]
impl Task for DbBackup {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "db:backup".to_string(),
            detail: "Flush the Turso database and copy it (plus MVCC sidecar files) to a snapshot path. Run the server against the snapshot to restore. Refuses to overwrite an existing file.\nUsage:\ncargo run task db:backup to:backups/2026-12-01.db".to_string(),
        }
    }

    async fn run(&self, app_context: &AppContext, vars: &task::Vars) -> Result<()> {
        let to = vars
            .cli_arg("to")
            .map_err(|_| Error::string("to is mandatory (e.g. to:backups/snapshot.db)"))?;
        let dest = PathBuf::from(&to);
        let outcome = backup_to(app_context, &dest)
            .await
            .map_err(Error::Message)?;
        if outcome.encrypted {
            println!("backup: {} (encrypted)", dest.display());
        } else {
            println!("backup: {} ({})", dest.display(), human(outcome.bytes));
        }
        // Sidecar copies are included in outcome.bytes (best effort list).
        println!(
            "backup: done, {} in total. Point DOKTYPE_DB at '{}' to restore.",
            human(outcome.bytes),
            dest.display()
        );
        Ok(())
    }
}

pub struct DbCheckpoint;
#[async_trait]
impl Task for DbCheckpoint {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "db:checkpoint".to_string(),
            detail: "Flush dirty pages to the database file and try to truncate the WAL.\nUsage:\ncargo run task db:checkpoint".to_string(),
        }
    }

    async fn run(&self, app_context: &AppContext, _vars: &task::Vars) -> Result<()> {
        let db = db(app_context)?;
        let mode = db
            .connection()
            .journal_mode()
            .await
            .map_err(|err| Error::string(&format!("journal_mode failed: {err}")))?;
        println!("checkpoint: journal_mode is {mode}");
        db.cacheflush()
            .await
            .map_err(|err| Error::string(&format!("cacheflush failed: {err}")))?;
        println!("checkpoint: dirty pages flushed");
        match db
            .connection()
            .execute_unprepared("PRAGMA wal_checkpoint(TRUNCATE)")
            .await
        {
            Ok(_) => println!("checkpoint: WAL truncated"),
            Err(err) => println!("checkpoint: WAL truncation skipped ({err})"),
        }
        Ok(())
    }
}

pub struct DbVacuum;
#[async_trait]
impl Task for DbVacuum {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "db:vacuum".to_string(),
            detail: "Rebuild the database file to reclaim free pages (VACUUM). Restart the server afterwards.\nUsage:\ncargo run task db:vacuum".to_string(),
        }
    }

    async fn run(&self, app_context: &AppContext, _vars: &task::Vars) -> Result<()> {
        if std::env::var("DOKTYPE_DB_EXPERIMENTAL_VACUUM").as_deref() != Ok("1") {
            return Err(Error::string(
                "VACUUM is an experimental Turso feature; rerun with DOKTYPE_DB_EXPERIMENTAL_VACUUM=1",
            ));
        }
        let db = db(app_context)?;
        let path = db.path();
        let before = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        db.connection()
            .execute_unprepared("VACUUM")
            .await
            .map_err(|err| {
                Error::string(&format!(
                    "VACUUM failed ({err}); stop the server first, or take a db:backup and restore into a fresh file"
                ))
            })?;
        db.cacheflush()
            .await
            .map_err(|err| Error::string(&format!("cacheflush failed: {err}")))?;
        let after = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        println!(
            "vacuum: {path} {} -> {} (restart the server to pick up the rebuild)",
            human(before),
            human(after)
        );
        Ok(())
    }
}

fn flag(vars: &task::Vars, key: &str) -> bool {
    vars.cli_arg(key)
        .map(|value| matches!(value.trim(), "1" | "true" | "yes"))
        .unwrap_or(false)
}

/// `bench --site S console` equivalent: run SQL against the running database
/// without starting the HTTP server.
pub struct DbConsole;
#[async_trait]
impl Task for DbConsole {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "db:console".to_string(),
            detail: "Execute SQL against the Turso database. Pass sql:'SELECT ...' or pipe statements on stdin; each ';'-separated statement is run in order.\nUsage:\ncargo run task db:console sql:'SELECT name FROM tabNote LIMIT 5'".to_string(),
        }
    }

    async fn run(&self, app_context: &AppContext, vars: &task::Vars) -> Result<()> {
        let sql = match vars.cli_arg("sql") {
            Ok(sql) => sql.to_string(),
            Err(_) => {
                let mut buffer = String::new();
                std::io::stdin()
                    .read_to_string(&mut buffer)
                    .map_err(|err| Error::string(&format!("cannot read stdin: {err}")))?;
                buffer
            }
        };
        let statements = split_statements(&sql);
        if statements.is_empty() {
            return Err(Error::string("no SQL statements provided"));
        }
        let db = db(app_context)?;
        let conn = db.connection();
        for statement in statements {
            let keyword = statement
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_uppercase();
            let reads = matches!(
                keyword.as_str(),
                "SELECT" | "WITH" | "PRAGMA" | "EXPLAIN" | "VALUES"
            );
            if reads {
                let rows = conn
                    .query_all_raw(Statement::from_string(DbBackend::Sqlite, statement.clone()))
                    .await
                    .map_err(|err| Error::string(&format!("query failed: {err}")))?;
                let columns = rows
                    .first()
                    .map(|row| row.column_names())
                    .unwrap_or_default();
                if !columns.is_empty() {
                    println!("{}", columns.join("\t"));
                }
                for row in &rows {
                    let cells: Vec<String> =
                        (0..columns.len()).map(|index| cell(row, index)).collect();
                    println!("{}", cells.join("\t"));
                }
                println!(
                    "({} row{})",
                    rows.len(),
                    if rows.len() == 1 { "" } else { "s" }
                );
            } else {
                let result = conn
                    .execute_unprepared(&statement)
                    .await
                    .map_err(|err| Error::string(&format!("statement failed: {err}")))?;
                println!("ok ({} rows affected)", result.rows_affected());
            }
        }
        Ok(())
    }
}

fn cell(row: &sea_orm::QueryResult, index: usize) -> String {
    // Probe each SQL type and only commit when it actually decoded: a
    // mismatch surfaces as Ok(None), and NULL fails every type.
    if let Ok(Some(number)) = row.try_get_by_index::<Option<i64>>(index) {
        return number.to_string();
    }
    if let Ok(Some(number)) = row.try_get_by_index::<Option<f64>>(index) {
        return number.to_string();
    }
    match row.try_get_by_index::<Option<String>>(index) {
        Ok(Some(text)) => text,
        _ => "NULL".to_string(),
    }
}

/// Split SQL on `;` outside of quotes so piped multi-statement scripts work.
fn split_statements(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in sql.chars() {
        match quote {
            Some(q) => {
                current.push(ch);
                if ch == q {
                    quote = None;
                }
            }
            None => {
                if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                    current.push(ch);
                } else if ch == ';' {
                    let trimmed = current.trim();
                    if !trimmed.is_empty() && !trimmed.starts_with("--") {
                        out.push(trimmed.to_string());
                    }
                    current.clear();
                } else {
                    current.push(ch);
                }
            }
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
    out
}

/// `bench restore`: copy a db:backup snapshot (main file + MVCC sidecars) into
/// place. Refuses to overwrite a live database unless force:1 is given.
pub struct DbRestore;
#[async_trait]
impl Task for DbRestore {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "db:restore".to_string(),
            detail: "Restore a db:backup snapshot. Copies the snapshot and its sidecar files to the target path, replacing it when force:1. Stop the server before restoring over DOKTYPE_DB.\nUsage:\ncargo run task db:restore from:backups/2026-12-01.db to:target/doktype.db force:1".to_string(),
        }
    }

    async fn run(&self, app_context: &AppContext, vars: &task::Vars) -> Result<()> {
        let from = vars
            .cli_arg("from")
            .map_err(|_| Error::string("from is mandatory (e.g. from:backups/snapshot.db)"))?;
        let from_path = PathBuf::from(&from);
        if !from_path.is_file() {
            return Err(Error::string(&format!("snapshot '{from}' not found")));
        }
        let db = db(app_context)?;
        let active = db.path();
        let to = vars
            .cli_arg("to")
            .map(str::to_string)
            .unwrap_or_else(|_| active.clone());
        let to_path = PathBuf::from(&to);
        let force = flag(vars, "force");

        if to_path.exists() {
            if !force {
                return Err(Error::string(&format!(
                    "refusing to overwrite '{}' (pass force:1)",
                    to_path.display()
                )));
            }
            std::fs::remove_file(&to_path)?;
            let to_str = to_path.to_string_lossy();
            for suffix in SIDECARS {
                let sidecar = PathBuf::from(format!("{to_str}{suffix}"));
                if sidecar.exists() {
                    std::fs::remove_file(&sidecar)?;
                }
            }
        }
        if let Some(parent) = to_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }

        let snapshot = std::fs::read(&from_path)?;
        if crate::password_crypto::is_encrypted_backup(&snapshot) {
            let plain = crate::password_crypto::decrypt_backup(&snapshot)
                .map_err(|err| Error::string(&format!("restore: {err}")))?;
            std::fs::write(&to_path, &plain)?;
            println!("restore: decrypted encrypted backup");
        } else {
            std::fs::write(&to_path, &snapshot)?;
        }
        let mut total = std::fs::metadata(&to_path)?.len();
        println!("restore: {} ({})", to_path.display(), human(total));
        let from_str = from_path.to_string_lossy();
        let to_str = to_path.to_string_lossy();
        for suffix in SIDECARS {
            let sidecar_from = PathBuf::from(format!("{from_str}{suffix}"));
            if !sidecar_from.is_file() {
                continue;
            }
            let sidecar_to = PathBuf::from(format!("{to_str}{suffix}"));
            std::fs::copy(&sidecar_from, &sidecar_to)?;
            let size = std::fs::metadata(&sidecar_to)?.len();
            total += size;
            println!("restore: {} ({})", sidecar_to.display(), human(size));
        }
        if to == active {
            println!(
                "restore: done, {} in total. Restart the server to use it.",
                human(total)
            );
        } else {
            println!(
                "restore: done, {} in total. Point DOKTYPE_DB at '{}' to use it.",
                human(total),
                to_path.display()
            );
        }
        Ok(())
    }
}
