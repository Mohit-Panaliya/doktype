use serde::{Deserialize, Serialize};

use crate::models::_entities::users;

#[derive(Debug, Deserialize, Serialize)]
pub struct LoginResponse {
    pub token: String,
    pub pid: String,
    pub name: String,
    pub is_verified: bool,
    /// Mirrors the `csrf_token` cookie for clients that authenticate via `sid`.
    pub csrf_token: String,
}

impl LoginResponse {
    #[must_use]
    pub fn new(user: &users::Model, token: &str, csrf_token: &str) -> Self {
        Self {
            token: token.to_owned(),
            pid: user.pid.to_string(),
            name: user.name.clone(),
            is_verified: user.email_verified_at.is_some(),
            csrf_token: csrf_token.to_owned(),
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct CurrentResponse {
    pub pid: String,
    pub name: String,
    pub email: String,
    pub roles: Vec<String>,
    /// Build variant: `full`, `lite` or `web`.
    pub edition: &'static str,
    /// Feature switches the Desk uses to turn UI surfaces on or off.
    pub features: Features,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Features {
    pub dev: bool,
    pub scripts: bool,
    pub pdf: bool,
    pub realtime: bool,
}

impl Features {
    #[must_use]
    fn current() -> Self {
        Self {
            // Process manager / Dev page is the only full-only surface.
            dev: cfg!(feature = "full"),
            // Typst and QuickJS ship in every edition today.
            scripts: true,
            pdf: true,
            realtime: true,
        }
    }
}

fn edition() -> &'static str {
    // `lite` is the baseline; the separate `doktype-web` crate is the web host.
    if cfg!(feature = "full") {
        "full"
    } else {
        "lite"
    }
}

impl CurrentResponse {
    #[must_use]
    pub fn new(user: &users::Model, roles: Vec<String>) -> Self {
        Self {
            pid: user.pid.to_string(),
            name: user.name.clone(),
            email: user.email.clone(),
            roles,
            edition: edition(),
            features: Features::current(),
        }
    }
}
