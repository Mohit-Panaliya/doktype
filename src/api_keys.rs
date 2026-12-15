use loco_rs::{app::AppContext, Error, Result};
use sea_orm::{ConnectionTrait, DbBackend, Statement, Value};

use crate::shared;

fn now() -> String {
    chrono::Utc::now()
        .naive_utc()
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

/// Returns the user's API key/secret, creating the row on first use. Frappe
/// pairs `api_key` with `api_secret`; doktype keeps both in the Turso store so
/// the auth schema stays migration-free.
pub async fn ensure(ctx: &AppContext, email: &str, api_key: &str) -> Result<(String, String)> {
    let db = shared::turso_db(ctx)?;
    let existing = db
        .connection()
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"secret\" FROM \"__doktype_api_key\" WHERE \"email\" = ? ORDER BY \"created\" DESC LIMIT 1",
            [Value::String(Some(email.to_string()))],
        ))
        .await
        .map_err(|err| Error::Message(format!("lookup api key: {err}")))?;
    if let Some(row) = existing {
        if let Ok(secret) = row.try_get::<String>("", "secret") {
            return Ok((api_key.to_string(), secret));
        }
    }

    let secret = loco_rs::hash::random_string(32);
    db.connection()
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO \"__doktype_api_key\" (\"api_key\", \"email\", \"secret\", \"created\") VALUES (?, ?, ?, ?)",
            [
                Value::String(Some(api_key.to_string())),
                Value::String(Some(email.to_string())),
                Value::String(Some(secret.clone())),
                Value::String(Some(now())),
            ],
        ))
        .await
        .map_err(|err| Error::Message(format!("create api key: {err}")))?;
    Ok((api_key.to_string(), secret))
}

/// Resolves `Authorization: token <api_key>:<api_secret>` to the user email.
pub async fn verify(ctx: &AppContext, api_key: &str, secret: &str) -> Result<Option<String>> {
    let db = shared::turso_db(ctx)?;
    let row = db
        .connection()
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"email\", \"secret\" FROM \"__doktype_api_key\" WHERE \"api_key\" = ?",
            [Value::String(Some(api_key.to_string()))],
        ))
        .await
        .map_err(|err| Error::Message(format!("verify api key: {err}")))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let stored = row.try_get::<String>("", "secret").unwrap_or_default();
    if stored.is_empty() || stored != secret {
        return Ok(None);
    }
    Ok(row.try_get::<String>("", "email").ok())
}
