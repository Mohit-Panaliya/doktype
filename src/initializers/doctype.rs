use async_trait::async_trait;
use loco_rs::{
    app::{AppContext, Initializer},
    Error, Result,
};
use sea_orm::{ConnectionTrait, IntoActiveModel};
use std::sync::Arc;

use crate::{
    doctype::{seed_doctypes, DocType, DocTypeRegistry, SharedRegistry},
    models::users::{self, RegisterParams},
    shared,
};

pub struct DocTypeInitializer;

/// Frappe's own metadata tables plus the doktype-specific ones. All are additive
/// `CREATE IF NOT EXISTS`, so upgrades never destroy data.
const BOOTSTRAP_SQL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS \"__doktype_doctype\" (\"name\" TEXT PRIMARY KEY, \"definition\" TEXT NOT NULL, \"modified\" TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS \"__doktype_user_roles\" (\"user_email\" TEXT NOT NULL, \"role\" TEXT NOT NULL, PRIMARY KEY (\"user_email\", \"role\"))",
    "CREATE TABLE IF NOT EXISTS \"tabSeries\" (\"name\" TEXT PRIMARY KEY, \"current\" INTEGER NOT NULL DEFAULT 0)",
    "CREATE TABLE IF NOT EXISTS \"tabSingles\" (\"doctype\" TEXT NOT NULL, \"fieldname\" TEXT NOT NULL, \"value\" TEXT, PRIMARY KEY (\"doctype\", \"fieldname\"))",
    "CREATE TABLE IF NOT EXISTS \"tabVersion\" (\"name\" TEXT PRIMARY KEY, \"creation\" TEXT NOT NULL, \"modified\" TEXT NOT NULL, \"modified_by\" TEXT NOT NULL, \"owner\" TEXT NOT NULL, \"docstatus\" INTEGER NOT NULL DEFAULT 0, \"idx\" INTEGER NOT NULL DEFAULT 0, \"ref_doctype\" TEXT NOT NULL, \"docname\" TEXT NOT NULL, \"data\" TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS \"tabVersion__doc\" ON \"tabVersion\" (\"ref_doctype\", \"docname\")",
    "CREATE TABLE IF NOT EXISTS \"__doktype_session\" (\"sid\" TEXT PRIMARY KEY, \"user_pid\" TEXT NOT NULL, \"email\" TEXT NOT NULL, \"created\" TEXT NOT NULL, \"last_seen\" TEXT NOT NULL, \"user_agent\" TEXT)",
    "CREATE INDEX IF NOT EXISTS \"__doktype_session__email\" ON \"__doktype_session\" (\"email\")",
    "CREATE TABLE IF NOT EXISTS \"__doktype_api_key\" (\"api_key\" TEXT PRIMARY KEY, \"email\" TEXT NOT NULL, \"secret\" TEXT NOT NULL, \"created\" TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS \"__doktype_api_key__email\" ON \"__doktype_api_key\" (\"email\")",
    "CREATE TABLE IF NOT EXISTS \"__doktype_user_permission\" (\"user_email\" TEXT NOT NULL, \"allow\" TEXT NOT NULL, \"for_value\" TEXT NOT NULL, \"applicable_for\" TEXT NOT NULL DEFAULT '', \"apply_to_all_doctypes\" INTEGER NOT NULL DEFAULT 1, \"creation\" TEXT NOT NULL, PRIMARY KEY (\"user_email\", \"allow\", \"for_value\", \"applicable_for\"))",
    "CREATE INDEX IF NOT EXISTS \"__doktype_user_permission__user\" ON \"__doktype_user_permission\" (\"user_email\")",
    "CREATE TABLE IF NOT EXISTS \"__doktype_doc_share\" (\"name\" TEXT PRIMARY KEY, \"share_doctype\" TEXT NOT NULL, \"doc_name\" TEXT NOT NULL, \"user_email\" TEXT NOT NULL DEFAULT '', \"role\" TEXT NOT NULL DEFAULT '', \"everyone\" INTEGER NOT NULL DEFAULT 0, \"read\" INTEGER NOT NULL DEFAULT 1, \"write\" INTEGER NOT NULL DEFAULT 0, \"share\" INTEGER NOT NULL DEFAULT 0, \"creation\" TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS \"__doktype_doc_share__doc\" ON \"__doktype_doc_share\" (\"share_doctype\", \"doc_name\")",
    "CREATE INDEX IF NOT EXISTS \"__doktype_doc_share__user\" ON \"__doktype_doc_share\" (\"user_email\")",
];

#[async_trait]
impl Initializer for DocTypeInitializer {
    fn name(&self) -> String {
        "doctype".to_string()
    }

    async fn before_run(&self, ctx: &AppContext) -> Result<()> {
        ensure_registry(ctx).await?;

        // Resume any column conversion interrupted by a restart.
        crate::schema_migrations::spawn(ctx.clone());

        // Load user JavaScript hooks/methods into the sandbox index.
        crate::scripts::reload(ctx).await?;

        ensure_admin(ctx).await?;
        crate::users_sync::ensure_roles(ctx).await?;
        crate::users_sync::mirror_all(ctx).await?;
        crate::scheduler::spawn(ctx.clone());
        Ok(())
    }
}

/// Load (or seed) every DocType, sync its table, and publish the registry in
/// the shared store. Idempotent: a no-op returning the existing registry when
/// one is already published (server boot). Loco *tasks* do not run
/// initializers, so task code that needs DocType metadata (app bundles,
/// OpenAPI export, watch mode) calls this first.
pub async fn ensure_registry(ctx: &AppContext) -> Result<SharedRegistry> {
    if let Ok(existing) = shared::registry(ctx) {
        return Ok(existing);
    }
    let turso = shared::turso_db(ctx)?;
    let conn = turso.connection();

    for statement in BOOTSTRAP_SQL {
        conn.execute_unprepared(statement)
            .await
            .map_err(|err| Error::Message(format!("bootstrap schema: {err}")))?;
    }

    let mut defs = DocType::load_all(conn)
        .await
        .map_err(|err| Error::Message(format!("load DocType metadata: {err}")))?;
    if defs.is_empty() {
        defs = seed_doctypes();
    } else {
        // Upgrades add built-in DocTypes (User, Role, ...) without
        // touching any that already exist.
        for builtin in seed_doctypes() {
            if !defs.iter().any(|dt| dt.name == builtin.name) {
                defs.push(builtin);
            }
        }
    }

    // Register everything first so link/child validation sees the full set.
    let registry = Arc::new(DocTypeRegistry::new());
    for dt in &defs {
        registry.insert(dt.clone());
    }
    for dt in &defs {
        dt.validate()
            .map_err(|err| Error::Message(format!("DocType {}: {err}", dt.name)))?;
        dt.validate_refs(&registry)
            .map_err(|err| Error::Message(format!("DocType {}: {err}", dt.name)))?;
        dt.ensure_table(&turso)
            .await
            .map_err(|err| Error::Message(format!("sync table for {}: {err}", dt.name)))?;
        dt.save_meta(conn)
            .await
            .map_err(|err| Error::Message(format!("save DocType {}: {err}", dt.name)))?;
    }
    tracing::info!(count = defs.len(), "DocTypes loaded");
    ctx.shared_store.insert(registry.clone() as SharedRegistry);
    Ok(registry)
}

/// Bootstraps a working administrator on first run. Override the credentials
/// with DOKTYPE_ADMIN_EMAIL / DOKTYPE_ADMIN_PASSWORD.
async fn ensure_admin(ctx: &AppContext) -> Result<()> {
    let using_defaults = std::env::var("DOKTYPE_ADMIN_PASSWORD").is_err();
    let email =
        std::env::var("DOKTYPE_ADMIN_EMAIL").unwrap_or_else(|_| "admin@example.com".to_string());
    let password = std::env::var("DOKTYPE_ADMIN_PASSWORD").unwrap_or_else(|_| "admin".to_string());

    let user = match users::Model::find_by_email(&ctx.db, &email).await {
        Ok(user) => user,
        Err(_) => {
            let params = RegisterParams {
                email: email.clone(),
                password,
                name: "Administrator".to_string(),
            };
            match users::Model::create_with_password(&ctx.db, &params).await {
                Ok(user) => match user.into_active_model().verified(&ctx.db).await {
                    Ok(user) => user,
                    Err(err) => {
                        tracing::warn!("Could not verify bootstrap admin: {err}");
                        return Ok(());
                    }
                },
                Err(err) => {
                    tracing::warn!(
                        email,
                        "Could not create bootstrap admin (set DOKTYPE_ADMIN_EMAIL/PASSWORD): {err}"
                    );
                    return Ok(());
                }
            }
        }
    };

    for role in ["Administrator", "System Manager"] {
        crate::authz::grant_role(ctx, &user.email, role).await?;
    }
    if let Err(err) = crate::api_keys::ensure(ctx, &user.email, &user.api_key).await {
        tracing::warn!("Could not provision api key: {err}");
    }

    if using_defaults {
        tracing::warn!(
            email = %user.email,
            "Using default admin password 'admin' — set DOKTYPE_ADMIN_PASSWORD for anything beyond local development"
        );
    } else {
        tracing::info!(email = %user.email, "Bootstrap administrator ready");
    }
    Ok(())
}
