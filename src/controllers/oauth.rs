//! OAuth2 provider (Frappe `frappe/oauth.py` subset): registered
//! `OAuth Client` apps get authorization codes and bearer tokens.
//!
//! v1 scope, documented: `authorization_code` grant (authorize → code →
//! token, single-use 10-minute codes) with PKCE (plain + S256),
//! `client_credentials`, `refresh_token` rotation, and the implicit
//! (`response_type=token`) grant for clients registered Implicit/Token.
//! Clients may restrict use by role (`allowed_roles`; empty defaults to
//! System Manager, as in Frappe's OAuth Client validate) — the `mcp`
//! scope additionally requires MCP access. Access tokens are the site's
//! session JWTs, so issued tokens work with every existing API; refresh
//! tokens are opaque and stored hashed. OpenID `id_token` issuance is
//! not implemented; userinfo returns the basic profile claims.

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
    // Public clients (token_endpoint_auth_method = None) authenticate by
    // client_id alone and rely on PKCE; confidential clients must present
    // the secret (Basic or form Client Secret Post).
    let auth_method = client
        .get("token_endpoint_auth_method")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if auth_method == "None" {
        return Ok(client);
    }
    if !client_secret_ok(&client, &supplied) {
        return Err(oauth_error(
            "invalid_client",
            "client_secret mismatch",
            StatusCode::UNAUTHORIZED,
        ));
    }
    Ok(client)
}

fn client_allowed_roles(client: &Json) -> Vec<String> {
    client
        .get("allowed_roles")
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    row.get("role")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .or_else(|| row.as_str().map(str::to_string))
                })
                .filter(|r| !r.trim().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Frappe `OAuthClient.user_has_allowed_role`: the authorizing user must
/// hold one of the client's allowed roles (empty defaults to System
/// Manager via Frappe's validate-time default); the `mcp` scope
/// additionally requires MCP access.
fn check_client_role(client: &Json, user: &crate::permissions::UserContext) -> Result<(), Error> {
    let scopes = client
        .get("scopes")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let allowed = client_allowed_roles(client);
    let denied = || bad_request("invalid_client", "user is not allowed to use this client");
    if scopes == "mcp" {
        if !crate::controllers::mcp::allows_mcp(user) {
            return Err(denied());
        }
        if !allowed.is_empty() && !allowed.iter().any(|role| user.has_role(role)) {
            return Err(denied());
        }
        return Ok(());
    }
    let effective: Vec<String> = if allowed.is_empty() {
        vec!["System Manager".to_string()]
    } else {
        allowed
    };
    if !effective.iter().any(|role| user.has_role(role)) {
        return Err(denied());
    }
    Ok(())
}

fn pkce_s256(verifier: &str) -> String {
    STANDARD
        .encode(Sha256::digest(verifier.as_bytes()))
        .replace('+', "-")
        .replace('/', "_")
        .trim_end_matches('=')
        .to_string()
}

fn issuer_from(headers: &HeaderMap) -> String {
    if let Ok(base) = std::env::var("DOKTYPE_BASE_URL") {
        let base = base.trim().trim_end_matches('/');
        if !base.is_empty() {
            return base.to_string();
        }
    }
    match headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
        Some(host) if !host.is_empty() => format!("http://{host}"),
        _ => "doktype".to_string(),
    }
}

/// OIDC id_token (Frappe `get_userinfo` + iss): minted when the granted
/// scope contains `openid`, signed with the site JWT secret like access
/// tokens. Claims: the userinfo profile plus iss/aud/auth_time and the
/// authorize-time nonce when one was supplied.
async fn mint_id_token(
    ctx: &AppContext,
    user: &users::Model,
    client_id: &str,
    scope: &str,
    nonce: Option<&str>,
    issuer: &str,
) -> Result<Option<String>, Error> {
    if !scope.split_whitespace().any(|s| s == "openid") {
        return Ok(None);
    }
    let mut claims = userinfo_claims(ctx, &user.email, None).await;
    claims["iss"] = json!(issuer);
    claims["aud"] = json!(client_id);
    claims["auth_time"] = json!(chrono::Utc::now().timestamp());
    if let Some(nonce) = nonce.filter(|n| !n.is_empty()) {
        claims["nonce"] = json!(nonce);
    }
    let config = ctx.config.get_jwt_config()?;
    let token = loco_rs::auth::jwt::JWT::new(&config.secret)
        .generate_token(
            config.expiration,
            user.email.clone(),
            claims.as_object().cloned().unwrap_or_default(),
        )
        .map_err(|err| Error::Message(format!("sign id_token: {err}")))?;
    Ok(Some(token))
}

async fn issue_tokens(
    ctx: &AppContext,
    user: &users::Model,
    scope: &str,
    client_id: &str,
    nonce: Option<&str>,
    issuer: &str,
) -> Result<(String, String, i64, Option<String>), Error> {
    let (access, _sid, _csrf) = sessions::issue_token(ctx, user, None)
        .await
        .map_err(|err| Error::Message(format!("issue access token: {err}")))?;
    let refresh = loco_rs::hash::random_string(48);
    let expires = ctx.config.get_jwt_config()?.expiration as i64;
    store_refresh(ctx, &sha256_hex(&refresh), &user.email, scope, client_id).await?;
    let id_token = mint_id_token(ctx, user, client_id, scope, nonce, issuer).await?;
    Ok((access, refresh, expires, id_token))
}

async fn store_refresh(
    ctx: &AppContext,
    hash: &str,
    email: &str,
    scope: &str,
    client_id: &str,
) -> Result<(), Error> {
    let db = shared::turso_db(ctx)?;
    db.connection()
        .execute_unprepared(
            "CREATE TABLE IF NOT EXISTS \"__doktype_oauth_code\" \
             (hash TEXT PRIMARY KEY, email TEXT, client_id TEXT, redirect_uri TEXT, scope TEXT, created TEXT, expires_at TEXT, used INTEGER DEFAULT 0, code_challenge TEXT, code_challenge_method TEXT)",
        )
        .await
        .map_err(|err| Error::Message(format!("oauth store: {err}")))?;
    // PKCE columns for stores created before PKCE support (duplicate-column
    // errors on fresh tables are expected and ignored).
    let _ = db
        .connection()
        .execute_unprepared("ALTER TABLE \"__doktype_oauth_refresh\" ADD COLUMN \"client_id\" TEXT")
        .await;
    for column in ["code_challenge", "code_challenge_method", "nonce"] {
        let _ = db
            .connection()
            .execute_unprepared(&format!(
                "ALTER TABLE \"__doktype_oauth_code\" ADD COLUMN \"{column}\" TEXT"
            ))
            .await;
    }
    db.connection()
        .execute_unprepared(
            "CREATE TABLE IF NOT EXISTS \"__doktype_oauth_refresh\" \
             (hash TEXT PRIMARY KEY, email TEXT, scope TEXT, created TEXT, expires_at TEXT, revoked INTEGER DEFAULT 0, client_id TEXT)",
        )
        .await
        .map_err(|err| Error::Message(format!("oauth store: {err}")))?;
    db.connection()
        .execute_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DbBackend::Sqlite,
            "INSERT INTO \"__doktype_oauth_refresh\" (\"hash\", \"email\", \"scope\", \"created\", \"expires_at\", \"revoked\", \"client_id\") VALUES (?, ?, ?, ?, ?, 0, ?)",
            [
                sea_orm::Value::String(Some(hash.to_string())),
                sea_orm::Value::String(Some(email.to_string())),
                sea_orm::Value::String(Some(scope.to_string())),
                sea_orm::Value::String(Some(sessions::now())),
                sea_orm::Value::String(Some((chrono::Utc::now()
                    + chrono::Duration::seconds(REFRESH_TTL_SECS))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string())),
                sea_orm::Value::String(Some(client_id.to_string())),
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

fn token_response(
    access: &str,
    refresh: &str,
    expires_in: i64,
    scope: &str,
    id_token: Option<&str>,
) -> Result<Response> {
    let mut body = json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": expires_in,
        "refresh_token": refresh,
        "scope": scope,
    });
    if let Some(token) = id_token {
        body["id_token"] = json!(token);
    }
    let mut resp = format::json(body)?;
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
    check_client_role(&client, &user_ctx)?;
    let response_type = form
        .get("response_type")
        .map(|s| s.as_str())
        .unwrap_or("code");
    let client_grant = client
        .get("grant_type")
        .and_then(|v| v.as_str())
        .unwrap_or("Authorization Code");
    let client_response = client
        .get("response_type")
        .and_then(|v| v.as_str())
        .unwrap_or("Code");
    if response_type != "code" && response_type != "token" {
        return Err(bad_request(
            "unsupported_response_type",
            "response_type must be code or token",
        ));
    }
    if response_type == "token" && client_grant != "Implicit" && client_response != "Token" {
        return Err(bad_request(
            "unsupported_response_type",
            "client is not registered for the implicit (token) response_type",
        ));
    }
    if response_type == "code" && client_grant == "Implicit" && client_response == "Token" {
        return Err(bad_request(
            "unsupported_response_type",
            "implicit clients must use response_type=token",
        ));
    }
    let redirect_uri = validate_redirect(&client, form.get("redirect_uri").map(|s| s.as_str()))?;
    let scope = form
        .get("scope")
        .cloned()
        .unwrap_or_else(|| "all".to_string());
    if response_type == "token" {
        // Implicit grant: the access token rides the redirect fragment.
        let user = users::Model::find_by_email(&ctx.db, &user_ctx.email)
            .await
            .map_err(|_| bad_request("invalid_request", "authorizing user no longer exists"))?;
        let (access, _sid, _csrf) = sessions::issue_token(&ctx, &user, None)
            .await
            .map_err(|err| Error::Message(format!("issue access token: {err}")))?;
        let expires_in = ctx.config.get_jwt_config()?.expiration;
        let mut location = format!(
            "{redirect_uri}#access_token={access}&token_type=Bearer&expires_in={expires_in}&scope={scope}"
        );
        if let Some(state) = form.get("state") {
            location.push_str(&format!("&state={state}"));
        }
        return Response::builder()
            .status(StatusCode::FOUND)
            .header(header::LOCATION, location)
            .body(axum::body::Body::empty())
            .map_err(|err| Error::Message(err.to_string()));
    }
    // PKCE (RFC 7636): challenge stored with the code, verifier checked at
    // the token endpoint.
    let pkce_challenge = form.get("code_challenge").cloned().unwrap_or_default();
    let pkce_method = form
        .get("code_challenge_method")
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "plain".to_string());
    if !pkce_challenge.is_empty() && pkce_method != "plain" && pkce_method != "s256" {
        return Err(bad_request(
            "invalid_request",
            "code_challenge_method must be plain or S256",
        ));
    }
    let code = loco_rs::hash::random_string(32);
    let db = shared::turso_db(&ctx)?;
    let _ = store_refresh(&ctx, "", "", "", "").await; // ensures tables exist
    db.connection()
        .execute_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DbBackend::Sqlite,
            "INSERT INTO \"__doktype_oauth_code\" (\"hash\", \"email\", \"client_id\", \"redirect_uri\", \"scope\", \"created\", \"expires_at\", \"used\", \"code_challenge\", \"code_challenge_method\", \"nonce\") VALUES (?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?)",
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
                sea_orm::Value::String(Some(pkce_challenge)),
                sea_orm::Value::String(Some(pkce_method)),
                sea_orm::Value::String(Some(
                    form.get("nonce").cloned().unwrap_or_default(),
                )),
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
                    "SELECT \"email\", \"client_id\", \"redirect_uri\", \"scope\", \"expires_at\", \"used\", \"code_challenge\", \"code_challenge_method\", \"nonce\" FROM \"__doktype_oauth_code\" WHERE \"hash\" = ?",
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
            // PKCE verification (before consuming the code, as in Frappe's
            // validate_code): a present challenge requires the verifier.
            let challenge = row
                .try_get::<Option<String>>("", "code_challenge")
                .ok()
                .flatten()
                .unwrap_or_default();
            if !challenge.is_empty() {
                let verifier = form.get("code_verifier").cloned().ok_or_else(|| {
                    bad_request("invalid_grant", "code_verifier is required for this code")
                })?;
                let method = row
                    .try_get::<Option<String>>("", "code_challenge_method")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "plain".to_string())
                    .to_lowercase();
                let pkce_ok = if method == "s256" {
                    pkce_s256(&verifier) == challenge
                } else {
                    verifier == challenge
                };
                if !pkce_ok {
                    return Err(bad_request("invalid_grant", "PKCE verification failed"));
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
            let nonce = row
                .try_get::<Option<String>>("", "nonce")
                .ok()
                .flatten()
                .unwrap_or_default();
            let client_id = client
                .get("client_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let (access, refresh, expires_in, id_token) = issue_tokens(
                &ctx,
                &user,
                &code_scope,
                &client_id,
                Some(&nonce),
                &issuer_from(&headers),
            )
            .await?;
            token_response(
                &access,
                &refresh,
                expires_in,
                &code_scope,
                id_token.as_deref(),
            )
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
            let client_id = client
                .get("client_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let (access, refresh, expires_in, id_token) = issue_tokens(
                &ctx,
                &user,
                &scope,
                &client_id,
                None,
                &issuer_from(&headers),
            )
            .await?;
            token_response(&access, &refresh, expires_in, &scope, id_token.as_deref())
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
            let client_id = client
                .get("client_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let (access, new_refresh, expires_in, id_token) = issue_tokens(
                &ctx,
                &user,
                &stored_scope,
                &client_id,
                None,
                &issuer_from(&headers),
            )
            .await?;
            token_response(
                &access,
                &new_refresh,
                expires_in,
                &stored_scope,
                id_token.as_deref(),
            )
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
/// Profile claims for a user (Frappe `get_userinfo`): sub/email/name/
/// given_name/family_name/picture/roles, loaded from the User document.
/// `roles_override` lets the session-backed userinfo endpoint keep its
/// session-derived roles; token minting passes None and loads them.
async fn userinfo_claims(
    ctx: &AppContext,
    email: &str,
    roles_override: Option<Vec<String>>,
) -> Json {
    let mut claims = json!({
        "sub": email,
        "email": email,
        "name": email.split('@').next().unwrap_or(""),
        "roles": roles_override.unwrap_or_default(),
    });
    if let Ok(db) = shared::turso_db(ctx) {
        if let Ok(registry) = shared::registry(ctx) {
            let sys = crate::app_bundle::system_user();
            if let Ok(doc) =
                document_service::get(db.connection(), &registry, "User", email, &sys).await
            {
                let first = doc.get_str("first_name").unwrap_or("").trim();
                let last = doc.get_str("last_name").unwrap_or("").trim();
                let full = doc.get_str("full_name").unwrap_or("").trim();
                let name = if !full.is_empty() {
                    full.to_string()
                } else {
                    [first, last]
                        .iter()
                        .filter(|s| !s.is_empty())
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                if !name.is_empty() {
                    claims["name"] = json!(name);
                }
                if !first.is_empty() {
                    claims["given_name"] = json!(first);
                }
                if !last.is_empty() {
                    claims["family_name"] = json!(last);
                }
                if let Some(picture) = doc.get_str("user_image").filter(|s| !s.trim().is_empty()) {
                    claims["picture"] = json!(picture);
                }
                if claims["roles"]
                    .as_array()
                    .map(|a| a.is_empty())
                    .unwrap_or(true)
                {
                    let roles: Vec<Json> = doc
                        .get("roles")
                        .and_then(|v| v.as_array())
                        .map(|rows| {
                            rows.iter()
                                .filter_map(|row| {
                                    row.get("role")
                                        .and_then(|v| v.as_str())
                                        .map(str::to_string)
                                        .or_else(|| row.as_str().map(str::to_string))
                                })
                                .map(|r| json!(r))
                                .collect()
                        })
                        .unwrap_or_default();
                    claims["roles"] = Json::Array(roles);
                }
            }
        }
    }
    claims
}

async fn userinfo(auth: authz::Authenticated, State(ctx): State<AppContext>) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    json_response(userinfo_claims(&ctx, &user.email, Some(user.roles.clone())).await)
}

/// OIDC discovery (`.well-known/openid-configuration`). No `jwks_uri`:
/// id_tokens are signed with the site's symmetric JWT secret, which is
/// not publishable; clients verify through the issuing site.
async fn discovery(headers: HeaderMap) -> Result<Response> {
    let issuer = issuer_from(&headers);
    json_response(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/oauth2/authorize"),
        "token_endpoint": format!("{issuer}/oauth2/token"),
        "revocation_endpoint": format!("{issuer}/oauth2/revoke"),
        "userinfo_endpoint": format!("{issuer}/oauth2/userinfo"),
        "response_types_supported": ["code", "token"],
        "grant_types_supported": ["authorization_code", "implicit", "client_credentials", "refresh_token"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["HS256"],
        "code_challenge_methods_supported": ["plain", "S256"],
        "scopes_supported": ["openid", "all"],
        "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post", "none"],
    }))
}

pub fn routes() -> Routes {
    Routes::new()
        .add("/oauth2/authorize", get(authorize))
        .add("/oauth2/token", post(token))
        .add("/oauth2/revoke", post(revoke))
        .add("/oauth2/userinfo", get(userinfo))
        .add("/.well-known/openid-configuration", get(discovery))
}
