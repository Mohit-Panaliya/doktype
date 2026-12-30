use axum::http::StatusCode;
use loco_rs::{controller::ErrorDetail, prelude::*};
use serde_json::json;

use crate::{authz, doctype::DocType, permissions, shared};

fn forbidden(message: impl Into<String>) -> Error {
    Error::CustomError(StatusCode::FORBIDDEN, ErrorDetail::with_reason(message))
}

fn is_meta_admin(user: &crate::permissions::UserContext) -> bool {
    user.is_admin() || user.has_role("System Manager")
}

/// Frappe Domain gating: a Module Def whose `restrict_to_domain` is set
/// hides its DocTypes unless the site runs that domain
/// (`DOKTYPE_DOMAIN`; unset = no restriction, Frappe's single-site default).
async fn domain_restricted_modules(ctx: &AppContext) -> std::collections::HashSet<String> {
    let domain = std::env::var("DOKTYPE_DOMAIN")
        .map(|v| v.trim().to_string())
        .unwrap_or_default();
    if domain.is_empty() {
        return std::collections::HashSet::new();
    }
    let Ok(db) = shared::turso_db(ctx) else {
        return std::collections::HashSet::new();
    };
    let registry = match shared::registry(ctx) {
        Ok(r) => r,
        Err(_) => return std::collections::HashSet::new(),
    };
    if !registry.contains("Module Def") {
        return std::collections::HashSet::new();
    }
    let user = crate::permissions::UserContext::new(
        "Administrator",
        vec!["Administrator".to_string(), "System Manager".to_string()],
    );
    let options = crate::document_service::ListOptions {
        limit: 500,
        fields: vec!["module_name".to_string(), "restrict_to_domain".to_string()],
        ..Default::default()
    };
    let Ok((rows, _)) =
        crate::document_service::list(db.connection(), &registry, "Module Def", &user, &options)
            .await
    else {
        return std::collections::HashSet::new();
    };
    rows.into_iter()
        .filter_map(|row| {
            let restrict = row
                .get("restrict_to_domain")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let module = row
                .get("module_name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            (!restrict.is_empty() && restrict != domain && !module.is_empty())
                .then(|| module.to_string())
        })
        .collect()
}

async fn list(auth: authz::Authenticated, State(ctx): State<AppContext>) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    let registry = shared::registry(&ctx)?;
    let hidden = domain_restricted_modules(&ctx).await;
    let mut out = Vec::new();
    for dt in registry.list() {
        if hidden.contains(&dt.module) {
            continue;
        }
        if is_meta_admin(&user) || permissions::can_read(&dt, &user) {
            out.push(dt.as_json());
        }
    }
    format::json(out)
}

async fn get_one(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
    Path(name): Path<String>,
) -> Result<Response> {
    authz::user_context(&ctx, &auth).await?;
    let registry = shared::registry(&ctx)?;
    match registry.get(&name) {
        Some(dt) => format::json(dt.as_json()),
        None => not_found(),
    }
}

async fn save(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
    Json(dt): Json<DocType>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    if !is_meta_admin(&user) {
        return Err(forbidden(
            "Only System Manager or Administrator can edit DocTypes",
        ));
    }
    // The Desk's sort-order control sends "ASC"/"DESC"; store Frappe's lowercase form.
    let mut dt = dt;
    dt.sort_order = dt.sort_order.trim().to_ascii_lowercase();
    if let Err(message) = dt.validate() {
        return bad_request(message);
    }

    let db = shared::turso_db(&ctx)?;
    let registry = shared::registry(&ctx)?;
    if let Err(message) = dt.validate_refs(&registry) {
        return bad_request(message);
    }
    if domain_restricted_modules(&ctx).await.contains(&dt.module) {
        return bad_request(format!(
            "Module {} is restricted to a domain other than this site's",
            dt.module
        ));
    }
    if registry.contains("Module Def")
        && !crate::initializers::doctype::module_def_exists(db.connection(), &dt.module).await
    {
        return bad_request(format!("Module Def {} does not exist", dt.module));
    }

    dt.ensure_table(&db)
        .await
        .map_err(|err| Error::Message(format!("sync table for {}: {err}", dt.name)))?;
    dt.ensure_fk_triggers(&db, &registry).await;
    if !registry.contains(&dt.name) {
        // UI/API-created DocTypes are custom (Frappe `custom` flag).
        dt.custom = true;
    }
    dt.apply_field_order();
    dt.save_meta(db.connection())
        .await
        .map_err(|err| Error::Message(format!("save doctype {}: {err}", dt.name)))?;
    registry.insert(dt.clone());
    // Re-merge Custom Field / Property Setter overlays over the new
    // standard definition (and sync any custom columns).
    crate::initializers::doctype::reload_registry(&ctx)
        .await
        .map_err(|err| Error::Message(format!("reload registry: {err}")))?;
    // Column type edits are backfilled in the background; the table stays
    // readable and writable while rows are converted in small batches.
    crate::schema_migrations::spawn(ctx.clone());

    format::json(json!({
        "name": dt.name,
        "table": dt.table(),
        "fields": dt.fields.len(),
    }))
}

async fn remove(
    auth: authz::Authenticated,
    State(ctx): State<AppContext>,
    Path(name): Path<String>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Result<Response> {
    let user = authz::user_context(&ctx, &auth).await?;
    if !is_meta_admin(&user) {
        return Err(forbidden(
            "Only System Manager or Administrator can delete DocTypes",
        ));
    }

    let registry = shared::registry(&ctx)?;
    let Some(dt) = registry.get(&name) else {
        return not_found();
    };

    if !dt.custom {
        return bad_request("Standard DocType cannot be deleted");
    }
    let db = shared::turso_db(&ctx)?;
    if query.get("drop").map(|v| v == "true").unwrap_or(false) {
        db.connection()
            .execute_unprepared(&format!(
                "DROP TABLE IF EXISTS {}",
                crate::doctype::quote_ident(&dt.table())
            ))
            .await
            .map_err(|err| Error::Message(format!("drop table for {name}: {err}")))?;
    }
    DocType::delete_meta(db.connection(), &name)
        .await
        .map_err(|err| Error::Message(format!("delete doctype {name}: {err}")))?;
    registry.remove(&name);

    format::json(json!({ "deleted": name }))
}

fn add_routes(routes: Routes) -> Routes {
    routes
        .add("/", get(list).post(save))
        .add("/{name}", get(get_one).delete(remove))
}

pub fn routes() -> Routes {
    add_routes(Routes::new().prefix("/api/doctype"))
}

pub fn admin_routes() -> Routes {
    add_routes(Routes::new().prefix("/admin/api/doctype"))
}
