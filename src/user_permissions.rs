use sea_orm::{ConnectionTrait, DbBackend, Statement, Value};
use serde_json::{json, Map, Value as Json};

use crate::{
    doctype::{quote_ident, DocType},
    error::EngineError,
};

/// Frappe's User Permission: restricts a user to documents whose link field
/// points at one of the allowed values.
#[derive(Debug, Clone)]
pub struct UserPermission {
    pub allow: String,
    pub for_value: String,
    pub applicable_for: String,
    pub apply_to_all_doctypes: bool,
}

impl UserPermission {
    fn applies_to(&self, dt: &DocType) -> bool {
        self.applicable_for.is_empty() || self.applicable_for == dt.name
    }
}

pub async fn load<C: ConnectionTrait>(
    conn: &C,
    email: &str,
) -> Result<Vec<UserPermission>, EngineError> {
    let rows = conn
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"allow\", \"for_value\", \"applicable_for\", \"apply_to_all_doctypes\" \
             FROM \"__doktype_user_permission\" WHERE \"user_email\" = ? ORDER BY \"allow\", \"for_value\"",
            [Value::String(Some(email.to_string()))],
        ))
        .await?;
    Ok(rows
        .iter()
        .map(|row| UserPermission {
            allow: row.try_get::<String>("", "allow").unwrap_or_default(),
            for_value: row.try_get::<String>("", "for_value").unwrap_or_default(),
            applicable_for: row
                .try_get::<String>("", "applicable_for")
                .unwrap_or_default(),
            apply_to_all_doctypes: row
                .try_get::<Option<i64>>("", "apply_to_all_doctypes")
                .ok()
                .flatten()
                .map(|value| value != 0)
                .unwrap_or(true),
        })
        .collect())
}

/// Groups the allowed values by the link field they restrict:
/// `field -> [allowed values]`.
fn groups(conn_perms: &[UserPermission], dt: &DocType) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for perm in conn_perms {
        if !perm.applies_to(dt) {
            continue;
        }
        for field in dt.data_fields() {
            if field.ignore_user_permissions {
                continue;
            }
            if !field.fieldtype.is_link() || field.options != perm.allow {
                continue;
            }
            match out.iter_mut().find(|(name, _)| *name == field.fieldname) {
                Some((_, values)) => {
                    if !values.contains(&perm.for_value) {
                        values.push(perm.for_value.clone());
                    }
                }
                None => out.push((field.fieldname.clone(), vec![perm.for_value.clone()])),
            }
        }
    }
    out
}

/// SQL fragment (without `WHERE`) restricting a list to permitted link values.
pub async fn restriction<C: ConnectionTrait>(
    conn: &C,
    dt: &DocType,
    email: &str,
) -> Result<(String, Vec<Value>), EngineError> {
    let perms = load(conn, email).await?;
    let groups = groups(&perms, dt);
    let mut sql = String::new();
    let mut values = Vec::new();
    let mut first = true;
    for (field, allowed) in groups {
        if allowed.is_empty() {
            continue;
        }
        if !first {
            sql.push_str(" AND ");
        }
        first = false;
        let placeholders = vec!["?"; allowed.len()].join(", ");
        sql.push_str(&format!("{} IN ({placeholders})", quote_ident(&field)));
        for value in allowed {
            values.push(Value::String(Some(value)));
        }
    }
    Ok((sql, values))
}

/// Rejects a document whose restricted link field holds a value the user may
/// not see. Empty links are left alone, matching Frappe's filter semantics.
pub async fn check<C: ConnectionTrait>(
    conn: &C,
    dt: &DocType,
    email: &str,
    data: &Map<String, Json>,
) -> Result<(), EngineError> {
    let perms = load(conn, email).await?;
    if perms.is_empty() {
        return Ok(());
    }
    for (field, allowed) in groups(&perms, dt) {
        let Some(value) = data.get(&field).and_then(Json::as_str) else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        if !allowed.iter().any(|candidate| candidate == value) {
            return Err(EngineError::Permission(format!(
                "Not permitted: {field} '{value}' is outside your user permissions"
            )));
        }
    }
    Ok(())
}

pub async fn list(
    ctx: &loco_rs::app::AppContext,
    email: &str,
) -> Result<Vec<Json>, loco_rs::Error> {
    let db = crate::shared::turso_db(ctx)?;
    let perms = load(db.connection(), email)
        .await
        .map_err(|err| loco_rs::Error::Message(format!("list user permissions: {err}")))?;
    Ok(perms
        .into_iter()
        .map(|perm| {
            json!({
                "allow": perm.allow,
                "for_value": perm.for_value,
                "applicable_for": perm.applicable_for,
                "apply_to_all_doctypes": perm.apply_to_all_doctypes,
            })
        })
        .collect())
}

async fn execute(
    ctx: &loco_rs::app::AppContext,
    sql: &str,
    values: Vec<Value>,
) -> Result<(), loco_rs::Error> {
    let db = crate::shared::turso_db(ctx)?;
    db.connection()
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            sql,
            values,
        ))
        .await
        .map_err(|err| loco_rs::Error::Message(format!("user permission: {err}")))?;
    Ok(())
}

pub async fn add(
    ctx: &loco_rs::app::AppContext,
    email: &str,
    allow: &str,
    for_value: &str,
    applicable_for: &str,
) -> Result<(), loco_rs::Error> {
    if allow.trim().is_empty() || for_value.trim().is_empty() {
        return Err(loco_rs::Error::BadRequest(
            "allow and for_value are required".into(),
        ));
    }
    execute(
        ctx,
        "INSERT OR IGNORE INTO \"__doktype_user_permission\" \
         (\"user_email\", \"allow\", \"for_value\", \"applicable_for\", \"apply_to_all_doctypes\", \"creation\") \
         VALUES (?, ?, ?, ?, 1, ?)",
        vec![
            Value::String(Some(email.to_string())),
            Value::String(Some(allow.to_string())),
            Value::String(Some(for_value.to_string())),
            Value::String(Some(applicable_for.to_string())),
            Value::String(Some(crate::sessions::now())),
        ],
    )
    .await
}

pub async fn remove(
    ctx: &loco_rs::app::AppContext,
    email: &str,
    allow: &str,
    for_value: &str,
    applicable_for: &str,
) -> Result<(), loco_rs::Error> {
    execute(
        ctx,
        "DELETE FROM \"__doktype_user_permission\" WHERE \"user_email\" = ? AND \"allow\" = ? \
         AND \"for_value\" = ? AND \"applicable_for\" = ?",
        vec![
            Value::String(Some(email.to_string())),
            Value::String(Some(allow.to_string())),
            Value::String(Some(for_value.to_string())),
            Value::String(Some(applicable_for.to_string())),
        ],
    )
    .await
}

pub async fn clear(ctx: &loco_rs::app::AppContext, email: &str) -> Result<(), loco_rs::Error> {
    execute(
        ctx,
        "DELETE FROM \"__doktype_user_permission\" WHERE \"user_email\" = ?",
        vec![Value::String(Some(email.to_string()))],
    )
    .await
}
