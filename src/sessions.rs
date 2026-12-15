use loco_rs::{app::AppContext, auth::jwt::JWT, Error, Result};
use sea_orm::{ConnectionTrait, DbBackend, Statement, Value};
use serde_json::{json, Map, Value as Json};

use crate::{models::users, shared};

/// Frappe-style `sid` cookie sessions. Tokens stay self-contained JWTs, but a
/// row per login lets sessions be listed and revoked server-side.
pub fn now() -> String {
    chrono::Utc::now()
        .naive_utc()
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub async fn create(
    ctx: &AppContext,
    email: &str,
    pid: &str,
    user_agent: Option<&str>,
) -> Result<String> {
    let db = shared::turso_db(ctx)?;
    let sid = new_id();
    let ts = now();
    db.connection()
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO \"__doktype_session\" (\"sid\", \"user_pid\", \"email\", \"created\", \"last_seen\", \"user_agent\") \
             VALUES (?, ?, ?, ?, ?, ?)",
            [
                Value::String(Some(sid.clone())),
                Value::String(Some(pid.to_string())),
                Value::String(Some(email.to_string())),
                Value::String(Some(ts.clone())),
                Value::String(Some(ts)),
                Value::String(user_agent.map(str::to_string)),
            ],
        ))
        .await
        .map_err(|err| Error::Message(format!("create session: {err}")))?;
    Ok(sid)
}

pub async fn exists(ctx: &AppContext, sid: &str) -> Result<bool> {
    let db = shared::turso_db(ctx)?;
    let row = db
        .connection()
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT 1 AS \"found\" FROM \"__doktype_session\" WHERE \"sid\" = ?",
            [Value::String(Some(sid.to_string()))],
        ))
        .await
        .map_err(|err| Error::Message(format!("lookup session: {err}")))?;
    Ok(row.is_some())
}

pub async fn remove(ctx: &AppContext, sid: &str) -> Result<()> {
    let db = shared::turso_db(ctx)?;
    db.connection()
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "DELETE FROM \"__doktype_session\" WHERE \"sid\" = ?",
            [Value::String(Some(sid.to_string()))],
        ))
        .await
        .map_err(|err| Error::Message(format!("delete session: {err}")))?;
    Ok(())
}

/// Revokes every session of a user, optionally keeping the current one.
pub async fn remove_for_user(ctx: &AppContext, email: &str, keep: Option<&str>) -> Result<()> {
    let db = shared::turso_db(ctx)?;
    db.connection()
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "DELETE FROM \"__doktype_session\" WHERE \"email\" = ? AND \"sid\" <> ?",
            [
                Value::String(Some(email.to_string())),
                Value::String(Some(keep.unwrap_or("").to_string())),
            ],
        ))
        .await
        .map_err(|err| Error::Message(format!("revoke sessions: {err}")))?;
    Ok(())
}

pub async fn owned_by(ctx: &AppContext, sid: &str, email: &str) -> Result<bool> {
    let db = shared::turso_db(ctx)?;
    let row = db
        .connection()
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT 1 AS \"found\" FROM \"__doktype_session\" WHERE \"sid\" = ? AND \"email\" = ?",
            [
                Value::String(Some(sid.to_string())),
                Value::String(Some(email.to_string())),
            ],
        ))
        .await
        .map_err(|err| Error::Message(format!("lookup session: {err}")))?;
    Ok(row.is_some())
}

pub async fn list(ctx: &AppContext, email: &str) -> Result<Vec<Json>> {
    let db = shared::turso_db(ctx)?;
    let rows = db
        .connection()
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"sid\", \"created\", \"last_seen\", \"user_agent\" FROM \"__doktype_session\" \
             WHERE \"email\" = ? ORDER BY \"created\" DESC",
            [Value::String(Some(email.to_string()))],
        ))
        .await
        .map_err(|err| Error::Message(format!("list sessions: {err}")))?;
    Ok(rows
        .iter()
        .map(|row| {
            json!({
                "sid": row.try_get::<String>("", "sid").unwrap_or_default(),
                "created": row.try_get::<String>("", "created").unwrap_or_default(),
                "last_seen": row.try_get::<String>("", "last_seen").unwrap_or_default(),
                "user_agent": row.try_get::<Option<String>>("", "user_agent").unwrap_or_default(),
            })
        })
        .collect())
}

/// Creates a session row and a JWT carrying its `sid` plus a CSRF token.
pub async fn issue_token(
    ctx: &AppContext,
    user: &users::Model,
    user_agent: Option<&str>,
) -> Result<(String, String, String)> {
    let sid = create(ctx, &user.email, &user.pid.to_string(), user_agent).await?;
    let csrf = loco_rs::hash::random_string(24);
    let expiry = ctx.config.get_jwt_config()?.expiration;
    let mut claims = Map::new();
    claims.insert("sid".to_string(), Json::String(sid.clone()));
    claims.insert("csrf".to_string(), Json::String(csrf.clone()));
    let token = JWT::new(&ctx.config.get_jwt_config()?.secret)
        .generate_token(expiry, user.pid.to_string(), claims)
        .map_err(|err| Error::Message(format!("sign token: {err}")))?;
    Ok((token, sid, csrf))
}

pub fn cookie(name: &str, value: &str, max_age: Option<u64>, http_only: bool) -> String {
    let mut cookie = format!("{name}={value}; Path=/; SameSite=Lax");
    if let Some(age) = max_age {
        cookie.push_str(&format!("; Max-Age={age}"));
    }
    if http_only {
        cookie.push_str("; HttpOnly");
    }
    cookie
}

pub fn user_agent(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
}
