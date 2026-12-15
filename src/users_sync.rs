use loco_rs::{app::AppContext, Error, Result};
use sea_orm::{
    ActiveModelTrait, ConnectionTrait, DbBackend, EntityTrait, IntoActiveModel, Statement, Value,
};
use serde_json::Value as Json;

use crate::{
    doctype::Document,
    models::users::{self, RegisterParams},
    sessions, shared,
};

/// Built-in roles created on every boot so `Has Role` links always resolve.
pub const DEFAULT_ROLES: &[&str] = &["Administrator", "System Manager", "All", "Guest"];
pub const MIN_PASSWORD_LEN: usize = 8;

async fn execute(ctx: &AppContext, sql: &str, values: Vec<Value>) -> Result<()> {
    let db = shared::turso_db(ctx)?;
    db.connection()
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            sql,
            values,
        ))
        .await
        .map_err(|err| Error::Message(format!("users sync: {err}")))?;
    Ok(())
}

fn truthy(value: &Json) -> bool {
    match value {
        Json::Bool(flag) => *flag,
        Json::Number(number) => number.as_i64().map(|n| n != 0).unwrap_or(false),
        Json::String(text) => matches!(text.as_str(), "1" | "true" | "True" | "yes"),
        _ => false,
    }
}

fn split_name(full: &str) -> (String, String) {
    let mut parts = full.split_whitespace();
    let first = parts.next().unwrap_or("").to_string();
    let last = parts.collect::<Vec<_>>().join(" ");
    (first, last)
}

fn effective_full_name(doc: &Document, email: &str) -> String {
    let explicit = doc.get_str("full_name").unwrap_or("").trim();
    if !explicit.is_empty() {
        return explicit.to_string();
    }
    let first = doc.get_str("first_name").unwrap_or("").trim();
    let last = doc.get_str("last_name").unwrap_or("").trim();
    if first.is_empty() && last.is_empty() {
        return email.to_string();
    }
    format!("{first} {last}").trim().to_string()
}

/// Boot-time: one row per role so `Has Role`/`Role Profile` links validate.
pub async fn ensure_roles(ctx: &AppContext) -> Result<()> {
    let ts = sessions::now();
    for role in DEFAULT_ROLES {
        execute(
            ctx,
            "INSERT OR IGNORE INTO \"tabRole\" (\"name\", \"creation\", \"modified\", \"modified_by\", \"owner\", \"docstatus\", \"idx\", \"role_name\", \"desk_access\") \
             VALUES (?, ?, ?, 'Administrator', 'Administrator', 0, 0, ?, 1)",
            vec![
                Value::String(Some(role.to_string())),
                Value::String(Some(ts.clone())),
                Value::String(Some(ts.clone())),
                Value::String(Some(role.to_string())),
            ],
        )
        .await?;
    }
    Ok(())
}

async fn roles_from_children(ctx: &AppContext, email: &str) -> Result<Vec<String>> {
    let db = shared::turso_db(ctx)?;
    let rows = db
        .connection()
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"role\" FROM \"tabHas Role\" WHERE \"parenttype\" = 'User' AND \"parent\" = ? ORDER BY \"idx\"",
            [Value::String(Some(email.to_string()))],
        ))
        .await
        .map_err(|err| Error::Message(format!("load user roles: {err}")))?;
    Ok(rows
        .iter()
        .filter_map(|row| row.try_get::<String>("", "role").ok())
        .filter(|role| !role.trim().is_empty())
        .collect())
}

async fn rewrite_role_children(ctx: &AppContext, email: &str, roles: &[String]) -> Result<()> {
    let ts = sessions::now();
    execute(
        ctx,
        "DELETE FROM \"tabHas Role\" WHERE \"parenttype\" = 'User' AND \"parent\" = ?",
        vec![Value::String(Some(email.to_string()))],
    )
    .await?;
    for (index, role) in roles.iter().enumerate() {
        execute(
            ctx,
            "INSERT OR IGNORE INTO \"tabRole\" (\"name\", \"creation\", \"modified\", \"modified_by\", \"owner\", \"docstatus\", \"idx\", \"role_name\", \"desk_access\") \
             VALUES (?, ?, ?, 'Administrator', 'Administrator', 0, 0, ?, 1)",
            vec![
                Value::String(Some(role.clone())),
                Value::String(Some(ts.clone())),
                Value::String(Some(ts.clone())),
                Value::String(Some(role.clone())),
            ],
        )
        .await?;
        execute(
            ctx,
            "INSERT INTO \"tabHas Role\" (\"name\", \"creation\", \"modified\", \"modified_by\", \"owner\", \"docstatus\", \"idx\", \"parent\", \"parenttype\", \"parentfield\", \"role\") \
             VALUES (?, ?, ?, 'Administrator', 'Administrator', 0, ?, ?, 'User', 'roles', ?)",
            vec![
                Value::String(Some(loco_rs::hash::random_string(10))),
                Value::String(Some(ts.clone())),
                Value::String(Some(ts.clone())),
                Value::BigInt(Some((index + 1) as i64)),
                Value::String(Some(email.to_string())),
                Value::String(Some(role.clone())),
            ],
        )
        .await?;
    }
    Ok(())
}

/// Rewrites `__doktype_user_roles` from the User document's `roles` child table.
async fn sync_roles(ctx: &AppContext, email: &str) -> Result<()> {
    let roles = roles_from_children(ctx, email).await?;
    execute(
        ctx,
        "DELETE FROM \"__doktype_user_roles\" WHERE \"user_email\" = ?",
        vec![Value::String(Some(email.to_string()))],
    )
    .await?;
    for role in roles {
        execute(
            ctx,
            "INSERT OR IGNORE INTO \"__doktype_user_roles\" (\"user_email\", \"role\") VALUES (?, ?)",
            vec![
                Value::String(Some(email.to_string())),
                Value::String(Some(role)),
            ],
        )
        .await?;
    }
    Ok(())
}

async fn patch_profile(ctx: &AppContext, email: &str, full_name: &str) -> Result<()> {
    let (first, last) = split_name(full_name);
    execute(
        ctx,
        "UPDATE \"tabUser\" SET \"full_name\" = ?, \"first_name\" = ?, \"last_name\" = ? WHERE \"name\" = ?",
        vec![
            Value::String(Some(full_name.to_string())),
            Value::String(Some(first)),
            Value::String(Some(last)),
            Value::String(Some(email.to_string())),
        ],
    )
    .await?;
    if let Ok(user) = users::Model::find_by_email(&ctx.db, email).await {
        if user.name != full_name {
            let mut active = user.into_active_model();
            active.name = sea_orm::ActiveValue::Set(full_name.to_string());
            let _ = active.update(&ctx.db).await;
        }
    }
    Ok(())
}

/// Inserts the mirror row for an auth user that did not come through the User
/// DocType (bootstrap admin, register endpoint, `user:create` task).
pub async fn ensure_user_row(ctx: &AppContext, email: &str) -> Result<()> {
    let user = users::Model::find_by_email(&ctx.db, email)
        .await
        .map_err(|_| Error::Message(format!("user {email} not found")))?;
    let ts = sessions::now();
    let (first, last) = split_name(&user.name);
    execute(
        ctx,
        "INSERT OR IGNORE INTO \"tabUser\" (\"name\", \"creation\", \"modified\", \"modified_by\", \"owner\", \"docstatus\", \"idx\", \"email\", \"first_name\", \"last_name\", \"full_name\", \"enabled\", \"user_type\") \
         VALUES (?, ?, ?, 'Administrator', 'Administrator', 0, 0, ?, ?, ?, ?, 1, 'System User')",
        vec![
            Value::String(Some(email.to_string())),
            Value::String(Some(ts.clone())),
            Value::String(Some(ts)),
            Value::String(Some(email.to_string())),
            Value::String(Some(first)),
            Value::String(Some(last)),
            Value::String(Some(user.name.clone())),
        ],
    )
    .await?;
    let roles = crate::authz::roles_for(ctx, email).await?;
    rewrite_role_children(ctx, email, &roles).await
}

/// Boot-time: mirror every existing auth user into `tabUser`.
pub async fn mirror_all(ctx: &AppContext) -> Result<()> {
    let rows = users::Entity::find()
        .all(&ctx.db)
        .await
        .map_err(|err| Error::Message(format!("list users: {err}")))?;
    for user in rows {
        if let Err(err) = ensure_user_row(ctx, &user.email).await {
            tracing::warn!("could not mirror user {}: {err}", user.email);
        }
    }
    Ok(())
}

/// Validates a User insert before the DocType row is written.
pub fn validate_create(doc: &Document) -> Result<()> {
    let user_type = doc.get_str("user_type").unwrap_or("System User");
    if user_type == "System User" {
        let password = doc.get_str("new_password").unwrap_or("");
        if password.chars().count() < MIN_PASSWORD_LEN {
            return Err(Error::BadRequest(
                "new_password of at least 8 characters is required".into(),
            ));
        }
    }
    Ok(())
}

pub async fn finish_create(ctx: &AppContext, doc: &Document) -> Result<()> {
    let Some(email) = doc.name().map(str::to_string) else {
        return Ok(());
    };
    let email = email.trim().to_string();
    if email.is_empty() {
        return Ok(());
    }

    let full = effective_full_name(doc, &email);
    let password = doc.get_str("new_password").map(str::to_string);

    match users::Model::find_by_email(&ctx.db, &email).await {
        Ok(user) => {
            if let Some(password) = password {
                user.into_active_model()
                    .reset_password(&ctx.db, &password)
                    .await?;
            }
        }
        Err(_) => {
            let password = password.unwrap_or_else(|| loco_rs::hash::random_string(16));
            let params = RegisterParams {
                email: email.clone(),
                password,
                name: if full.is_empty() {
                    email.clone()
                } else {
                    full.clone()
                },
            };
            match users::Model::create_with_password(&ctx.db, &params).await {
                Ok(user) => {
                    if let Err(err) = user.into_active_model().verified(&ctx.db).await {
                        tracing::warn!("could not mark {email} verified: {err}");
                    }
                }
                Err(err) => {
                    // Compensate the already-inserted DocType row so a failed
                    // login creation never leaves a User without credentials.
                    let _ = execute(
                        ctx,
                        "DELETE FROM \"tabUser\" WHERE \"name\" = ?",
                        vec![Value::String(Some(email.clone()))],
                    )
                    .await;
                    return Err(Error::Message(format!("create login for {email}: {err}")));
                }
            }
        }
    }

    if !full.is_empty() {
        patch_profile(ctx, &email, &full).await?;
    }
    if let Ok(user) = users::Model::find_by_email(&ctx.db, &email).await {
        if let Err(err) = crate::api_keys::ensure(ctx, &user.email, &user.api_key).await {
            tracing::warn!("could not provision api key for {email}: {err}");
        }
    }
    sync_roles(ctx, &email).await
}

pub async fn finish_update(ctx: &AppContext, name: &str, patch: &Document) -> Result<()> {
    if let Some(password) = patch.get_str("new_password") {
        if password.chars().count() < MIN_PASSWORD_LEN {
            return Err(Error::BadRequest(
                "new_password of at least 8 characters is required".into(),
            ));
        }
        let user = users::Model::find_by_email(&ctx.db, name)
            .await
            .map_err(|_| Error::Message(format!("user {name} not found")))?;
        user.into_active_model()
            .reset_password(&ctx.db, password)
            .await?;
        let _ = sessions::remove_for_user(ctx, name, None).await;
    }

    if let Some(enabled) = patch.get("enabled") {
        if !truthy(enabled) {
            sessions::remove_for_user(ctx, name, None).await?;
        }
    }

    if patch.get_str("first_name").is_some()
        || patch.get_str("last_name").is_some()
        || patch.get_str("full_name").is_some()
    {
        let full = effective_full_name(patch, name);
        if !full.is_empty() {
            patch_profile(ctx, name, &full).await?;
        }
    }

    sync_roles(ctx, name).await
}

pub fn guard_delete(name: &str, caller: &str) -> Result<()> {
    if name.eq_ignore_ascii_case("Administrator") {
        return Err(Error::BadRequest("Administrator cannot be deleted".into()));
    }
    if name.eq_ignore_ascii_case(caller) {
        return Err(Error::BadRequest("You cannot delete your own user".into()));
    }
    Ok(())
}

pub async fn finish_delete(ctx: &AppContext, name: &str) -> Result<()> {
    if let Ok(user) = users::Model::find_by_email(&ctx.db, name).await {
        if let Err(err) = user.into_active_model().delete(&ctx.db).await {
            tracing::warn!("could not delete login for {name}: {err}");
        }
    }
    let email = Value::String(Some(name.to_string()));
    for sql in [
        "DELETE FROM \"__doktype_session\" WHERE \"email\" = ?",
        "DELETE FROM \"__doktype_api_key\" WHERE \"email\" = ?",
        "DELETE FROM \"__doktype_user_roles\" WHERE \"user_email\" = ?",
    ] {
        let _ = execute(ctx, sql, vec![email.clone()]).await;
    }
    Ok(())
}

pub async fn is_enabled(ctx: &AppContext, email: &str) -> Result<bool> {
    let db = shared::turso_db(ctx)?;
    let row = db
        .connection()
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"enabled\" FROM \"tabUser\" WHERE \"name\" = ? LIMIT 1",
            [Value::String(Some(email.to_string()))],
        ))
        .await
        .map_err(|err| Error::Message(format!("lookup user enabled flag: {err}")))?;
    Ok(match row {
        None => true,
        Some(row) => row
            .try_get::<Option<i64>>("", "enabled")
            .ok()
            .flatten()
            .map(|value| value != 0)
            .unwrap_or(true),
    })
}
