use axum::{
    extract::FromRequestParts,
    http::{header, request::Parts, HeaderMap, Method},
};
use loco_rs::{app::AppContext, prelude::*};
use sea_orm::{DbBackend, Statement, Value};
use serde_json::{Map, Value as Json};

use crate::{api_keys, permissions::UserContext, sessions};

/// How the caller proved identity. Frappe distinguishes cookie sessions
/// (CSRF-protected) from header credentials (Bearer JWT or API key/secret).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credential {
    Bearer,
    Cookie,
    ApiKey,
}

pub struct Authenticated {
    pub pid: String,
    pub claims: Map<String, Json>,
    pub via: Credential,
}

impl Authenticated {
    pub fn sid(&self) -> Option<&str> {
        self.claims.get("sid").and_then(Json::as_str)
    }
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|part| {
            let (key, value) = part.trim().split_once('=')?;
            (key == name).then(|| value.to_string())
        })
}

fn authorization<'a>(headers: &'a HeaderMap, scheme: &str) -> Option<&'a str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix(scheme))
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn unsafe_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

fn validate_jwt(ctx: &AppContext, token: &str) -> Result<(String, Map<String, Json>)> {
    let jwt_config = ctx.config.get_jwt_config()?;
    let validated = loco_rs::auth::jwt::JWT::new(&jwt_config.secret)
        .validate(token)
        .map_err(|_| Error::Unauthorized("token is not valid".into()))?;
    Ok((validated.claims.pid, validated.claims.claims))
}

/// Resolves the caller from any of the three Frappe credential styles. Cookie
/// sessions additionally require a matching `X-Frappe-CSRF-Token`; both JWT and
/// cookie tokens must reference a live session row so they can be revoked.
pub async fn authenticate(
    ctx: &AppContext,
    headers: &HeaderMap,
    method: &Method,
) -> Result<Authenticated> {
    if let Some(token) = authorization(headers, "Bearer ") {
        let (pid, claims) = validate_jwt(ctx, token)?;
        let auth = Authenticated {
            pid,
            claims,
            via: Credential::Bearer,
        };
        ensure_session(ctx, &auth).await?;
        return Ok(auth);
    }

    if let Some(pair) = authorization(headers, "token ") {
        let (key, secret) = pair
            .split_once(':')
            .ok_or_else(|| Error::Unauthorized("expected `token api_key:api_secret`".into()))?;
        let email = api_keys::verify(ctx, key.trim(), secret.trim())
            .await?
            .ok_or_else(|| Error::Unauthorized("invalid api key or secret".into()))?;
        let user = crate::models::users::Model::find_by_email(&ctx.db, &email)
            .await
            .map_err(|_| Error::Unauthorized("invalid api key or secret".into()))?;
        return Ok(Authenticated {
            pid: user.pid.to_string(),
            claims: Map::new(),
            via: Credential::ApiKey,
        });
    }

    let sid_cookie =
        cookie(headers, "sid").ok_or_else(|| Error::Unauthorized("missing token".into()))?;
    let (pid, claims) = validate_jwt(ctx, &sid_cookie)
        .map_err(|_| Error::Unauthorized("session is not valid".into()))?;

    if unsafe_method(method) {
        let expected = claims.get("csrf").and_then(Json::as_str).unwrap_or("");
        let supplied = headers
            .get("x-frappe-csrf-token")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        if expected.is_empty() || supplied != expected {
            return Err(Error::CustomError(
                axum::http::StatusCode::FORBIDDEN,
                loco_rs::controller::ErrorDetail::with_reason("CSRF token missing or incorrect"),
            ));
        }
    }

    let auth = Authenticated {
        pid,
        claims,
        via: Credential::Cookie,
    };
    ensure_session(ctx, &auth).await?;
    Ok(auth)
}

async fn ensure_session(ctx: &AppContext, auth: &Authenticated) -> Result<()> {
    match auth.sid() {
        Some(sid) if sessions::exists(ctx, sid).await? => Ok(()),
        _ => Err(Error::Unauthorized("session expired or revoked".into())),
    }
}

impl FromRequestParts<AppContext> for Authenticated {
    type Rejection = Error;

    async fn from_request_parts(
        parts: &mut Parts,
        ctx: &AppContext,
    ) -> Result<Self, Self::Rejection> {
        let method = parts.method.clone();
        authenticate(ctx, &parts.headers, &method).await
    }
}

/// Resolves the caller from the authenticated principal plus the role table, so
/// every request sees the same permission model as the DocType engine.
pub async fn user_context(ctx: &AppContext, auth: &Authenticated) -> Result<UserContext> {
    let user = crate::models::users::Model::find_by_pid(&ctx.db, &auth.pid)
        .await
        .map_err(|_| Error::Unauthorized("Invalid session".into()))?;
    let roles = roles_for(ctx, &user.email).await?;
    Ok(UserContext {
        email: user.email,
        roles,
        is_admin: false,
    })
}

pub async fn roles_for(ctx: &AppContext, email: &str) -> Result<Vec<String>> {
    let db = crate::shared::turso_db(ctx)?;
    let rows = db
        .connection()
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"role\" FROM \"__doktype_user_roles\" WHERE \"user_email\" = ? ORDER BY \"role\"",
            [Value::String(Some(email.to_string()))],
        ))
        .await
        .map_err(|err| Error::Message(format!("load roles: {err}")))?;

    let mut roles = Vec::new();
    for row in rows {
        if let Ok(role) = row.try_get::<String>("", "role") {
            roles.push(role);
        }
    }
    Ok(roles)
}

pub async fn grant_role(ctx: &AppContext, email: &str, role: &str) -> Result<()> {
    let db = crate::shared::turso_db(ctx)?;
    db.connection()
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT OR IGNORE INTO \"__doktype_user_roles\" (\"user_email\", \"role\") VALUES (?, ?)",
            [
                Value::String(Some(email.to_string())),
                Value::String(Some(role.to_string())),
            ],
        ))
        .await
        .map_err(|err| Error::Message(format!("grant role: {err}")))?;
    Ok(())
}
