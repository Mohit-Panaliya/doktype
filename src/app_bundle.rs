//! App bundles: portable packages of DocTypes + Server Scripts + Fixtures.
//!
//! A bundle is one JSON document
//! (`{"format": "doktype-bundle", "version": 1, "manifest": {...},
//!   "doctypes": [...], "scripts": [...], "fixtures": [...]}`)
//! or, on disk, a directory with `manifest.json`, `doctypes/*.json`,
//! `scripts/*.json` and `fixtures/*.json`. DocTypes are data, so installing
//! a bundle is DDL at import time — no recompile. Server Scripts are
//! `Server Script` documents imported through the document service
//! (identity-matched so re-imports update in place) and reloaded into the
//! QuickJS sandbox afterwards. Fixtures are declared record sets
//! (`{"doctype": ..., "filters": ..., "max?": ...}` specs, Frappe's
//! `hooks.fixtures` shape) and are written through the document service
//! with `ignore_permissions` + `ignore_mandatory`, matched by document
//! `name` — mirroring Frappe's `sync_fixtures` / `export_fixtures`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use loco_rs::app::AppContext;
use serde_json::{json, Map, Value as Json};

use crate::doctype::{DocType, Document};
use crate::document_service::{self, ListOptions};
use crate::permissions::UserContext;
use crate::{schema_migrations, scripts, shared};

pub const BUNDLE_FORMAT: &str = "doktype-bundle";
pub const BUNDLE_VERSION: u64 = 1;

const SYSTEM_FIELDS: [&str; 6] = [
    "owner",
    "creation",
    "modified",
    "modified_by",
    "docstatus",
    "idx",
];

/// The internal user bundle import/export runs as: full Administrator rights,
/// used by tasks and the watch mode (HTTP callers use their real user).
pub fn system_user() -> UserContext {
    UserContext {
        email: "Administrator".to_string(),
        roles: vec!["Administrator".to_string(), "System Manager".to_string()],
        is_admin: true,
    }
}

pub fn validate_conflict(conflict: &str) -> Result<(), String> {
    match conflict {
        "fail" | "skip" | "overwrite" => Ok(()),
        other => Err(format!(
            "unknown conflict mode '{other}' (expected fail, skip or overwrite)"
        )),
    }
}

/// What to do with one item: `create`, `update`, `skip`, or `fail`.
pub fn plan_conflict(exists: bool, conflict: &str) -> &'static str {
    match (exists, conflict) {
        (false, _) => "create",
        (true, "overwrite") => "update",
        (true, "skip") => "skip",
        _ => "fail",
    }
}

pub fn validate_bundle(bundle: &Json) -> Result<(), String> {
    let format = bundle
        .get("format")
        .and_then(|v| v.as_str())
        .ok_or("bundle.format is required")?;
    if format != BUNDLE_FORMAT {
        return Err(format!(
            "unsupported bundle format '{format}' (expected '{BUNDLE_FORMAT}')"
        ));
    }
    let version = bundle.get("version").and_then(|v| v.as_u64());
    if version != Some(BUNDLE_VERSION) {
        return Err(format!(
            "unsupported bundle version {version:?} (expected {BUNDLE_VERSION})"
        ));
    }
    if let Some(doctypes) = bundle.get("doctypes") {
        if !doctypes.is_array() {
            return Err("bundle.doctypes must be an array".to_string());
        }
    }
    if let Some(scripts) = bundle.get("scripts") {
        if !scripts.is_array() {
            return Err("bundle.scripts must be an array".to_string());
        }
    }
    if let Some(fixtures) = bundle.get("fixtures") {
        if !fixtures.is_array() {
            return Err("bundle.fixtures must be an array".to_string());
        }
    }
    Ok(())
}

/// Frappe refuses to export these as fixtures (they sync via developer
/// mode instead); `sync_fixtures` skips files for missing DocTypes.
fn fixture_allowed(doctype: &str) -> Result<(), String> {
    if doctype.eq_ignore_ascii_case("DocType") || doctype.eq_ignore_ascii_case("Page") {
        return Err(format!(
            "fixture doctype '{doctype}' is disallowed (Frappe DISALLOWED_FIXTURE_DOCTYPES)"
        ));
    }
    Ok(())
}

const MAX_FIXTURE_ROWS: i64 = 5000;

/// Parse one fixture spec (`{"doctype"|"dt": ..., "filters"?: ..., "max"?: n}`).
fn parse_fixture_spec(raw: &Json) -> Result<(String, Json, i64), String> {
    let doctype = raw
        .get("doctype")
        .or_else(|| raw.get("dt"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("fixture spec needs a doctype")?
        .to_string();
    fixture_allowed(&doctype)?;
    let filters = raw.get("filters").cloned().unwrap_or(Json::Null);
    let max = raw
        .get("max")
        .and_then(|v| v.as_i64())
        .unwrap_or(MAX_FIXTURE_ROWS)
        .clamp(1, MAX_FIXTURE_ROWS);
    Ok((doctype, filters, max))
}

fn strip_system_fields(doc: &mut Map<String, Json>) {
    for field in SYSTEM_FIELDS {
        doc.remove(field);
    }
}

async fn list_all_scripts(ctx: &AppContext, user: &UserContext) -> Result<Vec<Json>, String> {
    let db = shared::turso_db(ctx).map_err(|err| err.to_string())?;
    let registry = crate::initializers::doctype::ensure_registry(ctx)
        .await
        .map_err(|err| err.to_string())?;
    if !registry.contains("Server Script") {
        return Ok(Vec::new());
    }
    let mut out: Vec<Json> = Vec::new();
    let mut start: i64 = 0;
    loop {
        let options = ListOptions {
            limit_start: start,
            limit: 500,
            fields: vec!["*".to_string()],
            ..Default::default()
        };
        let (docs, total) =
            document_service::list(db.connection(), &registry, "Server Script", user, &options)
                .await
                .map_err(|err| err.to_string())?;
        let count = docs.len() as i64;
        for mut doc in docs {
            if let Json::Object(ref mut map) = doc {
                strip_system_fields(map);
            }
            out.push(doc);
        }
        start += count;
        if count == 0 || start >= total || out.len() > 100_000 {
            break;
        }
    }
    Ok(out)
}

/// Export every DocType plus all Server Scripts into one bundle document.
/// `fixture_specs` additionally resolves declared fixture record sets
/// (Frappe `export_fixtures`): each spec's matching documents are exported
/// with system fields stripped, grouped under `fixtures`.
pub async fn export_bundle(
    ctx: &AppContext,
    name: &str,
    version: &str,
    fixture_specs: &[Json],
) -> Result<Json, String> {
    let registry = crate::initializers::doctype::ensure_registry(ctx)
        .await
        .map_err(|err| err.to_string())?;
    let user = system_user();
    let mut doctypes: Vec<Json> = Vec::new();
    for dt in registry.list() {
        doctypes.push(
            serde_json::to_value(&dt).map_err(|err| format!("serialize {}: {err}", dt.name))?,
        );
    }
    let scripts = list_all_scripts(ctx, &user).await?;
    let fixtures = export_fixtures(ctx, &user, fixture_specs).await?;
    let fixture_count: usize = fixtures
        .iter()
        .map(|f| {
            f.get("records")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0)
        })
        .sum();
    Ok(json!({
        "format": BUNDLE_FORMAT,
        "version": BUNDLE_VERSION,
        "manifest": {
            "name": if name.trim().is_empty() { "app" } else { name.trim() },
            "version": if version.trim().is_empty() { "0.1.0" } else { version.trim() },
            "description": "Exported from a doktype instance (DocTypes + Server Scripts + Fixtures).",
            "contains": {
                "doctypes": doctypes.len(),
                "scripts": scripts.len(),
                "fixture_doctypes": fixtures.len(),
                "fixture_records": fixture_count,
            }
        },
        "doctypes": doctypes,
        "scripts": scripts,
        "fixtures": fixtures
    }))
}

/// Resolve fixture specs into exported document sets (Frappe `export_json`
/// shape: `{"doctype": ..., "records": [...]}`). Missing DocTypes are
/// skipped with the Frappe "Skipping fixture syncing" behaviour; disallowed
/// DocTypes are a hard error, as in Frappe.
pub async fn export_fixtures(
    ctx: &AppContext,
    user: &UserContext,
    specs: &[Json],
) -> Result<Vec<Json>, String> {
    let db = shared::turso_db(ctx).map_err(|err| err.to_string())?;
    let registry = crate::initializers::doctype::ensure_registry(ctx)
        .await
        .map_err(|err| err.to_string())?;
    let mut out: Vec<Json> = Vec::new();
    for spec in specs {
        let (doctype, filters, max) = parse_fixture_spec(spec)?;
        if !registry.contains(&doctype) {
            tracing::warn!(doctype, "Skipping fixture syncing: DocType does not exist");
            continue;
        }
        let mut records: Vec<Json> = Vec::new();
        let mut start: i64 = 0;
        loop {
            let options = ListOptions {
                limit_start: start,
                limit: 500.min(max - records.len() as i64).max(0),
                order_by: "idx asc, creation asc".to_string(),
                fields: vec!["*".to_string()],
                filters: filters.clone(),
            };
            let (docs, total) =
                document_service::list(db.connection(), &registry, &doctype, user, &options)
                    .await
                    .map_err(|err| err.to_string())?;
            let count = docs.len() as i64;
            for mut doc in docs {
                if let Json::Object(ref mut map) = doc {
                    strip_system_fields(map);
                }
                records.push(doc);
            }
            start += count;
            if count == 0 || start >= total || records.len() as i64 >= max {
                break;
            }
        }
        out.push(json!({ "doctype": doctype, "records": records }));
    }
    Ok(out)
}

fn script_identity(doc: &Map<String, Json>) -> (String, String, String, String) {
    let get = |key: &str| {
        doc.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    (
        get("script_type"),
        get("reference_doctype"),
        get("doctype_event"),
        get("method_name"),
    )
}

/// Import a bundle. `conflict` is `fail` (default-safe), `skip`, or
/// `overwrite` for items that already exist. Returns a per-item report.
pub async fn import_bundle(
    ctx: &AppContext,
    bundle: &Json,
    conflict: &str,
) -> Result<Json, String> {
    validate_bundle(bundle)?;
    validate_conflict(conflict)?;
    let user = system_user();
    let db = shared::turso_db(ctx).map_err(|err| err.to_string())?;
    let registry = crate::initializers::doctype::ensure_registry(ctx)
        .await
        .map_err(|err| err.to_string())?;
    let existing: HashSet<String> = registry.list().into_iter().map(|dt| dt.name).collect();

    let mut imported: Vec<String> = Vec::new();
    let mut overwritten: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut failed: Vec<Json> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    let empty: Vec<Json> = Vec::new();
    let doctypes = bundle
        .get("doctypes")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty);
    for raw in doctypes {
        let item_name = raw
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("<unnamed>")
            .to_string();
        let mut dt: DocType = match serde_json::from_value(raw.clone()) {
            Ok(dt) => dt,
            Err(err) => {
                failed
                    .push(json!({"item": item_name, "kind": "doctype", "error": err.to_string()}));
                continue;
            }
        };
        let exists = existing.contains(&dt.name);
        match plan_conflict(exists, conflict) {
            "skip" => {
                skipped.push(dt.name);
                continue;
            }
            "fail" => {
                failed.push(json!({"item": dt.name, "kind": "doctype", "error": "already exists"}));
                continue;
            }
            _ => {}
        }
        dt.sort_order = dt.sort_order.trim().to_ascii_lowercase();
        if let Err(message) = dt.validate() {
            failed.push(json!({"item": dt.name, "kind": "doctype", "error": message}));
            continue;
        }
        let name = dt.name.clone();
        // Install semantics: a bundle brings its own modules with it.
        if registry.contains("Module Def") {
            crate::initializers::doctype::ensure_module_def(db.connection(), &dt.module).await;
        }
        if let Err(err) = dt.ensure_table(&db).await {
            failed.push(json!({"item": name, "kind": "doctype", "error": err.to_string()}));
            continue;
        }
        dt.ensure_fk_triggers(&db, &registry).await;
        match dt.save_meta(db.connection()).await {
            Ok(()) => {
                registry.insert(dt);
                if exists {
                    overwritten.push(name);
                } else {
                    imported.push(name);
                }
            }
            Err(err) => {
                failed.push(json!({"item": dt.name, "kind": "doctype", "error": err.to_string()}));
            }
        }
    }

    // Reference checks run after every DocType is registered, so bundles
    // with forward references between their own DocTypes import cleanly.
    for name in imported.iter().chain(overwritten.iter()) {
        if let Some(dt) = registry.get(name) {
            if let Err(message) = dt.validate_refs(&registry) {
                warnings.push(format!("{name}: {message}"));
            }
            // Forward references between bundle DocTypes only resolve
            // once every DocType is registered — (re)create FK triggers.
            dt.ensure_fk_triggers(&db, &registry).await;
        }
    }
    if !imported.is_empty() || !overwritten.is_empty() {
        schema_migrations::spawn(ctx.clone());
        // Re-merge overlays over the imported definitions.
        let _ = crate::initializers::doctype::reload_registry(ctx).await;
    }

    // Server Scripts: identity-matched (script_type + reference + event /
    // method) so re-imports update the same documents instead of duplicating.
    let mut scripts_imported: Vec<String> = Vec::new();
    let mut scripts_overwritten: Vec<String> = Vec::new();
    let mut scripts_skipped: Vec<String> = Vec::new();
    let raw_scripts = bundle
        .get("scripts")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty);
    if !raw_scripts.is_empty() {
        let mut existing_scripts = list_all_scripts(ctx, &user).await.unwrap_or_default();
        for raw in raw_scripts {
            let mut doc = match raw.as_object() {
                Some(map) => map.clone(),
                None => {
                    failed.push(json!({"item": "<script>", "kind": "script", "error": "script entry is not an object"}));
                    continue;
                }
            };
            strip_system_fields(&mut doc);
            let identity = script_identity(&doc);
            let found_name = existing_scripts.iter().find_map(|existing_doc| {
                let map = existing_doc.as_object()?;
                (script_identity(map) == identity).then(|| {
                    map.get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string()
                })
            });
            let label = found_name
                .clone()
                .or_else(|| doc.get("name").and_then(|v| v.as_str()).map(str::to_string))
                .unwrap_or_else(|| "<script>".to_string());
            match plan_conflict(found_name.is_some(), conflict) {
                "skip" => {
                    scripts_skipped.push(label);
                    continue;
                }
                "fail" => {
                    failed
                        .push(json!({"item": label, "kind": "script", "error": "already exists"}));
                    continue;
                }
                action => {
                    let result = if action == "update" {
                        let existing_name = found_name.expect("update implies existing");
                        doc.insert("name".to_string(), json!(existing_name));
                        let document = Document::from_value(Json::Object(doc));
                        document_service::update(
                            ctx,
                            db.connection(),
                            &registry,
                            "Server Script",
                            &existing_name,
                            document,
                            &user,
                        )
                        .await
                    } else {
                        let document = Document::from_value(Json::Object(doc));
                        document_service::create(
                            ctx,
                            db.connection(),
                            &registry,
                            "Server Script",
                            document,
                            &user,
                        )
                        .await
                    };
                    match result {
                        Ok(saved) => {
                            let saved_name = saved
                                .name()
                                .map(str::to_string)
                                .unwrap_or_else(|| label.clone());
                            if action == "update" {
                                scripts_overwritten.push(saved_name.clone());
                            } else {
                                scripts_imported.push(saved_name.clone());
                            }
                            // Keep the in-memory list current for later entries.
                            if let Ok(doc) = document_service::get(
                                db.connection(),
                                &registry,
                                "Server Script",
                                &saved_name,
                                &user,
                            )
                            .await
                            {
                                let mut value = doc.as_json();
                                if let Json::Object(ref mut map) = value {
                                    strip_system_fields(map);
                                }
                                existing_scripts.push(value);
                            }
                        }
                        Err(err) => {
                            failed.push(
                                json!({"item": label, "kind": "script", "error": err.to_string()}),
                            );
                        }
                    }
                }
            }
        }
        if scripts::reload(ctx).await.is_err() {
            warnings.push("scripts imported but sandbox reload failed".to_string());
        }
    }

    // Fixtures: declared record sets, matched by document name. Written with
    // ignore_permissions + ignore_mandatory (Frappe sync_fixtures behaviour),
    // so seed data lands even when required fields are absent.
    let mut fixtures_report = json!({
        "doctypes": 0, "imported": [], "overwritten": [], "skipped": []
    });
    let raw_fixtures = bundle
        .get("fixtures")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty);
    if !raw_fixtures.is_empty() {
        let registry = crate::initializers::doctype::ensure_registry(ctx)
            .await
            .map_err(|err| err.to_string())?;
        let options = document_service::SaveOptions {
            ignore_permissions: true,
            ignore_mandatory: true,
            ignore_links: true,
        };
        let mut f_imported: Vec<String> = Vec::new();
        let mut f_overwritten: Vec<String> = Vec::new();
        let mut f_skipped: Vec<String> = Vec::new();
        let mut f_doctypes = 0usize;
        for entry in raw_fixtures {
            let Some(doctype) = entry.get("doctype").and_then(|v| v.as_str()) else {
                failed.push(json!({"item": "<fixture>", "kind": "fixture", "error": "fixture entry needs a doctype"}));
                continue;
            };
            if let Err(err) = fixture_allowed(doctype) {
                failed.push(json!({"item": doctype, "kind": "fixture", "error": err}));
                continue;
            }
            if !registry.contains(doctype) {
                tracing::warn!(doctype, "Skipping fixture syncing: DocType does not exist");
                continue;
            }
            let Some(records) = entry.get("records").and_then(|v| v.as_array()) else {
                failed.push(json!({"item": doctype, "kind": "fixture", "error": "fixture entry needs a records array"}));
                continue;
            };
            f_doctypes += 1;
            for raw in records {
                let Some(mut map) = raw.as_object().cloned() else {
                    failed.push(json!({"item": doctype, "kind": "fixture", "error": "fixture record is not an object"}));
                    continue;
                };
                strip_system_fields(&mut map);
                let label = map
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("<unnamed>")
                    .to_string();
                let exists = match map.get("name").and_then(|v| v.as_str()) {
                    Some(existing_name) => document_service::get(
                        db.connection(),
                        &registry,
                        doctype,
                        existing_name,
                        &user,
                    )
                    .await
                    .is_ok(),
                    None => false,
                };
                match plan_conflict(exists, conflict) {
                    "skip" => {
                        f_skipped.push(format!("{doctype}/{label}"));
                        continue;
                    }
                    "fail" => {
                        failed.push(json!({
                            "item": format!("{doctype}/{label}"),
                            "kind": "fixture",
                            "error": "already exists"
                        }));
                        continue;
                    }
                    action => {
                        let document = Document::from_value(Json::Object(map.clone()));
                        let result = if action == "update" {
                            let existing_name = map
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            document_service::update_with_options(
                                ctx,
                                db.connection(),
                                &registry,
                                doctype,
                                &existing_name,
                                document,
                                &user,
                                options,
                            )
                            .await
                        } else {
                            document_service::create_with_options(
                                ctx,
                                db.connection(),
                                &registry,
                                doctype,
                                document,
                                &user,
                                options,
                            )
                            .await
                        };
                        match result {
                            Ok(saved) => {
                                let saved_name = saved.name().unwrap_or(&label).to_string();
                                if action == "update" {
                                    f_overwritten.push(format!("{doctype}/{saved_name}"));
                                } else {
                                    f_imported.push(format!("{doctype}/{saved_name}"));
                                }
                            }
                            Err(err) => {
                                failed.push(json!({
                                    "item": format!("{doctype}/{label}"),
                                    "kind": "fixture",
                                    "error": err.to_string()
                                }));
                            }
                        }
                    }
                }
            }
        }
        fixtures_report = json!({
            "doctypes": f_doctypes,
            "imported": f_imported,
            "overwritten": f_overwritten,
            "skipped": f_skipped
        });
    }

    Ok(json!({
        "doctypes": {
            "imported": imported,
            "overwritten": overwritten,
            "skipped": skipped
        },
        "scripts": {
            "imported": scripts_imported,
            "overwritten": scripts_overwritten,
            "skipped": scripts_skipped
        },
        "fixtures": fixtures_report,
        "failed": failed,
        "warnings": warnings
    }))
}

// ---------------------------------------------------------------------------
// Directory bundle I/O
// ---------------------------------------------------------------------------

pub fn sanitize_file_name(name: &str) -> String {
    crate::openapi::schema_name_for(name)
}

pub fn write_bundle_dir(dir: &Path, bundle: &Json) -> Result<(), String> {
    validate_bundle(bundle)?;
    let doctypes_dir = dir.join("doctypes");
    let scripts_dir = dir.join("scripts");
    let fixtures_dir = dir.join("fixtures");
    std::fs::create_dir_all(&doctypes_dir)
        .map_err(|err| format!("create {}: {err}", doctypes_dir.display()))?;
    std::fs::create_dir_all(&scripts_dir)
        .map_err(|err| format!("create {}: {err}", scripts_dir.display()))?;
    std::fs::create_dir_all(&fixtures_dir)
        .map_err(|err| format!("create {}: {err}", fixtures_dir.display()))?;

    let manifest = json!({
        "format": BUNDLE_FORMAT,
        "version": BUNDLE_VERSION,
        "manifest": bundle.get("manifest").cloned().unwrap_or(json!({}))
    });
    write_json(&dir.join("manifest.json"), &manifest)?;

    let empty: Vec<Json> = Vec::new();
    for (index, dt) in bundle
        .get("doctypes")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty)
        .iter()
        .enumerate()
    {
        let name = dt.get("name").and_then(|v| v.as_str()).unwrap_or("doctype");
        let file = if index == 0 && name == "doctype" {
            "doctype.json".to_string()
        } else {
            format!("{}.json", sanitize_file_name(name))
        };
        write_json(&doctypes_dir.join(file), dt)?;
    }
    for (index, script) in bundle
        .get("scripts")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty)
        .iter()
        .enumerate()
    {
        let name = script
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("script");
        let file = if name == "script" {
            format!("script-{index}.json")
        } else {
            format!("{}.json", sanitize_file_name(name))
        };
        write_json(&scripts_dir.join(file), script)?;
    }
    // Fixtures: one file per DocType holding its record array (Frappe's
    // [app]/fixtures/<doctype>.json layout).
    for fixture in bundle
        .get("fixtures")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty)
    {
        let doctype = fixture
            .get("doctype")
            .and_then(|v| v.as_str())
            .unwrap_or("fixture");
        let records = fixture.get("records").cloned().unwrap_or(json!([]));
        write_json(
            &fixtures_dir.join(format!("{}.json", sanitize_file_name(doctype))),
            &json!({ "doctype": doctype, "records": records }),
        )?;
    }
    Ok(())
}

pub fn read_bundle_dir(dir: &Path) -> Result<Json, String> {
    let manifest_path = dir.join("manifest.json");
    let manifest_raw: Json = serde_json::from_str(
        &std::fs::read_to_string(&manifest_path)
            .map_err(|err| format!("read {}: {err}", manifest_path.display()))?,
    )
    .map_err(|err| format!("parse {}: {err}", manifest_path.display()))?;

    let (format, version, manifest) = if manifest_raw.get("manifest").is_some() {
        (
            manifest_raw
                .get("format")
                .and_then(|v| v.as_str())
                .unwrap_or(BUNDLE_FORMAT)
                .to_string(),
            manifest_raw
                .get("version")
                .and_then(|v| v.as_u64())
                .unwrap_or(BUNDLE_VERSION),
            manifest_raw.get("manifest").cloned().unwrap_or(json!({})),
        )
    } else {
        (BUNDLE_FORMAT.to_string(), BUNDLE_VERSION, manifest_raw)
    };

    let doctypes = read_json_dir(&dir.join("doctypes"))?;
    let scripts = read_json_dir(&dir.join("scripts"))?;
    // Fixtures: each fixtures/*.json is {"doctype": ..., "records": [...]}
    // (bare arrays are also accepted, doctype from the filename stem).
    let mut fixtures: Vec<Json> = Vec::new();
    for path in walk_json_files(&dir.join("fixtures")) {
        let text = std::fs::read_to_string(&path)
            .map_err(|err| format!("read {}: {err}", path.display()))?;
        let value: Json = serde_json::from_str(&text)
            .map_err(|err| format!("parse {}: {err}", path.display()))?;
        match &value {
            Json::Object(_) => fixtures.push(value),
            Json::Array(records) => {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("fixture")
                    .to_string();
                fixtures.push(json!({ "doctype": stem, "records": records }));
            }
            _ => {}
        }
    }

    let bundle = json!({
        "format": format,
        "version": version,
        "manifest": manifest,
        "doctypes": doctypes,
        "scripts": scripts,
        "fixtures": fixtures
    });
    validate_bundle(&bundle)?;
    Ok(bundle)
}

pub fn read_bundle_file(path: &Path) -> Result<Json, String> {
    let text =
        std::fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))?;
    let bundle: Json =
        serde_json::from_str(&text).map_err(|err| format!("parse {}: {err}", path.display()))?;
    validate_bundle(&bundle)?;
    Ok(bundle)
}

/// Every `.json` file under `dir`, recursively, sorted by path.
pub fn walk_json_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "json") {
                out.push(path);
            }
        }
    }
    walk(dir, &mut out);
    out
}

fn read_json_dir(dir: &Path) -> Result<Vec<Json>, String> {
    let mut out = Vec::new();
    for path in walk_json_files(dir) {
        let text = std::fs::read_to_string(&path)
            .map_err(|err| format!("read {}: {err}", path.display()))?;
        let value: Json = serde_json::from_str(&text)
            .map_err(|err| format!("parse {}: {err}", path.display()))?;
        out.push(value);
    }
    Ok(out)
}

fn write_json(path: &Path, value: &Json) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|err| format!("serialize: {err}"))?;
    std::fs::write(path, format!("{text}\n"))
        .map_err(|err| format!("write {}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_accepts_v1_and_rejects_other_formats() {
        let bundle =
            json!({"format": "doktype-bundle", "version": 1, "doctypes": [], "scripts": []});
        assert!(validate_bundle(&bundle).is_ok());
        let wrong = json!({"format": "other", "version": 1});
        assert!(validate_bundle(&wrong).is_err());
        let wrong_version = json!({"format": "doktype-bundle", "version": 99});
        assert!(validate_bundle(&wrong_version).is_err());
    }

    #[test]
    fn conflict_matrix() {
        assert_eq!(plan_conflict(false, "fail"), "create");
        assert_eq!(plan_conflict(false, "skip"), "create");
        assert_eq!(plan_conflict(true, "overwrite"), "update");
        assert_eq!(plan_conflict(true, "skip"), "skip");
        assert_eq!(plan_conflict(true, "fail"), "fail");
        assert!(validate_conflict("merge").is_err());
        assert!(validate_conflict("overwrite").is_ok());
    }

    #[test]
    fn bundle_dir_roundtrip() {
        let dir = std::env::temp_dir().join(format!("doktype-bundle-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bundle = json!({
            "format": "doktype-bundle",
            "version": 1,
            "manifest": {"name": "todo-app", "version": "1.0.0"},
            "doctypes": [{"name": "ToDo", "module": "Core", "fields": []}],
            "scripts": [{"name": "SCR-00001", "script_type": "API", "method_name": "ping", "script": "function run() { return 1; }"}]
        });
        write_bundle_dir(&dir, &bundle).expect("write bundle dir");
        assert!(dir.join("manifest.json").exists());
        assert!(dir.join("doctypes/ToDo.json").exists());
        let read = read_bundle_dir(&dir).expect("read bundle dir");
        assert_eq!(read["manifest"]["name"], "todo-app");
        assert_eq!(read["doctypes"].as_array().expect("doctypes").len(), 1);
        assert_eq!(read["scripts"][0]["method_name"], "ping");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
