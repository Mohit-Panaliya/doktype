//! Integrations subset (Frappe `frappe/integrations`):
//!
//! * `Integration Request` outbound log: every remote call made through
//!   `doktype.integrations.fetch` (and automation CallWebhook steps that
//!   opt in) is recorded with request/response headers, body, status
//!   lifecycle (Queued -> Completed/Failed) and errors, with secret
//!   headers/bodies masked in the log.
//! * Settings singles (`Google Settings`, `LDAP Settings`,
//!   `Geolocation Settings`) are ordinary Singles documents; this module
//!   reads them for the fetch/geocode helpers. No third-party SDKs run:
//!   calls are plain HTTPS via reqwest/rustls with timeouts and redirect
//!   limits, matching the webhook dispatch discipline.
//! * Geocoding uses the configured provider (Nominatim default, public
//!   endpoint; Geoapify/HERE with the settings API key).
//!
//! Divergences: no OAuth-provider token exchange helpers beyond the
//! existing `/oauth2` surface, LDAP bind/search auth is implemented at
//! the method level (`ldap_authenticate`) but not yet wired into the
//! login page, no Google Calendar/Contacts sync.

use loco_rs::app::AppContext;
use serde_json::{json, Map, Value as Json};
use std::collections::HashMap;

use crate::doctype::{DocTypeRegistry, Document};
use crate::document_service;
use crate::permissions::UserContext;

const SENSITIVE_HEADERS: &[&str] = &[
    "authorization",
    "cookie",
    "x-api-key",
    "api-key",
    "x-frappe-csrf-token",
];

fn system_user() -> UserContext {
    UserContext {
        email: "Administrator".to_string(),
        roles: vec!["Administrator".to_string(), "System Manager".to_string()],
        is_admin: true,
    }
}

fn mask_headers(headers: &Map<String, Json>) -> Map<String, Json> {
    headers
        .iter()
        .map(|(key, value)| {
            if SENSITIVE_HEADERS
                .iter()
                .any(|s| key.eq_ignore_ascii_case(s))
            {
                (key.clone(), Json::String("********".to_string()))
            } else {
                (key.clone(), value.clone())
            }
        })
        .collect()
}

const SENSITIVE_BODY_KEYS: &[&str] = &[
    "client_secret",
    "api_key",
    "password",
    "secret",
    "token",
    "access_token",
    "refresh_token",
];

fn mask_value(value: &Json) -> Json {
    match value {
        Json::Object(map) => Json::Object(
            map.iter()
                .map(|(key, v)| {
                    if SENSITIVE_BODY_KEYS
                        .iter()
                        .any(|s| key.eq_ignore_ascii_case(s))
                    {
                        (key.clone(), Json::String("********".to_string()))
                    } else {
                        (key.clone(), mask_value(v))
                    }
                })
                .collect(),
        ),
        Json::Array(items) => Json::Array(items.iter().map(mask_value).collect()),
        other => other.clone(),
    }
}

fn mask_body(text: &str) -> String {
    match serde_json::from_str::<Json>(text) {
        Ok(parsed) => {
            serde_json::to_string(&mask_value(&parsed)).unwrap_or_else(|_| text.to_string())
        }
        Err(_) => text.to_string(),
    }
}

fn headers_to_json(map: &reqwest::header::HeaderMap) -> Map<String, Json> {
    let mut out = Map::new();
    for (key, value) in map.iter() {
        out.insert(
            key.as_str().to_string(),
            Json::String(value.to_str().unwrap_or("").to_string()),
        );
    }
    out
}

#[derive(Debug, Clone)]
pub struct FetchSpec {
    pub service: String,
    pub method: String,
    pub url: String,
    pub headers: Map<String, Json>,
    pub body: Option<Json>,
    pub timeout_secs: u64,
    pub reference_doctype: Option<String>,
    pub reference_docname: Option<String>,
    pub description: Option<String>,
}

impl Default for FetchSpec {
    fn default() -> Self {
        Self {
            service: "HTTP".to_string(),
            method: "GET".to_string(),
            url: String::new(),
            headers: Map::new(),
            body: None,
            timeout_secs: 30,
            reference_doctype: None,
            reference_docname: None,
            description: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FetchOutcome {
    pub status: u16,
    pub headers: Map<String, Json>,
    pub body_text: String,
    pub body_json: Option<Json>,
    pub request_id: String,
}

async fn log_request(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    spec: &FetchSpec,
    request_id: &str,
) -> Result<String, String> {
    if !registry.contains("Integration Request") {
        return Ok(String::new());
    }
    let mut doc = Document::new();
    doc.set("integration_request_service", spec.service.clone());
    doc.set("status", "Queued".to_string());
    doc.set("is_remote_request", json!(1));
    doc.set("request_id", request_id.to_string());
    doc.set("url", spec.url.clone());
    doc.set(
        "request_headers",
        serde_json::to_string(&mask_headers(&spec.headers)).unwrap_or_default(),
    );
    let body_text = spec
        .body
        .as_ref()
        .map(|b| mask_body(&serde_json::to_string(b).unwrap_or_default()))
        .unwrap_or_default();
    doc.set("data", body_text);
    if let Some(rdt) = &spec.reference_doctype {
        doc.set("reference_doctype", rdt.clone());
    }
    if let Some(rdn) = &spec.reference_docname {
        doc.set("reference_docname", rdn.clone());
    }
    if let Some(desc) = &spec.description {
        doc.set("request_description", desc.clone());
    }
    let created = document_service::create_with_options(
        ctx,
        db,
        registry,
        "Integration Request",
        doc,
        &system_user(),
        document_service::SaveOptions {
            ignore_permissions: true,
            ..Default::default()
        },
    )
    .await
    .map_err(|err| err.to_string())?;
    created
        .name()
        .map(str::to_string)
        .ok_or_else(|| "integration request has no name".to_string())
}

#[allow(clippy::too_many_arguments)]
async fn finish_log(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    log_name: &str,
    status: &str,
    response_headers: &Map<String, Json>,
    output: &str,
    error: &str,
) {
    if log_name.is_empty() || !registry.contains("Integration Request") {
        return;
    }
    let mut patch = Document::new();
    patch.set("status", status.to_string());
    patch.set(
        "response_headers",
        serde_json::to_string(&mask_headers(response_headers)).unwrap_or_default(),
    );
    patch.set("output", mask_body(output));
    patch.set("error", error.to_string());
    let _ = document_service::update_with_options(
        ctx,
        db,
        registry,
        "Integration Request",
        log_name,
        patch,
        &system_user(),
        document_service::SaveOptions {
            ignore_permissions: true,
            ..Default::default()
        },
    )
    .await;
}

/// Perform an outbound HTTP call, logging it as an Integration Request.
/// Returns the outcome; HTTP error statuses are data here (the caller
/// decides), transport failures map to status 0 with `error` set.
pub async fn fetch(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    spec: &FetchSpec,
) -> Result<FetchOutcome, String> {
    let request_id = uuid::Uuid::new_v4().simple().to_string();
    let log_name = log_request(ctx, db, registry, spec, &request_id)
        .await
        .unwrap_or_default();

    let method = spec.method.to_ascii_uppercase();
    let url = spec.url.trim();
    if url.is_empty() {
        let err = "url is required".to_string();
        finish_log(
            ctx,
            db,
            registry,
            &log_name,
            "Failed",
            &Map::new(),
            "",
            &err,
        )
        .await;
        return Err(err);
    }
    let timeout = spec.timeout_secs.clamp(1, 120);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(timeout))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .map_err(|err| err.to_string())?;
    let mut request = match method.as_str() {
        "GET" => client.get(url),
        "PUT" => client.put(url),
        "PATCH" => client.patch(url),
        "DELETE" => client.delete(url),
        "POST" => client.post(url),
        other => {
            let err = format!("unsupported method {other}");
            finish_log(
                ctx,
                db,
                registry,
                &log_name,
                "Failed",
                &Map::new(),
                "",
                &err,
            )
            .await;
            return Err(err);
        }
    };
    for (key, value) in &spec.headers {
        if let Some(v) = value.as_str() {
            request = request.header(key, v);
        }
    }
    if method != "GET" {
        let body_text = spec
            .body
            .as_ref()
            .map(|b| serde_json::to_string(b).unwrap_or_default())
            .unwrap_or_default();
        request = request.body(body_text);
    }

    match request.send().await {
        Ok(response) => {
            let status = response.status().as_u16();
            let resp_headers = headers_to_json(response.headers());
            let text = response.text().await.unwrap_or_default();
            let body_json = serde_json::from_str::<Json>(&text).ok();
            let final_status = if status >= 400 { "Failed" } else { "Completed" };
            let error_text = if status >= 400 {
                format!("HTTP {status}")
            } else {
                String::new()
            };
            finish_log(
                ctx,
                db,
                registry,
                &log_name,
                final_status,
                &resp_headers,
                &text,
                &error_text,
            )
            .await;
            Ok(FetchOutcome {
                status,
                headers: resp_headers,
                body_text: text,
                body_json,
                request_id,
            })
        }
        Err(err) => {
            let message = err.to_string();
            finish_log(
                ctx,
                db,
                registry,
                &log_name,
                "Failed",
                &Map::new(),
                "",
                &message,
            )
            .await;
            Err(message)
        }
    }
}

/// Read a settings Single (Google/LDAP/Geolocation) as a field map.
pub async fn settings_map(
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    doctype: &str,
) -> Map<String, Json> {
    let admin = system_user();
    match document_service::get(db, registry, doctype, doctype, &admin).await {
        Ok(doc) => doc.as_json().as_object().cloned().unwrap_or_default(),
        Err(_) => Map::new(),
    }
}

/// Geocode an address via the configured provider (Nominatim default).
pub async fn geocode(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    query: &str,
) -> Result<Json, String> {
    let settings = settings_map(db, registry, "Geolocation Settings").await;
    let provider = settings
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or("Nominatim")
        .to_string();
    let api_key = settings
        .get("api_key")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let base = settings
        .get("base_url")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().trim_end_matches('/').to_string());

    let (url, headers) = match provider.as_str() {
        "Geoapify" => {
            let base = base.unwrap_or_else(|| "https://api.geoapify.com/v1/geocode".to_string());
            let mut headers = Map::new();
            if !api_key.is_empty() {
                headers.insert(
                    "Authorization".to_string(),
                    Json::String(format!("Bearer {api_key}")),
                );
            }
            (
                format!("{base}/search?text={}", urlencoding(query)),
                headers,
            )
        }
        "HERE" => {
            let base = base.unwrap_or_else(|| "https://geocode.search.hereapi.com/v1".to_string());
            let mut headers = Map::new();
            if !api_key.is_empty() {
                headers.insert(
                    "Authorization".to_string(),
                    Json::String(format!("Bearer {api_key}")),
                );
            }
            (format!("{base}/geocode?q={}", urlencoding(query)), headers)
        }
        _ => {
            // Nominatim (default): public endpoint, descriptive UA via
            // the shared client headers.
            let base = base.unwrap_or_else(|| "https://nominatim.openstreetmap.org".to_string());
            let mut headers = Map::new();
            headers.insert(
                "User-Agent".to_string(),
                Json::String("doktype/0.1 (geocoding)".to_string()),
            );
            (
                format!(
                    "{base}/search?q={}&format=json&addressdetails=1&limit=5",
                    urlencoding(query)
                ),
                headers,
            )
        }
    };

    let spec = FetchSpec {
        service: format!("Geocoding:{provider}"),
        method: "GET".to_string(),
        url,
        headers,
        ..Default::default()
    };
    let outcome = fetch(ctx, db, registry, &spec).await?;
    if outcome.status >= 400 {
        return Err(format!("geocoding provider responded {}", outcome.status));
    }
    // Normalize to [{lat, lon, display_name}] across providers.
    let results = normalize_geocode_results(&provider, outcome.body_json.as_ref());
    Ok(json!({
        "provider": provider,
        "results": results,
        "request_id": outcome.request_id,
    }))
}

fn urlencoding(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn normalize_geocode_results(provider: &str, body: Option<&Json>) -> Vec<Json> {
    let Some(body) = body else {
        return Vec::new();
    };
    match provider {
        "Geoapify" => body
            .get("features")
            .and_then(|v| v.as_array())
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        let props = row.get("properties")?;
                        let lat = props.get("lat")?;
                        let lon = props.get("lon")?;
                        Some(json!({
                            "lat": lat,
                            "lon": lon,
                            "display_name": props.get("formatted").cloned().unwrap_or(Json::Null),
                        }))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        "HERE" => body
            .get("items")
            .and_then(|v| v.as_array())
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        let pos = row.get("position")?;
                        Some(json!({
                            "lat": pos.get("lat"),
                            "lon": pos.get("lng"),
                            "display_name": row.get("title").cloned().unwrap_or(Json::Null),
                        }))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        _ => body
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|row| {
                        json!({
                            "lat": row.get("lat").cloned().unwrap_or(Json::Null),
                            "lon": row.get("lon").cloned().unwrap_or(Json::Null),
                            "display_name": row.get("display_name").cloned().unwrap_or(Json::Null),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// Post a Slack message via a named Slack Webhook URL (logged as an
/// Integration Request like every outbound call).
pub async fn slack_notify(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    webhook_name: &str,
    text: &str,
    fields: &Map<String, Json>,
) -> Result<FetchOutcome, String> {
    let hook = document_service::get(
        db,
        registry,
        "Slack Webhook URL",
        webhook_name,
        &system_user(),
    )
    .await
    .map_err(|err| err.to_string())?;
    let hook_json = hook.as_json();
    let url = hook_json
        .get("webhook_url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if url.is_empty() {
        return Err(format!("Slack Webhook URL {webhook_name} has no url"));
    }
    let mut payload = json!({"text": text});
    if !fields.is_empty() {
        payload["blocks"] = json!([{
            "type": "section",
            "fields": fields
                .iter()
                .map(|(k, v)| {
                    let value = match v {
                        Json::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    json!({"type": "mrkdwn", "text": format!("*{k}*
        {value}")})
                })
                .collect::<Vec<_>>(),
        }]);
    }
    let spec = FetchSpec {
        service: format!("Slack:{webhook_name}"),
        method: "POST".to_string(),
        url,
        headers: Map::new(),
        body: Some(payload),
        ..Default::default()
    };
    fetch(ctx, db, registry, &spec).await
}

/// CallWebhook helper used by the automation engine: route through
/// `fetch` so the call lands in the Integration Request log.
pub async fn fetch_webhook(
    ctx: &AppContext,
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    url: &str,
    method: &str,
    headers: &Map<String, Json>,
    body: &Json,
) -> Result<FetchOutcome, String> {
    let spec = FetchSpec {
        service: "Webhook".to_string(),
        method: method.to_string(),
        url: url.to_string(),
        headers: headers.clone(),
        body: Some(body.clone()),
        ..Default::default()
    };
    fetch(ctx, db, registry, &spec).await
}

/// Escape a value for embedding in an LDAP search filter (RFC 4515).
pub fn escape_ldap_filter_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '*' => out.push_str("\\2a"),
            '(' => out.push_str("\\28"),
            ')' => out.push_str("\\29"),
            '\\' => out.push_str("\\5c"),
            '\0' => out.push_str("\\00"),
            other => out.push(other),
        }
    }
    out
}

/// Escape a value for embedding in a distinguished name (RFC 4514).
pub fn escape_ldap_dn_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 4);
    for (i, c) in value.chars().enumerate() {
        let escape = matches!(c, ',' | '=' | '+' | '<' | '>' | '#' | ';' | '\\' | '"')
            || (i == 0 && (c == ' ' || c == '#'));
        if escape {
            out.push('\\');
        }
        out.push(c);
    }
    if out.ends_with(' ') && !out.ends_with("\\ ") {
        out.pop();
        out.push_str("\\ ");
    }
    out
}

/// Build the user DN from an `ldap_search_string` DN template such as
/// `uid={0}` or `cn=%s`, appending the base DN when the template does
/// not already end with it. Returns `None` when the search string is a
/// filter (contains parentheses) or empty — callers then search instead.
pub fn ldap_user_dn(search_string: &str, base_dn: &str, username: &str) -> Option<String> {
    let template = search_string.trim();
    if template.is_empty() || template.contains('(') || !template.contains('=') {
        return None;
    }
    let escaped = escape_ldap_dn_value(username);
    let mut dn = template
        .replace("{0}", &escaped)
        .replace("{username}", &escaped)
        .replace("%s", &escaped);
    if dn == template && !template.contains("{0}") && !template.contains("%s") {
        // No placeholder: template is taken as the literal RDN.
    }
    let base = base_dn.trim();
    if !base.is_empty()
        && !dn
            .to_ascii_lowercase()
            .ends_with(&base.to_ascii_lowercase())
    {
        dn = format!("{dn},{base}");
    }
    Some(dn)
}

/// Build the search filter from `ldap_search_string`: an explicit filter
/// template (with `{username}`/`{0}`/`%s` placeholder) or the default
/// `(uid=<user>)` when the setting is a DN template or empty.
pub fn ldap_search_filter(search_string: &str, username: &str) -> String {
    let template = search_string.trim();
    let escaped = escape_ldap_filter_value(username);
    if template.contains('(') {
        return template
            .replace("{username}", &escaped)
            .replace("{0}", &escaped)
            .replace("%s", &escaped);
    }
    format!("(uid={escaped})")
}

fn setting_str(settings: &Map<String, Json>, key: &str, default: &str) -> String {
    settings
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
        .to_string()
}

fn setting_flag(settings: &Map<String, Json>, key: &str) -> bool {
    match settings.get(key) {
        Some(Json::Bool(b)) => *b,
        Some(Json::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        Some(Json::String(s)) => matches!(s.trim(), "1" | "true" | "True" | "yes"),
        _ => false,
    }
}

/// LDAP directory authentication against the `LDAP Settings` single:
/// resolve the user DN (DN template or search), then bind as the user.
/// Returns a JSON outcome instead of erroring so callers (and the
/// future login wiring) can treat "directory unreachable" and "bad
/// password" distinctly. Passwords are never logged.
pub async fn ldap_authenticate(
    db: &sea_orm_turso::TursoConnection,
    registry: &DocTypeRegistry,
    username: &str,
    password: &str,
) -> Json {
    let settings = settings_map(db, registry, "LDAP Settings").await;
    if !setting_flag(&settings, "enabled") {
        return json!({"enabled": false, "authenticated": false, "reason": "LDAP is disabled in LDAP Settings"});
    }
    let url = setting_str(&settings, "ldap_server_url", "ldap://localhost:389");
    let base_dn = setting_str(&settings, "base_dn", "");
    let search_string = setting_str(&settings, "ldap_search_string", "");
    let tls_mode = setting_str(&settings, "ssl_tls_mode", "");
    if username.trim().is_empty() || password.is_empty() {
        return json!({"enabled": true, "authenticated": false, "reason": "empty credentials"});
    }

    let work = async {
        use ldap3::{LdapConnAsync, LdapConnSettings, Scope, SearchEntry};
        let err = |e: ldap3::result::LdapError| e.to_string();
        let settings_tls = LdapConnSettings::new()
            .set_starttls(tls_mode.eq_ignore_ascii_case("Start TLS") && url.starts_with("ldap://"));
        let (conn, mut ldap) = LdapConnAsync::with_settings(settings_tls, url.as_str())
            .await
            .map_err(err)?;
        ldap3::drive!(conn);
        let candidate_dns: Vec<String> = match ldap_user_dn(&search_string, &base_dn, username) {
            Some(dn) => vec![dn],
            None => {
                let filter = ldap_search_filter(&search_string, username);
                let (rs, _sr) = ldap
                    .search(
                        if base_dn.is_empty() {
                            "dc=example,dc=com"
                        } else {
                            &base_dn
                        },
                        Scope::Subtree,
                        &filter,
                        vec!["dn"],
                    )
                    .await
                    .map_err(err)?
                    .success()
                    .map_err(err)?;
                rs.into_iter()
                    .map(|e| SearchEntry::construct(e).dn)
                    .collect()
            }
        };
        let Some(dn) = candidate_dns.first().cloned() else {
            return Ok::<Json, String>(
                json!({"enabled": true, "authenticated": false, "reason": "user not found in directory"}),
            );
        };
        let bind = ldap.simple_bind(&dn, password).await.map_err(err)?;
        if bind.success().is_err() {
            return Ok(
                json!({"enabled": true, "authenticated": false, "reason": "invalid credentials"}),
            );
        }
        // Bound as the user: read the mapped profile attributes.
        let wanted = [
            ("email", setting_str(&settings, "ldap_email_field", "mail")),
            (
                "username",
                setting_str(&settings, "ldap_username_field", "uid"),
            ),
            (
                "first_name",
                setting_str(&settings, "ldap_first_name_field", "givenName"),
            ),
            (
                "middle_name",
                setting_str(&settings, "ldap_middle_name_field", ""),
            ),
            (
                "last_name",
                setting_str(&settings, "ldap_last_name_field", "sn"),
            ),
            (
                "phone",
                setting_str(&settings, "ldap_phone_field", "telephoneNumber"),
            ),
            (
                "mobile",
                setting_str(&settings, "ldap_mobile_field", "mobile"),
            ),
        ];
        let attrs: Vec<&str> = wanted
            .iter()
            .map(|(_, f)| f.as_str())
            .filter(|f| !f.is_empty())
            .collect();
        let mut profile = json!({"enabled": true, "authenticated": true, "dn": dn});
        if let Ok((rs, _sr)) = ldap
            .search(&dn, Scope::Base, "(objectClass=*)", attrs)
            .await
            .map_err(err)
            .and_then(|r| r.success().map_err(err))
        {
            if let Some(entry) = rs.into_iter().next() {
                let se = SearchEntry::construct(entry);
                let obj = profile.as_object_mut().expect("profile object");
                for (key, field) in &wanted {
                    if field.is_empty() {
                        continue;
                    }
                    if let Some(values) = se.attrs.get(field.as_str()) {
                        if let Some(first) = values.first() {
                            obj.insert(key.to_string(), Json::String(first.clone()));
                        }
                    }
                }
            }
        }
        let _ = ldap.unbind().await;
        Ok(profile)
    };

    match tokio::time::timeout(std::time::Duration::from_secs(15), work).await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(err)) => {
            json!({"enabled": true, "authenticated": false, "reason": format!("directory error: {err}")})
        }
        Err(_) => {
            json!({"enabled": true, "authenticated": false, "reason": "directory timeout"})
        }
    }
}

/// Capabilities document for `doktype.integrations.capabilities`.
pub fn capabilities() -> Json {
    json!({
        "providers": ["Nominatim", "Geoapify", "HERE"],
        "settings_doctypes": ["Google Settings", "LDAP Settings", "Geolocation Settings"],
        "log_doctype": "Integration Request",
        "methods": ["GET", "POST", "PUT", "PATCH", "DELETE"],
        "notes": [
            "Outbound calls are logged as Integration Request rows with secrets masked.",
            "Slack notifications via named Slack Webhook URL rows (doktype.integrations.slack).",
            "LDAP directory auth via doktype.integrations.ldap_authenticate (DN-template or search + user bind; login-page wiring is a follow-up pending a live directory test).",
            "Google Calendar/Contacts sync is not implemented.",
        ],
    })
}

pub fn header_map_from(value: Option<&Json>) -> Map<String, Json> {
    match value {
        Some(Json::Object(map)) => map.clone(),
        Some(Json::String(s)) => serde_json::from_str(s).unwrap_or_default(),
        _ => Map::new(),
    }
}

pub type HeaderMapJson = HashMap<String, String>;

#[cfg(test)]
mod ldap_tests {
    use super::*;

    #[test]
    fn filter_escaping_neutralizes_wildcards_and_parens() {
        assert_eq!(
            escape_ldap_filter_value("a*b(c)d\\e"),
            "a\\2ab\\28c\\29d\\5ce"
        );
        assert_eq!(escape_ldap_filter_value("plain"), "plain");
    }

    #[test]
    fn dn_template_appends_base_once() {
        assert_eq!(
            ldap_user_dn("uid={0}", "dc=example,dc=com", "jane"),
            Some("uid=jane,dc=example,dc=com".to_string())
        );
        assert_eq!(
            ldap_user_dn("uid=%s,dc=example,dc=com", "dc=example,dc=com", "jane"),
            Some("uid=jane,dc=example,dc=com".to_string())
        );
        // Commas in the username are DN-escaped, not structural.
        assert_eq!(
            ldap_user_dn("uid={0}", "dc=example,dc=com", "a,b"),
            Some("uid=a\\,b,dc=example,dc=com".to_string())
        );
    }

    #[test]
    fn filter_templates_substitute_and_escape() {
        assert_eq!(
            ldap_search_filter("(uid={username})", "j*ne"),
            "(uid=j\\2ane)"
        );
        assert_eq!(
            ldap_search_filter("(sAMAccountName=%s)", "jane"),
            "(sAMAccountName=jane)"
        );
        assert_eq!(ldap_search_filter("", "jane"), "(uid=jane)");
        assert_eq!(ldap_search_filter("uid={0}", "jane"), "(uid=jane)");
    }

    #[test]
    fn filter_string_is_not_treated_as_dn_template() {
        assert_eq!(ldap_user_dn("(uid={0})", "dc=example,dc=com", "jane"), None);
        assert_eq!(ldap_user_dn("", "dc=example,dc=com", "jane"), None);
    }
}
