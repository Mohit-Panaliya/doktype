//! OAuth2 provider (Frappe `frappe/oauth.py` subset): registered
//! `OAuth Client` apps get authorization codes and bearer tokens.
//!
//! v1 scope, documented: `authorization_code` grant (authorize → code →
//! token, single-use 10-minute codes), `client_credentials`, and
//! `refresh_token` rotation. Access tokens are the site's session JWTs, so
//! issued tokens work with every existing API; refresh tokens are opaque
//! and stored hashed. Implicit flow, PKCE, OpenID userinfo claims beyond
//! the basics, and per-client role gating are not implemented.

use std::collections::HashMap;

use axum::http::{header, HeaderMap, StatusCode};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use loco_rs::{controller::ErrorDetail, prelude::*};
use serde_json::{json, Value as Json};
use sha2::{Digest, Sha256};

use crate::{authz, document_service, models::users, sessions, shared};

const CODE_TTL_SECS: i64 = 600;
const REFRESH_TTL_SECS: i64 = 30 * 24 * 60 * 60;

fn oauth_error(error: &str, description: &str, status: StatusCode) -> Error {
    Error::CustomError(
        status,
        ErrorDetail::with_reason(format!("{error}: {description}")),
    )
}

fn bad_request(error: &str, description: &str) -> Error {
    oauth_error(error, description, StatusCode::BAD_REQUEST)
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Frappe's `validate_redirect_uri`: exact match against the client's
/// registered URIs (space/newline separated); default is the client's
/// `default_redirect_uri`. Allows loopback http for local dev clients.
fn validate_redirect(client: &Json, requested: Option<&str>) -> Result<String, Error> {
    let registered: Vec<&str> = client
        .get("redirect_uris")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .split_whitespace()
        .collect();
    let default_uri = client
        .get("default_redirect_uri")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    match requested.map(str::trim).filter(|s| !s.is_empty()) {
        Some(uri) => {
            let loopback_allowed = (uri.starts_with("http://127.0.0.1")
                || uri.starts_with("http://localhost"))
                && registered.iter().any(|r| {
                    uri.split('?').next() == Some((*r).split('?').next().unwrap_or(""))
                        || r.starts_with("http://127.0.0.1")
                        || r.starts_with("http://localhost")
                });
            if registered.contains(&uri) || loopback_allowed {
                Ok(uri.to_string())
            } else {
                Err(bad_request(
                    "invalid_request",
                    "redirect_uri is not registered for this client",
                ))
            }
        }
        None => {
            if default_uri.is_empty() {
                Err(bad_request(
                    "invalid_request",
                    "redirect_uri is required (no default registered)",
                ))
            } else {
                Ok(default_uri)
            }
        }
    }
}

async fn find_client(ctx: &AppContext, client_id: &str) -> Result<Option<Json>, Error> {
    let db = shared::turso_db(ctx)?;
    let registry = shared::registry(ctx)?;
    let admin = crate::app_bundle::system_user();
    let options = document_service::ListOptions {
        limit: 1,
        fields: vec!["*".to_string()],
        filters: json!([["client_id", "=", client_id]]),
        ..Default::default()
    };
    let (rows, _) =
        document_service::list(db.connection(), &registry, "OAuth Client", &admin, &options)
            .await
            .map_err(|err| Error::Message(format!("OAuth Client lookup: {err}")))?;
    Ok(rows.into_iter().next())
}

fn client_secret_ok(client: &Json, supplied: &str) -> bool {
    !supplied.is_empty()
        && client
            .get("client_secret")
            .and_then(|v| v.as_str())
            .map(|stored| stored == supplied)
            .unwrap_or(false)
}

fn basic_client(headers: &HeaderMap) -> Option<(String, String)> {
    let raw = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())?
        .strip_prefix("Basic ")?;
    let decoded = STANDARD.decode(raw.trim()).ok()?;
    let text = String::from_utf8(decoded).ok()?;
    text.split_once(':')
        .map(|(a, b)| (a.to_string(), b.to_string()))
}

fn form_client(form: &HashMap<String, String>) -> Option<(String, String)> {
    Some((
        form.get("client_id")?.clone(),
        form.get("client_secret").cloned().unwrap_or_default(),
    ))
}

async fn authenticate_client(
    ctx: &AppContext,
    headers: &HeaderMap,
    form: &HashMap<String, String>,
) -> Result<Json, Error> {
    let (client_id, supplied) = basic_client(headers)
        .or_else(|| form_client(form))
        .ok_or_else(|| {
            oauth_error(
                "invalid_client",
                "client authentication required",
                StatusCode::UNAUTHORIZED,
            )
        })?;
    let Some(client) = find_client(ctx, &client_id).await? else {
        return Err(oauth_error(
            "invalid_client",
            "unknown client_id",
            StatusCode::UNAUTHORIZED,
        ));
    };
    if !client_secret_ok(&client, &supplied) {
        return Err(oauth_error(
            "invalid_client",
            "client_secret mismatch",
            StatusCode::UNAUTHORIZED,
        ));
    }
    Ok(client)
}

async fn issue_tokens(
    ctx: &AppContext,
    user: &users::Model,
    scope: &str,
) -> Result<(String, String, i64), Error> {
    let (access, _sid, _csrf) = sessions::issue_token(ctx, user, None)
        .await
        .map_err(|err| Error::Message(format!("issue access token: {err}")))?;
    let refresh = loco_rs::hash::random_string(48);
    let expires = ctx.config.get_jwt_config()?.expiration as i64;
    store_refresh(ctx, &sha256_hex(&refresh), &user.email, scope).await?;
    Ok((access, refresh, expires))
}

async fn store_refresh(
    ctx: &AppContext,
    hash: &str,
    email: &str,
    scope: &str,
) -> Result<(), Error> {
    let db = shared::turso_db(ctx)?;
    db.connection()
        .execute_unprepared(
            "CREATE TABLE IF NOT EXISTS \"__doktype_oauth_code\" \
             (hash TEXT PRIMARY KEY, email TEXT, client_id TEXT, redirect_uri TEXT, scope TEXT, created TEXT, expires_at TEXT, used INTEGER DEFAULT 0)",
        )
        .await
        .map_err(|err| Error::Message(format!("oauth store: {err}")))?;
    db.connection()
        .execute_unprepared(
            "CREATE TABLE IF NOT EXISTS \"__doktype_oauth_refresh\" \
             (hash TEXT PRIMARY KEY, email TEXT, scope TEXT, created TEXT, expires_at TEXT, revoked INTEGER DEFAULT 0)",
        )
        .await
        .map_err(|err| Error::Message(format!("oauth store: {err}")))?;
    db.connection()
        .execute_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DbBackend::Sqlite,
            "INSERT INTO \"__doktype_oauth_refresh\" (\"hash\", \"email\", \"scope\", \"created\", \"expires_at\", \"revoked\") VALUES (?, ?, ?, ?, ?, 0)",
            [
                sea_orm::Value::String(Some(hash.to_string())),
                sea_orm::Value::String(Some(email.to_string())),
                sea_orm::Value::String(Some(scope.to_string())),
                sea_orm::Value::String(Some(sessions::now())),
                sea_orm::Value::String(Some((chrono::Utc::now()
                    + chrono::Duration::seconds(REFRESH_TTL_SECS))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string())),
            ],
        ))
        .await
        .map_err(|err| Error::Message(format!("store refresh: {err}")))?;
    Ok(())
}

async fn lookup_refresh(ctx: &AppContext, hash: &str) -> Result<Option<(String, String)>, Error> {
    let db = shared::turso_db(ctx)?;
    let row = db
        .connection()
        .query_one_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DbBackend::Sqlite,
            "SELECT \"email\", \"scope\", \"expires_at\", \"revoked\" FROM \"__doktype_oauth_refresh\" WHERE \"hash\" = ?",
            [sea_orm::Value::String(Some(hash.to_string()))],
        ))
        .await
        .map_err(|err| Error::Message(format!("lookup refresh: {err}")))?;
    let Some(row) = row else { return Ok(None) };
    let revoked = row
        .try_get::<Option<i64>>("", "revoked")
        .ok()
        .flatten()
        .unwrap_or(0)
        != 0;
    let expires = row
        .try_get::<Option<String>>("", "expires_at")
        .ok()
        .flatten()
        .unwrap_or_default();
    if revoked || expires.as_str() < sessions::now().as_str() {
        return Ok(None);
    }
    Ok(Some((
        row.try_get::<Option<String>>("", "email")
            .ok()
            .flatten()
            .unwrap_or_default(),
        row.try_get::<Option<String>>("", "scope")
            .ok()
            .flatten()
            .unwrap_or_default(),
    )))
}

async fn revoke_refresh(ctx: &AppContext, hash: &str) -> Result<(), Error> {
    let db = shared::turso_db(ctx)?;
    db.connection()
        .execute_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DbBackend::Sqlite,
            "UPDATE \"__doktype_oauth_refresh\" SET \"revoked\" = 1 WHERE \"hash\" = ?",
            [sea_orm::Value::String(Some(hash.to_string()))],
        ))
        .await
        .map_err(|err| Error::Message(format!("revoke refresh: {err}")))?;
    Ok(())
}

fn json_response(body: Json) -> Result<Response> {
    format::json(body)
}

fn token_response(access: &str, refresh: &str, expires_in: i64, scope: &str) -> Result<Response> {
    let mut resp = format::json(json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": expires_in,
        "refresh_token": refresh,
        "scope": scope,
    }))?;
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(resp)
}

/// `GET /oauth2/authorize` — in v1 this is the API surface used by clients
/// directly (Desk consent UI is a later slice): a signed-in user approves
/// via their session, and the code is returned as JSON + redirect.
async fn authorize(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
    Query(form): Query<HashMap<String, String>>,
) -> Result<Response> {
    let user_ctx = authz::user_context(&ctx, &auth).await?;
    let client_id = form
        .get("client_id")
        .cloned()
        .ok_or_else(|| bad_request("invalid_request", "client_id is required"))?;
    let Some(client) = find_client(&ctx, &client_id).await? else {
        return Err(bad_request("invalid_client", "unknown client_id"));
    };
    let response_type = form
        .get("response_type")
        .map(|s| s.as_str())
        .unwrap_or("code");
    if response_type != "code" {
        return Err(bad_request(
            "unsupported_response_type",
            "only response_type=code is supported (v1)",
        ));
    }
    let redirect_uri = validate_redirect(&client, form.get("redirect_uri").map(|s| s.as_str()))?;
    let scope = form
        .get("scope")
        .cloned()
        .unwrap_or_else(|| "all".to_string());
    let code = loco_rs::hash::random_string(32);
    let db = shared::turso_db(&ctx)?;
    let _ = store_refresh(&ctx, "", "", "").await; // ensures tables exist
    db.connection()
        .execute_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DbBackend::Sqlite,
            "INSERT INTO \"__doktype_oauth_code\" (\"hash\", \"email\", \"client_id\", \"redirect_uri\", \"scope\", \"created\", \"expires_at\", \"used\") VALUES (?, ?, ?, ?, ?, ?, ?, 0)",
            [
                sea_orm::Value::String(Some(sha256_hex(&code))),
                sea_orm::Value::String(Some(user_ctx.email.clone())),
                sea_orm::Value::String(Some(client_id.clone())),
                sea_orm::Value::String(Some(redirect_uri.clone())),
                sea_orm::Value::String(Some(scope.clone())),
                sea_orm::Value::String(Some(sessions::now())),
                sea_orm::Value::String(Some((chrono::Utc::now()
                    + chrono::Duration::seconds(CODE_TTL_SECS))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string())),
            ],
        ))
        .await
        .map_err(|err| Error::Message(format!("store code: {err}")))?;
    let sep = if redirect_uri.contains('?') { '&' } else { '?' };
    let mut location = format!("{redirect_uri}{sep}code={code}");
    if let Some(state) = form.get("state") {
        location.push_str(&format!("&state={state}"));
    }
    Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, location)
        .body(axum::body::Body::empty())
        .map_err(|err| Error::Message(err.to_string()))
}

/// `POST /oauth2/token` — authorization_code, client_credentials and
/// refresh_token grants.
async fn token(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    axum::extract::Form(form): axum::extract::Form<HashMap<String, String>>,
) -> Result<Response> {
    let grant_type = form
        .get("grant_type")
        .cloned()
        .ok_or_else(|| bad_request("invalid_request", "grant_type is required"))?;
    let client = authenticate_client(&ctx, &headers, &form).await?;
    let scope = form
        .get("scope")
        .cloned()
        .unwrap_or_else(|| "all".to_string());
    match grant_type.as_str() {
        "authorization_code" => {
            let code = form
                .get("code")
                .cloned()
                .ok_or_else(|| bad_request("invalid_request", "code is required"))?;
            let db = shared::turso_db(&ctx)?;
            let hash = sha256_hex(&code);
            let row = db
                .connection()
                .query_one_raw(sea_orm::Statement::from_sql_and_values(
                    sea_orm::DbBackend::Sqlite,
                    "SELECT \"email\", \"client_id\", \"redirect_uri\", \"scope\", \"expires_at\", \"used\" FROM \"__doktype_oauth_code\" WHERE \"hash\" = ?",
                    [sea_orm::Value::String(Some(hash.clone()))],
                ))
                .await
                .map_err(|err| Error::Message(format!("lookup code: {err}")))?
                .ok_or_else(|| bad_request("invalid_grant", "code not found"))?;
            let used = row
                .try_get::<Option<i64>>("", "used")
                .ok()
                .flatten()
                .unwrap_or(0);
            let expires = row
                .try_get::<Option<String>>("", "expires_at")
                .ok()
                .flatten()
                .unwrap_or_default();
            let email = row
                .try_get::<Option<String>>("", "email")
                .ok()
                .flatten()
                .unwrap_or_default();
            let code_scope = row
                .try_get::<Option<String>>("", "scope")
                .ok()
                .flatten()
                .unwrap_or_else(|| scope.clone());
            let code_redirect = row
                .try_get::<Option<String>>("", "redirect_uri")
                .ok()
                .flatten()
                .unwrap_or_default();
            if used != 0 || expires.as_str() < sessions::now().as_str() {
                return Err(bad_request("invalid_grant", "code expired or already used"));
            }
            if let Some(uri) = form.get("redirect_uri") {
                if uri != &code_redirect {
                    return Err(bad_request("invalid_grant", "redirect_uri mismatch"));
                }
            }
            db.connection()
                .execute_raw(sea_orm::Statement::from_sql_and_values(
                    sea_orm::DbBackend::Sqlite,
                    "UPDATE \"__doktype_oauth_code\" SET \"used\" = 1 WHERE \"hash\" = ?",
                    [sea_orm::Value::String(Some(hash))],
                ))
                .await
                .map_err(|err| Error::Message(format!("consume code: {err}")))?;
            let user = users::Model::find_by_email(&ctx.db, &email)
                .await
                .map_err(|_| bad_request("invalid_grant", "code user no longer exists"))?;
            let (access, refresh, expires_in) = issue_tokens(&ctx, &user, &code_scope).await?;
            token_response(&access, &refresh, expires_in, &code_scope)
        }
        "client_credentials" => {
            let email = client
                .get("user")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if email.is_empty() {
                return Err(bad_request(
                    "invalid_request",
                    "client_credentials requires the client's User to be set",
                ));
            }
            let user = users::Model::find_by_email(&ctx.db, &email)
                .await
                .map_err(|_| bad_request("invalid_request", "client user no longer exists"))?;
            let (access, refresh, expires_in) = issue_tokens(&ctx, &user, &scope).await?;
            token_response(&access, &refresh, expires_in, &scope)
        }
        "refresh_token" => {
            let refresh = form
                .get("refresh_token")
                .cloned()
                .ok_or_else(|| bad_request("invalid_request", "refresh_token is required"))?;
            let hash = sha256_hex(&refresh);
            let Some((email, stored_scope)) = lookup_refresh(&ctx, &hash).await? else {
                return Err(bad_request(
                    "invalid_grant",
                    "refresh token invalid or expired",
                ));
            };
            revoke_refresh(&ctx, &hash).await?;
            let user = users::Model::find_by_email(&ctx.db, &email)
                .await
                .map_err(|_| bad_request("invalid_grant", "refresh user no longer exists"))?;
            let (access, new_refresh, expires_in) =
                issue_tokens(&ctx, &user, &stored_scope).await?;
            token_response(&access, &new_refresh, expires_in, &stored_scope)
        }
        _ => Err(bad_request(
            "unsupported_grant_type",
            &format!("grant_type '{grant_type}' is not supported (v1)"),
        )),
    }
}

/// `POST /oauth2/revoke` — revoke a refresh token.
async fn revoke(
    State(ctx): State<AppContext>,
    headers: HeaderMap,
    axum::extract::Form(form): axum::extract::Form<HashMap<String, String>>,
) -> Result<Response> {
    let _client = authenticate_client(&ctx, &headers, &form).await?;
    if let Some(token) = form.get("token") {
        let _ = revoke_refresh(&ctx, &sha256_hex(token)).await;
    }
    Response::builder()
        .status(StatusCode::OK)
        .body(axum::body::Body::empty())
        .map_err(|err| Error::Message(err.to_string()))
}

/// `GET /oauth2/userinfo` — basic profile claims for the bearer user.
async fn userinfo(auth: authz::Authenticated, State(ctx): State<AppContext>) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    json_response(json!({
        "sub": user.email,
        "email": user.email,
        "name": user.email.split('@').next().unwrap_or(""),
        "roles": user.roles,
    }))
}

pub fn routes() -> Routes {
    Routes::new()
        .add("/oauth2/authorize", get(authorize))
        .add("/oauth2/token", post(token))
        .add("/oauth2/revoke", post(revoke))
        .add("/oauth2/userinfo", get(userinfo))
}
