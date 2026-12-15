use loco_rs::{app::AppContext, Error, Result};
use sea_orm::{ConnectionTrait, DbBackend, Statement, Value};
use serde_json::{json, Value as Json};

use crate::{error::EngineError, permissions::UserContext, shared};

#[derive(Debug, Clone, Copy, Default)]
pub struct Grant {
    pub read: bool,
    pub write: bool,
    pub share: bool,
}

fn flag(row: &sea_orm::QueryResult, column: &str) -> bool {
    row.try_get::<Option<i64>>("", column)
        .ok()
        .flatten()
        .map(|value| value != 0)
        .unwrap_or(false)
}

/// Merges every share that matches the caller (direct, by role, or everyone).
pub async fn grant_for<C: ConnectionTrait>(
    conn: &C,
    doctype: &str,
    doc_name: &str,
    user: &UserContext,
) -> Result<Grant, EngineError> {
    let rows = conn
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"user_email\", \"role\", \"everyone\", \"read\", \"write\", \"share\" \
             FROM \"__doktype_doc_share\" WHERE \"share_doctype\" = ? AND \"doc_name\" = ?",
            [
                Value::String(Some(doctype.to_string())),
                Value::String(Some(doc_name.to_string())),
            ],
        ))
        .await?;

    let mut grant = Grant::default();
    for row in rows {
        let everyone = flag(&row, "everyone");
        let email = row.try_get::<String>("", "user_email").unwrap_or_default();
        let role = row.try_get::<String>("", "role").unwrap_or_default();
        let matches = everyone
            || email.eq_ignore_ascii_case(&user.email)
            || (!role.is_empty() && user.roles.iter().any(|r| r.eq_ignore_ascii_case(&role)));
        if !matches {
            continue;
        }
        grant.read |= flag(&row, "read");
        grant.write |= flag(&row, "write");
        grant.share |= flag(&row, "share");
    }
    Ok(grant)
}

pub async fn can_read<C: ConnectionTrait>(
    conn: &C,
    doctype: &str,
    doc_name: &str,
    user: &UserContext,
) -> Result<bool, EngineError> {
    let grant = grant_for(conn, doctype, doc_name, user).await?;
    Ok(grant.read || grant.write)
}

pub async fn can_write<C: ConnectionTrait>(
    conn: &C,
    doctype: &str,
    doc_name: &str,
    user: &UserContext,
) -> Result<bool, EngineError> {
    Ok(grant_for(conn, doctype, doc_name, user).await?.write)
}

pub async fn can_share<C: ConnectionTrait>(
    conn: &C,
    doctype: &str,
    doc_name: &str,
    user: &UserContext,
) -> Result<bool, EngineError> {
    Ok(grant_for(conn, doctype, doc_name, user).await?.share)
}

/// Sub-select used by list queries so shares widen owner-scoped lists.
pub fn list_clause(doctype: &str, user: &UserContext) -> (String, Vec<Value>) {
    let mut sql = String::from(
        "\"name\" IN (SELECT \"doc_name\" FROM \"__doktype_doc_share\" WHERE \"share_doctype\" = ? \
         AND (\"everyone\" = 1 OR \"user_email\" = ?",
    );
    let mut values = vec![
        Value::String(Some(doctype.to_string())),
        Value::String(Some(user.email.clone())),
    ];
    if !user.roles.is_empty() {
        let placeholders = vec!["?"; user.roles.len()].join(", ");
        sql.push_str(&format!(" OR \"role\" IN ({placeholders})"));
        for role in &user.roles {
            values.push(Value::String(Some(role.clone())));
        }
    }
    sql.push_str("))");
    (sql, values)
}

pub struct ShareTarget {
    pub user_email: String,
    pub role: String,
    pub everyone: bool,
    pub read: bool,
    pub write: bool,
    pub share: bool,
}

async fn execute(ctx: &AppContext, sql: &str, values: Vec<Value>) -> Result<()> {
    let db = shared::turso_db(ctx)?;
    db.connection()
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            sql,
            values,
        ))
        .await
        .map_err(|err| Error::Message(format!("doc share: {err}")))?;
    Ok(())
}

pub async fn add(
    ctx: &AppContext,
    doctype: &str,
    doc_name: &str,
    target: &ShareTarget,
) -> Result<()> {
    if target.user_email.is_empty() && target.role.is_empty() && !target.everyone {
        return Err(Error::BadRequest(
            "share needs a user, a role, or everyone".into(),
        ));
    }
    execute(
        ctx,
        "DELETE FROM \"__doktype_doc_share\" WHERE \"share_doctype\" = ? AND \"doc_name\" = ? \
         AND \"user_email\" = ? AND \"role\" = ? AND \"everyone\" = ?",
        vec![
            Value::String(Some(doctype.to_string())),
            Value::String(Some(doc_name.to_string())),
            Value::String(Some(target.user_email.clone())),
            Value::String(Some(target.role.clone())),
            Value::BigInt(Some(i64::from(target.everyone))),
        ],
    )
    .await?;
    execute(
        ctx,
        "INSERT INTO \"__doktype_doc_share\" \
         (\"name\", \"share_doctype\", \"doc_name\", \"user_email\", \"role\", \"everyone\", \"read\", \"write\", \"share\", \"creation\") \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        vec![
            Value::String(Some(loco_rs::hash::random_string(16))),
            Value::String(Some(doctype.to_string())),
            Value::String(Some(doc_name.to_string())),
            Value::String(Some(target.user_email.clone())),
            Value::String(Some(target.role.clone())),
            Value::BigInt(Some(i64::from(target.everyone))),
            Value::BigInt(Some(i64::from(target.read))),
            Value::BigInt(Some(i64::from(target.write))),
            Value::BigInt(Some(i64::from(target.share))),
            Value::String(Some(crate::sessions::now())),
        ],
    )
    .await
}

pub async fn remove(ctx: &AppContext, doctype: &str, doc_name: &str, who: &str) -> Result<()> {
    execute(
        ctx,
        "DELETE FROM \"__doktype_doc_share\" WHERE \"share_doctype\" = ? AND \"doc_name\" = ? \
         AND (\"user_email\" = ? OR \"role\" = ?)",
        vec![
            Value::String(Some(doctype.to_string())),
            Value::String(Some(doc_name.to_string())),
            Value::String(Some(who.to_string())),
            Value::String(Some(who.to_string())),
        ],
    )
    .await
}

pub async fn list_for_doc(ctx: &AppContext, doctype: &str, doc_name: &str) -> Result<Vec<Json>> {
    let db = shared::turso_db(ctx)?;
    let rows = db
        .connection()
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"user_email\", \"role\", \"everyone\", \"read\", \"write\", \"share\", \"creation\" \
             FROM \"__doktype_doc_share\" WHERE \"share_doctype\" = ? AND \"doc_name\" = ? ORDER BY \"creation\"",
            [
                Value::String(Some(doctype.to_string())),
                Value::String(Some(doc_name.to_string())),
            ],
        ))
        .await
        .map_err(|err| Error::Message(format!("list shares: {err}")))?;
    Ok(rows
        .iter()
        .map(|row| {
            json!({
                "user": row.try_get::<String>("", "user_email").unwrap_or_default(),
                "role": row.try_get::<String>("", "role").unwrap_or_default(),
                "everyone": flag(row, "everyone"),
                "read": flag(row, "read"),
                "write": flag(row, "write"),
                "share": flag(row, "share"),
                "creation": row.try_get::<String>("", "creation").unwrap_or_default(),
            })
        })
        .collect())
}
