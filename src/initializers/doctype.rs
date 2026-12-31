use async_trait::async_trait;
use loco_rs::{
    app::{AppContext, Initializer},
    environment::Environment,
    Error, Result,
};
use sea_orm::{ConnectionTrait, DbBackend, IntoActiveModel, Statement, Value as SqlValue};
use serde_json::{Map as JsonMap, Value as Json};
use std::collections::HashMap;
use std::sync::Arc;

use crate::{
    doctype::{seed_doctypes, DocField, DocType, DocTypeRegistry, SharedRegistry},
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

        // Run pending patches.txt migrations (Frappe runs them during
        // `bench migrate`; here at boot when a file is configured).
        crate::patches::run_at_boot(ctx).await?;

        // Scaffold seed fixtures own users.id 1..2 in tests; a boot-seeded
        // admin would collide (UNIQUE constraint). Prod/dev keep the
        // first-boot administrator.
        if ctx.environment != Environment::Test {
            ensure_admin(ctx).await?;
        }
        crate::users_sync::ensure_roles(ctx).await?;
        crate::users_sync::mirror_all(ctx).await?;
        crate::scheduler::spawn(ctx.clone());
        Ok(())
    }
}

/// Load (or seed) every DocType, sync its table, apply the Custom Field /
/// Property Setter overlays (Frappe `Meta.add_custom_fields` +
/// `apply_property_setters`), and publish the registry in the shared
/// store. Idempotent: a no-op returning the existing registry when one is
/// already published (server boot). Loco *tasks* do not run initializers,
/// so task code that needs DocType metadata (app bundles, OpenAPI export,
/// watch mode) calls this first.
pub async fn ensure_registry(ctx: &AppContext) -> Result<SharedRegistry> {
    if let Ok(existing) = shared::registry(ctx) {
        return Ok(existing);
    }
    let registry = Arc::new(DocTypeRegistry::new());
    let defs = load_merged_defs(ctx, None).await?;
    tracing::info!(count = defs.len(), "DocTypes loaded");
    for dt in defs {
        registry.insert(dt);
    }
    ctx.shared_store.insert(registry.clone() as SharedRegistry);
    Ok(registry)
}

/// Rebuild the published registry from storage: standard DocType
/// definitions with Custom Field / Property Setter overlays merged in.
/// Called after a Custom Field or Property Setter document changes and
/// after DocType saves. The stored definitions stay standard-only
/// (Frappe keeps customizations in DB rows merged at meta load, never
/// baked into the DocType JSON), while tables gain any custom columns.
pub async fn reload_registry(ctx: &AppContext) -> Result<SharedRegistry> {
    let registry = shared::registry(ctx)?;
    // Snapshot the published (merged) definitions so the reload can skip
    // table syncs and seed writes for DocTypes that did not change — a
    // full re-sync of every table made a single DocType save take ~26s.
    let previous: HashMap<String, String> = registry
        .list()
        .into_iter()
        .map(|dt| {
            (
                dt.name.clone(),
                serde_json::to_string(&dt).unwrap_or_default(),
            )
        })
        .collect();
    registry.replace_all(load_merged_defs(ctx, Some(previous)).await?);
    Ok(registry)
}

/// Whether a Module Def row exists for `module` (Frappe validates
/// `DocType.module` as a Link to Module Def on save).
pub async fn module_def_exists(conn: &sea_orm_turso::TursoConnection, module: &str) -> bool {
    match conn
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT \"name\" FROM \"tabModule Def\" WHERE \"module_name\" = ? LIMIT 1",
            [SqlValue::String(Some(module.to_string()))],
        ))
        .await
    {
        Ok(rows) => !rows.is_empty(),
        Err(_) => false,
    }
}

/// Insert the Module Def record for `module` if missing (boot seeding
/// for built-in modules; bundle installs bring their own modules).
pub async fn ensure_module_def(conn: &sea_orm_turso::TursoConnection, module: &str) {
    let module = module.trim();
    if module.is_empty() {
        return;
    }
    let now = crate::naming::now_str();
    let _ = conn
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT OR IGNORE INTO \"tabModule Def\" (\"name\", \"module_name\", \"app_name\", \"custom\", \"restrict_to_domain\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES (?, ?, '', 0, '', 'Administrator', ?, ?, 'Administrator', 0, 0)",
            [
                SqlValue::String(Some(module.to_string())),
                SqlValue::String(Some(module.to_string())),
                SqlValue::String(Some(now.clone())),
                SqlValue::String(Some(now.clone())),
            ],
        ))
        .await;
}

/// `previous` is the last published merged registry (name -> serialized
/// definition) for reloads; `None` is a first load (boot) and runs the
/// full sync + seed pass. Reloads skip table syncs/meta writes for
/// unchanged DocTypes and skip one-off upgrade/reference seeding, which
/// boot already applied in this process.
async fn load_merged_defs(
    ctx: &AppContext,
    previous: Option<HashMap<String, String>>,
) -> Result<Vec<DocType>> {
    let full = previous.is_none();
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

    // Anything not in the seed list is a user-created (custom) DocType;
    // Frappe marks those `custom = 1` (standard DocTypes stay
    // undeletable). Field order applies here so every consumer sees
    // fields in DocType order (Frappe `Meta.process`).
    let seed_names: Vec<String> = seed_doctypes().iter().map(|d| d.name.clone()).collect();
    for dt in &mut defs {
        if !seed_names.contains(&dt.name) {
            dt.custom = true;
        }
        dt.apply_field_order();
    }

    // Email parity refresh: built-in email definitions changed shape
    // (structured recipients, outgoing SSL). Refresh those standard
    // definitions from the seed before validation/persistence; Custom
    // Field/Property Setter overlays are still applied afterwards.
    for name in [
        "Email Queue",
        "Email Account",
        // Seed repairs: Link fields whose options index was wrong in
        // earlier builds (empty target silently skipped validation
        // until write-time checks became strict).
        "Automation Run",
        "Flow Run",
        "Flow Trigger",
        "Integration Request",
    ] {
        if let Some(existing) = defs.iter_mut().find(|dt| dt.name == name) {
            if let Some(builtin) = seed_doctypes().into_iter().find(|dt| dt.name == name) {
                *existing = builtin;
            }
        }
    }
    if !defs.iter().any(|dt| dt.name == "Email Queue Recipient") {
        if let Some(builtin) = seed_doctypes()
            .into_iter()
            .find(|dt| dt.name == "Email Queue Recipient")
        {
            defs.push(builtin);
        }
    }
    if !defs.iter().any(|dt| dt.name == "Reply To Address") {
        if let Some(builtin) = seed_doctypes()
            .into_iter()
            .find(|dt| dt.name == "Reply To Address")
        {
            defs.push(builtin);
        }
    }

    // Stored standard definitions, for skipping no-op meta writes: a
    // reload re-reads every definition but only changed ones
    // (new built-ins, the email refresh above, a DocType save) differ.
    let mut stored_defs: HashMap<String, Json> = HashMap::new();
    if let Ok(rows) = conn
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT \"name\", \"definition\" FROM \"__doktype_doctype\"",
        ))
        .await
    {
        for row in rows {
            if let (Ok(name), Ok(definition)) = (
                row.try_get::<String>("", "name"),
                row.try_get::<String>("", "definition"),
            ) {
                if let Ok(value) = serde_json::from_str::<Json>(&definition) {
                    stored_defs.insert(name, value);
                }
            }
        }
    }

    // Standard definitions first: validate against the full set, sync
    // tables (this creates tabCustom Field / tabProperty Setter on first
    // boot), and persist the standard JSON.
    let standard_registry = Arc::new(DocTypeRegistry::new());
    for dt in &defs {
        standard_registry.insert(dt.clone());
    }
    for dt in &defs {
        dt.validate()
            .map_err(|err| Error::Message(format!("DocType {}: {err}", dt.name)))?;
        dt.validate_refs(&standard_registry)
            .map_err(|err| Error::Message(format!("DocType {}: {err}", dt.name)))?;
        let stored_changed = stored_defs.get(&dt.name) != Some(&dt.as_json());
        if full || stored_changed {
            dt.ensure_table(&turso)
                .await
                .map_err(|err| Error::Message(format!("sync table for {}: {err}", dt.name)))?;
            dt.ensure_fk_triggers(&turso, &standard_registry).await;
        }
        if stored_changed {
            dt.save_meta(conn)
                .await
                .map_err(|err| Error::Message(format!("save DocType {}: {err}", dt.name)))?;
        }
    }

    let standard_by_name: HashMap<String, DocType> =
        defs.iter().map(|d| (d.name.clone(), d.clone())).collect();
    // Upgraded databases: Email Queue gained sender/message_html/
    // email_account in the Email Accounts slice — seed them as Custom
    // Fields (the overlay) when the stored definition predates them.
    if full
        && defs
            .iter()
            .any(|d| d.name == "Report" && d.field("script").is_none())
    {
        let now_rp = crate::naming::now_str();
        let _ = conn
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT OR IGNORE INTO \"tabCustom Field\" (\"name\", \"dt\", \"fieldname\", \"label\", \"fieldtype\", \"options\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES ('Report-script', 'Report', 'script', 'Script Method', 'Data', '', 'Administrator', ?, ?, 'Administrator', 0, 0)",
                [
                    SqlValue::String(Some(now_rp.clone())),
                    SqlValue::String(Some(now_rp.clone())),
                ],
            ))
            .await;
    }
    // Upgraded databases: Report gained reference_report/json/is_standard
    // in the Custom Reports slice — seed them as Custom Fields (the
    // overlay) when the stored definition predates them.
    if full
        && defs
            .iter()
            .any(|d| d.name == "Report" && d.field("reference_report").is_none())
    {
        let now_cr = crate::naming::now_str();
        for (cname, fname, label, ftype, options) in [
            (
                "Report-reference_report",
                "reference_report",
                "Reference Report",
                "Link",
                "Report",
            ),
            ("Report-json", "json", "JSON", "Text", ""),
            (
                "Report-is_standard",
                "is_standard",
                "Is Standard",
                "Data",
                "",
            ),
        ] {
            let _ = conn
                .execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT OR IGNORE INTO \"tabCustom Field\" (\"name\", \"dt\", \"fieldname\", \"label\", \"fieldtype\", \"options\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES (?, 'Report', ?, ?, ?, ?, 'Administrator', ?, ?, 'Administrator', 0, 0)",
                    [
                        SqlValue::String(Some(cname.to_string())),
                        SqlValue::String(Some(fname.to_string())),
                        SqlValue::String(Some(label.to_string())),
                        SqlValue::String(Some(ftype.to_string())),
                        SqlValue::String(Some(options.to_string())),
                        SqlValue::String(Some(now_cr.clone())),
                        SqlValue::String(Some(now_cr.clone())),
                    ],
                ))
                .await;
        }
    }
    if full
        && defs
            .iter()
            .any(|d| d.name == "File" && d.field("content_hash").is_none())
    {
        let now_ff = crate::naming::now_str();
        for (cname, fname, label) in [
            ("File-content_hash", "content_hash", "Content Hash"),
            ("File-thumbnail_url", "thumbnail_url", "Thumbnail URL"),
        ] {
            let _ = conn
                .execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT OR IGNORE INTO \"tabCustom Field\" (\"name\", \"dt\", \"fieldname\", \"label\", \"fieldtype\", \"options\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES (?, 'File', ?, ?, 'Data', '', 'Administrator', ?, ?, 'Administrator', 0, 0)",
                    [
                        SqlValue::String(Some(cname.to_string())),
                        SqlValue::String(Some(fname.to_string())),
                        SqlValue::String(Some(label.to_string())),
                        SqlValue::String(Some(now_ff.clone())),
                        SqlValue::String(Some(now_ff.clone())),
                    ],
                ))
                .await;
        }
    }
    // Upgraded databases: User gained `language` with the translations slice.
    if full
        && defs
            .iter()
            .any(|d| d.name == "User" && d.field("language").is_none())
    {
        let now_lang = crate::naming::now_str();
        let _ = conn
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT OR IGNORE INTO \"tabCustom Field\" (\"name\", \"dt\", \"fieldname\", \"label\", \"fieldtype\", \"options\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES ('User-language', 'User', 'language', 'Language', 'Link', 'Language', 'Administrator', ?, ?, 'Administrator', 0, 0)",
                [
                    SqlValue::String(Some(now_lang.clone())),
                    SqlValue::String(Some(now_lang.clone())),
                ],
            ))
            .await;
    }
    // Upgraded databases: Translation gained plural fields with .po support.
    if full
        && defs
            .iter()
            .any(|d| d.name == "Translation" && d.field("source_text_plural").is_none())
    {
        let now_tr = crate::naming::now_str();
        for (cname, fname, label, ftype) in [
            (
                "Translation-source_text_plural",
                "source_text_plural",
                "Source Text (Plural)",
                "Data",
            ),
            (
                "Translation-translated_text_plural",
                "translated_text_plural",
                "Translated Texts (Plural)",
                "Long Text",
            ),
        ] {
            let _ = conn
                .execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT OR IGNORE INTO \"tabCustom Field\" (\"name\", \"dt\", \"fieldname\", \"label\", \"fieldtype\", \"options\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES (?, 'Translation', ?, ?, ?, '', 'Administrator', ?, ?, 'Administrator', 0, 0)",
                    [
                        SqlValue::String(Some(cname.to_string())),
                        SqlValue::String(Some(fname.to_string())),
                        SqlValue::String(Some(label.to_string())),
                        SqlValue::String(Some(ftype.to_string())),
                        SqlValue::String(Some(now_tr.clone())),
                        SqlValue::String(Some(now_tr.clone())),
                    ],
                ))
                .await;
        }
    }
    // Upgraded databases: OAuth Client gained response_type/allowed_roles/
    // token_endpoint_auth_method with PKCE + implicit + role gating.
    if full
        && defs
            .iter()
            .any(|d| d.name == "OAuth Client" && d.field("response_type").is_none())
    {
        let now_oc = crate::naming::now_str();
        for (cname, fname, label, ftype, options) in [
            (
                "OAuth Client-response_type",
                "response_type",
                "Response Type",
                "Select",
                "Code\nToken",
            ),
            (
                "OAuth Client-allowed_roles",
                "allowed_roles",
                "Allowed Roles",
                "Table MultiSelect",
                "OAuth Client Role",
            ),
            (
                "OAuth Client-token_endpoint_auth_method",
                "token_endpoint_auth_method",
                "Token Endpoint Auth Method",
                "Select",
                "Client Secret Basic\nClient Secret Post\nNone",
            ),
        ] {
            let _ = conn
                .execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT OR IGNORE INTO \"tabCustom Field\" (\"name\", \"dt\", \"fieldname\", \"label\", \"fieldtype\", \"options\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES (?, 'OAuth Client', ?, ?, ?, ?, 'Administrator', ?, ?, 'Administrator', 0, 0)",
                    [
                        SqlValue::String(Some(cname.to_string())),
                        SqlValue::String(Some(fname.to_string())),
                        SqlValue::String(Some(label.to_string())),
                        SqlValue::String(Some(ftype.to_string())),
                        SqlValue::String(Some(options.to_string())),
                        SqlValue::String(Some(now_oc.clone())),
                        SqlValue::String(Some(now_oc.clone())),
                    ],
                ))
                .await;
        }
    }
    // Upgraded databases: Web Page gained slideshow/context_script/
    // main_section_html/dynamic_route and the Slideshow content type.
    if full
        && defs
            .iter()
            .any(|d| d.name == "Web Page" && d.field("slideshow").is_none())
    {
        let now_wp = crate::naming::now_str();
        for (cname, fname, label, ftype, options) in [
            (
                "Web Page-slideshow",
                "slideshow",
                "Slideshow",
                "Link",
                "Website Slideshow",
            ),
            (
                "Web Page-context_script",
                "context_script",
                "Context Script",
                "Code",
                "",
            ),
            (
                "Web Page-main_section_html",
                "main_section_html",
                "Main Section (HTML)",
                "Code",
                "",
            ),
            (
                "Web Page-dynamic_route",
                "dynamic_route",
                "Dynamic Route",
                "Check",
                "",
            ),
        ] {
            let _ = conn
                .execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT OR IGNORE INTO \"tabCustom Field\" (\"name\", \"dt\", \"fieldname\", \"label\", \"fieldtype\", \"options\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES (?, 'Web Page', ?, ?, ?, ?, 'Administrator', ?, ?, 'Administrator', 0, 0)",
                    [
                        SqlValue::String(Some(cname.to_string())),
                        SqlValue::String(Some(fname.to_string())),
                        SqlValue::String(Some(label.to_string())),
                        SqlValue::String(Some(ftype.to_string())),
                        SqlValue::String(Some(options.to_string())),
                        SqlValue::String(Some(now_wp.clone())),
                        SqlValue::String(Some(now_wp.clone())),
                    ],
                ))
                .await;
        }
        let _ = conn
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT OR IGNORE INTO \"tabProperty Setter\" (\"name\", \"doc_type\", \"doctype_or_field\", \"field_name\", \"property\", \"property_type\", \"value\", \"module\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES ('Web Page-content_type-options', 'Web Page', 'DocField', 'content_type', 'options', 'Data', ?, '', 'Administrator', ?, ?, 'Administrator', 0, 0)",
                [
                    SqlValue::String(Some(
                        "Rich Text\nMarkdown\nHTML\nPage Builder\nSlideshow".to_string(),
                    )),
                    SqlValue::String(Some(now_wp.clone())),
                    SqlValue::String(Some(now_wp.clone())),
                ],
            ))
            .await;
    }
    // Upgraded databases: User gained `user_image` with the portal account pages.
    if full
        && defs
            .iter()
            .any(|d| d.name == "User" && d.field("user_image").is_none())
    {
        let now_ui = crate::naming::now_str();
        let _ = conn
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT OR IGNORE INTO \"tabCustom Field\" (\"name\", \"dt\", \"fieldname\", \"label\", \"fieldtype\", \"options\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES ('User-user_image', 'User', 'user_image', 'User Image', 'Attach', '', 'Administrator', ?, ?, 'Administrator', 0, 0)",
                [
                    SqlValue::String(Some(now_ui.clone())),
                    SqlValue::String(Some(now_ui.clone())),
                ],
            ))
            .await;
    }
    // Upgraded databases: Print Format gained HTML/Jinja fields.
    if full
        && defs
            .iter()
            .any(|d| d.name == "Print Format" && d.field("print_format_type").is_none())
    {
        let now_pf = crate::naming::now_str();
        for (cname, fname, label, ftype) in [
            (
                "Print Format-print_format_type",
                "print_format_type",
                "Print Format Type",
                "Select",
            ),
            ("Print Format-html", "html", "HTML", "Code"),
            ("Print Format-css", "css", "CSS", "Code"),
        ] {
            let options = if fname == "print_format_type" {
                "Typst\nJinja"
            } else {
                ""
            };
            let _ = conn
                .execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT OR IGNORE INTO \"tabCustom Field\" (\"name\", \"dt\", \"fieldname\", \"label\", \"fieldtype\", \"options\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES (?, 'Print Format', ?, ?, ?, ?, 'Administrator', ?, ?, 'Administrator', 0, 0)",
                    [
                        SqlValue::String(Some(cname.to_string())),
                        SqlValue::String(Some(fname.to_string())),
                        SqlValue::String(Some(label.to_string())),
                        SqlValue::String(Some(ftype.to_string())),
                        SqlValue::String(Some(options.to_string())),
                        SqlValue::String(Some(now_pf.clone())),
                        SqlValue::String(Some(now_pf.clone())),
                    ],
                ))
                .await;
        }
    }
    // Upgraded databases: RQ Job gained `queue` with queue lanes.
    if full
        && defs
            .iter()
            .any(|d| d.name == "RQ Job" && d.field("queue").is_none())
    {
        let now_q = crate::naming::now_str();
        let _ = conn
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT OR IGNORE INTO \"tabCustom Field\" (\"name\", \"dt\", \"fieldname\", \"label\", \"fieldtype\", \"options\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES ('RQ Job-queue', 'RQ Job', 'queue', 'Queue', 'Select', 'short\ndefault\nlong', 'Administrator', ?, ?, 'Administrator', 0, 0)",
                [
                    SqlValue::String(Some(now_q.clone())),
                    SqlValue::String(Some(now_q.clone())),
                ],
            ))
            .await;
    }
    // Upgraded databases: ToDo gained assignment_rule with Assignment Rules.
    if full
        && defs
            .iter()
            .any(|d| d.name == "ToDo" && d.field("assignment_rule").is_none())
    {
        let now_ar = crate::naming::now_str();
        let _ = conn
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT OR IGNORE INTO \"tabCustom Field\" (\"name\", \"dt\", \"fieldname\", \"label\", \"fieldtype\", \"options\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES ('ToDo-assignment_rule', 'ToDo', 'assignment_rule', 'Assignment Rule', 'Link', 'Assignment Rule', 'Administrator', ?, ?, 'Administrator', 0, 0)",
                [
                    SqlValue::String(Some(now_ar.clone())),
                    SqlValue::String(Some(now_ar.clone())),
                ],
            ))
            .await;
    }
    // Upgraded databases: File gained `folder` in the Files page slice.
    if full
        && defs
            .iter()
            .any(|d| d.name == "File" && d.field("folder").is_none())
    {
        let now_folder = crate::naming::now_str();
        let _ = conn
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT OR IGNORE INTO \"tabCustom Field\" (\"name\", \"dt\", \"fieldname\", \"label\", \"fieldtype\", \"options\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES ('File-folder', 'File', 'folder', 'Folder', 'Data', '', 'Administrator', ?, ?, 'Administrator', 0, 0)",
                [
                    SqlValue::String(Some(now_folder.clone())),
                    SqlValue::String(Some(now_folder.clone())),
                ],
            ))
            .await;
    }
    if full
        && defs
            .iter()
            .any(|d| d.name == "Email Queue" && d.field("sender").is_none())
    {
        let now_cf = crate::naming::now_str();
        for (cname, fname, label, ftype, options) in [
            ("Email Queue-sender", "sender", "Sender", "Data", ""),
            (
                "Email Queue-message_html",
                "message_html",
                "Message HTML",
                "Text",
                "",
            ),
            (
                "Email Queue-email_account",
                "email_account",
                "Email Account",
                "Link",
                "Email Account",
            ),
        ] {
            let _ = conn
                .execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT OR IGNORE INTO \"tabCustom Field\" (\"name\", \"dt\", \"fieldname\", \"label\", \"fieldtype\", \"options\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES (?, 'Email Queue', ?, ?, ?, ?, 'Administrator', ?, ?, 'Administrator', 0, 0)",
                    [
                        SqlValue::String(Some(cname.to_string())),
                        SqlValue::String(Some(fname.to_string())),
                        SqlValue::String(Some(label.to_string())),
                        SqlValue::String(Some(ftype.to_string())),
                        SqlValue::String(Some(options.to_string())),
                        SqlValue::String(Some(now_cf.clone())),
                        SqlValue::String(Some(now_cf.clone())),
                    ],
                ))
                .await;
        }
    }
    let custom_fields = read_custom_fields(&turso).await;
    let property_setters = read_property_setters(&turso).await;
    let mut merged = apply_customizations(defs, &custom_fields, &property_setters);

    // A customization that makes a DocType invalid falls back to that
    // DocType's standard definition (with a warning) instead of taking
    // the whole registry down.
    let merged_registry = Arc::new(DocTypeRegistry::new());
    for dt in &merged {
        merged_registry.insert(dt.clone());
    }
    for dt in merged.iter_mut() {
        let valid = match dt.validate() {
            Ok(()) => dt.validate_refs(&merged_registry).is_ok(),
            Err(_) => false,
        };
        if !valid {
            tracing::warn!(
                doctype = %dt.name,
                "merged DocType failed validation; falling back to the standard definition"
            );
            if let Some(standard) = standard_by_name.get(&dt.name) {
                *dt = standard.clone();
            }
        }
    }
    // Sync merged tables so custom field columns exist. On a reload,
    // only DocTypes whose merged definition changed (a DocType save, a
    // Custom Field / Property Setter target, a new built-in) need the
    // sync; the rest were synced by the previous load in this process.
    for dt in &merged {
        let changed = match &previous {
            None => true,
            Some(prev) => {
                prev.get(&dt.name).map(|s| s.as_str())
                    != Some(serde_json::to_string(dt).unwrap_or_default().as_str())
            }
        };
        if changed {
            dt.ensure_table(&turso).await.map_err(|err| {
                Error::Message(format!("sync merged table for {}: {err}", dt.name))
            })?;
            dt.ensure_fk_triggers(&turso, &merged_registry).await;
        }
    }
    // Seed Module Def records for every module in use.
    if full && merged.iter().any(|d| d.name == "Module Def") {
        let mut modules: Vec<String> = Vec::new();
        for dt in &merged {
            let m = dt.module.trim();
            if !m.is_empty() && !modules.iter().any(|x| x == m) {
                modules.push(m.to_string());
            }
        }
        // The Desk builder defaults new DocTypes to the "Custom" module.
        if !modules.iter().any(|m| m == "Custom") {
            modules.push("Custom".to_string());
        }
        for m in modules {
            ensure_module_def(conn, &m).await;
        }
    }
    // Seed the default domains (Frappe ships one per site flavour).
    if full && merged.iter().any(|d| d.name == "Domain") {
        let now_dom = crate::naming::now_str();
        for name in ["Education", "Healthcare", "Manufacturing"] {
            let _ = conn
                .execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT OR IGNORE INTO \"tabDomain\" (\"name\", \"creation\", \"modified\", \"modified_by\", \"owner\", \"docstatus\", \"idx\", \"domain\") VALUES (?, ?, ?, 'Administrator', 'Administrator', 0, 0, ?)",
                    [
                        SqlValue::String(Some(name.to_string())),
                        SqlValue::String(Some(now_dom.clone())),
                        SqlValue::String(Some(now_dom.clone())),
                        SqlValue::String(Some(name.to_string())),
                    ],
                ))
                .await;
        }
    }
    // Seed the default English language (User.language defaults to "en",
    // and Language is a Link target).
    if full && merged.iter().any(|d| d.name == "Language") {
        let now_lang = crate::naming::now_str();
        let _ = conn
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT OR IGNORE INTO \"tabLanguage\" (\"name\", \"creation\", \"modified\", \"modified_by\", \"owner\", \"docstatus\", \"idx\", \"language_code\", \"language_name\", \"enabled\") VALUES ('en', ?, ?, 'Administrator', 'Administrator', 0, 0, 'en', 'English', 1)",
                [
                    SqlValue::String(Some(now_lang.clone())),
                    SqlValue::String(Some(now_lang.clone())),
                ],
            ))
            .await;
    }
    // Seed minimal geo/contact reference data (Frappe ships the full
    // country/currency lists; a starter subset keeps Links valid out of
    // the box and is fully editable from the Desk).
    if full && merged.iter().any(|d| d.name == "Country") {
        let now_geo = crate::naming::now_str();
        for (name, code) in [("India", "IN"), ("United States", "US")] {
            let _ = conn
                .execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT OR IGNORE INTO \"tabCountry\" (\"name\", \"creation\", \"modified\", \"modified_by\", \"owner\", \"docstatus\", \"idx\", \"country_name\", \"code\") VALUES (?, ?, ?, 'Administrator', 'Administrator', 0, 0, ?, ?)",
                    [
                        SqlValue::String(Some(name.to_string())),
                        SqlValue::String(Some(now_geo.clone())),
                        SqlValue::String(Some(now_geo.clone())),
                        SqlValue::String(Some(name.to_string())),
                        SqlValue::String(Some(code.to_string())),
                    ],
                ))
                .await;
        }
    }
    if full && merged.iter().any(|d| d.name == "Currency") {
        let now_geo = crate::naming::now_str();
        for (name, symbol) in [("INR", "₹"), ("USD", "$")] {
            let _ = conn
                .execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT OR IGNORE INTO \"tabCurrency\" (\"name\", \"creation\", \"modified\", \"modified_by\", \"owner\", \"docstatus\", \"idx\", \"currency_name\", \"enabled\", \"symbol\", \"fraction_units\", \"number_format\") VALUES (?, ?, ?, 'Administrator', 'Administrator', 0, 0, ?, 1, ?, 100, '#,###.##')",
                    [
                        SqlValue::String(Some(name.to_string())),
                        SqlValue::String(Some(now_geo.clone())),
                        SqlValue::String(Some(now_geo.clone())),
                        SqlValue::String(Some(name.to_string())),
                        SqlValue::String(Some(symbol.to_string())),
                    ],
                ))
                .await;
        }
    }
    if full && merged.iter().any(|d| d.name == "Salutation") {
        let now_geo = crate::naming::now_str();
        for name in ["Mr", "Ms"] {
            let _ = conn
                .execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT OR IGNORE INTO \"tabSalutation\" (\"name\", \"creation\", \"modified\", \"modified_by\", \"owner\", \"docstatus\", \"idx\", \"salutation\") VALUES (?, ?, ?, 'Administrator', 'Administrator', 0, 0, ?)",
                    [
                        SqlValue::String(Some(name.to_string())),
                        SqlValue::String(Some(now_geo.clone())),
                        SqlValue::String(Some(now_geo.clone())),
                        SqlValue::String(Some(name.to_string())),
                    ],
                ))
                .await;
        }
    }
    if full && merged.iter().any(|d| d.name == "Gender") {
        let now_geo = crate::naming::now_str();
        for name in ["Male", "Female"] {
            let _ = conn
                .execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT OR IGNORE INTO \"tabGender\" (\"name\", \"creation\", \"modified\", \"modified_by\", \"owner\", \"docstatus\", \"idx\", \"gender\") VALUES (?, ?, ?, 'Administrator', 'Administrator', 0, 0, ?)",
                    [
                        SqlValue::String(Some(name.to_string())),
                        SqlValue::String(Some(now_geo.clone())),
                        SqlValue::String(Some(now_geo.clone())),
                        SqlValue::String(Some(name.to_string())),
                    ],
                ))
                .await;
        }
    }
    // Seed the default Home workspace (Frappe ships one per site).
    if full && merged.iter().any(|d| d.name == "Workspace") {
        let now = crate::naming::now_str();
        let content = serde_json::json!({
            "header": { "title": "Home" },
            "shortcuts": [
                { "label": "To Do", "link_to": "ToDo", "type": "DocType" },
                { "label": "Users", "link_to": "User", "type": "DocType" },
                { "label": "DocTypes", "link_to": "DocType", "type": "DocType" },
                { "label": "Reports", "link_to": "Reports", "type": "Page" }
            ],
            "charts": [{ "chart_name": "ToDo by Status" }],
            "cards": [{ "card_name": "Open ToDos" }]
        })
        .to_string();
        let _ = conn
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT OR IGNORE INTO \"tabWorkspace\" (\"name\", \"label\", \"title\", \"type\", \"public\", \"content\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES ('Home', 'Home', 'Home', 'Workspace', 1, ?, 'Administrator', ?, ?, 'Administrator', 0, 0)",
                [
                    SqlValue::String(Some(content)),
                    SqlValue::String(Some(now.clone())),
                    SqlValue::String(Some(now.clone())),
                ],
            ))
            .await;
    }
    // Demo Number Card + Dashboard Chart referenced by the Home workspace.
    if full && merged.iter().any(|d| d.name == "Number Card") {
        let now2 = crate::naming::now_str();
        let _ = conn
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT OR IGNORE INTO \"tabNumber Card\" (\"name\", \"label\", \"document_type\", \"function\", \"filters_json\", \"is_public\", \"type\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES ('Open ToDos', 'Open ToDos', 'ToDo', 'Count', '[[\"status\", \"=\", \"Open\"]]', 1, 'Document Type', 'Administrator', ?, ?, 'Administrator', 0, 0)",
                [
                    SqlValue::String(Some(now2.clone())),
                    SqlValue::String(Some(now2.clone())),
                ],
            ))
            .await;
    }
    if full && merged.iter().any(|d| d.name == "Dashboard Chart") {
        let now2 = crate::naming::now_str();
        let _ = conn
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT OR IGNORE INTO \"tabDashboard Chart\" (\"name\", \"chart_name\", \"chart_type\", \"type\", \"document_type\", \"based_on\", \"group_by_type\", \"number_of_groups\", \"owner\", \"creation\", \"modified\", \"modified_by\", \"docstatus\", \"idx\") VALUES ('ToDo by Status', 'ToDo by Status', 'Group By', 'Bar', 'ToDo', 'status', 'Count', 10, 'Administrator', ?, ?, 'Administrator', 0, 0)",
                [
                    SqlValue::String(Some(now2.clone())),
                    SqlValue::String(Some(now2.clone())),
                ],
            ))
            .await;
    }
    Ok(merged)
}

/// One Custom Field row: (target DocType, insert_after, field).
type CustomFieldRow = (String, String, DocField);

const CUSTOM_FIELD_COLUMNS: &[(&str, &str)] = &[
    ("fieldname", "text"),
    ("label", "text"),
    ("fieldtype", "text"),
    ("options", "text"),
    ("default", "text"),
    ("fetch_from", "text"),
    ("depends_on", "text"),
    ("mandatory_depends_on", "text"),
    ("read_only_depends_on", "text"),
    ("collapsible_depends_on", "text"),
    ("description", "text"),
    ("placeholder", "text"),
    ("module", "text"),
    ("permlevel", "int"),
    ("length", "int"),
    ("precision", "int"),
    ("columns", "int"),
    ("link_filters", "json"),
    ("reqd", "bool"),
    ("unique", "bool"),
    ("read_only", "bool"),
    ("hidden", "bool"),
    ("in_list_view", "bool"),
    ("in_standard_filter", "bool"),
    ("in_global_search", "bool"),
    ("no_copy", "bool"),
    ("allow_on_submit", "bool"),
    ("bold", "bool"),
    ("translatable", "bool"),
    ("is_virtual", "bool"),
    ("ignore_user_permissions", "bool"),
    ("print_hide", "bool"),
    ("print_hide_if_no_value", "bool"),
    ("search_index", "bool"),
    ("mask", "bool"),
    ("set_only_once", "bool"),
    ("non_negative", "bool"),
    ("allow_in_quick_entry", "bool"),
    ("in_preview", "bool"),
    ("report_hide", "bool"),
    ("collapsible", "bool"),
    ("fetch_if_empty", "bool"),
    ("ignore_xss_filter", "bool"),
    ("allow_bulk_edit", "bool"),
];

/// Read one column of a raw row as JSON according to its storage kind.
fn col_json(row: &sea_orm::QueryResult, column: &str, kind: &str) -> Option<Json> {
    let as_text = |row: &sea_orm::QueryResult| -> Option<String> {
        if let Ok(Some(v)) = row.try_get::<Option<String>>("", column) {
            return Some(v);
        }
        if let Ok(Some(v)) = row.try_get::<Option<i64>>("", column) {
            return Some(v.to_string());
        }
        row.try_get::<Option<f64>>("", column)
            .ok()
            .flatten()
            .map(|v| v.to_string())
    };
    match kind {
        "int" => match row.try_get::<Option<i64>>("", column) {
            Ok(Some(v)) => Some(Json::Number(v.into())),
            _ => as_text(row)
                .and_then(|s| s.trim().parse::<i64>().ok())
                .map(|v| Json::Number(v.into())),
        },
        "float" => match row.try_get::<Option<f64>>("", column) {
            Ok(Some(v)) => serde_json::Number::from_f64(v).map(Json::Number),
            _ => as_text(row)
                .and_then(|s| s.trim().parse::<f64>().ok())
                .and_then(serde_json::Number::from_f64)
                .map(Json::Number),
        },
        "bool" => {
            if let Ok(Some(v)) = row.try_get::<Option<i64>>("", column) {
                return Some(Json::Bool(v != 0));
            }
            as_text(row)
                .map(|s| Json::Bool(s.trim() == "1" || s.trim().eq_ignore_ascii_case("true")))
        }
        "json" => as_text(row).map(|s| {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Json::Null
            } else {
                serde_json::from_str(&s).unwrap_or_else(|_| Json::String(s.clone()))
            }
        }),
        _ => as_text(row).map(Json::String),
    }
}

fn col_text(row: &sea_orm::QueryResult, column: &str) -> String {
    row.try_get::<Option<String>>("", column)
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// All `tabCustom Field` rows in meta order (idx, then creation).
async fn read_custom_fields(turso: &crate::turso_db::TursoDb) -> Vec<CustomFieldRow> {
    let rows = match turso
        .connection()
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT * FROM \"tabCustom Field\" ORDER BY \"idx\" ASC, \"creation\" ASC",
        ))
        .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::debug!(error = %err, "no Custom Field table to merge from");
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for row in &rows {
        let dt = col_text(row, "dt");
        let insert_after = col_text(row, "insert_after");
        if dt.is_empty() {
            continue;
        }
        let mut map = JsonMap::new();
        for (column, kind) in CUSTOM_FIELD_COLUMNS {
            if let Some(value) = col_json(row, column, kind) {
                if !value.is_null() {
                    map.insert(column.to_string(), value);
                }
            }
        }
        match serde_json::from_value::<DocField>(Json::Object(map)) {
            Ok(mut field) => {
                field
                    .extra
                    .insert("is_custom_field".to_string(), Json::Number(1.into()));
                out.push((dt, insert_after, field));
            }
            Err(err) => {
                tracing::warn!(error = %err, "skipping invalid Custom Field row");
            }
        }
    }
    out
}

struct PropertySetterRow {
    doc_type: String,
    doctype_or_field: String,
    field_name: String,
    property: String,
    property_type: String,
    value: String,
}

async fn read_property_setters(turso: &crate::turso_db::TursoDb) -> Vec<PropertySetterRow> {
    let rows = match turso
        .connection()
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT * FROM \"tabProperty Setter\" ORDER BY \"creation\" ASC",
        ))
        .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::debug!(error = %err, "no Property Setter table to merge from");
            return Vec::new();
        }
    };
    rows.iter()
        .map(|row| PropertySetterRow {
            doc_type: col_text(row, "doc_type"),
            doctype_or_field: col_text(row, "doctype_or_field"),
            field_name: col_text(row, "field_name"),
            property: col_text(row, "property"),
            property_type: col_text(row, "property_type"),
            value: col_text(row, "value"),
        })
        .filter(|ps| !ps.doc_type.is_empty() && !ps.property.is_empty())
        .collect()
}

/// Frappe casts property-setter values by `property_type`
/// (`cast_fieldtype`): Check/Int to integer, Float to number, else text.
fn cast_ps_value(property_type: &str, value: &str) -> Json {
    match property_type {
        "Check" => Json::Number(
            ((value.trim() == "1" || value.trim().eq_ignore_ascii_case("true")) as i64).into(),
        ),
        "Int" => Json::Number(value.trim().parse::<i64>().unwrap_or(0).into()),
        "Float" => serde_json::Number::from_f64(value.trim().parse::<f64>().unwrap_or(0.0))
            .map(Json::Number)
            .unwrap_or_else(|| Json::Number(0.into())),
        // JSON-typed setters (e.g. Customize Form field_order): the stored
        // text is parsed so array/object values land structured.
        "JSON" => {
            serde_json::from_str(value.trim()).unwrap_or_else(|_| Json::String(value.to_string()))
        }
        _ => Json::String(value.to_string()),
    }
}

fn set_property_json<T>(target: &mut T, property: &str, value: Json)
where
    T: serde::Serialize + serde::de::DeserializeOwned + Clone,
{
    if let Ok(mut v) = serde_json::to_value(target.clone()) {
        if let Some(obj) = v.as_object_mut() {
            obj.insert(property.to_string(), value);
            if let Ok(updated) = serde_json::from_value(v) {
                *target = updated;
            }
        }
    }
}

/// Frappe `Meta.process` order: custom fields first (inserted after
/// `insert_after`, else appended), then property setters applied in
/// creation order. DocType Link/Action/State setters are child-row
/// properties and are skipped in v1.
fn apply_customizations(
    defs: Vec<DocType>,
    custom_fields: &[CustomFieldRow],
    property_setters: &[PropertySetterRow],
) -> Vec<DocType> {
    defs.into_iter()
        .map(|mut dt| {
            for (target, insert_after, cf) in custom_fields {
                if *target != dt.name {
                    continue;
                }
                if dt.fields.iter().any(|f| f.fieldname == cf.fieldname) {
                    tracing::warn!(
                        doctype = %dt.name,
                        field = %cf.fieldname,
                        "duplicate Custom Field skipped during merge"
                    );
                    continue;
                }
                let pos = if !insert_after.is_empty() && insert_after != "append" {
                    dt.fields
                        .iter()
                        .position(|f| &f.fieldname == insert_after)
                        .map(|i| i + 1)
                } else {
                    None
                };
                match pos {
                    Some(p) => dt.fields.insert(p, cf.clone()),
                    None => dt.fields.push(cf.clone()),
                }
            }
            for ps in property_setters {
                if ps.doc_type != dt.name {
                    continue;
                }
                let value = cast_ps_value(&ps.property_type, &ps.value);
                match ps.doctype_or_field.as_str() {
                    "DocType" => set_property_json(&mut dt, &ps.property, value),
                    "DocField" => {
                        if let Some(field) =
                            dt.fields.iter_mut().find(|f| f.fieldname == ps.field_name)
                        {
                            set_property_json(field, &ps.property, value);
                        }
                    }
                    _ => {}
                }
            }
            // A field_order setter (Customize Form drag order) reorders the
            // merged fields last, exactly like Frappe Meta.process.
            dt.apply_field_order();
            dt
        })
        .collect()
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
