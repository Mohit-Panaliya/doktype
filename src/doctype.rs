use sea_orm::{ConnectionTrait, DbBackend, Statement, Value};
use sea_orm_turso::TursoConnection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value as Json};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, RwLock};

use crate::error::EngineError;

/// Frappe's standard columns, present on every DocType table.
pub const STANDARD_COLUMNS: &[(&str, &str)] = &[
    ("name", "TEXT PRIMARY KEY"),
    ("creation", "TEXT NOT NULL"),
    ("modified", "TEXT NOT NULL"),
    ("modified_by", "TEXT NOT NULL"),
    ("owner", "TEXT NOT NULL"),
    ("docstatus", "INTEGER NOT NULL DEFAULT 0"),
    ("idx", "INTEGER NOT NULL DEFAULT 0"),
    ("_user_tags", "TEXT"),
    ("_comments", "TEXT"),
    ("_assign", "TEXT"),
    ("_liked_by", "TEXT"),
    ("_seen", "TEXT"),
];

/// Extra columns on child tables (a DocType with `istable = 1`).
pub const CHILD_COLUMNS: &[(&str, &str)] = &[
    ("parent", "TEXT NOT NULL"),
    ("parenttype", "TEXT NOT NULL"),
    ("parentfield", "TEXT NOT NULL"),
];

pub const RESERVED_FIELDS: &[&str] = &[
    "name",
    "creation",
    "modified",
    "modified_by",
    "owner",
    "docstatus",
    "idx",
    "parent",
    "parenttype",
    "parentfield",
    "_user_tags",
    "_comments",
    "_assign",
    "_liked_by",
    "_seen",
];

pub fn table_name(doctype: &str) -> String {
    format!("tab{doctype}")
}

pub fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A JSON document. Frappe documents are flat dicts whose child tables are
/// arrays of child dicts; a transparent map keeps unknown/extra properties.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Document {
    pub data: Map<String, Json>,
}

impl Document {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_value(value: Json) -> Self {
        match value {
            Json::Object(data) => Self { data },
            _ => Self::default(),
        }
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        self.data.get(key)
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.data.get(key).and_then(Json::as_str)
    }

    pub fn get_i64(&self, key: &str) -> Option<i64> {
        match self.data.get(key) {
            Some(Json::Number(n)) => n.as_i64(),
            Some(Json::String(s)) => s.parse().ok(),
            _ => None,
        }
    }

    pub fn set(&mut self, key: &str, value: impl Into<Json>) {
        self.data.insert(key.to_string(), value.into());
    }

    pub fn remove(&mut self, key: &str) -> Option<Json> {
        self.data.remove(key)
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn name(&self) -> Option<&str> {
        self.get_str("name")
    }

    pub fn docstatus(&self) -> i64 {
        self.get_i64("docstatus").unwrap_or(0)
    }

    pub fn owner(&self) -> Option<&str> {
        self.get_str("owner")
    }

    pub fn as_json(&self) -> Json {
        Json::Object(self.data.clone())
    }
}

impl From<Map<String, Json>> for Document {
    fn from(data: Map<String, Json>) -> Self {
        Self { data }
    }
}

/// Frappe fieldtype name. Stored as a string so third-party/custom fieldtypes
/// survive a round-trip even when we do not know them (they map to TEXT).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FieldType(pub String);

impl Default for FieldType {
    fn default() -> Self {
        Self("Data".to_string())
    }
}

impl FieldType {
    pub fn new(name: &str) -> Self {
        Self(name.to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_layout(&self) -> bool {
        matches!(
            self.0.as_str(),
            "Section Break"
                | "Column Break"
                | "Tab Break"
                | "HTML"
                | "Heading"
                | "Button"
                | "Fold"
                | "Read Only"
        )
    }

    pub fn is_table(&self) -> bool {
        matches!(self.0.as_str(), "Table" | "Table MultiSelect")
    }

    pub fn is_link(&self) -> bool {
        matches!(self.0.as_str(), "Link" | "Dynamic Link")
    }

    pub fn is_numeric(&self) -> bool {
        matches!(
            self.0.as_str(),
            "Int" | "Float" | "Currency" | "Percent" | "Rating" | "Duration" | "Check"
        )
    }

    /// SQLite storage class for this field.
    pub fn sql_type(&self) -> &'static str {
        match self.0.as_str() {
            "Int" | "Check" => "INTEGER",
            "Float" | "Currency" | "Percent" | "Rating" | "Duration" => "REAL",
            _ => "TEXT",
        }
    }
}

mod flex_bool {
    use serde::{Deserializer, Serializer};

    pub fn de<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = bool;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a boolean or 0/1")
            }

            fn visit_bool<E>(self, v: bool) -> Result<bool, E> {
                Ok(v)
            }
            fn visit_i64<E>(self, v: i64) -> Result<bool, E> {
                Ok(v != 0)
            }
            fn visit_u64<E>(self, v: u64) -> Result<bool, E> {
                Ok(v != 0)
            }
            fn visit_f64<E>(self, v: f64) -> Result<bool, E> {
                Ok(v != 0.0)
            }
            fn visit_str<E>(self, v: &str) -> Result<bool, E> {
                Ok(matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes"
                ))
            }
            fn visit_none<E>(self) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_unit<E>(self) -> Result<bool, E> {
                Ok(false)
            }
        }
        deserializer.deserialize_any(Visitor)
    }

    pub fn ser<S: Serializer>(value: &bool, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i64(if *value { 1 } else { 0 })
    }
}

/// Frappe defaults `allow_rename` to 1, so a missing key must mean *allowed*.
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DocField {
    #[serde(default)]
    pub fieldname: String,
    #[serde(default)]
    pub fieldtype: FieldType,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub options: String,
    #[serde(default)]
    pub default: Option<Json>,
    #[serde(default)]
    pub permlevel: i32,
    #[serde(default)]
    pub length: i64,
    #[serde(default)]
    pub precision: i64,
    #[serde(default)]
    pub columns: i64,
    #[serde(default)]
    pub depends_on: String,
    #[serde(default)]
    pub mandatory_depends_on: String,
    #[serde(default)]
    pub fetch_from: String,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub fetch_if_empty: bool,
    #[serde(default)]
    pub link_filters: Option<Json>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub placeholder: String,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub reqd: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub unique: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub read_only: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub hidden: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub in_list_view: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub in_standard_filter: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub in_global_search: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub allow_on_submit: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub no_copy: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub set_only_once: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub non_negative: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub allow_in_quick_entry: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub ignore_user_permissions: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub search_index: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub is_virtual: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub mask: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub bold: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub collapsible: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub in_preview: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub ignore_xss_filter: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Json>,
}

impl DocField {
    pub fn is_layout(&self) -> bool {
        self.fieldtype.is_layout()
    }

    pub fn is_table(&self) -> bool {
        self.fieldtype.is_table()
    }

    /// Whether the field is stored in its DocType's own table.
    pub fn is_data(&self) -> bool {
        !self.is_layout() && !self.is_table() && !self.fieldname.is_empty()
    }

    pub fn label_or_name(&self) -> &str {
        if self.label.is_empty() {
            &self.fieldname
        } else {
            &self.label
        }
    }

    pub fn is_check(&self) -> bool {
        self.fieldtype.0 == "Check"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DocPerm {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub permlevel: i32,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub read: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub write: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub create: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub delete: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub submit: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub cancel: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub amend: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub report: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub export: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub import: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub print: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub email: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub share: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub select: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub mask: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub if_owner: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Json>,
}

/// One `DocType Action` child row (Frappe form action button).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DocTypeAction {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub action_type: String,
    #[serde(default)]
    pub action: String,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub hidden: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub custom: bool,
}

/// One `DocType Link` child row (reverse-link connection).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DocTypeLink {
    #[serde(default)]
    pub link_doctype: String,
    #[serde(default)]
    pub link_fieldname: String,
    #[serde(default)]
    pub group: String,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub hidden: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub custom: bool,
    #[serde(default)]
    pub parent_doctype: String,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub is_child_table: bool,
    #[serde(default)]
    pub table_fieldname: String,
}

fn parse_extra_rows<T>(value: Option<&Json>) -> Vec<T>
where
    T: serde::de::DeserializeOwned,
{
    match value {
        Some(Json::Array(rows)) => rows
            .iter()
            .filter_map(|row| serde_json::from_value(row.clone()).ok())
            .collect(),
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DocType {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub module: String,
    #[serde(default)]
    pub autoname: String,
    #[serde(default)]
    pub naming_series: String,
    #[serde(default)]
    pub title_field: String,
    #[serde(default)]
    pub search_fields: String,
    #[serde(default)]
    pub sort_field: String,
    #[serde(default)]
    pub sort_order: String,
    #[serde(default)]
    pub image_field: String,
    #[serde(default)]
    pub default_print_format: String,
    #[serde(default)]
    pub max_attachments: i64,
    #[serde(default)]
    pub fields: Vec<DocField>,
    #[serde(default)]
    pub permissions: Vec<DocPerm>,
    #[serde(default)]
    pub field_order: Vec<String>,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub custom: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub istable: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub issingle: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub is_submittable: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub is_tree: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub is_virtual: bool,
    #[serde(
        default = "default_true",
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub allow_rename: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub allow_import: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub allow_copy: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub track_changes: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub track_seen: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub track_views: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub email_append_to: bool,
    /// Fields filled from an inbound email (Frappe receive.py get_email_fields).
    #[serde(default)]
    pub subject_field: String,
    #[serde(default)]
    pub sender_field: String,
    #[serde(default)]
    pub sender_name_field: String,
    #[serde(default)]
    pub recipient_account_field: String,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub editable_grid: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub quick_entry: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub show_title_field_in_link: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub show_name_in_global_search: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub is_calendar_and_gantt: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub read_only_onload: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub allow_auto_repeat: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub allow_events_in_timeline: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub allow_guest_to_view: bool,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub has_web_view: bool,
    /// Bare website route for documents (Frappe `route` shortcut field).
    #[serde(default)]
    pub route: String,
    #[serde(
        default,
        deserialize_with = "flex_bool::de",
        serialize_with = "flex_bool::ser"
    )]
    pub in_create: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Json>,
}

impl DocType {
    pub fn new(name: &str, module: &str) -> Self {
        Self {
            name: name.to_string(),
            module: module.to_string(),
            allow_rename: true,
            ..Default::default()
        }
    }

    pub fn table(&self) -> String {
        table_name(&self.name)
    }

    /// DocTypes exposed on bare website routes (Frappe `has_web_view`).
    pub fn web_view_route(&self) -> String {
        if !self.route.trim().is_empty() {
            return self.route.trim().trim_matches('/').to_string();
        }
        let base = self.name.to_ascii_lowercase().replace(' ', "");
        if base.ends_with('s') {
            base
        } else {
            format!("{base}s")
        }
    }

    pub fn as_json(&self) -> Json {
        serde_json::to_value(self).unwrap_or(Json::Null)
    }

    pub fn field(&self, fieldname: &str) -> Option<&DocField> {
        self.fields
            .iter()
            .find(|f| f.fieldname == fieldname && !f.fieldname.is_empty())
    }

    /// Fields stored in the DocType's own table.
    /// Frappe DocType Action rows (`actions` child table, kept in extra):
    /// form buttons. `Server Action` calls a whitelisted method with
    /// `{doc}` (Frappe `execute_action`); `Route` navigates the Desk.
    pub fn actions(&self) -> Vec<DocTypeAction> {
        parse_extra_rows(self.extra.get("actions"))
    }

    /// Frappe DocType Link rows (`links` child table): reverse-link
    /// connections rendered on the form.
    pub fn links(&self) -> Vec<DocTypeLink> {
        parse_extra_rows(self.extra.get("links"))
    }

    /// Frappe `Meta.process`: reorder `fields` per `field_order` (listed
    /// fields first in that order, the rest keep their relative order).
    pub fn apply_field_order(&mut self) {
        if self.field_order.is_empty() || self.fields.len() < 2 {
            return;
        }
        let order = &self.field_order;
        let mut indexed: Vec<(usize, DocField)> = self.fields.drain(..).enumerate().collect();
        indexed.sort_by_key(|(idx, f)| {
            order
                .iter()
                .position(|name| name == &f.fieldname)
                .unwrap_or(usize::MAX - idx)
        });
        self.fields = indexed.into_iter().map(|(_, f)| f).collect();
    }

    /// Parent link field for tree DocTypes: `nsmt_parent_field` when set
    /// (Frappe), else the self-Link field preferring a `parent`-named one.
    pub fn tree_parent_field(&self) -> Option<String> {
        if let Some(v) = self.extra.get("nsmt_parent_field").and_then(|v| v.as_str()) {
            if !v.is_empty() && self.field(v).is_some() {
                return Some(v.to_string());
            }
        }
        let self_links: Vec<&DocField> = self
            .data_fields()
            .filter(|f| f.fieldtype.is_link() && f.options.trim() == self.name)
            .collect();
        if let Some(f) = self_links
            .iter()
            .find(|f| f.fieldname.to_ascii_lowercase().contains("parent"))
        {
            return Some(f.fieldname.clone());
        }
        self_links.first().map(|f| f.fieldname.clone())
    }

    pub fn data_fields(&self) -> impl Iterator<Item = &DocField> {
        self.fields.iter().filter(|f| f.is_data())
    }

    pub fn table_fields(&self) -> impl Iterator<Item = &DocField> {
        self.fields.iter().filter(|f| f.is_table())
    }

    pub fn title_field(&self) -> &str {
        if self.title_field.is_empty() {
            "name"
        } else {
            &self.title_field
        }
    }

    /// Default columns for list views (Frappe: in_list_view fields).
    pub fn list_fields(&self) -> Vec<String> {
        let mut out = vec!["name".to_string()];
        for field in self.data_fields() {
            if field.in_list_view {
                out.push(field.fieldname.clone());
            }
        }
        if out.len() == 1 {
            for field in self.data_fields().take(4) {
                if field.fieldtype.0 != "Text" && field.fieldtype.0 != "Long Text" {
                    out.push(field.fieldname.clone());
                }
            }
        }
        if !out.contains(&"modified".to_string()) {
            out.push("modified".to_string());
        }
        out
    }

    pub fn validate(&self) -> Result<(), String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("DocType name is required".into());
        }
        if name.len() > 100 {
            return Err("DocType name is too long".into());
        }
        if name
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\'' | ';' | '`'))
        {
            return Err("DocType name contains invalid characters".into());
        }
        if self.issingle && self.istable {
            return Err("A DocType cannot be both a Single and a Child Table".into());
        }
        if self.issingle && self.is_submittable {
            return Err("A Single DocType cannot be submittable".into());
        }
        if !matches!(self.sort_order.as_str(), "" | "asc" | "desc") {
            return Err("sort_order must be 'asc' or 'desc'".into());
        }
        if self.module.trim().is_empty() {
            return Err("DocType module is required".into());
        }

        let mut seen = HashMap::new();
        for field in &self.fields {
            if field.is_layout() {
                continue;
            }
            let fname = field.fieldname.trim();
            if fname.is_empty() {
                return Err("Every field needs a fieldname".into());
            }
            if fname.len() > 64 {
                return Err(format!("Fieldname '{fname}' is too long"));
            }
            if !fname.chars().enumerate().all(|(i, c)| {
                c.is_ascii_lowercase()
                    || c.is_ascii_digit()
                    || c == '_'
                    || (i == 0 && c.is_ascii_lowercase())
            }) {
                return Err(format!(
                    "Fieldname '{fname}' must be lowercase letters, digits and underscores"
                ));
            }
            if RESERVED_FIELDS.contains(&fname) {
                return Err(format!("'{fname}' is a reserved column name"));
            }
            if seen.insert(fname.to_string(), true).is_some() {
                return Err(format!("Duplicate fieldname '{fname}'"));
            }
            if field.is_table() && field.options.trim().is_empty() {
                return Err(format!(
                    "Table field '{fname}' must point to a child DocType in options"
                ));
            }
            if field.permlevel < 0 || field.permlevel > 9 {
                return Err(format!("Field '{fname}' permlevel must be between 0 and 9"));
            }
        }

        for perm in &self.permissions {
            if perm.role.trim().is_empty() {
                return Err("Every permission row needs a role".into());
            }
            if perm.permlevel < 0 || perm.permlevel > 9 {
                return Err(format!("Role '{}' permlevel must be 0 and 9", perm.role));
            }
        }
        Ok(())
    }

    /// Validates references to child DocTypes against the registry.
    pub fn validate_refs(&self, registry: &DocTypeRegistry) -> Result<(), String> {
        for field in self.table_fields() {
            if field.options.trim() == self.name {
                return Err(format!(
                    "Table field '{}' cannot point at its own DocType",
                    field.fieldname
                ));
            }
            match registry.get(field.options.trim()) {
                Some(child) if child.istable => {}
                Some(_) => {
                    return Err(format!(
                        "Table field '{}' must reference a child DocType (istable)",
                        field.fieldname
                    ))
                }
                None => {
                    return Err(format!(
                        "Table field '{}' references unknown DocType '{}'",
                        field.fieldname, field.options
                    ))
                }
            }
        }
        Ok(())
    }

    pub fn column_pairs(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = STANDARD_COLUMNS
            .iter()
            .map(|(n, t)| (n.to_string(), t.to_string()))
            .collect();
        if self.istable {
            out.extend(
                CHILD_COLUMNS
                    .iter()
                    .map(|(n, t)| (n.to_string(), t.to_string())),
            );
        }
        for field in self.data_fields() {
            out.push((
                field.fieldname.clone(),
                field.fieldtype.sql_type().to_string(),
            ));
        }
        if self.is_tree && self.field("lft").is_none() && self.field("rgt").is_none() {
            out.push(("lft".to_string(), "INTEGER".to_string()));
            out.push(("rgt".to_string(), "INTEGER".to_string()));
        }
        if self.is_submittable && self.field("amended_from").is_none() {
            out.push(("amended_from".to_string(), "TEXT".to_string()));
        }
        out
    }

    pub fn create_table_sql(&self) -> String {
        let cols: Vec<String> = self
            .column_pairs()
            .into_iter()
            .map(|(name, ty)| format!("{} {}", quote_ident(&name), ty))
            .collect();
        format!(
            "CREATE TABLE IF NOT EXISTS {} ({})",
            quote_ident(&self.table()),
            cols.join(", ")
        )
    }

    pub fn index_statements(&self) -> Vec<String> {
        let table = quote_ident(&self.table());
        let mut out = Vec::new();

        for field in self.data_fields() {
            let index = quote_ident(&format!("{}__{}", self.table(), field.fieldname));
            if field.unique {
                out.push(format!(
                    "CREATE UNIQUE INDEX IF NOT EXISTS {} ON {} ({} )",
                    index,
                    table,
                    quote_ident(&field.fieldname)
                ));
            } else if field.fieldtype.is_link() || field.search_index || field.in_standard_filter {
                out.push(format!(
                    "CREATE INDEX IF NOT EXISTS {} ON {} ({})",
                    index,
                    table,
                    quote_ident(&field.fieldname)
                ));
            }
        }

        if self.istable {
            out.push(format!(
                "CREATE INDEX IF NOT EXISTS {} ON {} ({}, {})",
                quote_ident(&format!("{}__parent", self.table())),
                table,
                quote_ident("parent"),
                quote_ident("parentfield")
            ));
        }

        if !self.sort_field.is_empty() {
            out.push(format!(
                "CREATE INDEX IF NOT EXISTS {} ON {} ({})",
                quote_ident(&format!("{}__sort", self.table())),
                table,
                quote_ident(&self.sort_field)
            ));
        }

        out
    }

    /// Create the table if needed, add missing columns, create indexes, and
    /// record any SQL type change for an online background backfill.
    /// Existing columns are never dropped or rebuilt, matching Frappe's
    /// additive sync while keeping the table readable the whole time.
    pub async fn ensure_table(
        &self,
        db: &crate::turso_db::TursoDb,
    ) -> Result<Vec<crate::schema_migrations::ColumnTypeChange>, EngineError> {
        // On synced replicas the sync apply thread and local DDL can
        // collide ("database is locked"); ensure_table is fully
        // idempotent (IF NOT EXISTS everywhere), so retry the whole
        // sync with backoff instead of aborting boot.
        let mut attempt = 0usize;
        loop {
            match self.ensure_table_once(db).await {
                Ok(changes) => return Ok(changes),
                Err(err) => {
                    let locked = err.to_string().to_ascii_lowercase().contains("locked");
                    attempt += 1;
                    if !locked || attempt >= 10 {
                        return Err(err);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(
                        50 * (1u64 << attempt.min(5)),
                    ))
                    .await;
                }
            }
        }
    }

    async fn ensure_table_once(
        &self,
        db: &crate::turso_db::TursoDb,
    ) -> Result<Vec<crate::schema_migrations::ColumnTypeChange>, EngineError> {
        if self.issingle || self.is_virtual {
            return Ok(Vec::new());
        }

        let conn = db.connection();
        conn.execute_unprepared(&self.create_table_sql())
            .await
            .map_err(EngineError::from)?;

        let mut declared: HashMap<String, String> = HashMap::new();
        let rows = conn
            .query_all_raw(Statement::from_string(
                DbBackend::Sqlite,
                format!("PRAGMA table_info({})", quote_ident(&self.table())),
            ))
            .await
            .map_err(EngineError::from)?;
        for row in rows {
            if let Ok(name) = row.try_get::<String>("", "name") {
                let ty = row.try_get::<String>("", "type").unwrap_or_default();
                declared.insert(name, ty.trim().to_ascii_uppercase());
            }
        }

        // Column renames via `oldfieldname` (Frappe sync migration):
        // rename the stored column instead of adding a new empty one.
        for field in self.data_fields() {
            let Some(old) = field
                .extra
                .get("oldfieldname")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if old != field.fieldname
                && declared.contains_key(old)
                && !declared.contains_key(&field.fieldname)
            {
                conn.execute_unprepared(&format!(
                    "ALTER TABLE {} RENAME COLUMN {} TO {}",
                    quote_ident(&self.table()),
                    quote_ident(old),
                    quote_ident(&field.fieldname)
                ))
                .await
                .map_err(EngineError::from)?;
                if let Some(ty) = declared.remove(old) {
                    declared.insert(field.fieldname.clone(), ty);
                }
            }
        }
        for (name, ty) in self.column_pairs() {
            if declared.contains_key(&name) {
                continue;
            }
            conn.execute_unprepared(&format!(
                "ALTER TABLE {} ADD COLUMN {} {}",
                quote_ident(&self.table()),
                quote_ident(&name),
                ty
            ))
            .await
            .map_err(EngineError::from)?;
            declared.insert(name.clone(), ty.trim().to_ascii_uppercase());
        }

        for statement in self.index_statements() {
            conn.execute_unprepared(&statement)
                .await
                .map_err(EngineError::from)?;
        }

        crate::schema_migrations::sync_types(
            db,
            &self.name,
            &self.table(),
            &self.column_pairs(),
            &declared,
        )
        .await
    }

    /// DB-level FK enforcement via SQLite triggers: a second line of
    /// defence behind `document_service` validation so raw SQL paths
    /// (`frappe.db.sql`, patches, direct DB access) cannot create
    /// dangling Link references. Deletes are intentionally not
    /// trigger-guarded — Frappe's delete guard (417) and `force`
    /// semantics live at the app layer, and a forced delete must be
    /// able to leave orphans for the integrity audit to report.
    /// Dynamic Links (per-row target DocType) and DocType-meta links
    /// (no physical table) are covered by write-time validation only.
    /// Any trigger failure disables the mechanism for the process
    /// (logged once) so an exotic schema can never take boot down.
    pub async fn ensure_fk_triggers(
        &self,
        db: &crate::turso_db::TursoDb,
        registry: &DocTypeRegistry,
    ) {
        use std::sync::atomic::{AtomicBool, Ordering};
        static DISABLED: AtomicBool = AtomicBool::new(false);
        if DISABLED.load(Ordering::SeqCst) || self.issingle || self.is_virtual {
            return;
        }
        let conn = db.connection();
        let table = self.table();
        let qtable = quote_ident(&table);
        let sanitize = |s: &str| -> String {
            s.chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '_' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect()
        };
        let fail = |err: &EngineError| {
            DISABLED.store(true, Ordering::SeqCst);
            tracing::warn!(
                doctype = %self.name,
                error = %err,
                "FK trigger setup failed; DB-level FK enforcement disabled for this process"
            );
        };
        for field in self.data_fields() {
            if field.fieldtype.0 != "Link" {
                continue;
            }
            let target = field.options.trim();
            if target.is_empty() || target.eq_ignore_ascii_case("DocType") {
                continue;
            }
            let Some(target_dt) = registry.get(target) else {
                continue;
            };
            if target_dt.is_virtual {
                continue;
            }
            let col = quote_ident(&field.fieldname);
            let cond = if target_dt.issingle {
                let lit = target.replace('\'', "''");
                format!(
                    "NEW.{col} IS NOT NULL AND NEW.{col} <> '' AND NEW.{col} <> '{lit}' \
                     AND NOT EXISTS (SELECT 1 FROM \"tabSingles\" WHERE \"doctype\" = '{lit}')"
                )
            } else {
                format!(
                    "NEW.{col} IS NOT NULL AND NEW.{col} <> '' \
                     AND NOT EXISTS (SELECT 1 FROM {} WHERE \"name\" = NEW.{col})",
                    quote_ident(&table_name(target))
                )
            };
            let base = sanitize(&format!("__doktype_fk_{table}_{}", field.fieldname));
            let msg = format!(
                "FK violation: {}.{} -> {}",
                self.name, field.fieldname, target
            )
            .replace('\'', "''");
            for (suffix, event) in [
                ("i", "INSERT".to_string()),
                ("u", format!("UPDATE OF {col}")),
            ] {
                let qname = quote_ident(&format!("{base}_{suffix}"));
                let drop_sql = format!("DROP TRIGGER IF EXISTS {qname}");
                let create_sql = format!(
                    "CREATE TRIGGER {qname} BEFORE {event} ON {qtable} \
                     WHEN {cond} BEGIN SELECT RAISE(ABORT, '{msg}'); END"
                );
                // Synced replicas can transiently report "database is
                // locked" while the sync thread applies remote changes;
                // retry briefly before giving up for the process.
                let mut last_err: Option<EngineError> = None;
                for attempt in 0..6 {
                    match conn.execute_unprepared(&drop_sql).await {
                        Ok(_) => match conn.execute_unprepared(&create_sql).await {
                            Ok(_) => {
                                last_err = None;
                                break;
                            }
                            Err(err) => last_err = Some(EngineError::from(err)),
                        },
                        Err(err) => last_err = Some(EngineError::from(err)),
                    }
                    let locked = last_err
                        .as_ref()
                        .map(|e| e.to_string().to_ascii_lowercase().contains("locked"))
                        .unwrap_or(false);
                    if !locked {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50 * (attempt as u64 + 1)))
                        .await;
                }
                if let Some(err) = &last_err {
                    fail(err);
                    return;
                }
            }
        }
    }

    /// Persist metadata (the physical table is created by `ensure_table`).
    pub async fn save_meta(&self, db: &TursoConnection) -> Result<(), EngineError> {
        let definition = serde_json::to_string(self)
            .map_err(|e| EngineError::Validation(format!("serialize doctype: {e}")))?;
        let now = crate::naming::now_str();
        db.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO \"__doktype_doctype\" (\"name\", \"definition\", \"modified\") VALUES (?, ?, ?) \
             ON CONFLICT(\"name\") DO UPDATE SET \"definition\" = excluded.\"definition\", \"modified\" = excluded.\"modified\"",
            [
                Value::String(Some(self.name.clone())),
                Value::String(Some(definition)),
                Value::String(Some(now)),
            ],
        ))
        .await
        .map_err(EngineError::from)?;
        Ok(())
    }

    pub async fn load_all(db: &TursoConnection) -> Result<Vec<Self>, EngineError> {
        let rows = db
            .query_all_raw(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT \"definition\" FROM \"__doktype_doctype\" ORDER BY \"name\"",
            ))
            .await
            .map_err(EngineError::from)?;
        let mut out = Vec::new();
        for row in rows {
            let def = row.try_get::<String>("", "definition")?;
            match serde_json::from_str::<Self>(&def) {
                Ok(dt) => out.push(dt),
                Err(err) => tracing::warn!("Skipping invalid DocType metadata: {err}"),
            }
        }
        Ok(out)
    }

    pub async fn delete_meta(db: &TursoConnection, name: &str) -> Result<(), EngineError> {
        db.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "DELETE FROM \"__doktype_doctype\" WHERE \"name\" = ?",
            [Value::String(Some(name.to_string()))],
        ))
        .await
        .map_err(EngineError::from)?;
        Ok(())
    }
}

#[derive(Default)]
pub struct DocTypeRegistry {
    types: RwLock<HashMap<String, DocType>>,
}

impl DocTypeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, dt: DocType) {
        self.types.write().unwrap().insert(dt.name.clone(), dt);
    }

    /// Swap the whole registry contents (customization reload).
    pub fn replace_all(&self, defs: Vec<DocType>) {
        let mut types = self.types.write().unwrap();
        types.clear();
        for dt in defs {
            types.insert(dt.name.clone(), dt);
        }
    }

    pub fn get(&self, name: &str) -> Option<DocType> {
        self.types.read().unwrap().get(name).cloned()
    }

    pub fn remove(&self, name: &str) -> Option<DocType> {
        self.types.write().unwrap().remove(name)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.types.read().unwrap().contains_key(name)
    }

    pub fn list(&self) -> Vec<DocType> {
        let mut out: Vec<DocType> = self.types.read().unwrap().values().cloned().collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// DocTypes exposed on bare website routes (Frappe `has_web_view`),
    /// in name order for deterministic route resolution.
    pub fn web_view_doctypes(&self) -> Vec<DocType> {
        let mut out: Vec<DocType> = self
            .types
            .read()
            .unwrap()
            .values()
            .filter(|dt| dt.has_web_view && !dt.istable && !dt.issingle && !dt.is_virtual)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn len(&self) -> usize {
        self.types.read().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub type SharedRegistry = Arc<DocTypeRegistry>;

// ---------------------------------------------------------------------------
// Seed DocTypes: enough surface to exercise links, child tables, submits and
// permissions on a fresh install.
// ---------------------------------------------------------------------------

fn field(fieldname: &str, fieldtype: &str, label: &str) -> DocField {
    DocField {
        fieldname: fieldname.to_string(),
        fieldtype: FieldType::new(fieldtype),
        label: label.to_string(),
        ..Default::default()
    }
}

fn full_perm(role: &str) -> DocPerm {
    DocPerm {
        role: role.to_string(),
        read: true,
        write: true,
        create: true,
        delete: true,
        submit: true,
        cancel: true,
        amend: true,
        report: true,
        export: true,
        import: true,
        print: true,
        email: true,
        share: true,
        select: true,
        ..Default::default()
    }
}

fn read_perm(role: &str) -> DocPerm {
    DocPerm {
        role: role.to_string(),
        read: true,
        report: true,
        export: true,
        print: true,
        select: true,
        ..Default::default()
    }
}

pub fn seed_doctypes() -> Vec<DocType> {
    let mut customer = DocType::new("Customer", "CRM");
    customer.allow_rename = true;
    customer.track_changes = true;
    customer.title_field = "customer_name".into();
    customer.fields = vec![
        field("customer_name", "Data", "Customer Name"),
        field("customer_type", "Select", "Customer Type"),
        field("territory", "Data", "Territory"),
        field("email_id", "Data", "Email"),
        field("mobile_no", "Data", "Mobile No"),
        field("disabled", "Check", "Disabled"),
    ];
    customer.fields[0].reqd = true;
    customer.fields[0].in_list_view = true;
    customer.fields[1].options = "Company\nIndividual".into();
    customer.fields[1].default = Some(json!("Individual"));
    customer.fields[1].in_list_view = true;
    customer.fields[2].in_list_view = true;
    customer.fields[5].default = Some(json!(0));
    let mut all_customer = full_perm("All");
    all_customer.if_owner = true;
    customer.permissions = vec![full_perm("System Manager"), all_customer];

    let mut item = DocType::new("Item", "Stock");
    item.allow_rename = true;
    item.title_field = "item_name".into();
    item.fields = vec![
        field("item_code", "Data", "Item Code"),
        field("item_name", "Data", "Item Name"),
        field("item_group", "Data", "Item Group"),
        field("stock_uom", "Data", "UOM"),
        field("standard_rate", "Currency", "Rate"),
        field("is_stock_item", "Check", "Maintain Stock"),
        field("disabled", "Check", "Disabled"),
    ];
    item.fields[0].reqd = true;
    item.fields[0].unique = true;
    item.fields[0].in_list_view = true;
    item.fields[1].reqd = true;
    item.fields[1].in_list_view = true;
    item.fields[2].in_list_view = true;
    item.fields[3].default = Some(json!("Nos"));
    item.fields[5].default = Some(json!(1));
    item.permissions = vec![full_perm("System Manager"), read_perm("All")];

    let mut todo = DocType::new("ToDo", "Core");
    todo.fields = vec![
        field("description", "Text", "Description"),
        field("status", "Select", "Status"),
        field("priority", "Select", "Priority"),
        field("date", "Date", "Date"),
        field("allocated_to", "Data", "Allocated To"),
        field("reference_type", "Data", "Reference Type"),
        field("reference_name", "Data", "Reference Name"),
        field("assignment_rule", "Link", "Assignment Rule"),
    ];
    todo.fields[7].options = "Assignment Rule".into();
    todo.fields[0].reqd = true;
    todo.fields[0].in_list_view = true;
    todo.fields[1].options = "Open\nClosed\nCancelled".into();
    todo.fields[1].default = Some(json!("Open"));
    todo.fields[1].in_list_view = true;
    todo.fields[2].options = "High\nMedium\nLow".into();
    todo.fields[2].default = Some(json!("Medium"));
    todo.fields[2].in_list_view = true;
    todo.fields[3].in_list_view = true;
    let mut all_todo = full_perm("All");
    all_todo.if_owner = true;
    todo.permissions = vec![full_perm("System Manager"), all_todo, read_perm("All")];

    let mut tag_link = DocType::new("Tag Link", "Core");
    tag_link.autoname = "format:TL-{#####}".into();
    tag_link.allow_rename = false;
    tag_link.fields = vec![
        field("tag", "Data", "Tag"),
        field("document_type", "Data", "Document Type"),
        field("document_name", "Data", "Document Name"),
    ];
    tag_link.fields[0].reqd = true;
    tag_link.fields[0].in_list_view = true;
    tag_link.fields[1].reqd = true;
    tag_link.fields[1].in_list_view = true;
    tag_link.fields[2].reqd = true;
    tag_link.fields[2].in_list_view = true;
    tag_link.permissions = vec![full_perm("All"), full_perm("System Manager")];

    let mut invoice_item = DocType::new("Sales Invoice Item", "Accounts");
    invoice_item.istable = true;
    invoice_item.fields = vec![
        field("item_code", "Data", "Item Code"),
        field("item_name", "Data", "Item Name"),
        field("description", "Data", "Description"),
        field("qty", "Float", "Qty"),
        field("rate", "Currency", "Rate"),
        field("amount", "Currency", "Amount"),
    ];
    invoice_item.fields[0].reqd = true;
    invoice_item.fields[0].in_list_view = true;
    invoice_item.fields[1].in_list_view = true;
    invoice_item.fields[3].default = Some(json!(1));
    invoice_item.fields[3].in_list_view = true;
    invoice_item.fields[4].in_list_view = true;
    invoice_item.fields[5].in_list_view = true;
    invoice_item.permissions = vec![full_perm("System Manager"), read_perm("All")];

    let mut invoice = DocType::new("Sales Invoice", "Accounts");
    invoice.is_submittable = true;
    invoice.allow_rename = true;
    invoice.track_changes = true;
    invoice.naming_series = "SINV-.YYYY.-.####".into();
    invoice.title_field = "customer".into();
    invoice.fields = vec![
        field("customer", "Data", "Customer"),
        field("posting_date", "Date", "Posting Date"),
        field("due_date", "Date", "Due Date"),
        field("grand_total", "Currency", "Grand Total"),
        field("status", "Select", "Status"),
        field("items", "Table", "Items"),
    ];
    invoice.fields[0].reqd = true;
    invoice.fields[0].in_list_view = true;
    invoice.fields[1].reqd = true;
    invoice.fields[1].in_list_view = true;
    invoice.fields[3].read_only = true;
    invoice.fields[3].in_list_view = true;
    invoice.fields[4].options = "Draft\nUnpaid\nPaid\nCancelled".into();
    invoice.fields[4].default = Some(json!("Draft"));
    invoice.fields[4].in_list_view = true;
    invoice.fields[5].options = "Sales Invoice Item".into();
    invoice.permissions = vec![full_perm("System Manager"), full_perm("All")];

    let mut role = DocType::new("Role", "Core");
    role.autoname = "field:role_name".into();
    role.fields = vec![
        field("role_name", "Data", "Role Name"),
        field("desk_access", "Check", "Desk Access"),
    ];
    role.fields[0].reqd = true;
    role.fields[0].unique = true;
    role.fields[0].in_list_view = true;
    role.fields[1].default = Some(json!(1));
    role.permissions = vec![full_perm("System Manager"), read_perm("All")];

    let mut has_role = DocType::new("Has Role", "Core");
    has_role.istable = true;
    has_role.fields = vec![
        field("role", "Link", "Role"),
        field("role_profile", "Data", "Role Profile"),
    ];
    has_role.fields[0].options = "Role".into();
    has_role.fields[0].reqd = true;
    has_role.fields[0].in_list_view = true;
    has_role.permissions = vec![full_perm("System Manager")];

    let mut role_profile = DocType::new("Role Profile", "Core");
    role_profile.autoname = "field:role_profile".into();
    role_profile.fields = vec![
        field("role_profile", "Data", "Role Profile"),
        field("roles", "Table", "Roles"),
    ];
    role_profile.fields[0].reqd = true;
    role_profile.fields[0].unique = true;
    role_profile.fields[0].in_list_view = true;
    role_profile.fields[1].options = "Has Role".into();
    role_profile.permissions = vec![full_perm("System Manager")];

    let mut user = DocType::new("User", "Core");
    user.autoname = "field:email".into();
    user.allow_rename = false;
    user.title_field = "full_name".into();
    user.search_fields = "email,first_name,last_name,full_name".into();
    user.fields = vec![
        field("email", "Data", "Email"),
        field("first_name", "Data", "First Name"),
        field("last_name", "Data", "Last Name"),
        field("full_name", "Data", "Full Name"),
        field("enabled", "Check", "Enabled"),
        field("user_type", "Select", "User Type"),
        field("role_profile", "Link", "Role Profile"),
        field("roles", "Table", "Roles"),
        field("language", "Link", "Language"),
        field("user_image", "Attach", "User Image"),
    ];
    user.fields[8].options = "Language".into();
    user.fields[8].default = Some(json!("en"));
    user.fields[0].reqd = true;
    user.fields[0].unique = true;
    user.fields[0].in_list_view = true;
    user.fields[1].in_list_view = true;
    user.fields[3].read_only = true;
    user.fields[3].in_list_view = true;
    user.fields[4].default = Some(json!(1));
    user.fields[4].in_list_view = true;
    user.fields[5].options = "System User\nWebsite User".into();
    user.fields[5].default = Some(json!("System User"));
    user.fields[5].in_list_view = true;
    user.fields[6].options = "Role Profile".into();
    user.fields[7].options = "Has Role".into();
    let mut self_read = read_perm("All");
    self_read.if_owner = true;
    user.permissions = vec![full_perm("System Manager"), self_read];

    let mut file = DocType::new("File", "Core");
    file.naming_series = "FILE-.#####".into();
    file.allow_rename = false;
    file.fields = vec![
        field("file_name", "Data", "File Name"),
        field("file_url", "Data", "File URL"),
        field("file_size", "Int", "File Size"),
        field("is_private", "Check", "Is Private"),
        field("file_type", "Data", "File Type"),
        field("attached_to_doctype", "Data", "Attached To DocType"),
        field("attached_to_name", "Data", "Attached To Name"),
        field("content_hash", "Data", "Content Hash"),
        field("thumbnail_url", "Data", "Thumbnail URL"),
        field("folder", "Data", "Folder"),
    ];
    file.fields[8].read_only = true;
    file.fields[9].default = Some(json!("Home"));
    file.fields[9].in_list_view = true;
    file.fields[0].reqd = true;
    file.fields[0].in_list_view = true;
    file.fields[1].in_list_view = true;
    file.fields[1].read_only = true;
    file.fields[2].in_list_view = true;
    file.fields[3].default = Some(json!(0));
    file.fields[3].in_list_view = true;
    file.fields[4].in_list_view = true;
    let mut all_file = full_perm("All");
    all_file.if_owner = true;
    file.permissions = vec![full_perm("System Manager"), all_file];

    let mut server_script = DocType::new("Server Script", "Core");
    server_script.autoname = "format:SCR-{#####}".into();
    server_script.allow_rename = false;
    server_script.fields = vec![
        field("script_type", "Select", "Script Type"),
        field("reference_doctype", "Data", "Reference DocType"),
        field("doctype_event", "Select", "DocType Event"),
        field("method_name", "Data", "Method Name"),
        field("script", "Code", "Script"),
        field("disabled", "Check", "Disabled"),
    ];
    server_script.fields[0].options = "DocType Event\nAPI\nPatch".into();
    server_script.fields[0].default = Some(json!("DocType Event"));
    server_script.fields[0].reqd = true;
    server_script.fields[0].in_list_view = true;
    server_script.fields[1].in_list_view = true;
    server_script.fields[2].options = "before_insert\nafter_insert\nbefore_save\non_update\nbefore_submit\non_submit\nbefore_cancel\non_cancel\non_trash\npermission_query_conditions\nlink_query\nvirtual_get_list\nvirtual_get_doc".into();
    server_script.fields[2].in_list_view = true;
    server_script.fields[3].in_list_view = true;
    server_script.fields[4].reqd = true;
    server_script.fields[5].default = Some(json!(0));
    server_script.fields[5].in_list_view = true;
    server_script.permissions = vec![read_perm("All"), full_perm("System Manager")];

    // Patch Log (Frappe core/doctype/patch_log): one row per executed patch;
    // `skipped` rows record failures tolerated by a skip-failing run.
    let mut patch_log = DocType::new("Patch Log", "Core");
    patch_log.autoname = "hash".into();
    patch_log.fields = vec![
        field("patch", "Code", "Patch"),
        field("skipped", "Check", "Skipped"),
        field("traceback", "Code", "Traceback"),
    ];
    patch_log.fields[0].read_only = true;
    patch_log.fields[0].in_list_view = true;
    patch_log.fields[1].in_list_view = true;
    patch_log.fields[2].read_only = true;
    patch_log.fields[2].depends_on = "eval:doc.skipped == 1".into();
    patch_log.permissions = vec![read_perm("System Manager")];

    let mut comment = DocType::new("Comment", "Core");
    comment.autoname = "format:CMT-{#####}".into();
    comment.allow_rename = false;
    comment.fields = vec![
        field("comment_type", "Select", "Comment Type"),
        field("comment_email", "Data", "Comment Email"),
        field("comment_by", "Data", "Comment By"),
        field("content", "Text", "Content"),
        field("reference_doctype", "Data", "Reference DocType"),
        field("reference_name", "Data", "Reference Name"),
        field("subject", "Data", "Subject"),
    ];
    comment.fields[0].options = "Comment\nInfo\nLike\nEdit\nShared\nAssignment".into();
    comment.fields[0].default = Some(json!("Comment"));
    comment.fields[0].in_list_view = true;
    comment.fields[1].read_only = true;
    comment.fields[2].read_only = true;
    comment.fields[3].reqd = true;
    comment.fields[3].in_list_view = true;
    comment.fields[4].reqd = true;
    comment.fields[4].in_list_view = true;
    comment.fields[5].reqd = true;
    comment.fields[5].in_list_view = true;
    let mut all_comment = read_perm("All");
    all_comment.create = true;
    all_comment.write = true;
    all_comment.if_owner = true;
    comment.permissions = vec![all_comment, full_perm("System Manager")];

    let mut workflow_state = DocType::new("Workflow State", "Core");
    workflow_state.autoname = "field:workflow_state_name".into();
    workflow_state.fields = vec![field("workflow_state_name", "Data", "Workflow State Name")];
    workflow_state.fields[0].reqd = true;
    workflow_state.fields[0].unique = true;
    workflow_state.fields[0].in_list_view = true;
    workflow_state.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut workflow_action = DocType::new("Workflow Action Master", "Core");
    workflow_action.autoname = "field:workflow_action_name".into();
    workflow_action.fields = vec![field(
        "workflow_action_name",
        "Data",
        "Workflow Action Name",
    )];
    workflow_action.fields[0].reqd = true;
    workflow_action.fields[0].unique = true;
    workflow_action.fields[0].in_list_view = true;
    workflow_action.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut workflow_doc_state = DocType::new("Workflow Document State", "Core");
    workflow_doc_state.istable = true;
    workflow_doc_state.fields = vec![
        field("state", "Link", "State"),
        field("doc_status", "Int", "Doc Status"),
        field("allow_edit", "Link", "Allow Edit"),
    ];
    workflow_doc_state.fields[0].options = "Workflow State".into();
    workflow_doc_state.fields[0].reqd = true;
    workflow_doc_state.fields[0].in_list_view = true;
    workflow_doc_state.fields[1].default = Some(json!(0));
    workflow_doc_state.fields[1].in_list_view = true;
    workflow_doc_state.fields[2].options = "Role".into();
    workflow_doc_state.permissions = vec![full_perm("System Manager")];

    let mut workflow_transition = DocType::new("Workflow Transition", "Core");
    workflow_transition.istable = true;
    workflow_transition.fields = vec![
        field("state", "Link", "State"),
        field("action", "Link", "Action"),
        field("next_state", "Link", "Next State"),
        field("allowed", "Link", "Allowed Role"),
    ];
    workflow_transition.fields[0].options = "Workflow State".into();
    workflow_transition.fields[0].reqd = true;
    workflow_transition.fields[0].in_list_view = true;
    workflow_transition.fields[1].options = "Workflow Action Master".into();
    workflow_transition.fields[1].reqd = true;
    workflow_transition.fields[1].in_list_view = true;
    workflow_transition.fields[2].options = "Workflow State".into();
    workflow_transition.fields[2].reqd = true;
    workflow_transition.fields[2].in_list_view = true;
    workflow_transition.fields[3].options = "Role".into();
    workflow_transition.fields[3].in_list_view = true;
    workflow_transition.permissions = vec![full_perm("System Manager")];

    let mut workflow = DocType::new("Workflow", "Core");
    workflow.autoname = "field:workflow_name".into();
    workflow.fields = vec![
        field("workflow_name", "Data", "Workflow Name"),
        field("document_type", "Link", "Document Type"),
        field("is_active", "Check", "Is Active"),
        field("workflow_state_field", "Data", "Workflow State Field"),
        field("states", "Table", "States"),
        field("transitions", "Table", "Transitions"),
    ];
    workflow.fields[0].reqd = true;
    workflow.fields[0].unique = true;
    workflow.fields[0].in_list_view = true;
    workflow.fields[1].options = "DocType".into();
    workflow.fields[1].reqd = true;
    workflow.fields[1].in_list_view = true;
    workflow.fields[2].default = Some(json!(1));
    workflow.fields[2].in_list_view = true;
    workflow.fields[3].default = Some(json!("workflow_state"));
    workflow.fields[4].options = "Workflow Document State".into();
    workflow.fields[5].options = "Workflow Transition".into();
    workflow.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut scheduled_job = DocType::new("Scheduled Job Type", "Core");
    scheduled_job.autoname = "field:method".into();
    scheduled_job.fields = vec![
        field("method", "Data", "Method"),
        field("cron_format", "Data", "Cron Format"),
        field("stopped", "Check", "Stopped"),
        field("last_execution", "Datetime", "Last Execution"),
        field("next_execution", "Datetime", "Next Execution"),
    ];
    scheduled_job.fields[0].reqd = true;
    scheduled_job.fields[0].unique = true;
    scheduled_job.fields[0].in_list_view = true;
    scheduled_job.fields[1].reqd = true;
    scheduled_job.fields[1].default = Some(json!("*/5 * * * *"));
    scheduled_job.fields[1].in_list_view = true;
    scheduled_job.fields[2].default = Some(json!(0));
    scheduled_job.fields[2].in_list_view = true;
    scheduled_job.fields[4].in_list_view = true;
    scheduled_job.permissions = vec![read_perm("System Manager"), full_perm("System Manager")];

    let mut scheduled_job_log = DocType::new("Scheduled Job Log", "Core");
    scheduled_job_log.autoname = "format:SJL-{#####}".into();
    scheduled_job_log.fields = vec![
        field("scheduled_job_type", "Link", "Scheduled Job Type"),
        field("status", "Data", "Status"),
        field("details", "Long Text", "Details"),
    ];
    scheduled_job_log.fields[0].options = "Scheduled Job Type".into();
    scheduled_job_log.fields[0].reqd = true;
    scheduled_job_log.fields[0].in_list_view = true;
    scheduled_job_log.fields[1].reqd = true;
    scheduled_job_log.fields[1].in_list_view = true;
    scheduled_job_log.permissions = vec![read_perm("System Manager"), full_perm("System Manager")];

    let mut rq_job = DocType::new("RQ Job", "Core");
    rq_job.autoname = "format:RQJ-{#####}".into();
    rq_job.fields = vec![
        field("method", "Data", "Method"),
        field("args", "Long Text", "Args"),
        field("status", "Data", "Status"),
        field("queue", "Select", "Queue"),
        field("retry_count", "Int", "Retry Count"),
        field("max_retries", "Int", "Max Retries"),
        field("next_run", "Datetime", "Next Run"),
        field("last_error", "Long Text", "Last Error"),
        field("result", "Long Text", "Result"),
    ];
    rq_job.fields[0].reqd = true;
    rq_job.fields[0].in_list_view = true;
    rq_job.fields[2].default = Some(json!("queued"));
    rq_job.fields[2].in_list_view = true;
    rq_job.fields[3].options = "short\ndefault\nlong".into();
    rq_job.fields[3].default = Some(json!("default"));
    rq_job.fields[3].in_list_view = true;
    rq_job.fields[4].default = Some(json!(0));
    rq_job.fields[5].default = Some(json!(3));
    rq_job.fields[6].in_list_view = true;
    rq_job.permissions = vec![read_perm("System Manager"), full_perm("System Manager")];

    let mut email_queue_recipient = DocType::new("Email Queue Recipient", "Core");
    email_queue_recipient.istable = true;
    email_queue_recipient.fields = vec![
        field("recipient", "Data", "Recipient"),
        field("status", "Select", "Status"),
        field("error", "Code", "Error"),
    ];
    email_queue_recipient.fields[0].reqd = true;
    email_queue_recipient.fields[1].options = "Not Sent\nSent".into();
    email_queue_recipient.fields[1].default = Some(json!("Not Sent"));
    email_queue_recipient.permissions = vec![full_perm("System Manager")];

    let mut email_queue = DocType::new("Email Queue", "Core");
    email_queue.autoname = "hash".into();
    email_queue.fields = vec![
        field("sender", "Data", "Sender"),
        field("recipients", "Table", "Recipients"),
        field("show_as_cc", "Small Text", "Show As Cc"),
        field("message", "Code", "Message"),
        field("status", "Select", "Status"),
        field("error", "Code", "Error"),
        field("message_id", "Small Text", "Message Id"),
        field("reference_doctype", "Link", "Reference DocType"),
        field("reference_name", "Data", "Reference Name"),
        field("communication", "Link", "Communication"),
        field("send_after", "Datetime", "Send After"),
        field("priority", "Int", "Priority"),
        field("sender_full_name", "Data", "Sender Full Name"),
        field("cc", "Small Text", "Cc"),
        field("bcc", "Small Text", "Bcc"),
        field("reply_to", "Data", "Reply To"),
        field("in_reply_to", "Data", "In Reply To"),
        field("message_html", "Text", "Message HTML"),
        field("text_content", "Text", "Text Content"),
        field("attachments", "Code", "Attachments"),
        field("email_account", "Link", "Email Account"),
        field("retry", "Int", "Retry"),
        field("sent_at", "Datetime", "Sent At"),
        field("raw_html", "Check", "Raw HTML"),
        field("expose_recipients", "Select", "Expose Recipients"),
        // Doktype compatibility fields (not in Frappe's Email Queue):
        // `subject` is extracted into the rendered MIME message, and
        // `retry_count` mirrors `retry` for existing Desk/API clients.
        field("subject", "Data", "Subject"),
    ];
    email_queue.fields[1].options = "Email Queue Recipient".into();
    email_queue.fields[4].options = "Not Sent\nSending\nSent\nPartially Sent\nError".into();
    email_queue.fields[4].default = Some(json!("Not Sent"));
    email_queue.fields[4].in_list_view = true;
    email_queue.fields[7].options = "DocType".into();
    email_queue.fields[9].options = "Communication".into();
    email_queue.fields[11].default = Some(json!(1));
    email_queue.fields[11].in_list_view = true;
    email_queue.fields[20].options = "Email Account".into();
    email_queue.fields[21].default = Some(json!(0));
    email_queue.fields[24].options = "\nheader\nfooter".into();
    email_queue.fields[0].in_list_view = true;
    email_queue.fields[25].in_list_view = true;
    email_queue.permissions = vec![read_perm("System Manager"), full_perm("System Manager")];

    let mut activity_log = DocType::new("Activity Log", "Core");
    activity_log.autoname = "format:AL-{#####}".into();
    activity_log.allow_rename = false;
    activity_log.fields = vec![
        field("user", "Link", "User"),
        field("action", "Data", "Action"),
        field("reference_doctype", "Data", "Reference DocType"),
        field("reference_name", "Data", "Reference Name"),
        field("ip_address", "Data", "IP Address"),
    ];
    activity_log.fields[0].options = "User".into();
    activity_log.fields[0].in_list_view = true;
    activity_log.fields[1].in_list_view = true;
    activity_log.fields[2].in_list_view = true;
    activity_log.fields[3].in_list_view = true;
    activity_log.permissions = vec![read_perm("System Manager"), full_perm("System Manager")];

    let mut access_log = DocType::new("Access Log", "Core");
    access_log.autoname = "format:AC-{#####}".into();
    access_log.allow_rename = false;
    access_log.fields = vec![
        field("user", "Link", "User"),
        field("login_status", "Data", "Login Status"),
        field("ip_address", "Data", "IP Address"),
        field("platform", "Data", "Platform"),
    ];
    access_log.fields[0].options = "User".into();
    access_log.fields[0].in_list_view = true;
    access_log.fields[1].in_list_view = true;
    access_log.fields[2].in_list_view = true;
    access_log.permissions = vec![read_perm("System Manager"), full_perm("System Manager")];

    let mut error_log = DocType::new("Error Log", "Core");
    error_log.autoname = "format:EL-{#####}".into();
    error_log.allow_rename = false;
    error_log.fields = vec![
        field("method", "Data", "Method"),
        field("error", "Long Text", "Error"),
        field("traceback", "Long Text", "Traceback"),
        field("user", "Data", "User"),
    ];
    error_log.fields[0].in_list_view = true;
    error_log.fields[1].in_list_view = true;
    error_log.fields[2].reqd = false;
    error_log.permissions = vec![read_perm("System Manager"), full_perm("System Manager")];

    let mut report = DocType::new("Report", "Core");
    report.autoname = "field:report_name".into();
    report.fields = vec![
        field("report_name", "Data", "Report Name"),
        field("ref_doctype", "Link", "Reference DocType"),
        field("report_type", "Data", "Report Type"),
        field("query", "Text", "Query"),
        field("disabled", "Check", "Disabled"),
        field("script", "Data", "Script Method"),
        field("reference_report", "Link", "Reference Report"),
        field("json", "Text", "JSON"),
        field("is_standard", "Data", "Is Standard"),
    ];
    report.fields[0].reqd = true;
    report.fields[0].unique = true;
    report.fields[0].in_list_view = true;
    report.fields[1].options = "DocType".into();
    report.fields[1].in_list_view = true;
    report.fields[2].default = Some(json!("Query Report"));
    report.fields[2].in_list_view = true;
    report.fields[3].reqd = true;
    report.fields[4].default = Some(json!(0));
    report.fields[6].options = "Report".into();
    report.fields[6].in_list_view = true;
    report.fields[8].default = Some(json!("No"));
    report.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut print_format = DocType::new("Print Format", "Core");
    print_format.autoname = "field:format_name".into();
    print_format.fields = vec![
        field("format_name", "Data", "Name"),
        field("doc_type", "Link", "DocType"),
        field("template", "Text", "Typst Template"),
        field("disabled", "Check", "Disabled"),
        field("letterhead", "Link", "Letterhead"),
        field("print_format_type", "Select", "Print Format Type"),
        field("html", "Code", "HTML"),
        field("css", "Code", "CSS"),
    ];
    print_format.fields[4].options = "Letter Head".into();
    print_format.fields[0].reqd = true;
    print_format.fields[0].unique = true;
    print_format.fields[0].in_list_view = true;
    print_format.fields[1].options = "DocType".into();
    print_format.fields[1].in_list_view = true;
    // template (Typst) or html (Jinja) is enforced per print_format_type in
    // document_service validation, so neither is unconditionally required.
    print_format.fields[3].default = Some(json!(0));
    print_format.fields[5].options = "Typst\nJinja".into();
    print_format.fields[5].default = Some(json!("Typst"));
    print_format.fields[5].in_list_view = true;
    print_format.fields[3].in_list_view = true;
    print_format.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut list_filter = DocType::new("List Filter", "Core");
    list_filter.autoname = "format:LF-{#####}".into();
    list_filter.allow_rename = false;
    list_filter.fields = vec![
        field("reference_doctype", "Link", "DocType"),
        field("user", "Link", "User"),
        field("filter_name", "Data", "Filter Name"),
        field("filters", "Text", "Filters"),
    ];
    list_filter.fields[0].options = "DocType".into();
    list_filter.fields[0].reqd = true;
    list_filter.fields[0].in_list_view = true;
    list_filter.fields[1].options = "User".into();
    list_filter.fields[1].reqd = true;
    list_filter.fields[2].in_list_view = true;
    list_filter.fields[3].reqd = true;
    let mut owner_filter_perm = full_perm("All");
    owner_filter_perm.if_owner = true;
    list_filter.permissions = vec![full_perm("System Manager"), owner_filter_perm];

    // Per-user, per-DocType settings blob (Frappe `frappe.model.utils.
    // user_settings` storage): one row per (user, reference_doctype),
    // owner-scoped like List Filter.
    let mut user_settings_doc = DocType::new("User Settings", "Core");
    user_settings_doc.autoname = "format:US-{#####}".into();
    user_settings_doc.allow_rename = false;
    user_settings_doc.fields = vec![
        field("user", "Link", "User"),
        field("reference_doctype", "Link", "DocType"),
        field("settings", "Long Text", "Settings"),
    ];
    user_settings_doc.fields[0].options = "User".into();
    user_settings_doc.fields[0].reqd = true;
    user_settings_doc.fields[0].in_list_view = true;
    user_settings_doc.fields[1].options = "DocType".into();
    user_settings_doc.fields[1].reqd = true;
    user_settings_doc.fields[1].in_list_view = true;
    user_settings_doc.fields[2].reqd = true;
    let mut owner_settings_perm = full_perm("All");
    owner_settings_perm.if_owner = true;
    user_settings_doc.permissions = vec![full_perm("System Manager"), owner_settings_perm];

    // Guided form tours (Frappe desk/doctype/form_tour): a named sequence
    // of steps highlighting fields on the form for one DocType.
    let mut form_tour = DocType::new("Form Tour", "Desk");
    form_tour.autoname = "field:title".into();
    form_tour.fields = vec![
        field("title", "Data", "Title"),
        field("reference_doctype", "Link", "Reference DocType"),
        field("steps", "Table", "Steps"),
        field("save_on_complete", "Check", "Save On Complete"),
        field("include_name_field", "Check", "Include Name Field"),
        field("is_standard", "Check", "Is Standard"),
    ];
    form_tour.fields[0].reqd = true;
    form_tour.fields[0].unique = true;
    form_tour.fields[0].in_list_view = true;
    form_tour.fields[1].options = "DocType".into();
    form_tour.fields[1].reqd = true;
    form_tour.fields[1].in_list_view = true;
    form_tour.fields[2].options = "Form Tour Step".into();
    form_tour.fields[3].default = Some(json!(0));
    form_tour.fields[4].default = Some(json!(0));
    form_tour.fields[5].default = Some(json!(0));
    form_tour.permissions = vec![read_perm("All"), full_perm("System Manager")];

    // Client-side scripts (Frappe custom/doctype/client_script): JS attached
    // to a DocType's form/list view, run by the Desk script manager.
    let mut client_script = DocType::new("Client Script", "Custom");
    client_script.autoname = "format:CS-{#####}".into();
    client_script.allow_rename = false;
    client_script.fields = vec![
        field("dt", "Link", "DocType"),
        field("view", "Select", "View"),
        field("enabled", "Check", "Enabled"),
        field("script", "Code", "Script"),
        field("module", "Link", "Module"),
    ];
    client_script.fields[0].options = "DocType".into();
    client_script.fields[0].reqd = true;
    client_script.fields[0].in_list_view = true;
    client_script.fields[1].options = "List\nForm".into();
    client_script.fields[1].default = Some(json!("Form"));
    client_script.fields[1].in_list_view = true;
    client_script.fields[2].default = Some(json!(1));
    client_script.fields[2].in_list_view = true;
    client_script.fields[4].options = "Module Def".into();
    client_script.permissions = vec![read_perm("All"), full_perm("System Manager")];

    // Auto Rules (documents): assign ToDos on save from a condition.
    let mut assignment_rule = DocType::new("Assignment Rule", "Automation");
    assignment_rule.autoname = "prompt".into();
    assignment_rule.fields = vec![
        field("document_type", "Link", "Document Type"),
        field("priority", "Int", "Priority"),
        field("disabled", "Check", "Disabled"),
        field("description", "Small Text", "Description"),
        field("assign_condition", "Code", "Assign Condition"),
        field("unassign_condition", "Code", "Unassign Condition"),
        field("close_condition", "Code", "Close Condition"),
        field("rule", "Select", "Rule"),
        field("users", "Table", "Users"),
        field("last_user", "Link", "Last User"),
        field("field", "Data", "Field"),
    ];
    assignment_rule.fields[0].options = "DocType".into();
    assignment_rule.fields[0].reqd = true;
    assignment_rule.fields[0].in_list_view = true;
    assignment_rule.fields[1].default = Some(json!(0));
    assignment_rule.fields[2].default = Some(json!(0));
    assignment_rule.fields[3].reqd = true;
    assignment_rule.fields[3].in_list_view = true;
    assignment_rule.fields[4].reqd = true;
    assignment_rule.fields[5].in_list_view = true;
    assignment_rule.fields[7].options = "Round Robin\nLoad Balancing\nBased on Field".into();
    assignment_rule.fields[7].default = Some(json!("Round Robin"));
    assignment_rule.fields[8].options = "Assignment Rule User".into();
    assignment_rule.fields[9].options = "User".into();
    assignment_rule.permissions = vec![full_perm("System Manager")];

    let mut auto_repeat = DocType::new("Auto Repeat", "Automation");
    auto_repeat.autoname = "format:AR-{#####}".into();
    auto_repeat.allow_rename = false;
    auto_repeat.fields = vec![
        field("reference_doctype", "Link", "Reference DocType"),
        field("reference_document", "Data", "Reference Document"),
        field("frequency", "Select", "Frequency"),
        field("start_date", "Date", "Start Date"),
        field("end_date", "Date", "End Date"),
        field("repeat_on_day", "Int", "Repeat On Day"),
        field("next_schedule_date", "Date", "Next Schedule Date"),
        field("status", "Select", "Status"),
        field("disabled", "Check", "Disabled"),
        field("submit_on_creation", "Check", "Submit On Creation"),
    ];
    auto_repeat.fields[0].options = "DocType".into();
    auto_repeat.fields[0].reqd = true;
    auto_repeat.fields[0].in_list_view = true;
    auto_repeat.fields[1].reqd = true;
    auto_repeat.fields[1].in_list_view = true;
    auto_repeat.fields[2].options =
        "Daily\nWeekly\nFortnightly\nMonthly\nQuarterly\nHalf-yearly\nYearly".into();
    auto_repeat.fields[2].reqd = true;
    auto_repeat.fields[2].default = Some(json!("Daily"));
    auto_repeat.fields[2].in_list_view = true;
    auto_repeat.fields[3].reqd = true;
    auto_repeat.fields[6].in_list_view = true;
    auto_repeat.fields[7].options = "Active\nDisabled\nCompleted".into();
    auto_repeat.fields[7].default = Some(json!("Active"));
    auto_repeat.fields[7].in_list_view = true;
    auto_repeat.fields[8].default = Some(json!(0));
    auto_repeat.permissions = vec![full_perm("System Manager")];

    let mut assignment_rule_user = DocType::new("Assignment Rule User", "Automation");
    assignment_rule_user.istable = true;
    assignment_rule_user.fields = vec![field("user", "Link", "User")];
    assignment_rule_user.fields[0].options = "User".into();
    assignment_rule_user.fields[0].in_list_view = true;
    assignment_rule_user.permissions = vec![full_perm("System Manager")];

    // Automation Engine (Frappe automation_engine subset): declared
    // flows of steps (actions / If / Wait) triggered by DocType events.
    let mut automation_action = DocType::new("Automation Action", "Automation");
    automation_action.istable = true;
    automation_action.fields = vec![
        field("step_key", "Data", "Step Key"),
        field("step_type", "Select", "Step Type"),
        field("action_type", "Select", "Action Type"),
        field("target", "Data", "Target"),
        field("output_alias", "Data", "Output Alias"),
        field("params", "JSON", "Params"),
        field("step_condition", "Code", "Step Condition"),
        field("related_condition", "JSON", "Related Condition"),
        field("parent_step", "Int", "Parent Step"),
        field("branch", "Select", "Branch"),
    ];
    automation_action.fields[1].options = "Action\nWait\nWaitForEvent\nIf".into();
    automation_action.fields[1].default = Some(json!("Action"));
    automation_action.fields[2].options = "SetFieldValue\nCreateDocument\nIncrementFieldValue\nSendNotification\nAssignToUser\nCallWebhook\nRunScript".into();
    automation_action.fields[9].options = "\nIf\nElse".into();
    automation_action.permissions = vec![full_perm("System Manager")];

    let mut automation_flow = DocType::new("Automation Flow", "Automation");
    automation_flow.autoname = "format:AUTO-{#####}".into();
    automation_flow.allow_rename = false;
    automation_flow.fields = vec![
        field("title", "Data", "Title"),
        field("document_type", "Link", "Document Type"),
        field("enabled", "Check", "Enabled"),
        field("disabled_reason", "Small Text", "Disabled Reason"),
        field("trigger_type", "Select", "Trigger Type"),
        field("trigger_field", "Select", "Trigger Field"),
        field("from_value", "Data", "From Value"),
        field("to_value", "Data", "To Value"),
        field("custom_event", "Data", "Custom Event"),
        field("date_field", "Select", "Date Field"),
        field("date_offset", "Int", "Date Offset"),
        field("date_direction", "Select", "Date Direction"),
        field("cron_expression", "Data", "Cron Expression"),
        field("next_run", "Datetime", "Next Run"),
        field("filters", "Code", "Filters"),
        field("condition", "Code", "Condition"),
        field("actions", "Table", "Actions"),
        field("run_as", "Select", "Run As"),
        field("automation_user", "Link", "Automation User"),
        field("stop_on_error", "Check", "Stop On Error"),
    ];
    automation_flow.fields[0].reqd = true;
    automation_flow.fields[0].in_list_view = true;
    automation_flow.fields[1].options = "DocType".into();
    automation_flow.fields[1].in_list_view = true;
    automation_flow.fields[2].default = Some(json!(1));
    automation_flow.fields[4].options = "Doc Created\nDoc Updated\nField Value Changed\nDoc Deleted\nDoc Submitted\nDoc Cancelled\nDate Based\nScheduled\nCustom Event\nManual".into();
    automation_flow.fields[4].default = Some(json!("Doc Created"));
    automation_flow.fields[4].reqd = true;
    automation_flow.fields[4].in_list_view = true;
    automation_flow.fields[5].in_list_view = true;
    automation_flow.fields[11].options = "Before\nAfter".into();
    automation_flow.fields[11].default = Some(json!("After"));
    automation_flow.fields[16].options = "Automation Action".into();
    automation_flow.fields[17].options = "Triggering User\nDocument Owner\nAutomation User".into();
    automation_flow.fields[17].default = Some(json!("Automation User"));
    automation_flow.fields[18].options = "User".into();
    automation_flow.permissions = vec![read_perm("System Manager"), full_perm("System Manager")];

    let mut automation_run_step = DocType::new("Automation Run Step", "Automation");
    automation_run_step.istable = true;
    automation_run_step.fields = vec![
        field("step_key", "Data", "Step Key"),
        field("status", "Select", "Status"),
        field("detail", "Small Text", "Detail"),
        field("duration_ms", "Int", "Duration (ms)"),
    ];
    automation_run_step.fields[1].options = "Success\nFailed\nSkipped\nWaiting".into();
    automation_run_step.permissions = vec![full_perm("System Manager")];

    // Durable trigger dispatch: on_event enqueues here and drains
    // immediately; the scheduler tick drains anything a crash left
    // behind (retry up to 3 attempts, then Failed with the error).
    let mut automation_trigger_queue = DocType::new("Automation Trigger Queue", "Automation");
    automation_trigger_queue.autoname = "format:ATQ-{#####}".into();
    automation_trigger_queue.allow_rename = false;
    automation_trigger_queue.fields = vec![
        field("automation_flow", "Link", "Automation Flow"),
        field("document_type", "Data", "Document Type"),
        field("document_name", "Data", "Document Name"),
        field("event", "Data", "Event"),
        field("payload", "JSON", "Payload"),
        field("status", "Select", "Status"),
        field("attempts", "Int", "Attempts"),
        field("actor", "Data", "Actor"),
        field("error", "Small Text", "Error"),
    ];
    automation_trigger_queue.fields[0].options = "Automation Flow".into();
    automation_trigger_queue.fields[0].reqd = true;
    automation_trigger_queue.fields[5].options = "Queued\nProcessing\nDone\nFailed".into();
    automation_trigger_queue.fields[5].default = Some(json!("Queued"));
    automation_trigger_queue.fields[5].in_list_view = true;
    automation_trigger_queue.permissions = vec![full_perm("System Manager")];

    let mut automation_run = DocType::new("Automation Run", "Automation");
    automation_run.autoname = "format:AUTO-RUN-{#####}".into();
    automation_run.allow_rename = false;
    automation_run.fields = vec![
        field("automation_flow", "Link", "Automation Flow"),
        field("document_type", "Data", "Document Type"),
        field("document_name", "Data", "Document Name"),
        field("status", "Select", "Status"),
        field("steps", "Table", "Run Steps"),
        field("detail", "Small Text", "Detail"),
        field("resume_at", "Datetime", "Resume At"),
        field("resume_step", "Int", "Resume Step"),
        field("branches", "JSON", "Branches"),
    ];
    automation_run.fields[0].options = "Automation Flow".into();
    automation_run.fields[1].reqd = true;
    automation_run.fields[3].options = "Success\nFailed\nPartially Failed\nWaiting".into();
    automation_run.fields[4].options = "Automation Run Step".into();
    automation_run.permissions = vec![read_perm("System Manager"), full_perm("System Manager")];

    // Integrations subset (Frappe integrations): settings singles for
    // Google / LDAP / Geolocation + the Integration Request outbound log.
    let mut google_settings = DocType::new("Google Settings", "Integrations");
    google_settings.issingle = true;
    google_settings.fields = vec![
        field("enable", "Check", "Enable"),
        field("client_id", "Data", "Client ID"),
        field("client_secret", "Password", "Client Secret"),
        field("api_key", "Password", "API Key"),
        field("app_id", "Data", "App ID"),
        field(
            "google_drive_picker_enabled",
            "Check",
            "Google Drive Picker Enabled",
        ),
    ];
    google_settings.fields[0].default = Some(json!(0));
    google_settings.permissions = vec![full_perm("System Manager")];

    let mut ldap_settings = DocType::new("LDAP Settings", "Integrations");
    ldap_settings.issingle = true;
    ldap_settings.fields = vec![
        field("enabled", "Check", "Enabled"),
        field("ldap_server_url", "Data", "LDAP Server URL"),
        field("base_dn", "Data", "Base DN"),
        field("password", "Password", "Password"),
        field("default_role", "Link", "Default Role"),
        field("ldap_search_string", "Data", "LDAP Search String"),
        field("ldap_email_field", "Data", "LDAP Email Field"),
        field("ldap_username_field", "Data", "LDAP Username Field"),
        field("ldap_first_name_field", "Data", "LDAP First Name Field"),
        field("ldap_middle_name_field", "Data", "LDAP Middle Name Field"),
        field("ldap_last_name_field", "Data", "LDAP Last Name Field"),
        field("ldap_phone_field", "Data", "LDAP Phone Field"),
        field("ldap_mobile_field", "Data", "LDAP Mobile Field"),
        field("ssl_tls_mode", "Select", "SSL/TLS Mode"),
        field(
            "require_trusted_certificate",
            "Select",
            "Require Trusted Certificate",
        ),
        field("local_private_key_file", "Data", "Local Private Key File"),
        field(
            "local_server_certificate_file",
            "Data",
            "Local Server Certificate File",
        ),
        field("local_ca_certs_file", "Data", "Local CA Certs File"),
        field("ldap_group_field", "Data", "LDAP Group Field"),
        field("ldap_groups", "Table", "LDAP Groups"),
        field(
            "ldap_group_member_attribute",
            "Data",
            "LDAP Group Member Attribute",
        ),
        field("ldap_directory_server", "Select", "LDAP Directory Server"),
        field("ldap_group_objectclass", "Data", "LDAP Group Objectclass"),
        field(
            "ldap_custom_group_search",
            "Data",
            "LDAP Custom Group Search",
        ),
        field("ldap_search_path_user", "Data", "LDAP Search Path User"),
        field("ldap_search_path_group", "Data", "LDAP Search Path Group"),
        field("default_user_type", "Link", "Default User Type"),
        field("do_not_create_new_user", "Check", "Do Not Create New User"),
    ];
    ldap_settings.fields[4].options = "Role".into();
    ldap_settings.fields[13].options = "Off\nStartTLS".into();
    ldap_settings.fields[13].default = Some(json!("Off"));
    ldap_settings.fields[14].options = "No\nYes".into();
    ldap_settings.fields[14].default = Some(json!("No"));
    ldap_settings.fields[19].options = "LDAP Group Mapping".into();
    ldap_settings.fields[21].options = "\nActive Directory\nOpenLDAP\nCustom".into();
    ldap_settings.fields[26].options = "User Type".into();
    ldap_settings.permissions = vec![full_perm("System Manager")];

    let mut ldap_group_mapping = DocType::new("LDAP Group Mapping", "Integrations");
    ldap_group_mapping.istable = true;
    ldap_group_mapping.fields = vec![
        field("ldap_group", "Data", "LDAP Group"),
        field("frappe_role", "Link", "Frappe Role"),
    ];
    ldap_group_mapping.fields[1].options = "Role".into();
    ldap_group_mapping.permissions = vec![full_perm("System Manager")];

    let mut geolocation_settings = DocType::new("Geolocation Settings", "Integrations");
    geolocation_settings.issingle = true;
    geolocation_settings.fields = vec![
        field("provider", "Select", "Provider"),
        field("api_key", "Password", "API Key"),
        field(
            "enable_address_autocompletion",
            "Check",
            "Enable Address Autocompletion",
        ),
        field("base_url", "URL", "Base URL"),
    ];
    geolocation_settings.fields[0].options = "Geoapify\nNominatim\nHERE".into();
    geolocation_settings.fields[0].default = Some(json!("Nominatim"));
    geolocation_settings.fields[2].default = Some(json!(1));
    geolocation_settings.permissions = vec![full_perm("System Manager")];

    // Minimal User Type (Frappe core doctype): LDAP Settings links here.
    let mut user_type = DocType::new("User Type", "Core");
    user_type.autoname = "field:user_type".into();
    user_type.fields = vec![
        field("user_type", "Data", "User Type"),
        field("is_standard", "Check", "Is Standard"),
    ];
    user_type.fields[0].reqd = true;
    user_type.fields[0].unique = true;
    user_type.fields[1].default = Some(json!(0));
    user_type.permissions = vec![full_perm("System Manager")];

    let mut integration_request = DocType::new("Integration Request", "Integrations");
    integration_request.autoname = "format:IR-{#####}".into();
    integration_request.allow_rename = false;
    integration_request.fields = vec![
        field(
            "integration_request_service",
            "Data",
            "Integration Request Service",
        ),
        field("status", "Select", "Status"),
        field("reference_doctype", "Link", "Reference DocType"),
        field("reference_docname", "Dynamic Link", "Reference Docname"),
        field("is_remote_request", "Check", "Is Remote Request"),
        field("request_description", "Data", "Request Description"),
        field("request_id", "Data", "Request ID"),
        field("url", "Small Text", "URL"),
        field("request_headers", "Code", "Request Headers"),
        field("data", "Code", "Data"),
        field("response_headers", "Code", "Response Headers"),
        field("output", "Code", "Output"),
        field("error", "Code", "Error"),
    ];
    integration_request.fields[1].options =
        "Queued\nAuthorized\nCompleted\nCancelled\nFailed".into();
    integration_request.fields[2].options = "DocType".into();
    integration_request.fields[1].default = Some(json!("Queued"));
    integration_request.fields[1].in_list_view = true;
    integration_request.fields[3].options = "reference_doctype".into();
    integration_request.fields[7].in_list_view = true;
    integration_request.permissions =
        vec![read_perm("System Manager"), full_perm("System Manager")];

    // Flow agent harness subset (Frappe frappe/flow): agent definitions,
    // sessions with tool-call transcripts, runs, models/providers, tools
    // and triggers. The LLM daemon is external: doktype calls an
    // OpenAI-compatible chat endpoint configured on Flow Provider/Model.
    let mut flow_provider = DocType::new("Flow Provider", "Flow");
    flow_provider.autoname = "field:provider".into();
    flow_provider.fields = vec![
        field("provider", "Data", "Provider"),
        field("enabled", "Check", "Enabled"),
        field("api_key", "Password", "API Key"),
        field("base_url", "Data", "Base URL"),
    ];
    flow_provider.fields[0].reqd = true;
    flow_provider.fields[0].unique = true;
    flow_provider.fields[1].default = Some(json!(1));
    flow_provider.permissions = vec![full_perm("System Manager")];

    let mut flow_model = DocType::new("Flow Model", "Flow");
    flow_model.autoname = "field:title".into();
    flow_model.fields = vec![
        field("title", "Data", "Title"),
        field("enabled", "Check", "Enabled"),
        field("embedding", "Check", "Embedding"),
        field("provider", "Link", "Provider"),
        field("model_id", "Data", "Model ID"),
        field("context_window", "Int", "Context Window"),
        field("api_key", "Password", "API Key"),
        field("base_url", "Data", "Base URL"),
        field("extra_params", "JSON", "Extra Params"),
    ];
    flow_model.fields[0].reqd = true;
    flow_model.fields[1].default = Some(json!(1));
    flow_model.fields[3].options = "Flow Provider".into();
    flow_model.fields[4].reqd = true;
    flow_model.fields[6].default = Some(json!(128000));
    flow_model.permissions = vec![full_perm("System Manager")];

    let mut flow_tool = DocType::new("Flow Tool", "Flow");
    flow_tool.autoname = "format:FT-{#####}".into();
    flow_tool.allow_rename = false;
    flow_tool.fields = vec![
        field("title", "Data", "Title"),
        field("slug", "Data", "Slug"),
        field("type", "Select", "Type"),
        field("enabled", "Check", "Enabled"),
        field("requires_confirmation", "Check", "Requires Confirmation"),
        field("background", "Check", "Background"),
        field("is_system_generated", "Check", "Is System Generated"),
        field("description", "Long Text", "Description"),
        field("summary", "Small Text", "Summary"),
        field("import_path", "Data", "Import Path"),
        field("code", "Code", "Code"),
    ];
    flow_tool.fields[0].reqd = true;
    flow_tool.fields[1].unique = true;
    flow_tool.fields[1].in_list_view = true;
    flow_tool.fields[2].options = "Imported\nServer Script\nAPI Method\nMCP Tool".into();
    flow_tool.fields[2].default = Some(json!("MCP Tool"));
    flow_tool.fields[3].default = Some(json!(1));
    flow_tool.permissions = vec![full_perm("System Manager")];

    let mut flow_agent_tool = DocType::new("Flow Agent Tool", "Flow");
    flow_agent_tool.istable = true;
    flow_agent_tool.fields = vec![field("tool", "Link", "Tool")];
    flow_agent_tool.fields[0].options = "Flow Tool".into();
    flow_agent_tool.permissions = vec![full_perm("System Manager")];

    let mut flow_agent_sub = DocType::new("Flow Agent Sub Agent", "Flow");
    flow_agent_sub.istable = true;
    flow_agent_sub.fields = vec![field("sub_agent", "Link", "Sub Agent")];
    flow_agent_sub.fields[0].options = "Flow Agent".into();
    flow_agent_sub.permissions = vec![full_perm("System Manager")];

    let mut flow_agent = DocType::new("Flow Agent", "Flow");
    flow_agent.autoname = "field:title".into();
    flow_agent.fields = vec![
        field("title", "Data", "Title"),
        field("description", "Small Text", "Description"),
        field("enabled", "Check", "Enabled"),
        field("is_system_generated", "Check", "Is System Generated"),
        field("app", "Data", "App"),
        field("model", "Link", "Model"),
        field("max_iterations", "Int", "Max Iterations"),
        field("token_budget", "Int", "Token Budget"),
        field("session_retention_days", "Int", "Session Retention Days"),
        field("instructions", "Long Text", "Instructions"),
        field("tools", "Table MultiSelect", "Tools"),
        field("sub_agents", "Table MultiSelect", "Sub Agents"),
        field("public", "Check", "Public"),
    ];
    flow_agent.fields[0].reqd = true;
    flow_agent.fields[0].unique = true;
    flow_agent.fields[2].default = Some(json!(1));
    flow_agent.fields[5].options = "Flow Model".into();
    flow_agent.fields[6].default = Some(json!(100));
    flow_agent.fields[10].options = "Flow Agent Tool".into();
    flow_agent.fields[11].options = "Flow Agent Sub Agent".into();
    flow_agent.permissions = vec![read_perm("System Manager"), full_perm("System Manager")];

    let mut flow_session_message = DocType::new("Flow Session Message", "Flow");
    flow_session_message.istable = true;
    flow_session_message.fields = vec![
        field("role", "Data", "Role"),
        field("content", "Long Text", "Content"),
        field("tool_call_id", "Long Text", "Tool Call ID"),
        field("tool_calls", "JSON", "Tool Calls"),
        field("seq", "Int", "Seq"),
    ];
    flow_session_message.permissions = vec![read_perm("System Manager")];

    let mut flow_run = DocType::new("Flow Run", "Flow");
    flow_run.autoname = "format:FR-{#####}".into();
    flow_run.allow_rename = false;
    flow_run.fields = vec![
        field("session", "Link", "Session"),
        field("source", "Select", "Source"),
        field("trigger", "Link", "Trigger"),
        field("reference_doctype", "Link", "Reference DocType"),
        field("reference_name", "Dynamic Link", "Reference Name"),
        field("status", "Select", "Status"),
        field("iterations", "Int", "Iterations"),
        field("input", "Long Text", "Input"),
        field("output", "Long Text", "Output"),
    ];
    flow_run.fields[0].options = "Flow Session".into();
    flow_run.fields[1].options = "Manual\nTrigger\nChat".into();
    flow_run.fields[2].options = "Flow Trigger".into();
    flow_run.fields[3].options = "DocType".into();
    flow_run.fields[4].options = "reference_doctype".into();
    flow_run.fields[5].options = "Running\nSuccess\nFailed\nWaiting".into();
    flow_run.fields[5].default = Some(json!("Running"));
    flow_run.permissions = vec![read_perm("System Manager"), full_perm("System Manager")];

    let mut flow_session = DocType::new("Flow Session", "Flow");
    flow_session.autoname = "format:FS-{#####}".into();
    flow_session.allow_rename = false;
    flow_session.fields = vec![
        field("title", "Data", "Title"),
        field("agent", "Link", "Agent"),
        field("model", "Link", "Model"),
        field("source", "Select", "Source"),
        field("personal_trigger", "Check", "Personal Trigger"),
        field("approval_mode", "Select", "Approval Mode"),
        field("general_access", "Select", "General Access"),
        field("last_synced_seq", "Int", "Last Synced Seq"),
        field("guest_token", "Data", "Guest Token"),
        field("messages", "Table", "Messages"),
    ];
    flow_session.fields[1].options = "Flow Agent".into();
    flow_session.fields[2].options = "Flow Model".into();
    flow_session.fields[3].options = "Manual\nTrigger\nChat".into();
    flow_session.fields[3].default = Some(json!("Manual"));
    flow_session.fields[5].options = "Auto\nAuto-approve\nConfirm".into();
    flow_session.fields[9].options = "Flow Session Message".into();
    flow_session.permissions = vec![read_perm("System Manager"), full_perm("System Manager")];

    let mut flow_trigger = DocType::new("Flow Trigger", "Flow");
    flow_trigger.autoname = "format:FTR-{#####}".into();
    flow_trigger.allow_rename = false;
    flow_trigger.fields = vec![
        field("title", "Data", "Title"),
        field("enabled", "Check", "Enabled"),
        field("is_system_generated", "Check", "Is System Generated"),
        field("app", "Data", "App"),
        field("agent", "Link", "Agent"),
        field("event", "Select", "Event"),
        field("run_as", "Link", "Run As"),
        field("target_doctype", "Link", "Target DocType"),
        field("doc_event", "Select", "Doc Event"),
        field("cron_expression", "Data", "Cron Expression"),
        field("last_fired_at", "Datetime", "Last Fired At"),
        field("condition", "Code", "Condition"),
    ];
    flow_trigger.fields[0].reqd = true;
    flow_trigger.fields[4].options = "Flow Agent".into();
    flow_trigger.fields[5].options = "Doc Event\nCron\nManual\nWebhook\nCustom Event".into();
    flow_trigger.fields[5].default = Some(json!("Manual"));
    flow_trigger.fields[6].options = "User".into();
    flow_trigger.fields[7].options = "DocType".into();
    flow_trigger.fields[8].options = "\nNew\nSave\nDelete\nSubmit\nCancel".into();
    flow_trigger.fields[11].default = Some(json!(1));
    flow_trigger.permissions = vec![full_perm("System Manager")];

    let mut flow_settings = DocType::new("Flow Settings", "Flow");
    flow_settings.issingle = true;
    flow_settings.fields = vec![
        field("small_model", "Link", "Small Model"),
        field("search_provider", "Select", "Search Provider"),
        field("search_api_key", "Password", "Search API Key"),
        field("guest_messages_per_hour", "Int", "Guest Messages Per Hour"),
    ];
    flow_settings.fields[0].options = "Flow Model".into();
    flow_settings.fields[1].options = "\nTavily\nExa".into();
    flow_settings.fields[3].default = Some(json!(20));
    flow_settings.permissions = vec![full_perm("System Manager")];

    // Studio subset (Frappe frappe/studio): visual-builder app/page/
    // component documents. Pages render their `blocks` JSON server-side
    // at /studio/<route>; the visual editor surface is not ported.
    let mut studio_app = DocType::new("Studio App", "Studio");
    studio_app.autoname = "field:app_name".into();
    studio_app.fields = vec![
        field("app_name", "Data", "App Name"),
        field("app_title", "Data", "App Title"),
        field("route", "Data", "Route"),
        field("app_home", "Link", "App Home"),
        field("favicon", "Attach Image", "Favicon"),
        field("show_on_desktop", "Check", "Show on Desktop"),
        field("is_standard", "Check", "Is Standard"),
        field("frappe_app", "Data", "Frappe App"),
        field("folder_name", "Data", "Folder Name"),
    ];
    studio_app.fields[0].reqd = true;
    studio_app.fields[0].unique = true;
    studio_app.fields[3].options = "Studio Page".into();
    studio_app.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut studio_page_resource = DocType::new("Studio Page Resource", "Studio");
    studio_page_resource.istable = true;
    studio_page_resource.fields = vec![
        field("resource_type", "Select", "Resource Type"),
        field("value", "Data", "Value"),
    ];
    studio_page_resource.fields[0].options = "DocType\nReport\nPage\nScript\nStyle\nCustom".into();
    studio_page_resource.permissions = vec![full_perm("System Manager")];

    let mut studio_page_variable = DocType::new("Studio Page Variable", "Studio");
    studio_page_variable.istable = true;
    studio_page_variable.fields = vec![
        field("key", "Data", "Key"),
        field("value", "Data", "Value"),
        field("type", "Select", "Type"),
    ];
    studio_page_variable.fields[2].options = "String\nNumber\nBoolean\nJSON".into();
    studio_page_variable.permissions = vec![full_perm("System Manager")];

    let mut studio_page = DocType::new("Studio Page", "Studio");
    studio_page.autoname = "field:page_name".into();
    studio_page.fields = vec![
        field("page_name", "Data", "Page Name"),
        field("page_title", "Data", "Page Title"),
        field("tab_title", "Data", "Tab Title"),
        field("route", "Data", "Route"),
        field("blocks", "Long Text", "Blocks"),
        field("published", "Check", "Published"),
        field("allow_guest", "Check", "Allow Guest"),
        field("draft_blocks", "Long Text", "Draft Blocks"),
        field("resources", "Table", "Resources"),
        field("variables", "Table", "Variables"),
        field("studio_app", "Link", "Studio App"),
        field("script", "Code", "Script"),
        field("is_standard", "Check", "Is Standard"),
    ];
    studio_page.fields[0].reqd = true;
    studio_page.fields[1].in_list_view = true;
    studio_page.fields[3].in_list_view = true;
    studio_page.fields[5].default = Some(json!(1));
    studio_page.fields[8].options = "Studio Page Resource".into();
    studio_page.fields[9].options = "Studio Page Variable".into();
    studio_page.fields[10].options = "Studio App".into();
    studio_page.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut studio_component_input = DocType::new("Studio Component Input", "Studio");
    studio_component_input.istable = true;
    studio_component_input.fields =
        vec![field("key", "Data", "Key"), field("value", "Data", "Value")];
    studio_component_input.permissions = vec![full_perm("System Manager")];

    let mut studio_component = DocType::new("Studio Component", "Studio");
    studio_component.autoname = "format:STC-{#####}".into();
    studio_component.allow_rename = false;
    studio_component.fields = vec![
        field("component_name", "Data", "Component Name"),
        field("component_id", "Data", "Component ID"),
        field("inputs", "Table", "Inputs"),
        field("block", "Long Text", "Block"),
        field("is_disabled", "Check", "Is Disabled"),
        field("is_standard", "Check", "Is Standard"),
        field("script", "Code", "Script"),
        field("studio_app", "Link", "Studio App"),
    ];
    studio_component.fields[0].reqd = true;
    studio_component.fields[2].options = "Studio Component Input".into();
    studio_component.fields[7].options = "Studio App".into();
    studio_component.permissions = vec![full_perm("System Manager")];

    let mut slack_webhook_url = DocType::new("Slack Webhook URL", "Integrations");
    slack_webhook_url.autoname = "field:webhook_name".into();
    slack_webhook_url.fields = vec![
        field("webhook_name", "Data", "Webhook Name"),
        field("webhook_url", "Data", "Webhook URL"),
        field("show_document_link", "Check", "Show Document Link"),
    ];
    slack_webhook_url.fields[0].reqd = true;
    slack_webhook_url.fields[0].unique = true;
    slack_webhook_url.fields[0].in_list_view = true;
    slack_webhook_url.fields[1].reqd = true;
    slack_webhook_url.permissions = vec![full_perm("System Manager")];

    let mut form_tour_step = DocType::new("Form Tour Step", "Desk");
    form_tour_step.istable = true;
    form_tour_step.fields = vec![
        field("title", "Data", "Title"),
        field("description", "Small Text", "Description"),
        field("fieldname", "Data", "Fieldname"),
        field("label", "Data", "Label"),
    ];
    form_tour_step.permissions = vec![full_perm("System Manager")];

    let mut feature_flag = DocType::new("Feature Flag", "Core");
    feature_flag.autoname = "format:FF-{#####}".into();
    feature_flag.allow_rename = false;
    feature_flag.fields = vec![
        field("flag_name", "Data", "Flag Name"),
        field("label", "Data", "Label"),
        field("description", "Text", "Description"),
        field("enabled", "Check", "Enabled"),
    ];
    feature_flag.fields[0].reqd = true;
    feature_flag.fields[0].unique = true;
    feature_flag.fields[0].in_list_view = true;
    feature_flag.fields[1].in_list_view = true;
    feature_flag.fields[3].in_list_view = true;
    feature_flag.fields[3].default = Some(json!(0));
    feature_flag.permissions = vec![read_perm("System Manager"), full_perm("System Manager")];

    let mut document_naming_rule = DocType::new("Document Naming Rule", "Core");
    document_naming_rule.autoname = "format:DNR-{#####}".into();
    document_naming_rule.allow_rename = false;
    document_naming_rule.fields = vec![
        field("document_type", "Link", "Document Type"),
        field("disabled", "Check", "Disabled"),
        field("prefix", "Data", "Prefix"),
        field("counter", "Int", "Counter"),
        field("prefix_digits", "Int", "Prefix Digits"),
        field("conditions", "Table", "Conditions"),
        field("priority", "Int", "Priority"),
    ];
    document_naming_rule.fields[0].reqd = true;
    document_naming_rule.fields[0].options = "DocType".into();
    document_naming_rule.fields[5].options = "Document Naming Rule Condition".into();
    document_naming_rule.fields[3].default = Some(json!(0));
    document_naming_rule.fields[4].default = Some(json!(5));
    document_naming_rule.fields[6].default = Some(json!(0));
    document_naming_rule.permissions =
        vec![read_perm("System Manager"), full_perm("System Manager")];

    let mut document_naming_rule_condition = DocType::new("Document Naming Rule Condition", "Core");
    document_naming_rule_condition.istable = true;
    document_naming_rule_condition.fields = vec![
        field("field", "Data", "Field"),
        field("condition", "Select", "Condition"),
        field("value", "Data", "Value"),
    ];
    document_naming_rule_condition.fields[0].reqd = true;
    document_naming_rule_condition.fields[1].reqd = true;
    document_naming_rule_condition.fields[1].options = "=\n!=\n>\n<\n>=\n<=".into();
    document_naming_rule_condition.permissions = vec![read_perm("System Manager")];

    let mut print_settings = DocType::new("Print Settings", "Core");
    print_settings.issingle = true;
    print_settings.allow_rename = false;
    print_settings.fields = vec![
        field("allow_print_for_draft", "Check", "Allow Print for Draft"),
        field(
            "allow_print_for_cancelled",
            "Check",
            "Allow Print for Cancelled",
        ),
    ];
    print_settings.fields[0].default = Some(json!(1));
    print_settings.fields[1].default = Some(json!(0));
    print_settings.permissions = vec![read_perm("All"), full_perm("System Manager")];

    // Contacts + geo reference data (Frappe contacts/geo modules subset):
    // Contact, Address, Dynamic Link and their child tables, plus the
    // Country/Currency masters and Salutation/Gender lookups.
    let mut dynamic_link = DocType::new("Dynamic Link", "Core");
    dynamic_link.istable = true;
    dynamic_link.fields = vec![
        field("link_doctype", "Link", "Link DocType"),
        field("link_name", "Dynamic Link", "Link Name"),
        field("link_title", "Read Only", "Link Title"),
    ];
    dynamic_link.fields[0].options = "DocType".into();
    dynamic_link.fields[0].reqd = true;
    dynamic_link.fields[0].in_list_view = true;
    dynamic_link.fields[1].options = "link_doctype".into();
    dynamic_link.fields[1].reqd = true;
    dynamic_link.permissions = vec![full_perm("System Manager")];

    let mut contact_email = DocType::new("Contact Email", "Contacts");
    contact_email.istable = true;
    contact_email.fields = vec![
        field("email_id", "Data", "Email ID"),
        field("is_primary", "Check", "Is Primary"),
    ];
    contact_email.fields[0]
        .extra
        .insert("options".to_string(), json!("Email"));
    contact_email.fields[0].reqd = true;
    contact_email.fields[0].in_list_view = true;
    contact_email.fields[1].in_list_view = true;
    contact_email.permissions = vec![full_perm("System Manager")];

    let mut contact_phone = DocType::new("Contact Phone", "Contacts");
    contact_phone.istable = true;
    contact_phone.fields = vec![
        field("phone", "Data", "Phone"),
        field("is_primary_phone", "Check", "Is Primary Phone"),
        field("is_primary_mobile_no", "Check", "Is Primary Mobile No"),
    ];
    contact_phone.fields[0]
        .extra
        .insert("options".to_string(), json!("Phone"));
    contact_phone.fields[0].reqd = true;
    contact_phone.fields[0].in_list_view = true;
    contact_phone.permissions = vec![full_perm("System Manager")];

    let mut salutation = DocType::new("Salutation", "Contacts");
    salutation.autoname = "field:salutation".into();
    salutation.fields = vec![field("salutation", "Data", "Salutation")];
    salutation.fields[0].reqd = true;
    salutation.fields[0].unique = true;
    salutation.fields[0].in_list_view = true;
    salutation.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut gender = DocType::new("Gender", "Contacts");
    gender.autoname = "field:gender".into();
    gender.fields = vec![field("gender", "Data", "Gender")];
    gender.fields[0].reqd = true;
    gender.fields[0].unique = true;
    gender.fields[0].in_list_view = true;
    gender.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut country = DocType::new("Country", "Geo");
    country.autoname = "field:country_name".into();
    country.fields = vec![
        field("country_name", "Data", "Country Name"),
        field("code", "Data", "Code"),
        field("date_format", "Data", "Date Format"),
        field("time_format", "Data", "Time Format"),
        field("time_zones", "Text", "Time Zones"),
    ];
    country.fields[0].reqd = true;
    country.fields[0].unique = true;
    country.fields[0].in_list_view = true;
    country.fields[1].reqd = true;
    country.fields[1].in_list_view = true;
    country.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut currency = DocType::new("Currency", "Geo");
    currency.autoname = "field:currency_name".into();
    currency.fields = vec![
        field("currency_name", "Data", "Currency Name"),
        field("enabled", "Check", "Enabled"),
        field("fraction", "Data", "Fraction"),
        field("fraction_units", "Int", "Fraction Units"),
        field(
            "smallest_currency_fraction_value",
            "Currency",
            "Smallest Currency Fraction Value",
        ),
        field("symbol", "Data", "Symbol"),
        field("number_format", "Select", "Number Format"),
        field("symbol_on_right", "Check", "Symbol On Right"),
    ];
    currency.fields[0].reqd = true;
    currency.fields[0].unique = true;
    currency.fields[0].in_list_view = true;
    currency.fields[1].default = Some(json!(1));
    currency.fields[1].in_list_view = true;
    currency.fields[6].options =
        "#,###.##\n#.###,##\n# ###.##\n# ###,##\n#'###.##\n#, ###.##\n#,###.##".into();
    currency.fields[6].default = Some(json!("#,###.##"));
    currency.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut address = DocType::new("Address", "Contacts");
    address.autoname = "format:ADDR-{#####}".into();
    address.allow_rename = false;
    address.fields = vec![
        field("address_title", "Data", "Address Title"),
        field("address_type", "Select", "Address Type"),
        field("address_line1", "Data", "Address Line 1"),
        field("address_line2", "Data", "Address Line 2"),
        field("city", "Data", "City"),
        field("county", "Data", "County"),
        field("state", "Data", "State"),
        field("country", "Link", "Country"),
        field("pincode", "Data", "Pincode"),
        field("email_id", "Data", "Email ID"),
        field("phone", "Data", "Phone"),
        field("fax", "Data", "Fax"),
        field("is_primary_address", "Check", "Is Primary Address"),
        field("is_shipping_address", "Check", "Is Shipping Address"),
        field("disabled", "Check", "Disabled"),
        field("links", "Table", "Links"),
    ];
    address.fields[1].options =
        "Billing\nShipping\nOffice\nPersonal\nPlant\nPostal\nShop\nSubsidiary".into();
    address.fields[1].reqd = true;
    address.fields[1].in_list_view = true;
    address.fields[2].reqd = true;
    address.fields[4].reqd = true;
    address.fields[7].options = "Country".into();
    address.fields[7].reqd = true;
    address.fields[7].in_list_view = true;
    address.fields[15].options = "Dynamic Link".into();
    let mut addr_perm = read_perm("All");
    addr_perm.write = true;
    address.permissions = vec![addr_perm, full_perm("System Manager")];

    let mut contact = DocType::new("Contact", "Contacts");
    contact.autoname = "hash".into();
    contact.title_field = "full_name".into();
    contact.search_fields = "first_name,last_name,full_name,email_id,mobile_no".into();
    contact.fields = vec![
        field("first_name", "Data", "First Name"),
        field("middle_name", "Data", "Middle Name"),
        field("last_name", "Data", "Last Name"),
        field("full_name", "Data", "Full Name"),
        field("email_id", "Data", "Email ID"),
        field("email_ids", "Table", "Email IDs"),
        field("user", "Link", "User"),
        field("status", "Select", "Status"),
        field("salutation", "Link", "Salutation"),
        field("gender", "Link", "Gender"),
        field("phone", "Data", "Phone"),
        field("phone_nos", "Table", "Phone Nos"),
        field("mobile_no", "Data", "Mobile No"),
        field("image", "Attach Image", "Image"),
        field("is_primary_contact", "Check", "Is Primary Contact"),
        field("address", "Link", "Address"),
        field("links", "Table", "Links"),
        field("department", "Data", "Department"),
        field("designation", "Data", "Designation"),
        field("company_name", "Data", "Company Name"),
        field("unsubscribed", "Check", "Unsubscribed"),
    ];
    contact.fields[0].in_list_view = true;
    contact.fields[3].in_list_view = true;
    contact.fields[4].in_list_view = true;
    contact.fields[5].options = "Contact Email".into();
    contact.fields[6].options = "User".into();
    contact.fields[7].options = "Passive\nOpen\nReplied".into();
    contact.fields[7].default = Some(json!("Open"));
    contact.fields[8].options = "Salutation".into();
    contact.fields[9].options = "Gender".into();
    contact.fields[11].options = "Contact Phone".into();
    contact.fields[15].options = "Address".into();
    contact.fields[16].options = "Dynamic Link".into();
    let mut contact_perm = read_perm("All");
    contact_perm.write = true;
    contact.permissions = vec![contact_perm, full_perm("System Manager")];

    // Website portal (Frappe Portal Settings + Portal Menu Item): the
    // server-rendered /me page lists these menu entries for signed-in users.
    let mut portal_settings = DocType::new("Portal Settings", "Website");
    portal_settings.issingle = true;
    portal_settings.allow_rename = false;
    portal_settings.fields = vec![
        field("default_portal_home", "Data", "Default Portal Home"),
        field("portal_menu_items", "Table", "Portal Menu Items"),
    ];
    portal_settings.fields[1].options = "Portal Menu Item".into();
    portal_settings.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut portal_menu_item = DocType::new("Portal Menu Item", "Website");
    portal_menu_item.istable = true;
    portal_menu_item.fields = vec![
        field("title", "Data", "Title"),
        field("route", "Data", "Route"),
        field("reference_doctype", "Link", "Reference DocType"),
        field("role", "Link", "Role"),
    ];
    portal_menu_item.fields[0].in_list_view = true;
    portal_menu_item.fields[1].in_list_view = true;
    portal_menu_item.fields[2].options = "DocType".into();
    portal_menu_item.fields[2].in_list_view = true;
    portal_menu_item.fields[3].options = "Role".into();
    portal_menu_item.permissions = vec![full_perm("System Manager")];

    // Published website pages and appearance (Frappe website module subset).
    let mut web_page = DocType::new("Web Page", "Website");
    web_page.autoname = "format:WP-{#####}".into();
    web_page.allow_rename = false;
    web_page.fields = vec![
        field("title", "Data", "Title"),
        field("route", "Data", "Route"),
        field("published", "Check", "Published"),
        field("content_type", "Select", "Content Type"),
        field("main_section", "Text Editor", "Main Section"),
        field("css", "Code", "CSS"),
        field("javascript", "Code", "JavaScript"),
        field("show_title", "Check", "Show Title"),
        field("start_date", "Datetime", "Start Date"),
        field("end_date", "Datetime", "End Date"),
        field("page_blocks", "Table", "Page Blocks"),
        field("meta_title", "Data", "Meta Title"),
        field("meta_description", "Small Text", "Meta Description"),
        field("enable_comments", "Check", "Enable Comments"),
        field("slideshow", "Link", "Slideshow"),
        field("context_script", "Code", "Context Script"),
        field("main_section_html", "Code", "Main Section (HTML)"),
        field("dynamic_route", "Check", "Dynamic Route"),
    ];
    web_page.fields[0].reqd = true;
    web_page.fields[0].in_list_view = true;
    web_page.fields[1].unique = true;
    web_page.fields[1].in_list_view = true;
    web_page.fields[2].default = Some(json!(1));
    web_page.fields[2].in_list_view = true;
    web_page.fields[3].options = "Rich Text\nMarkdown\nHTML\nPage Builder\nSlideshow".into();
    web_page.fields[14].options = "Website Slideshow".into();
    web_page.fields[3].default = Some(json!("Rich Text"));
    web_page.fields[7].default = Some(json!(1));
    web_page.fields[10].options = "Web Page Block".into();
    web_page.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut web_page_block = DocType::new("Web Page Block", "Website");
    web_page_block.istable = true;
    web_page_block.fields = vec![
        field("web_template", "Data", "Heading Template"),
        field("content", "Text Editor", "Content"),
        field("css_class", "Small Text", "CSS Class"),
        field("add_shade", "Check", "Add Shade"),
        field("add_container", "Check", "Add Container"),
        field("hide_block", "Check", "Hide Block"),
    ];
    web_page_block.permissions = vec![full_perm("System Manager")];

    let mut website_slideshow_item = DocType::new("Website Slideshow Item", "Website");
    website_slideshow_item.istable = true;
    website_slideshow_item.fields = vec![
        field("image", "Attach", "Image"),
        field("heading", "Data", "Heading"),
        field("description", "Text", "Description"),
        field("url", "Data", "URL"),
    ];
    website_slideshow_item.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut website_slideshow = DocType::new("Website Slideshow", "Website");
    website_slideshow.autoname = "field:slideshow_name".into();
    website_slideshow.fields = vec![
        field("slideshow_name", "Data", "Slideshow Name"),
        field("slideshow_items", "Table", "Slideshow Items"),
        field("header", "HTML Editor", "Header"),
    ];
    website_slideshow.fields[0].reqd = true;
    website_slideshow.fields[0].unique = true;
    website_slideshow.fields[1].options = "Website Slideshow Item".into();
    website_slideshow.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut website_theme = DocType::new("Website Theme", "Website");
    website_theme.autoname = "field:theme".into();
    website_theme.fields = vec![
        field("theme", "Data", "Theme"),
        field("custom", "Check", "Custom"),
        field("custom_scss", "Code", "Custom SCSS"),
        field("custom_css", "Code", "Custom CSS"),
        field("js", "Code", "JavaScript"),
        field("google_font", "Data", "Google Font"),
        field("font_size", "Data", "Font Size"),
        field("primary_color", "Data", "Primary Color"),
        field("text_color", "Data", "Text Color"),
        field("background_color", "Data", "Background Color"),
        field("is_default", "Check", "Is Default"),
    ];
    website_theme.fields[0].reqd = true;
    website_theme.fields[0].unique = true;
    website_theme.fields[0].in_list_view = true;
    website_theme.fields[1].default = Some(json!(0));
    website_theme.fields[10].default = Some(json!(0));
    website_theme.fields[10].in_list_view = true;
    website_theme.permissions = vec![read_perm("All"), full_perm("System Manager")];

    // Frappe customization overlays (merged into every meta load).
    let mut custom_field = DocType::new("Custom Field", "Core");
    custom_field.fields = vec![
        field("dt", "Link", "DocType"),
        field("fieldname", "Data", "Fieldname"),
        field("label", "Data", "Label"),
        field("fieldtype", "Select", "Fieldtype"),
        field("insert_after", "Data", "Insert After"),
        field("options", "Data", "Options"),
        field("default", "Data", "Default"),
        field("description", "Text", "Description"),
        field("placeholder", "Data", "Placeholder"),
        field("fetch_from", "Data", "Fetch From"),
        field("depends_on", "Code", "Depends On"),
        field("mandatory_depends_on", "Code", "Mandatory Depends On"),
        field("read_only_depends_on", "Code", "Read Only Depends On"),
        field("collapsible_depends_on", "Code", "Collapsible Depends On"),
        field("link_filters", "JSON", "Link Filters"),
        field("permlevel", "Int", "Permlevel"),
        field("length", "Int", "Length"),
        field("precision", "Int", "Precision"),
        field("columns", "Int", "Columns"),
        field("reqd", "Check", "Mandatory"),
        field("read_only", "Check", "Read Only"),
        field("hidden", "Check", "Hidden"),
        field("unique", "Check", "Unique"),
        field("in_list_view", "Check", "In List View"),
        field("in_standard_filter", "Check", "In Standard Filter"),
        field("in_global_search", "Check", "In Global Search"),
        field("no_copy", "Check", "No Copy"),
        field("allow_on_submit", "Check", "Allow On Submit"),
        field("bold", "Check", "Bold"),
        field("translatable", "Check", "Translatable"),
        field("is_virtual", "Check", "Is Virtual"),
        field(
            "ignore_user_permissions",
            "Check",
            "Ignore User Permissions",
        ),
        field("print_hide", "Check", "Print Hide"),
        field("search_index", "Check", "Search Index"),
        field("mask", "Check", "Mask"),
        field("set_only_once", "Check", "Set Only Once"),
        field("non_negative", "Check", "Non Negative"),
        field("allow_in_quick_entry", "Check", "Allow In Quick Entry"),
        field("in_preview", "Check", "In Preview"),
        field("report_hide", "Check", "Report Hide"),
        field("collapsible", "Check", "Collapsible"),
        field("fetch_if_empty", "Check", "Fetch If Empty"),
        field("ignore_xss_filter", "Check", "Ignore XSS Filter"),
        field("allow_bulk_edit", "Check", "Allow Bulk Edit"),
        field("module", "Data", "Module"),
    ];
    custom_field.fields[0].options = "DocType".into();
    custom_field.fields[0].reqd = true;
    custom_field.fields[0].in_list_view = true;
    custom_field.fields[1].reqd = true;
    custom_field.fields[1].in_list_view = true;
    custom_field.fields[3].options = "Data\nText\nSmall Text\nLong Text\nText Editor\nMarkdown Editor\nHTML Editor\nCode\nInt\nFloat\nCurrency\nPercent\nRating\nCheck\nDate\nDatetime\nTime\nSelect\nAutocomplete\nLink\nDynamic Link\nTable\nTable MultiSelect\nAttach\nAttach Image\nImage\nFile\nPassword\nJSON\nGeolocation\nBarcode\nPhone\nColor\nDuration\nIcon\nSignature\nSection Break\nColumn Break\nTab Break\nHeading\nFold\nHTML\nButton\nRead Only\nAttachment Gallery\nVue Component".into();
    custom_field.fields[3].reqd = true;
    custom_field.permissions = vec![full_perm("System Manager")];

    let mut property_setter = DocType::new("Property Setter", "Core");
    property_setter.fields = vec![
        field("doc_type", "Link", "DocType"),
        field("doctype_or_field", "Select", "Doctype or Field"),
        field("field_name", "Data", "Field Name"),
        field("property", "Data", "Property"),
        field("property_type", "Data", "Property Type"),
        field("value", "Data", "Value"),
        field("module", "Data", "Module"),
    ];
    property_setter.fields[0].options = "DocType".into();
    property_setter.fields[0].reqd = true;
    property_setter.fields[0].in_list_view = true;
    property_setter.fields[1].options =
        "DocField\nDocType\nDocType Link\nDocType Action\nDocType State".into();
    property_setter.fields[1].default = Some(json!("DocField"));
    property_setter.fields[3].reqd = true;
    property_setter.fields[4].reqd = true;
    property_setter.permissions = vec![full_perm("System Manager")];

    // OAuth2 clients (Frappe integrations OAuth Client subset): registered
    // apps that may obtain tokens against this site.
    let mut oauth_client = DocType::new("OAuth Client", "Integrations");
    oauth_client.autoname = "format:OC-{#####}".into();
    oauth_client.allow_rename = false;
    oauth_client.fields = vec![
        field("app_name", "Data", "App Name"),
        field("client_id", "Data", "Client ID"),
        field("client_secret", "Password", "Client Secret"),
        field("user", "Link", "User"),
        field("redirect_uris", "Text", "Redirect URIs"),
        field("default_redirect_uri", "Data", "Default Redirect URI"),
        field("scopes", "Text", "Scopes"),
        field("grant_type", "Select", "Grant Type"),
        field("skip_authorization", "Check", "Skip Authorization"),
        field("response_type", "Select", "Response Type"),
        field("allowed_roles", "Table MultiSelect", "Allowed Roles"),
        field(
            "token_endpoint_auth_method",
            "Select",
            "Token Endpoint Auth Method",
        ),
    ];
    oauth_client.fields[0].reqd = true;
    oauth_client.fields[0].in_list_view = true;
    oauth_client.fields[1].unique = true;
    oauth_client.fields[1].in_list_view = true;
    oauth_client.fields[3].options = "User".into();
    oauth_client.fields[6].default = Some(json!("all"));
    oauth_client.fields[7].options = "Authorization Code\nImplicit".into();
    oauth_client.fields[7].default = Some(json!("Authorization Code"));
    oauth_client.fields[9].options = "Code\nToken".into();
    oauth_client.fields[9].default = Some(json!("Code"));
    oauth_client.fields[10].options = "OAuth Client Role".into();
    oauth_client.fields[11].options = "Client Secret Basic\nClient Secret Post\nNone".into();
    oauth_client.fields[11].default = Some(json!("Client Secret Basic"));
    oauth_client.permissions = vec![full_perm("System Manager")];

    let mut oauth_client_role = DocType::new("OAuth Client Role", "Integrations");
    oauth_client_role.istable = true;
    oauth_client_role.fields = vec![field("role", "Link", "Role")];
    oauth_client_role.fields[0].options = "Role".into();
    oauth_client_role.fields[0].reqd = true;
    oauth_client_role.permissions = vec![full_perm("System Manager")];

    let mut domain = DocType::new("Domain", "Core");
    domain.autoname = "field:domain".into();
    domain.fields = vec![field("domain", "Data", "Domain")];
    domain.fields[0].reqd = true;
    domain.fields[0].unique = true;
    domain.fields[0].in_list_view = true;
    domain.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut module_def = DocType::new("Module Def", "Core");
    module_def.autoname = "field:module_name".into();
    module_def.fields = vec![
        field("module_name", "Data", "Module Name"),
        field("app_name", "Data", "App Name"),
        field("custom", "Check", "Custom"),
        field("restrict_to_domain", "Link", "Restrict To Domain"),
    ];
    module_def.fields[0].reqd = true;
    module_def.fields[0].unique = true;
    module_def.fields[0].in_list_view = true;
    module_def.fields[3].options = "Domain".into();
    module_def.fields[1].in_list_view = true;
    module_def.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut doctype_action = DocType::new("DocType Action", "Core");
    doctype_action.istable = true;
    doctype_action.fields = vec![
        field("label", "Data", "Label"),
        field("group", "Data", "Group"),
        field("action_type", "Select", "Action Type"),
        field("action", "Data", "Action"),
        field("hidden", "Check", "Hidden"),
        field("custom", "Check", "Custom"),
    ];
    doctype_action.fields[2].options = "Server Action\nRoute".into();
    doctype_action.fields[2].default = Some(json!("Server Action"));
    doctype_action.permissions = vec![full_perm("System Manager")];

    let mut doctype_link = DocType::new("DocType Link", "Core");
    doctype_link.istable = true;
    doctype_link.fields = vec![
        field("link_doctype", "Link", "Link DocType"),
        field("link_fieldname", "Data", "Link Fieldname"),
        field("group", "Data", "Group"),
        field("hidden", "Check", "Hidden"),
        field("custom", "Check", "Custom"),
        field("parent_doctype", "Link", "Parent DocType"),
        field("is_child_table", "Check", "Is Child Table"),
        field("table_fieldname", "Data", "Table Fieldname"),
    ];
    doctype_link.fields[0].options = "DocType".into();
    doctype_link.fields[5].options = "DocType".into();
    doctype_link.permissions = vec![full_perm("System Manager")];

    let mut view_log = DocType::new("View Log", "Core");
    view_log.autoname = "format:VL-{#####}".into();
    view_log.allow_rename = false;
    view_log.fields = vec![
        field("viewed_by", "Data", "Viewed By"),
        field("reference_doctype", "Link", "Reference DocType"),
        field("reference_name", "Dynamic Link", "Reference Name"),
    ];
    view_log.fields[1].options = "DocType".into();
    view_log.fields[2].options = "reference_doctype".into();
    view_log.fields[1].in_list_view = true;
    view_log.fields[2].in_list_view = true;
    view_log.permissions = vec![full_perm("System Manager")];

    customer.allow_import = true;
    customer.allow_copy = true;
    item.allow_import = true;
    item.allow_copy = true;
    todo.allow_import = true;
    todo.allow_copy = true;

    let mut workspace = DocType::new("Workspace", "Core");
    workspace.autoname = "field:label".into();
    workspace.fields = vec![
        field("label", "Data", "Label"),
        field("title", "Data", "Title"),
        field("icon", "Data", "Icon"),
        field("type", "Select", "Type"),
        field("link_type", "Select", "Link Type"),
        field("link_to", "Data", "Link To"),
        field("external_link", "Data", "External Link"),
        field("module", "Link", "Module"),
        field("content", "Long Text", "Content"),
        field("public", "Check", "Public"),
        field("is_hidden", "Check", "Is Hidden"),
        field("standard", "Check", "Standard"),
        field("sequence_id", "Float", "Sequence ID"),
        field("for_user", "Data", "For User"),
        field("hide_custom", "Check", "Hide Custom"),
        field("parent_page", "Link", "Parent Page"),
    ];
    workspace.fields[0].reqd = true;
    workspace.fields[0].unique = true;
    workspace.fields[0].in_list_view = true;
    workspace.fields[2].options = "Workspace\nLink\nURL".into();
    workspace.fields[2].default = Some(json!("Workspace"));
    workspace.fields[3].options = "DocType\nPage\nReport".into();
    workspace.fields[7].options = "Module Def".into();
    workspace.fields[8].in_list_view = true;
    workspace.fields[9].default = Some(json!(1));
    workspace.fields[15].options = "Workspace".into();
    workspace.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut workspace_shortcut = DocType::new("Workspace Shortcut", "Core");
    workspace_shortcut.istable = true;
    workspace_shortcut.fields = vec![
        field("label", "Data", "Label"),
        field("link_to", "Data", "Link To"),
        field("type", "Select", "Type"),
        field("doc_view", "Data", "Doc View"),
        field("icon", "Data", "Icon"),
        field("color", "Data", "Color"),
        field("url", "Data", "URL"),
        field("stats_filter", "Code", "Stats Filter"),
    ];
    workspace_shortcut.fields[2].options = "DocType\nReport\nPage\nURL".into();
    workspace_shortcut.permissions = vec![read_perm("System Manager")];

    let mut number_card = DocType::new("Number Card", "Core");
    number_card.fields = vec![
        field("label", "Data", "Label"),
        field("document_type", "Link", "Document Type"),
        field("function", "Select", "Function"),
        field("aggregate_function_based_on", "Data", "Aggregate Field"),
        field("filters_json", "Code", "Filters JSON"),
        field("color", "Data", "Color"),
        field("is_public", "Check", "Is Public"),
        field("show_percentage_stats", "Check", "Show Percentage Stats"),
        field("type", "Select", "Type"),
        field("report_name", "Link", "Report"),
        field("module", "Link", "Module"),
    ];
    number_card.fields[0].reqd = true;
    number_card.fields[0].in_list_view = true;
    number_card.fields[1].options = "DocType".into();
    number_card.fields[1].reqd = true;
    number_card.fields[2].options = "Count\nSum\nAverage\nMinimum\nMaximum".into();
    number_card.fields[2].default = Some(json!("Count"));
    number_card.fields[6].default = Some(json!(1));
    number_card.fields[7].options = "Module Def".into();
    number_card.fields[8].options = "Document Type\nReport\nCustom".into();
    number_card.fields[8].default = Some(json!("Document Type"));
    number_card.fields[9].options = "Report".into();
    number_card.fields[10].options = "Module Def".into();
    number_card.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut dashboard_chart = DocType::new("Dashboard Chart", "Core");
    dashboard_chart.autoname = "field:chart_name".into();
    dashboard_chart.fields = vec![
        field("chart_name", "Data", "Chart Name"),
        field("chart_type", "Select", "Chart Type"),
        field("type", "Select", "Type"),
        field("document_type", "Link", "Document Type"),
        field("based_on", "Data", "Based On (Group Field)"),
        field("value_based_on", "Data", "Value Field"),
        field("group_by_type", "Select", "Group By Type"),
        field("number_of_groups", "Int", "Number Of Groups"),
        field("filters_json", "Code", "Filters JSON"),
        field("color", "Data", "Color"),
        field("timeseries", "Check", "Timeseries"),
        field("time_interval", "Data", "Time Interval"),
        field("timespan", "Data", "Timespan"),
    ];
    dashboard_chart.fields[0].reqd = true;
    dashboard_chart.fields[0].unique = true;
    dashboard_chart.fields[0].in_list_view = true;
    dashboard_chart.fields[1].options = "Count\nSum\nAverage\nGroup By\nCustom\nReport".into();
    dashboard_chart.fields[1].default = Some(json!("Group By"));
    dashboard_chart.fields[2].options = "Line\nBar\nPercentage\nPie\nDonut".into();
    dashboard_chart.fields[2].default = Some(json!("Bar"));
    dashboard_chart.fields[3].options = "DocType".into();
    dashboard_chart.fields[3].reqd = true;
    dashboard_chart.fields[6].options = "Count\nSum\nAverage".into();
    dashboard_chart.fields[6].default = Some(json!("Count"));
    dashboard_chart.fields[7].default = Some(json!(10));
    dashboard_chart.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut web_form = DocType::new("Web Form", "Core");
    web_form.fields = vec![
        field("title", "Data", "Title"),
        field("route", "Data", "Route"),
        field("doc_type", "Link", "DocType"),
        field("module", "Link", "Module"),
        field("is_standard", "Check", "Is Standard"),
        field("published", "Check", "Published"),
        field("login_required", "Check", "Login Required"),
        field("allow_edit", "Check", "Allow Edit"),
        field("allow_multiple", "Check", "Allow Multiple"),
        field("introduction_text", "Text", "Introduction"),
        field("web_form_fields", "Table", "Fields"),
        field("button_label", "Data", "Button Label"),
        field("success_message", "Text", "Success Message"),
        field("success_url", "Data", "Success URL"),
        field(
            "apply_document_permissions",
            "Check",
            "Apply Document Permissions",
        ),
        field("anonymous", "Check", "Anonymous"),
    ];
    web_form.fields[0].reqd = true;
    web_form.fields[0].unique = true;
    web_form.fields[0].in_list_view = true;
    web_form.fields[2].options = "DocType".into();
    web_form.fields[2].reqd = true;
    web_form.fields[3].options = "Module Def".into();
    web_form.fields[5].default = Some(json!(1));
    web_form.fields[10].options = "Web Form Field".into();
    web_form.fields[11].default = Some(json!("Submit"));
    web_form.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut web_form_field = DocType::new("Web Form Field", "Core");
    web_form_field.istable = true;
    web_form_field.fields = vec![
        field("fieldname", "Data", "Fieldname"),
        field("label", "Data", "Label"),
        field("fieldtype", "Select", "Fieldtype"),
        field("reqd", "Check", "Mandatory"),
        field("read_only", "Check", "Read Only"),
        field("hidden", "Check", "Hidden"),
        field("options", "Text", "Options"),
        field("default", "Data", "Default"),
        field("description", "Text", "Description"),
        field("placeholder", "Data", "Placeholder"),
        field("depends_on", "Code", "Depends On"),
        field("mandatory_depends_on", "Code", "Mandatory Depends On"),
        field("read_only_depends_on", "Code", "Read Only Depends On"),
        field("precision", "Data", "Precision"),
        field("max_length", "Int", "Max Length"),
    ];
    web_form_field.fields[0].reqd = true;
    web_form_field.fields[2].options = "Data\nText\nSmall Text\nLong Text\nText Editor\nMarkdown Editor\nHTML Editor\nCode\nInt\nFloat\nCurrency\nPercent\nRating\nCheck\nDate\nDatetime\nTime\nSelect\nAutocomplete\nLink\nDynamic Link\nTable\nAttach\nAttach Image\nImage\nFile\nPassword\nJSON\nBarcode\nPhone\nColor\nDuration\nSection Break\nColumn Break".into();
    web_form_field.fields[2].default = Some(json!("Data"));
    web_form_field.permissions = vec![read_perm("System Manager")];

    let mut notification = DocType::new("Notification", "Core");
    notification.fields = vec![
        field("enabled", "Check", "Enabled"),
        field("channel", "Select", "Channel"),
        field("document_type", "Link", "Document Type"),
        field("event", "Select", "Event"),
        field("value_changed", "Data", "Value Changed"),
        field("condition", "Code", "Condition"),
        field("condition_type", "Select", "Condition Type"),
        field("filters", "Code", "Filters"),
        field("subject", "Data", "Subject"),
        field("message", "Text", "Message"),
        field("message_type", "Select", "Message Type"),
        field("recipients", "Table", "Recipients"),
        field("sender_email", "Data", "Sender Email"),
        field("email_template", "Link", "Email Template"),
        field(
            "send_system_notification",
            "Check",
            "Send System Notification",
        ),
        field("module", "Link", "Module"),
        field("is_standard", "Check", "Is Standard"),
    ];
    notification.fields[0].default = Some(json!(1));
    notification.fields[1].options = "Email\nSlack\nSystem Notification\nSMS".into();
    notification.fields[1].default = Some(json!("Email"));
    notification.fields[2].options = "DocType".into();
    notification.fields[2].reqd = true;
    notification.fields[2].in_list_view = true;
    notification.fields[3].options = "\nNew\nSave\nSubmit\nCancel\nDays After\nDays Before\nMinutes After\nMinutes Before\nValue Change\nMethod\nCustom".into();
    notification.fields[6].options = "Python\nFilters".into();
    notification.fields[6].default = Some(json!("Python"));
    notification.fields[10].options = "Markdown\nHTML\nPlain Text".into();
    notification.fields[11].options = "Notification Recipient".into();
    notification.fields[13].options = "Email Template".into();
    notification.fields[15].options = "Module Def".into();
    notification.permissions = vec![full_perm("System Manager")];

    let mut notification_recipient = DocType::new("Notification Recipient", "Core");
    notification_recipient.istable = true;
    notification_recipient.fields = vec![
        field("cc", "Code", "Cc"),
        field("bcc", "Code", "Bcc"),
        field("condition", "Data", "Condition"),
        field(
            "receiver_by_document_field",
            "Data",
            "Receiver By Document Field",
        ),
        field("receiver_by_role", "Link", "Receiver By Role"),
    ];
    notification_recipient.fields[4].options = "Role".into();
    notification_recipient.permissions = vec![read_perm("System Manager")];

    let mut notification_log = DocType::new("Notification Log", "Core");
    notification_log.fields = vec![
        field("type", "Data", "Type"),
        field("title", "Data", "Title"),
        field("description", "Text", "Description"),
        field("document_type", "Link", "Document Type"),
        field("document_name", "Data", "Document Name"),
        field("for_user", "Link", "For User"),
        field("from_user", "Link", "From User"),
        field("read", "Check", "Read"),
        field("subject", "Data", "Subject"),
        field("email_content", "Text", "Email Content"),
        field("email_header", "Data", "Email Header"),
    ];
    notification_log.fields[0].in_list_view = true;
    notification_log.fields[1].in_list_view = true;
    notification_log.fields[3].options = "DocType".into();
    notification_log.fields[5].options = "User".into();
    notification_log.fields[6].options = "User".into();
    notification_log.permissions = vec![full_perm("System Manager"), read_perm("All")];

    let mut webhook = DocType::new("Webhook", "Core");
    webhook.autoname = "prompt".into();
    webhook.fields = vec![
        field("webhook_doctype", "Data", "Webhook DocType"),
        field("webhook_docevent", "Select", "DocEvent"),
        field("condition", "Data", "Condition"),
        field("request_url", "Data", "Request URL"),
        field("webhook_headers", "Table", "Webhook Headers"),
        field("webhook_data", "Table", "Webhook Data"),
        field("request_structure", "Select", "Request Structure"),
        field("webhook_json", "Code", "Webhook JSON"),
        field("enable_security", "Check", "Enable Security"),
        field("webhook_secret", "Password", "Webhook Secret"),
        field("enabled", "Check", "Enabled"),
        field("request_method", "Select", "Request Method"),
        field("is_dynamic_url", "Check", "Is Dynamic URL"),
        field("timeout", "Int", "Timeout"),
    ];
    webhook.fields[0].reqd = true;
    webhook.fields[0].in_list_view = true;
    webhook.fields[1].options = "after_insert\non_update\non_submit\non_cancel\non_trash\non_update_after_submit\non_change\nworkflow_transition".into();
    webhook.fields[1].default = Some(json!("after_insert"));
    webhook.fields[3].reqd = true;
    webhook.fields[4].options = "Webhook Header".into();
    webhook.fields[5].options = "Webhook Data".into();
    webhook.fields[6].options = "\nForm URL-Encoded\nJSON".into();
    webhook.fields[6].default = Some(json!("JSON"));
    webhook.fields[10].default = Some(json!(1));
    webhook.fields[11].options = "POST\nPUT\nDELETE".into();
    webhook.fields[11].default = Some(json!("POST"));
    webhook.fields[13].default = Some(json!(5));
    webhook.permissions = vec![full_perm("System Manager")];

    let mut webhook_header = DocType::new("Webhook Header", "Core");
    webhook_header.istable = true;
    webhook_header.fields = vec![field("key", "Data", "Key"), field("value", "Data", "Value")];
    webhook_header.permissions = vec![read_perm("System Manager")];

    let mut webhook_data = DocType::new("Webhook Data", "Core");
    webhook_data.istable = true;
    webhook_data.fields = vec![
        field("key", "Data", "Key"),
        field("fieldname", "Data", "Fieldname"),
    ];
    webhook_data.permissions = vec![read_perm("System Manager")];

    let mut email_template = DocType::new("Email Template", "Core");
    email_template.fields = vec![
        field("subject", "Data", "Subject"),
        field("reference_doctype", "Link", "Reference DocType"),
        field("response", "Text", "Response"),
        field("response_html", "Code", "Response HTML"),
        field("use_html", "Check", "Use HTML"),
    ];
    email_template.fields[0].reqd = true;
    email_template.fields[0].in_list_view = true;
    email_template.fields[1].options = "DocType".into();
    email_template.permissions = vec![read_perm("All"), full_perm("System Manager")];

    // Languages + translation dictionary (Frappe core Language/Translation;
    // the Desk loads the dict at boot and resolves strings through __()).
    let mut language = DocType::new("Language", "Core");
    language.autoname = "field:language_code".into();
    language.fields = vec![
        field("language_code", "Data", "Language Code"),
        field("language_name", "Data", "Language Name"),
        field("enabled", "Check", "Enabled"),
    ];
    language.fields[0].reqd = true;
    language.fields[0].unique = true;
    language.fields[0].in_list_view = true;
    language.fields[1].reqd = true;
    language.fields[1].in_list_view = true;
    language.fields[2].default = Some(json!(1));
    language.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut translation = DocType::new("Translation", "Core");
    translation.autoname = "format:TR-{#####}".into();
    translation.allow_rename = false;
    translation.fields = vec![
        field("language", "Link", "Language"),
        field("source_text", "Data", "Source Text"),
        field("translated_text", "Data", "Translated Text"),
        field("context", "Data", "Context"),
        field("source_text_plural", "Data", "Source Text (Plural)"),
        field(
            "translated_text_plural",
            "Long Text",
            "Translated Texts (Plural)",
        ),
    ];
    translation.fields[0].options = "Language".into();
    translation.fields[0].reqd = true;
    translation.fields[0].in_list_view = true;
    translation.fields[1].reqd = true;
    translation.fields[1].in_list_view = true;
    translation.fields[2].reqd = true;
    translation.fields[2].in_list_view = true;
    translation.permissions = vec![read_perm("All"), full_perm("System Manager")];

    let mut communication = DocType::new("Communication", "Core");
    communication.autoname = "format:COMM-{#####}".into();
    communication.allow_rename = false;
    communication.fields = vec![
        field("subject", "Small Text", "Subject"),
        field("communication_medium", "Select", "Medium"),
        field("sender", "Data", "Sender"),
        field("recipients", "Code", "Recipients"),
        field("cc", "Code", "Cc"),
        field("bcc", "Code", "Bcc"),
        field("delivery_status", "Select", "Delivery Status"),
        field("content", "Text Editor", "Content"),
        field("text_content", "Code", "Text Content"),
        field("communication_type", "Select", "Communication Type"),
        field("status", "Select", "Status"),
        field("sent_or_received", "Select", "Sent Or Received"),
        field("communication_date", "Datetime", "Communication Date"),
        field("sender_full_name", "Data", "Sender Full Name"),
        field("reference_doctype", "Link", "Reference DocType"),
        field("reference_name", "Dynamic Link", "Reference Name"),
        field("email_account", "Link", "Email Account"),
        field("in_reply_to", "Link", "In Reply To"),
        field("message_id", "Small Text", "Message ID"),
        field("has_attachment", "Check", "Has Attachment"),
        field("email_template", "Link", "Email Template"),
    ];
    communication.fields[0].in_list_view = true;
    communication.fields[1].options =
        "Email\nChat\nPhone\nSMS\nEvent\nMeeting\nVisit\nOther".into();
    communication.fields[1].default = Some(json!("Email"));
    communication.fields[2].in_list_view = true;
    communication.fields[6].options = "Sent\nBounced\nOpened\nMarked As Spam\nRejected\nDelayed\nSoft-Bounced\nClicked\nRecipient Unsubscribed\nError\nExpired\nSending\nRead\nScheduled".into();
    communication.fields[9].options = "Communication\nAutomated Message".into();
    communication.fields[9].default = Some(json!("Communication"));
    communication.fields[10].options = "Open\nReplied\nClosed\nLinked".into();
    communication.fields[10].default = Some(json!("Open"));
    communication.fields[10].in_list_view = true;
    communication.fields[11].options = "Received\nSent".into();
    communication.fields[11].default = Some(json!("Received"));
    communication.fields[14].options = "DocType".into();
    communication.fields[15].options = "reference_doctype".into();
    communication.fields[16].options = "Email Account".into();
    communication.fields[17].options = "Communication".into();
    communication.fields[20].options = "Email Template".into();
    let mut owner_comm = full_perm("All");
    owner_comm.if_owner = true;
    communication.permissions = vec![full_perm("System Manager"), owner_comm];

    let mut reply_to_address = DocType::new("Reply To Address", "Core");
    reply_to_address.istable = true;
    reply_to_address.fields = vec![
        field("_name", "Data", "Name"),
        field("email", "Data", "Email"),
    ];
    reply_to_address.permissions = vec![full_perm("System Manager")];

    let mut email_account = DocType::new("Email Account", "Core");
    email_account.autoname = "field:email_account_name".into();
    email_account.fields = vec![
        field("email_id", "Data", "Email ID"),
        field("login_id_is_different", "Check", "Login ID Is Different"),
        field("login_id", "Data", "Login ID"),
        field("password", "Password", "Password"),
        field("awaiting_password", "Check", "Awaiting Password"),
        field("email_account_name", "Data", "Account Name"),
        field("enable_outgoing", "Check", "Enable Outgoing"),
        field("smtp_server", "Data", "SMTP Server"),
        field("use_tls", "Check", "Use TLS"),
        field("smtp_port", "Data", "SMTP Port"),
        field("default_outgoing", "Check", "Default Outgoing"),
        field(
            "always_use_account_email_id_as_sender",
            "Check",
            "Always Use Account Email ID As Sender",
        ),
        field(
            "always_use_account_name_as_sender_name",
            "Check",
            "Always Use Account Name As Sender Name",
        ),
        field("no_smtp_authentication", "Check", "No SMTP Authentication"),
        field("add_signature", "Check", "Add Signature"),
        field("signature", "Text Editor", "Signature"),
        field("footer", "Text Editor", "Footer"),
        field("enable_incoming", "Check", "Enable Incoming"),
        field("use_imap", "Check", "Use IMAP"),
        field("email_server", "Data", "Email Server"),
        field("use_ssl", "Check", "Use SSL"),
        field("use_ssl_for_outgoing", "Check", "Use SSL For Outgoing"),
        field("enable_auto_reply", "Check", "Enable Auto Reply"),
        field("auto_reply_message", "Text Editor", "Auto Reply Message"),
        field("track_email_status", "Check", "Track Email Status"),
        field(
            "append_emails_to_sent_folder",
            "Check",
            "Append Emails To Sent Folder",
        ),
        field("append_to", "Link", "Append To"),
        field("auth_method", "Select", "Auth Method"),
        field("always_bcc", "Data", "Always Bcc"),
        field("add_reply_to_header", "Check", "Add Reply To Header"),
        field("reply_to_addresses", "Table", "Reply To Addresses"),
        field("dsn_notify_type", "Select", "DSN Notify Type"),
        field(
            "validate_ssl_certificate",
            "Check",
            "Validate SSL Certificate",
        ),
    ];
    email_account.fields[0].reqd = true;
    email_account.fields[0].unique = true;
    email_account.fields[0].in_list_view = true;
    email_account.fields[5].in_list_view = true;
    email_account.fields[6].default = Some(json!(1));
    email_account.fields[6].in_list_view = true;
    email_account.fields[9].default = Some(json!("587"));
    email_account.fields[10].in_list_view = true;
    email_account.fields[26].options = "DocType".into();
    email_account.fields[27].options = "Basic\nOAuth".into();
    email_account.fields[27].default = Some(json!("Basic"));
    email_account.fields[30].options = "Reply To Address".into();
    email_account.fields[31].options =
        "\nSUCCESS\nFAILURE\nDELAY\nSUCCESS,FAILURE\nSUCCESS,FAILURE,DELAY\nNEVER".into();
    email_account.permissions = vec![full_perm("System Manager")];

    let mut letter_head = DocType::new("Letter Head", "Core");
    letter_head.autoname = "field:letter_head_name".into();
    letter_head.fields = vec![
        field("letter_head_name", "Data", "Letter Head Name"),
        field("source", "Select", "Source"),
        field("content", "Text", "Content"),
        field("footer", "Text", "Footer"),
        field("image", "Data", "Image"),
        field("footer_image", "Data", "Footer Image"),
        field("is_default", "Check", "Is Default"),
        field("disabled", "Check", "Disabled"),
        field("align", "Select", "Align"),
    ];
    letter_head.fields[0].reqd = true;
    letter_head.fields[0].unique = true;
    letter_head.fields[0].in_list_view = true;
    letter_head.fields[1].options = "Image\nHTML".into();
    letter_head.fields[1].default = Some(json!("HTML"));
    letter_head.fields[8].options = "Left\nCenter\nRight".into();
    letter_head.fields[8].default = Some(json!("Left"));
    letter_head.permissions = vec![read_perm("All"), full_perm("System Manager")];

    vec![
        customer,
        item,
        todo,
        invoice_item,
        invoice,
        role,
        has_role,
        role_profile,
        user,
        file,
        server_script,
        patch_log,
        comment,
        tag_link,
        workflow_state,
        workflow_action,
        workflow_doc_state,
        workflow_transition,
        workflow,
        scheduled_job,
        scheduled_job_log,
        rq_job,
        email_queue_recipient,
        email_queue,
        communication,
        language,
        translation,
        activity_log,
        access_log,
        error_log,
        report,
        print_format,
        list_filter,
        user_settings_doc,
        form_tour,
        form_tour_step,
        dynamic_link,
        contact_email,
        contact_phone,
        salutation,
        gender,
        country,
        currency,
        address,
        contact,
        portal_settings,
        portal_menu_item,
        web_page,
        web_page_block,
        website_slideshow,
        website_slideshow_item,
        website_theme,
        client_script,
        assignment_rule,
        assignment_rule_user,
        automation_action,
        automation_flow,
        automation_run_step,
        automation_run,
        automation_trigger_queue,
        google_settings,
        ldap_settings,
        ldap_group_mapping,
        geolocation_settings,
        integration_request,
        slack_webhook_url,
        flow_provider,
        flow_model,
        flow_tool,
        flow_agent_tool,
        flow_agent_sub,
        flow_agent,
        flow_session_message,
        flow_run,
        flow_session,
        flow_trigger,
        flow_settings,
        studio_app,
        studio_page_resource,
        studio_page_variable,
        studio_page,
        studio_component_input,
        studio_component,
        auto_repeat,
        feature_flag,
        document_naming_rule,
        document_naming_rule_condition,
        print_settings,
        custom_field,
        property_setter,
        oauth_client,
        oauth_client_role,
        domain,
        module_def,
        doctype_action,
        doctype_link,
        view_log,
        workspace,
        workspace_shortcut,
        number_card,
        dashboard_chart,
        web_form,
        web_form_field,
        notification,
        notification_recipient,
        notification_log,
        webhook,
        webhook_header,
        webhook_data,
        email_template,
        reply_to_address,
        email_account,
        letter_head,
        user_type,
    ]
}

#[cfg(test)]
mod fk_trigger_tests {
    use super::*;

    // Raw SQL writes that bypass document_service validation must still
    // be stopped by the DB-level FK triggers (INSERT and UPDATE OF).
    #[tokio::test]
    async fn fk_triggers_block_dangling_raw_writes() {
        let db = crate::turso_db::TursoDb::connect(Some(":memory:"))
            .await
            .unwrap();
        let mut parent = DocType::new("FkParent", "Test");
        parent.fields = vec![field("label", "Data", "Label")];
        let mut child = DocType::new("FkChild", "Test");
        let mut link = field("parent_ref", "Link", "Parent Ref");
        link.options = "FkParent".into();
        child.fields = vec![field("title", "Data", "Title"), link];

        let registry = DocTypeRegistry::new();
        registry.insert(parent.clone());
        registry.insert(child.clone());
        parent.ensure_table(&db).await.unwrap();
        child.ensure_table(&db).await.unwrap();
        child.ensure_fk_triggers(&db, &registry).await;

        let conn = db.connection();
        let std_cols =
            "\"creation\", \"modified\", \"modified_by\", \"owner\", \"docstatus\", \"idx\"";
        let std_vals = "'2026-01-01', '2026-01-01', 'Administrator', 'Administrator', 0, 0";
        conn.execute_unprepared(&format!(
            "INSERT INTO \"tabFkParent\" (\"name\", {std_cols}) VALUES ('P1', {std_vals})"
        ))
        .await
        .unwrap();
        // Valid raw reference inserts fine.
        conn.execute_unprepared(&format!(
            "INSERT INTO \"tabFkChild\" (\"name\", \"parent_ref\", {std_cols}) VALUES ('C1', 'P1', {std_vals})"
        ))
        .await
        .unwrap();
        // Dangling raw INSERT aborts at the DB level.
        assert!(
            conn.execute_unprepared(&format!(
                "INSERT INTO \"tabFkChild\" (\"name\", \"parent_ref\", {std_cols}) VALUES ('C2', 'NOPE', {std_vals})"
            ))
            .await
            .is_err()
        );
        // Dangling raw UPDATE aborts too.
        assert!(conn
            .execute_unprepared(
                "UPDATE \"tabFkChild\" SET \"parent_ref\" = 'NOPE' WHERE \"name\" = 'C1'"
            )
            .await
            .is_err());
        // Clearing the reference is allowed.
        conn.execute_unprepared(
            "UPDATE \"tabFkChild\" SET \"parent_ref\" = NULL WHERE \"name\" = 'C1'",
        )
        .await
        .unwrap();
    }
}
