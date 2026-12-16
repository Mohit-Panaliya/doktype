use std::collections::HashSet;

use sea_orm_turso::TursoConnection;
use serde_json::{json, Value as JsonValue};

use crate::{
    doctype::SharedRegistry,
    document_service::{self, ListOptions},
    error::EngineError,
    permissions::{self, UserContext},
};

const MAX_DOCTYPES: usize = 100;
const MAX_FIELDS: usize = 6;
const MAX_LIMIT: i64 = 50;
const HITS_PER_QUERY: i64 = 5;

/// Frappe's `frappe.utils.global_search.search`: substring match across every
/// readable DocType, searching `name`, the title field, and fields flagged
/// `in_global_search`.
pub async fn global(
    db: &TursoConnection,
    registry: &SharedRegistry,
    user: &UserContext,
    text: &str,
    start: i64,
    limit: i64,
) -> Result<JsonValue, EngineError> {
    let needle = text.trim();
    if needle.is_empty() {
        return Ok(json!([]));
    }
    let start = start.max(0);
    let limit = limit.clamp(1, MAX_LIMIT);
    let like = format!("%{needle}%");

    let mut hits: Vec<JsonValue> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    'outer: for dt in registry.list().into_iter().take(MAX_DOCTYPES) {
        // Frappe `read_only` ("User Cannot Search") DocTypes are excluded
        // from global search.
        let cannot_search = dt
            .extra
            .get("read_only")
            .and_then(|v| v.as_bool().or_else(|| v.as_i64().map(|n| n != 0)))
            .unwrap_or(false);
        if dt.istable || dt.issingle || cannot_search || !permissions::can_read(&dt, user) {
            continue;
        }
        let title = dt.title_field().to_string();
        let mut search_fields: Vec<String> = dt
            .fields
            .iter()
            .filter(|f| f.in_global_search && !f.is_table() && !f.is_layout())
            .map(|f| f.fieldname.clone())
            .collect();
        if !search_fields.iter().any(|f| f == &title) {
            search_fields.push(title.clone());
        }
        for raw in dt.search_fields.split(',') {
            let f = raw.trim();
            if !f.is_empty() && !search_fields.iter().any(|x| x == f) {
                search_fields.push(f.to_string());
            }
        }
        // `name` itself is searchable only with show_name_in_global_search
        // (Frappe default off); the title field above still searches.
        if dt.show_name_in_global_search && !search_fields.iter().any(|f| f == "name") {
            search_fields.push("name".to_string());
        }
        search_fields.truncate(MAX_FIELDS);

        for field in &search_fields {
            let options = ListOptions {
                limit: HITS_PER_QUERY,
                order_by: "modified desc".to_string(),
                fields: if title == "name" {
                    vec!["name".to_string(), "modified".to_string()]
                } else {
                    vec!["name".to_string(), "modified".to_string(), title.clone()]
                },
                filters: json!([[field, "like", like]]),
                ..Default::default()
            };
            let docs = match document_service::list(db, registry, &dt.name, user, &options).await {
                Ok((docs, _)) => docs,
                Err(EngineError::Permission(_)) => break,
                Err(err) => return Err(err),
            };
            for doc in docs {
                let name = doc
                    .get("name")
                    .and_then(JsonValue::as_str)
                    .unwrap_or_default()
                    .to_string();
                if name.is_empty() || !seen.insert((dt.name.clone(), name.clone())) {
                    continue;
                }
                let content = doc
                    .get(&title)
                    .and_then(JsonValue::as_str)
                    .filter(|value| !value.is_empty())
                    .unwrap_or(&name)
                    .to_string();
                hits.push(json!({
                    "doctype": dt.name,
                    "name": name,
                    "title": content,
                    "content": content,
                    "modified": doc.get("modified").cloned().unwrap_or(JsonValue::Null),
                }));
                if hits.len() as i64 >= start + limit {
                    break 'outer;
                }
            }
        }
    }

    hits.sort_by(|a, b| {
        let left = a.get("modified").and_then(JsonValue::as_str).unwrap_or("");
        let right = b.get("modified").and_then(JsonValue::as_str).unwrap_or("");
        right.cmp(left)
    });
    let page: Vec<JsonValue> = hits
        .into_iter()
        .skip(start as usize)
        .take(limit as usize)
        .collect();
    Ok(json!(page))
}
