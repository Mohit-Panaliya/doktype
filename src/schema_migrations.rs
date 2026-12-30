use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use loco_rs::{app::AppContext, prelude::*};
use sea_orm::{ConnectionTrait, DbBackend, QueryResult, Statement, Value};
use serde_json::{json, Value as Json};

use crate::{doctype::quote_ident, error::EngineError, shared, turso_db::TursoDb};

const BATCH: usize = 500;
const BATCH_PAUSE_MS: u64 = 15;

static BACKFILLING: AtomicBool = AtomicBool::new(false);

/// Path of the database whose schema-meta tables `ensure_meta` already
/// created in this process. `sync_types` runs per DocType per registry
/// load, so the three CREATEs must not repeat hundreds of times.
static META_READY_PATH: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn now() -> String {
    chrono::Utc::now()
        .naive_utc()
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

fn sea(err: sea_orm::DbErr) -> EngineError {
    EngineError::from(err)
}

/// Column type drift detected while syncing a DocType's physical table.
pub struct ColumnTypeChange {
    pub fieldname: String,
    pub from_type: String,
    pub to_type: String,
}

pub async fn ensure_meta(db: &TursoDb) -> Result<()> {
    let path = db.path();
    {
        let ready = META_READY_PATH.lock().unwrap();
        if ready.as_deref() == Some(path.as_str()) {
            return Ok(());
        }
    }
    for statement in [
        "CREATE TABLE IF NOT EXISTS \"__doktype_schema_type\" (\
           \"doctype\" TEXT NOT NULL, \"fieldname\" TEXT NOT NULL, \
           \"sql_type\" TEXT NOT NULL, \"declared_type\" TEXT NOT NULL DEFAULT '', \
           \"updated\" TEXT NOT NULL, PRIMARY KEY (\"doctype\", \"fieldname\"))",
        "CREATE TABLE IF NOT EXISTS \"__doktype_schema_migration\" (\
           \"id\" INTEGER PRIMARY KEY AUTOINCREMENT, \"doctype\" TEXT NOT NULL, \
           \"table_name\" TEXT NOT NULL, \"fieldname\" TEXT NOT NULL, \
           \"from_type\" TEXT NOT NULL, \"to_type\" TEXT NOT NULL, \
           \"status\" TEXT NOT NULL DEFAULT 'pending', \
           \"rows_total\" INTEGER NOT NULL DEFAULT 0, \"rows_done\" INTEGER NOT NULL DEFAULT 0, \
           \"error\" TEXT, \"created\" TEXT NOT NULL, \"updated\" TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS \"__doktype_schema_migration_status\" \
           ON \"__doktype_schema_migration\" (\"status\")",
    ] {
        db.connection()
            .execute_unprepared(statement)
            .await
            .map_err(|err| Error::Message(format!("schema migration bootstrap: {err}")))?;
    }
    *META_READY_PATH.lock().unwrap() = Some(path);
    Ok(())
}

/// Compares the DocType's desired SQL types with the last known desired types.
/// Only real metadata edits create migration rows, so restarts stay quiet even
/// though SQLite's declared column type never changes in place.
pub async fn sync_types(
    db: &TursoDb,
    doctype: &str,
    table: &str,
    desired: &[(String, String)],
    declared: &HashMap<String, String>,
) -> std::result::Result<Vec<ColumnTypeChange>, EngineError> {
    ensure_meta(db)
        .await
        .map_err(|err| EngineError::Validation(err.to_string()))?;
    let conn = db.connection();

    let rows = conn
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"fieldname\", \"sql_type\", \"declared_type\" FROM \"__doktype_schema_type\" WHERE \"doctype\" = ?",
            [Value::String(Some(doctype.to_string()))],
        ))
        .await
        .map_err(sea)?;
    // (desired sql_type, declared type recorded at last sync)
    let mut stored: HashMap<String, (String, String)> = HashMap::new();
    for row in rows {
        if let (Ok(name), Ok(sql)) = (
            row.try_get::<String>("", "fieldname"),
            row.try_get::<String>("", "sql_type"),
        ) {
            let declared = row
                .try_get::<String>("", "declared_type")
                .unwrap_or_default();
            stored.insert(name, (sql, declared));
        }
    }

    let timestamp = now();
    let mut changes = Vec::new();
    let mut seen: HashMap<String, ()> = HashMap::new();
    for (fieldname, sql_type) in desired {
        seen.insert(fieldname.clone(), ());
        let declared_type = declared.get(fieldname).cloned().unwrap_or_default();
        match stored.remove(fieldname) {
            None => {
                conn.execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT INTO \"__doktype_schema_type\" (\"doctype\", \"fieldname\", \"sql_type\", \"declared_type\", \"updated\") \
                     VALUES (?, ?, ?, ?, ?)",
                    [
                        Value::String(Some(doctype.to_string())),
                        Value::String(Some(fieldname.clone())),
                        Value::String(Some(sql_type.clone())),
                        Value::String(Some(declared_type)),
                        Value::String(Some(timestamp.clone())),
                    ],
                ))
                .await
                .map_err(sea)?;
            }
            Some((previous, _previous_declared)) if &previous != sql_type => {
                conn.execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT INTO \"__doktype_schema_migration\" \
                       (\"doctype\", \"table_name\", \"fieldname\", \"from_type\", \"to_type\", \
                        \"status\", \"rows_total\", \"rows_done\", \"error\", \"created\", \"updated\") \
                     VALUES (?, ?, ?, ?, ?, 'pending', 0, 0, NULL, ?, ?)",
                    [
                        Value::String(Some(doctype.to_string())),
                        Value::String(Some(table.to_string())),
                        Value::String(Some(fieldname.clone())),
                        Value::String(Some(previous.clone())),
                        Value::String(Some(sql_type.clone())),
                        Value::String(Some(timestamp.clone())),
                        Value::String(Some(timestamp.clone())),
                    ],
                ))
                .await
                .map_err(sea)?;
                conn.execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "UPDATE \"__doktype_schema_type\" SET \"sql_type\" = ?, \"declared_type\" = ?, \"updated\" = ? \
                     WHERE \"doctype\" = ? AND \"fieldname\" = ?",
                    [
                        Value::String(Some(sql_type.clone())),
                        Value::String(Some(declared_type)),
                        Value::String(Some(timestamp.clone())),
                        Value::String(Some(doctype.to_string())),
                        Value::String(Some(fieldname.clone())),
                    ],
                ))
                .await
                .map_err(sea)?;
                changes.push(ColumnTypeChange {
                    fieldname: fieldname.clone(),
                    from_type: previous,
                    to_type: sql_type.clone(),
                });
            }
            Some((_, previous_declared)) if previous_declared == declared_type => {
                // Recorded state already matches — no write. This is the
                // warm path (every DocType on every registry reload).
            }
            Some(_) => {
                // Same desired type; keep recorded declared type fresh.
                conn.execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "UPDATE \"__doktype_schema_type\" SET \"declared_type\" = ?, \"updated\" = ? \
                     WHERE \"doctype\" = ? AND \"fieldname\" = ?",
                    [
                        Value::String(Some(declared_type)),
                        Value::String(Some(timestamp.clone())),
                        Value::String(Some(doctype.to_string())),
                        Value::String(Some(fieldname.clone())),
                    ],
                ))
                .await
                .map_err(sea)?;
            }
        }
    }

    for stale in stored.keys() {
        conn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "DELETE FROM \"__doktype_schema_type\" WHERE \"doctype\" = ? AND \"fieldname\" = ?",
            [
                Value::String(Some(doctype.to_string())),
                Value::String(Some(stale.clone())),
            ],
        ))
        .await
        .map_err(sea)?;
    }

    Ok(changes)
}

struct MigrationRow {
    id: i64,
    doctype: String,
    table_name: String,
    fieldname: String,
    to_type: String,
}

fn text(row: &QueryResult, col: &str) -> String {
    row.try_get::<String>("", col).unwrap_or_default()
}

async fn next_open(db: &TursoDb) -> Result<Option<MigrationRow>> {
    let row = db
        .connection()
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"id\", \"doctype\", \"table_name\", \"fieldname\", \"to_type\" \
             FROM \"__doktype_schema_migration\" \
             WHERE \"status\" IN ('pending', 'running') ORDER BY \"id\" LIMIT 1",
            [],
        ))
        .await
        .map_err(|err| Error::Message(format!("schema migration queue: {err}")))?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some(MigrationRow {
        id: row.try_get::<i64>("", "id").unwrap_or(0),
        doctype: text(&row, "doctype"),
        table_name: text(&row, "table_name"),
        fieldname: text(&row, "fieldname"),
        to_type: text(&row, "to_type"),
    }))
}

/// Kicks off a background backfill. Safe to call often: a second call while one
/// worker is active is a no-op, and a crashed run resumes on the next boot.
pub fn spawn(ctx: AppContext) {
    if BACKFILLING.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        if let Err(err) = run_pending(&ctx).await {
            tracing::warn!("schema backfill failed: {err}");
        }
        BACKFILLING.store(false, Ordering::SeqCst);
    });
}

pub async fn run_pending(ctx: &AppContext) -> Result<()> {
    let db = shared::turso_db(ctx)?;
    ensure_meta(&db).await?;
    while let Some(row) = next_open(&db).await? {
        run_one(&db, &row).await?;
    }
    Ok(())
}

fn target_typef(sql_type: &str) -> Option<&'static str> {
    match sql_type.to_ascii_uppercase().as_str() {
        "INTEGER" | "INT" => Some("integer"),
        "REAL" | "FLOAT" | "DOUBLE" => Some("real"),
        "TEXT" => Some("text"),
        _ => None,
    }
}

async fn run_one(db: &TursoDb, row: &MigrationRow) -> Result<()> {
    let conn = db.connection();
    let stamp = now();
    conn.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "UPDATE \"__doktype_schema_migration\" SET \"status\" = 'running', \"error\" = NULL, \"updated\" = ? WHERE \"id\" = ?",
        [
            Value::String(Some(stamp.clone())),
            Value::BigInt(Some(row.id)),
        ],
    ))
    .await
    .map_err(|err| Error::Message(format!("migration claim: {err}")))?;

    let Some(target) = target_typef(&row.to_type) else {
        finish(db, row.id, "done", None).await?;
        return Ok(());
    };

    let table = quote_ident(&row.table_name);
    let column = quote_ident(&row.fieldname);

    let outcome = backfill(db, &table, &column, target, row.id).await;
    match outcome {
        Ok(total) => {
            conn.execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "UPDATE \"__doktype_schema_migration\" SET \"rows_total\" = ?, \"rows_done\" = ?, \"updated\" = ? WHERE \"id\" = ?",
                [
                    Value::BigInt(Some(total)),
                    Value::BigInt(Some(total)),
                    Value::String(Some(now())),
                    Value::BigInt(Some(row.id)),
                ],
            ))
            .await
            .ok();
            finish(db, row.id, "done", None).await?;
            tracing::info!(
                doctype = %row.doctype,
                field = %row.fieldname,
                rows = total,
                "schema column converted"
            );
        }
        Err(err) => {
            tracing::warn!(
                doctype = %row.doctype,
                field = %row.fieldname,
                "schema backfill failed: {err}"
            );
            finish(db, row.id, "failed", Some(err.to_string())).await?;
        }
    }
    Ok(())
}

async fn finish(db: &TursoDb, id: i64, status: &str, error: Option<String>) -> Result<()> {
    db.connection()
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE \"__doktype_schema_migration\" SET \"status\" = ?, \"error\" = ?, \"updated\" = ? WHERE \"id\" = ?",
            [
                Value::String(Some(status.to_string())),
                Value::String(error),
                Value::String(Some(now())),
                Value::BigInt(Some(id)),
            ],
        ))
        .await
        .map_err(|err| Error::Message(format!("migration finish: {err}")))?;
    Ok(())
}

#[derive(Debug)]
struct BackfillError(String);

impl std::fmt::Display for BackfillError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Casts values in place, 500 rows at a time, so readers never block on a
/// table-wide rewrite. Returns the number of rows converted.
async fn backfill(
    db: &TursoDb,
    table: &str,
    column: &str,
    target: &str,
    migration_id: i64,
) -> std::result::Result<i64, BackfillError> {
    let conn = db.connection();
    // A TEXT-declared column keeps TEXT affinity on every write, so casting
    // into it is a no-op; the engine already coerces on read.
    if target == "text" {
        return Ok(0);
    }
    let sql_type = target.to_ascii_uppercase();
    // Compare against the cast value rather than typeof(): with TEXT affinity
    // SQLite stores CAST results back as TEXT, so typeof() never converges.
    let pending = format!("{column} IS NOT NULL AND CAST({column} AS {sql_type}) <> {column}");

    let count_sql = format!("SELECT COUNT(*) AS c FROM {table} WHERE {pending}");
    let count_row = conn
        .query_one_raw(Statement::from_string(DbBackend::Sqlite, &count_sql))
        .await
        .map_err(|err| BackfillError(format!("count rows: {err}")))?;
    let total = count_row
        .and_then(|row| row.try_get::<i64>("", "c").ok())
        .unwrap_or(0);
    if total == 0 {
        return Ok(0);
    }

    let select_sql = format!("SELECT rowid AS rid FROM {table} WHERE {pending} LIMIT {BATCH}");
    let mut done: i64 = 0;
    let mut previous: Option<Vec<i64>> = None;
    loop {
        let rows = conn
            .query_all_raw(Statement::from_string(DbBackend::Sqlite, &select_sql))
            .await
            .map_err(|err| BackfillError(format!("scan batch: {err}")))?;
        if rows.is_empty() {
            break;
        }
        let ids: Vec<i64> = rows
            .iter()
            .filter_map(|row| row.try_get::<i64>("", "rid").ok())
            .collect();
        if ids.is_empty() {
            break;
        }
        if previous.as_ref() == Some(&ids) {
            // The cast cannot change these rows (e.g. lossy text); stop
            // instead of rewriting them forever.
            break;
        }
        previous = Some(ids.clone());
        let list = ids
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let update_sql = format!(
            "UPDATE {table} SET {column} = CAST({column} AS {sql_type}) WHERE rowid IN ({list})"
        );
        conn.execute_unprepared(&update_sql)
            .await
            .map_err(|err| BackfillError(format!("cast batch: {err}")))?;
        done += ids.len() as i64;
        conn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE \"__doktype_schema_migration\" SET \"rows_total\" = ?, \"rows_done\" = ?, \"updated\" = ? \
             WHERE \"id\" = ?",
            [
                Value::BigInt(Some(total)),
                Value::BigInt(Some(done)),
                Value::String(Some(now())),
                Value::BigInt(Some(migration_id)),
            ],
        ))
        .await
        .ok();
        tokio::time::sleep(Duration::from_millis(BATCH_PAUSE_MS)).await;
    }
    Ok(done)
}

/// Recent migration rows, newest first (admin surface).
pub async fn status(db: &TursoDb) -> Result<Json> {
    ensure_meta(db).await?;
    let rows = db
        .connection()
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT \"id\", \"doctype\", \"table_name\", \"fieldname\", \"from_type\", \"to_type\", \
                    \"status\", \"rows_total\", \"rows_done\", \"error\", \"created\", \"updated\" \
             FROM \"__doktype_schema_migration\" ORDER BY \"id\" DESC LIMIT 100",
        ))
        .await
        .map_err(|err| Error::Message(format!("schema migration status: {err}")))?;
    let out: Vec<Json> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.try_get::<i64>("", "id").unwrap_or(0),
                "doctype": text(row, "doctype"),
                "table": text(row, "table_name"),
                "fieldname": text(row, "fieldname"),
                "from_type": text(row, "from_type"),
                "to_type": text(row, "to_type"),
                "status": text(row, "status"),
                "rows_total": row.try_get::<i64>("", "rows_total").unwrap_or(0),
                "rows_done": row.try_get::<i64>("", "rows_done").unwrap_or(0),
                "error": row.try_get::<Option<String>>("", "error").ok().flatten(),
                "created": text(row, "created"),
                "updated": text(row, "updated"),
            })
        })
        .collect();
    Ok(Json::Array(out))
}
