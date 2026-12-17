//! Hosts Frappe's own Desk frontend (vendored from frappe/frappe, built with
//! its esbuild pipeline) on top of the doktype backend.
//!
//! `/desk` renders frappe/www/desk.html through minijinja with a `frappe.boot`
//! payload assembled from the live registry; `/assets/*` serves the built
//! bundle tree from `desk/sites/assets`. The Desk router hardcodes `/desk`,
//! so `/app` is kept as an alias like Frappe's own redirect.
//!
//! The embedded bundle is behind the `vendored-desk` Cargo feature
//! (default on): release binaries build without it and `/desk` then just
//! redirects to the native Desk at `/admin`. `meta_doc` below is not part
//! of the vendored serving path and stays available in both builds.
#![cfg_attr(not(feature = "vendored-desk"), allow(dead_code, unused_imports))]

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, HeaderMap, StatusCode};
use loco_rs::prelude::*;
use minijinja::value::{Kwargs, Value as JinjaValue};
use serde_json::{json, Value as Json};

use include_dir::{include_dir, Dir};

use crate::doctype::DocType;
use crate::{authz, shared};

const APP_INCLUDE_JS: &[&str] = &[
    "libs.bundle.js",
    "billing.bundle.js",
    "desk.bundle.js",
    "list.bundle.js",
    "form.bundle.js",
    "controls.bundle.js",
    "report.bundle.js",
    "telemetry.bundle.js",
];
const APP_INCLUDE_CSS: &[&str] = &["desk.bundle.css", "report.bundle.css"];
const APP_INCLUDE_ICONS: &[&str] = &[
    "/assets/frappe/icons/lucide/icons.svg",
    "/assets/frappe/icons/desktop_icons/alphabets.svg",
    "/assets/frappe/icons/module-icons.svg",
];

/// Built Desk bundles, embedded so the single binary serves `/desk` with no
/// checkout on disk (the `DOKTYPE_DESK_ROOT` override below still wins when
/// set, for live-editing the vendored tree without a rebuild).
#[cfg(feature = "vendored-desk")]
static DESK_ASSETS: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/desk/sites/assets");
#[cfg(feature = "vendored-desk")]
static DESK_INDEX: &str = include_str!("../desk/apps/frappe/frappe/www/desk.html");
#[cfg(feature = "vendored-desk")]
static DESK_SPLASH: &str =
    include_str!("../desk/apps/frappe/frappe/templates/includes/splash_screen.html");
#[cfg(feature = "vendored-desk")]
static DESK_GA: &str = include_str!(
    "../desk/apps/frappe/frappe/templates/includes/app_analytics/google_analytics.html"
);

fn desk_root_overridden() -> bool {
    std::env::var("DOKTYPE_DESK_ROOT").is_ok()
}

fn desk_root() -> PathBuf {
    std::env::var("DOKTYPE_DESK_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("desk"))
}

fn app_root() -> PathBuf {
    desk_root().join("apps").join("frappe")
}

/// The `frappe` package dir inside the app; templates and www pages live here.
fn package_root() -> PathBuf {
    app_root().join("frappe")
}

fn assets_root() -> PathBuf {
    desk_root().join("sites").join("assets")
}

/// `assets.json` maps bundle keys (`desk.bundle.js`) to hashed URLs.
#[cfg(feature = "vendored-desk")]
fn assets_json() -> BTreeMap<String, String> {
    if desk_root_overridden() {
        return std::fs::read_to_string(assets_root().join("assets.json"))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
    }
    DESK_ASSETS
        .get_file("assets.json")
        .and_then(|file| file.contents_utf8())
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default()
}

fn build_version() -> String {
    option_env!("BUILD_SHA")
        .or(option_env!("GITHUB_SHA"))
        .unwrap_or("dev")
        .to_string()
}

fn bundled_asset(path: &str, assets: &BTreeMap<String, String>) -> String {
    assets.get(path).cloned().unwrap_or_else(|| {
        if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/assets/frappe/{path}")
        }
    })
}

/// Frappe's desk.html calls `desk_theme.lower()`; Jinja allows Python string
/// methods and this object provides the ones the template uses.
#[derive(Debug)]
struct DeskTheme(String);

impl minijinja::value::Object for DeskTheme {
    fn call_method(
        self: &Arc<Self>,
        _state: &minijinja::State,
        method: &str,
        _args: &[JinjaValue],
    ) -> Result<JinjaValue, minijinja::Error> {
        match method {
            "lower" => Ok(JinjaValue::from(self.0.to_lowercase())),
            "upper" => Ok(JinjaValue::from(self.0.to_uppercase())),
            other => Err(minijinja::Error::new(
                minijinja::ErrorKind::UnknownMethod,
                format!("desk_theme has no method {other}"),
            )),
        }
    }
}

impl fmt::Display for DeskTheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn orjson_dumps(value: JinjaValue, _kwargs: Kwargs) -> Result<JinjaValue, minijinja::Error> {
    let json: Json = serde_json::to_value(&value).map_err(|err| {
        minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, err.to_string())
    })?;
    let text = serde_json::to_string(&json).map_err(|err| {
        minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, err.to_string())
    })?;
    Ok(JinjaValue::from_safe_string(text))
}

#[cfg(feature = "vendored-desk")]
fn render_page(boot: Json, csrf: &str) -> Result<String> {
    let assets = assets_json();
    let mut env = minijinja::Environment::new();
    if desk_root_overridden() {
        env.set_loader(minijinja::path_loader(package_root()));
    } else {
        env.set_loader(|name: &str| -> Result<Option<String>, minijinja::Error> {
            Ok(match name {
                "www/desk.html" => Some(DESK_INDEX.to_string()),
                "templates/includes/splash_screen.html" => Some(DESK_SPLASH.to_string()),
                "templates/includes/app_analytics/google_analytics.html" => {
                    Some(DESK_GA.to_string())
                }
                _ => None,
            })
        });
    }
    env.set_auto_escape_callback(|name| {
        if name.ends_with(".html") {
            minijinja::AutoEscape::Html
        } else {
            minijinja::AutoEscape::None
        }
    });

    let style_assets = assets.clone();
    env.add_function("include_style", move |path: &str| {
        let resolved = bundled_asset(path, &style_assets);
        JinjaValue::from_safe_string(format!(
            r#"<link type="text/css" rel="stylesheet" href="{resolved}">"#
        ))
    });
    let script_assets = assets.clone();
    env.add_function("include_script", move |path: &str| {
        let resolved = bundled_asset(path, &script_assets);
        JinjaValue::from_safe_string(format!(
            r#"<script type="text/javascript" src="{resolved}"></script>"#
        ))
    });
    let icon_assets = assets.clone();
    env.add_function("include_icons", move |path: &str| {
        let resolved = bundled_asset(path, &icon_assets);
        JinjaValue::from_safe_string(format!(
            r#"<script type="text/javascript">fetch(`{resolved}?v=${{window._version_number}}`, {{credentials: "same-origin"}}).then((r) => r.text()).then((svg) => {{let c = document.getElementById("all-symbols"); c.insertAdjacentHTML("beforeend", svg);}});</script>"#
        ))
    });

    let frappe_ns = JinjaValue::from_iter([
        (
            "utils",
            JinjaValue::from_iter([("orjson_dumps", JinjaValue::from_function(orjson_dumps))]),
        ),
        ("json_handler", JinjaValue::from("json")),
    ]);
    env.add_global("frappe", frappe_ns);

    let context = minijinja::context! {
        app_name => "doktype",
        desk_theme => JinjaValue::from_object(DeskTheme("Light".into())),
        layout_direction => "ltr",
        lang => "en",
        favicon => "/assets/frappe/images/frappe-favicon.svg",
        app_include_css => APP_INCLUDE_CSS,
        app_include_js => APP_INCLUDE_JS,
        app_include_icons => APP_INCLUDE_ICONS,
        build_version => build_version(),
        dev_server => 0,
        csrf_token => csrf,
        sounds => Vec::<Json>::new(),
        google_analytics_id => "",
        google_analytics_anonymize_ip => false,
        boot => JinjaValue::from_serialize(&boot),
    };

    let template = env.get_template("www/desk.html").map_err(|err| {
        Error::Message(format!(
            "Desk template missing under {}: {err}",
            package_root().display()
        ))
    })?;
    template
        .render(context)
        .map_err(|err| Error::Message(format!("desk.html render failed: {err}")))
}

async fn user_row(ctx: &AppContext, email: &str) -> Json {
    let Ok(db) = shared::turso_db(ctx) else {
        return json!({});
    };
    let stmt = sea_orm::Statement::from_sql_and_values(
        sea_orm::DbBackend::Sqlite,
        "SELECT \"full_name\", \"first_name\", \"last_name\", \"user_type\" FROM \"tabUser\" WHERE \"name\" = ? LIMIT 1",
        [sea_orm::Value::String(Some(email.to_string()))],
    );
    match db.connection().query_one_raw(stmt).await {
        Ok(Some(row)) => {
            let text = |column: &str| row.try_get::<String>("", column).unwrap_or_default();
            json!({
                "full_name": text("full_name"),
                "first_name": text("first_name"),
                "last_name": text("last_name"),
                "user_type": if text("user_type").is_empty() { "System User".to_string() } else { text("user_type") },
            })
        }
        _ => json!({}),
    }
}

fn single_types(ctx: &AppContext) -> Vec<String> {
    shared::registry(ctx)
        .map(|registry| {
            registry
                .list()
                .into_iter()
                .filter(|dt| dt.issingle)
                .map(|dt| dt.name)
                .collect()
        })
        .unwrap_or_default()
}

fn metadata_version(ctx: &AppContext) -> String {
    let mut names: Vec<String> = shared::registry(ctx)
        .map(|registry| registry.list().into_iter().map(|dt| dt.name).collect())
        .unwrap_or_default();
    names.sort();
    let mut hash: u64 = 1469598103934665603;
    for name in names {
        for byte in name.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(1099511628211);
        }
    }
    format!("{hash:016x}")
}

/// The `can_*` lists Frappe's `User.build_permissions` sends with the boot.
fn permission_lists(ctx: &AppContext, user: &crate::permissions::UserContext) -> Json {
    use crate::permissions::{access, Access, Action};

    let mut read = Vec::new();
    let mut write = Vec::new();
    let mut create = Vec::new();
    let mut delete = Vec::new();
    let mut submit = Vec::new();
    let mut cancel = Vec::new();
    if let Ok(registry) = shared::registry(ctx) {
        for dt in registry.list() {
            let allowed = |action: Action| !matches!(access(&dt, user, action, 0), Access::Deny);
            if allowed(Action::Read) {
                read.push(dt.name.clone());
            }
            if allowed(Action::Write) {
                write.push(dt.name.clone());
            }
            if allowed(Action::Create) {
                create.push(dt.name.clone());
            }
            if allowed(Action::Delete) {
                delete.push(dt.name.clone());
            }
            if allowed(Action::Submit) {
                submit.push(dt.name.clone());
            }
            if allowed(Action::Cancel) {
                cancel.push(dt.name.clone());
            }
        }
    }
    json!({
        "can_read": read,
        "all_read": read,
        "can_search": read,
        "can_write": write,
        "can_create": create,
        "in_create": create,
        "can_delete": delete,
        "can_submit": submit,
        "can_cancel": cancel,
        "can_get_report": [],
        "can_export": [],
        "can_import": [],
        "can_print": [],
        "can_email": [],
        "can_select": [],
        "allow_modules": [],
        "permitted_modules": [],
    })
}

/// A DocType document in the shape `frappe.model.sync` expects from the boot
/// `docs` list (`frappe.desk.form.load.get_meta_bundle` in Frappe).
pub fn meta_doc(dt: &DocType) -> Json {
    let mut meta = dt.as_json();
    let Some(map) = meta.as_object_mut() else {
        return meta;
    };
    map.insert("doctype".to_string(), json!("DocType"));
    map.insert("parent".to_string(), Json::Null);
    map.entry("label".to_string())
        .or_insert_with(|| json!(dt.name));
    map.insert(
        "sort_field".to_string(),
        if dt.sort_field.is_empty() {
            json!("modified")
        } else {
            json!(dt.sort_field)
        },
    );
    map.insert(
        "sort_order".to_string(),
        if dt.sort_order.is_empty() {
            json!("desc")
        } else {
            json!(dt.sort_order)
        },
    );
    map.entry("title_field".to_string())
        .or_insert_with(|| json!(""));
    map.entry("search_fields".to_string())
        .or_insert_with(|| json!("name"));
    map.entry("image_field".to_string())
        .or_insert_with(|| json!(""));
    map.entry("states".to_string()).or_insert_with(|| json!([]));
    map.entry("actions".to_string())
        .or_insert_with(|| json!([]));
    map.entry("links".to_string()).or_insert_with(|| json!([]));
    map.entry("owner".to_string())
        .or_insert_with(|| json!("Administrator"));
    map.entry("modified_by".to_string())
        .or_insert_with(|| json!("Administrator"));
    map.entry("creation".to_string())
        .or_insert_with(|| json!("2024-01-01 00:00:00.000000"));
    map.entry("modified".to_string())
        .or_insert_with(|| json!("2024-01-01 00:00:00.000000"));
    map.entry("idx".to_string()).or_insert_with(|| json!(0));

    if let Some(Json::Array(fields)) = map.get_mut("fields") {
        for (idx, field) in fields.iter_mut().enumerate() {
            let Some(field_map) = field.as_object_mut() else {
                continue;
            };
            field_map.insert("doctype".to_string(), json!("DocField"));
            field_map.insert("parent".to_string(), json!(dt.name));
            field_map.insert("parenttype".to_string(), json!("DocType"));
            field_map.insert("parentfield".to_string(), json!("fields"));
            field_map.insert("idx".to_string(), json!(idx + 1));
            let fieldname = field_map
                .get("fieldname")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_string();
            field_map.insert(
                "name".to_string(),
                json!(format!("{} - fields - {}", dt.name, fieldname)),
            );
            if field_map
                .get("label")
                .and_then(Json::as_str)
                .map(str::is_empty)
                .unwrap_or(true)
            {
                field_map.insert("label".to_string(), json!(fieldname));
            }
        }
    }
    if let Some(Json::Array(rows)) = map.get_mut("permissions") {
        for (idx, perm) in rows.iter_mut().enumerate() {
            let Some(perm_map) = perm.as_object_mut() else {
                continue;
            };
            perm_map.insert("doctype".to_string(), json!("DocPerm"));
            perm_map.insert("parent".to_string(), json!(dt.name));
            perm_map.insert("parenttype".to_string(), json!("DocType"));
            perm_map.insert("parentfield".to_string(), json!("permissions"));
            perm_map.insert("idx".to_string(), json!(idx + 1));
            perm_map.insert(
                "name".to_string(),
                json!(format!("{} - permissions - {}", dt.name, idx)),
            );
        }
    }
    meta
}

/// Minimal `Page` meta the desk expects in the boot bundle.
fn page_meta_doc() -> Json {
    json!({
        "name": "Page",
        "doctype": "DocType",
        "module": "Website",
        "issingle": 0,
        "istable": 0,
        "custom": 0,
        "is_submittable": 0,
        "sort_field": "modified",
        "sort_order": "DESC",
        "title_field": "title",
        "search_fields": "route",
        "image_field": "",
        "states": [],
        "actions": [],
        "links": [],
        "owner": "Administrator",
        "modified_by": "Administrator",
        "creation": "2024-01-01 00:00:00.000000",
        "modified": "2024-01-01 00:00:00.000000",
        "fields": [
            {"doctype": "DocField", "parent": "Page", "parenttype": "DocType", "parentfield": "fields", "idx": 1, "fieldname": "title", "fieldtype": "Data", "label": "Title"},
            {"doctype": "DocField", "parent": "Page", "parenttype": "DocType", "parentfield": "fields", "idx": 2, "fieldname": "route", "fieldtype": "Data", "label": "Route"},
            {"doctype": "DocField", "parent": "Page", "parenttype": "DocType", "parentfield": "fields", "idx": 3, "fieldname": "published", "fieldtype": "Check", "label": "Published"},
            {"doctype": "DocField", "parent": "Page", "parenttype": "DocType", "parentfield": "fields", "idx": 4, "fieldname": "module", "fieldtype": "Data", "label": "Module"},
        ],
        "permissions": [
            {"doctype": "DocPerm", "parent": "Page", "parenttype": "DocType", "parentfield": "permissions", "idx": 1, "role": "All", "read": 1, "write": 1, "create": 1, "delete": 1}
        ],
    })
}

/// v16 shells: every desk route resolves to one shell. doktype exposes a single
/// shell, "Home", listing every readable DocType.
struct Shell {
    workspace: Json,
    sidebars: Json,
    canonical: Json,
    entity_module: Json,
    module_app: Json,
}

fn build_shell(readable: &[String]) -> Shell {
    let mut items = vec![json!({
        "type": "Link", "link_type": "Workspace", "link_to": "Home",
        "label": "Home", "icon": "home",
    })];
    if !readable.is_empty() {
        items.push(json!({
            "type": "Section Break", "label": "Documents", "indent": 1,
            "collapsible": 1,
        }));
        for name in readable {
            let icon = if name.to_ascii_lowercase().contains("settings") {
                "settings"
            } else {
                "file"
            };
            items.push(json!({
                "type": "Link", "link_type": "DocType", "link_to": name,
                "label": name, "icon": icon,
            }));
        }
    }

    let mut blocks = vec![json!({
        "type": "header",
        "data": { "text": "<div class=\"h4\">Home</div>", "col": "12" },
    })];
    for name in readable {
        blocks.push(json!({
            "type": "shortcut",
            "data": { "shortcut_name": name, "col": "3" },
        }));
    }
    let workspace = json!({
        "name": "Home",
        "label": "Home",
        "title": "Home",
        "module": "Home",
        "app": "frappe",
        "public": 1,
        "for_user": Json::Null,
        "parent_page": Json::Null,
        "type": "Workspace",
        "link_type": Json::Null,
        "link_to": Json::Null,
        "external_link": Json::Null,
        "is_hidden": 0,
        "sequence_id": 1,
        "standard": 1,
        "indicator_color": "blue",
        "icon": "home",
        "content": serde_json::to_string(&blocks).unwrap_or_else(|_| "[]".into()),
    });

    let mut canonical_doc_types = serde_json::Map::new();
    let mut entity_module = serde_json::Map::new();
    for name in readable {
        canonical_doc_types.insert(name.clone(), json!("Home"));
        entity_module.insert(name.clone(), json!("Home"));
    }
    let canonical = json!({
        "DocType": canonical_doc_types,
        "Workspace": { "Home": "Home" },
        "Report": {},
        "Dashboard": {},
        "Page": {},
    });

    let sidebars = json!({
        "Home": {
            "name": "Home",
            "module": "Home",
            "label": "Home",
            "app": "frappe",
            "header_icon": "home",
            "module_onboarding": Json::Null,
            "customized": 0,
            "computed": 1,
            "workspaces": ["Home"],
            "items": items,
        }
    });

    Shell {
        workspace,
        sidebars,
        canonical,
        entity_module: Json::Object(entity_module),
        module_app: json!({ "home": "frappe" }),
    }
}

#[cfg(feature = "vendored-desk")]
async fn build_boot(ctx: &AppContext, user: &crate::permissions::UserContext) -> Result<Json> {
    let profile = user_row(ctx, &user.email).await;
    let full_name = profile
        .get("full_name")
        .and_then(Json::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(&user.email)
        .to_string();
    let first_name = profile
        .get("first_name")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string();
    let user_type = profile
        .get("user_type")
        .and_then(Json::as_str)
        .unwrap_or("System User")
        .to_string();
    let assets = serde_json::to_value(assets_json()).unwrap_or_else(|_| json!({}));
    let perms = permission_lists(ctx, user);
    let readable: Vec<String> = perms
        .get("can_read")
        .and_then(Json::as_array)
        .map(|names| {
            names
                .iter()
                .filter_map(Json::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let shell = build_shell(&readable);
    let mut docs = vec![page_meta_doc()];
    if let Ok(registry) = shared::registry(ctx) {
        docs.extend(registry.list().iter().map(meta_doc));
    }

    let mut user_json = json!({
        "name": user.email,
        "email": user.email,
        "full_name": full_name,
        "first_name": first_name,
        "last_name": profile.get("last_name").cloned().unwrap_or_else(|| json!("")),
        "user_type": user_type,
        "username": user.email,
        "roles": user.roles,
        "defaults": { "desktop:home_page": "desktop" },
        "onboarding_status": {},
        "default_workspace": Json::Null,
        "impersonated_by": Json::Null,
        "last_selected_values": {},
        "user_permissions": {},
    });
    if let (Json::Object(user_map), Json::Object(perm_map)) = (&mut user_json, perms) {
        user_map.extend(perm_map);
    }

    Ok(json!({
        "user": user_json,
        "user_info": {
            "fullname": full_name,
            "email": user.email,
            "user_image": "",
        },
        "sysdefaults": {
            "setup_complete": 1,
            "date_format": "dd-mm-yyyy",
            "time_format": "HH:mm:ss",
            "time_zone": "Asia/Kolkata",
        },
        "setup_complete": 1,
        "sitename": "doktype",
        "server_date": chrono::Utc::now().format("%Y-%m-%d").to_string(),
        "lang": "en",
        "layout_direction": "ltr",
        "translations_version": "",
        "lang_dict": {},
        "translated_doctypes": [],
        "desk_theme": "Light",
        "assets_json": assets,
        "metadata_version": metadata_version(ctx),
        "build_version": build_version(),
        "workspaces": {
            "pages": [shell.workspace],
            "has_access": 1,
            "has_create_access": 1,
        },
        "page_info": { "Home": { "name": "Home", "module": "Home", "app": "frappe", "title": "Home", "public": 1, "is_hidden": 0, "icon": "home" } },
        "docs": docs,
        "modules": {},
        "module_app": shell.module_app,
        "module_sidebars": shell.sidebars,
        "entity_module": shell.entity_module,
        "canonical_shell": shell.canonical,
        "home_shell": "Home",
        "app_rail_host": { "frappe": "Home" },
        "dock": {},
        "single_types": single_types(ctx),
        "nested_set_doctypes": [],
        "tree_view_doctypes": [],
        "letter_heads": {},
        "active_domains": [],
        "all_domains": [],
        "doctype_layouts": [],
        "home_page": "desktop",
        "notes": [],
        "flow_enabled": false,
        "notification_unread_count": 0,
        "ui_islands": {},
        "read_only": false,
        "disable_async": false,
        "has_app_updates": false,
        "show_external_link_warning": 0,
        "show_gravatar_deletion_prompt": false,
        "show_new_navigation_prompt": false,
        "change_log": [],
        "versions": {},
        "calendars": [],
        "treeviews": [],
        "has_awesomebar_search": false,
        "success_action": [],
        "frequently_visited_links": [],
        "link_preview_doctypes": [],
        "additional_filters_config": {},
        "desk_settings": {},
        "app_logo_url": "/assets/frappe/images/frappe-logo.svg",
        "link_title_doctypes": [],
        "link_settings": {},
        "web_form_request_forms": {},
        "doctype_ptype_map": {},
        "subscription_conf": {},
        "site_info": {},
        "is_fc_site": false,
        "cloud_settings": {},
        "is_v2_site": false,
        "enable_address_autocompletion": false,
        "json_request_apps": [],
        "setup_wizard_completed_apps": [],
        "desktop_icon_urls": [],
        "desktop_icon_style": "Subtle",
        "desktop_page": {},
        "custom_icons": [],
        "navbar_settings": {
            "doctype": "Navbar Settings",
            "name": "Navbar Settings",
            "hide_logout": 0,
            "navbar_items": [],
        },
        "notification_settings": {
            "doctype": "Notification Settings",
            "name": user.email,
            "enabled": 1,
            "seen": 1,
        },
        "allowed_reports": {},
        "allowed_workspaces": [],
        "from_cache": 0,
        "messages": [],
    }))
}

fn html(contents: String) -> Result<Response> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(contents))
        .map_err(|err| Error::Message(err.to_string()))
}

fn redirect(location: &str) -> Result<Response> {
    Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, location)
        .body(Body::empty())
        .map_err(|err| Error::Message(err.to_string()))
}

#[cfg(feature = "vendored-desk")]
async fn desk_page(State(ctx): State<AppContext>, headers: HeaderMap) -> Result<Response> {
    let auth = match authz::authenticate(&ctx, &headers, &axum::http::Method::GET).await {
        Ok(auth) => auth,
        Err(_) => return redirect("/admin"),
    };
    let user = authz::user_context(&ctx, &auth).await?;
    let csrf = auth
        .claims
        .get("csrf")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string();
    let boot = build_boot(&ctx, &user).await?;
    html(render_page(boot, &csrf)?)
}

#[cfg(feature = "vendored-desk")]
async fn asset(axum::extract::Path(path): axum::extract::Path<String>) -> Result<Response> {
    if path.split('/').any(|part| part == ".." || part.is_empty()) {
        return Err(Error::NotFound);
    }
    let (bytes, mime_source) = if desk_root_overridden() {
        let file = assets_root().join(&path);
        let bytes = tokio::fs::read(&file).await.map_err(|_| Error::NotFound)?;
        (bytes, file)
    } else {
        match DESK_ASSETS.get_file(&path) {
            Some(file) => (file.contents().to_vec(), PathBuf::from(&path)),
            None => return Err(Error::NotFound),
        }
    };
    let mime = mime_guess::from_path(&mime_source).first_or_octet_stream();
    let cache = if path.starts_with("frappe/dist/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime.as_ref())
        .header(header::CACHE_CONTROL, cache)
        .body(Body::from(bytes))
        .map_err(|err| Error::Message(err.to_string()))
}

#[cfg(feature = "vendored-desk")]
pub fn routes() -> Routes {
    Routes::new()
        .add("/desk", get(desk_page))
        .add("/desk/{*path}", get(desk_page))
        .add("/app", get(desk_page))
        .add("/app/{*path}", get(desk_page))
        .add("/assets/{*path}", get(asset))
}

#[cfg(not(feature = "vendored-desk"))]
async fn redirect_admin() -> Result<Response> {
    redirect("/admin")
}

/// Without the `vendored-desk` feature the upstream bundle is not embedded;
/// `/desk` and `/app` land users on the native Desk instead of 404ing.
#[cfg(not(feature = "vendored-desk"))]
pub fn routes() -> Routes {
    Routes::new()
        .add("/desk", get(redirect_admin))
        .add("/desk/{*path}", get(redirect_admin))
        .add("/app", get(redirect_admin))
        .add("/app/{*path}", get(redirect_admin))
}
