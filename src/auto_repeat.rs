//! Auto Repeat (Frappe `automation/doctype/auto_repeat`): recurring copies
//! of a reference document, driven by the scheduler tick.
//!
//! v1 scope, deliberately documented: no email notifications, assignees,
//! print formats or weekday/last-day monthly options; the schedule date
//! advances by frequency (repeat_on_day honoured for month-based
//! frequencies) skipping past dates, and rules whose end date passed become
//! Completed. Conditions run like Frappe's: the copy is inserted as the
//! system user with the reference document's values.

use chrono::{Datelike, Months, NaiveDate};
use loco_rs::app::AppContext;
use sea_orm_turso::TursoConnection;
use serde_json::{json, Value as Json};

use crate::doctype::{DocType, DocTypeRegistry, Document};
use crate::document_service::{self, ListOptions};
use crate::error::{EngineError, EngineResult};
use crate::permissions::UserContext;

fn system_user() -> UserContext {
    UserContext::new("Administrator", vec!["System Manager".to_string()])
}

fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

fn parse_date(value: Option<&str>) -> Option<NaiveDate> {
    let text = value?.trim();
    if text.len() < 10 {
        return None;
    }
    NaiveDate::parse_from_str(&text[..10], "%Y-%m-%d").ok()
}

const DAY_FREQ: &[(&str, u32)] = &[("Daily", 1), ("Weekly", 7), ("Fortnightly", 14)];
const MONTH_FREQ: &[(&str, u32)] = &[
    ("Monthly", 1),
    ("Quarterly", 3),
    ("Half-yearly", 6),
    ("Yearly", 12),
];

/// Next schedule date after `current`, skipping dates before today (Frappe
/// `get_next_schedule_date`): day frequencies add days; month frequencies
/// add months from the current date, honoring `repeat_on_day`.
fn next_schedule_date(current: NaiveDate, frequency: &str, repeat_on_day: i64) -> NaiveDate {
    let mut next = current;
    let floor = today();
    loop {
        if let Some((_, days)) = DAY_FREQ.iter().find(|(f, _)| *f == frequency) {
            next += chrono::Duration::days(i64::from(*days));
        } else if let Some((_, months)) = MONTH_FREQ.iter().find(|(f, _)| *f == frequency) {
            next = next
                .checked_add_months(Months::new(*months))
                .unwrap_or(next);
            if repeat_on_day > 0 {
                let day = repeat_on_day.min(i64::from(last_day(next.month(), next.year()))) as u32;
                next = NaiveDate::from_ymd_opt(next.year(), next.month(), day).unwrap_or(next);
            }
        } else {
            // Unknown frequency: daily keeps the scheduler moving.
            next += chrono::Duration::days(1);
        }
        if next >= floor {
            return next;
        }
    }
}

fn last_day(month: u32, year: i32) -> u32 {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(ny, nm, 1)
        .and_then(|d| d.pred_opt())
        .map(|d| d.day())
        .unwrap_or(28)
}

/// Validation for an Auto Repeat save (Frappe validate_reference_doctype):
/// the reference DocType must opt into `allow_auto_repeat`.
pub fn validate(registry: &DocTypeRegistry, dt: &DocType, doc: &Document) -> EngineResult<()> {
    if !dt.name.eq_ignore_ascii_case("Auto Repeat") {
        return Ok(());
    }
    let Some(reference) = doc
        .get_str("reference_doctype")
        .filter(|r| !r.trim().is_empty())
    else {
        return Ok(());
    };
    let ref_dt = registry
        .get(reference)
        .ok_or_else(|| EngineError::Validation(format!("Could not find DocType: {reference}")))?;
    if !ref_dt.allow_auto_repeat {
        return Err(EngineError::Validation(format!(
            "Enable Allow Auto Repeat for the doctype {reference}"
        )));
    }
    Ok(())
}

/// Scheduler pass: every Active rule whose next schedule date is due creates
/// its repeated document(s), then advances the date or completes the rule.
pub async fn run_due(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
) -> EngineResult<()> {
    if registry.get("Auto Repeat").is_none() {
        return Ok(());
    }
    let admin = system_user();
    let options = ListOptions {
        limit: 20,
        order_by: "next_schedule_date asc".to_string(),
        fields: vec!["name".to_string()],
        filters: json!([["disabled", "=", 0], ["status", "=", "Active"],]),
        ..Default::default()
    };
    let (rules, _) = document_service::list(db, registry, "Auto Repeat", &admin, &options).await?;
    let today = today();
    for row in rules {
        let Some(rule_name) = row.get("name").and_then(Json::as_str) else {
            continue;
        };
        let Ok(mut rule) =
            document_service::get(db, registry, "Auto Repeat", rule_name, &admin).await
        else {
            continue;
        };
        let Some(next) = parse_date(rule.get_str("next_schedule_date")) else {
            continue;
        };
        if next > today {
            continue;
        }
        let end = parse_date(rule.get_str("end_date"));
        if let Some(end) = end {
            if end < next {
                set_status(ctx, db, registry, rule_name, "Completed", &admin).await?;
                continue;
            }
        }
        if let Err(err) = create_repeated(ctx, db, registry, &rule, &admin).await {
            tracing::warn!(rule = rule_name, "auto repeat failed: {err}");
            continue;
        }
        let frequency = rule.get_str("frequency").unwrap_or("Daily").to_string();
        let repeat_on_day = rule.get_i64("repeat_on_day").unwrap_or(0);
        let advanced = next_schedule_date(next, &frequency, repeat_on_day);
        let mut patch = Document::new();
        patch.set(
            "next_schedule_date",
            json!(advanced.format("%Y-%m-%d").to_string()),
        );
        if let Some(end) = end {
            if advanced > end {
                patch.set("status", json!("Completed"));
                rule.set("status", json!("Completed"));
            }
        }
        let _ =
            document_service::update(ctx, db, registry, "Auto Repeat", rule_name, patch, &admin)
                .await;
    }
    Ok(())
}

async fn set_status(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    name: &str,
    status: &str,
    admin: &UserContext,
) -> EngineResult<()> {
    let mut patch = Document::new();
    patch.set("status", json!(status));
    document_service::update(ctx, db, registry, "Auto Repeat", name, patch, admin).await?;
    Ok(())
}

/// Frappe `make_new_document`: copy the reference document, reset the
/// system bookkeeping fields, keep it a draft (then submit when the rule
/// says so), and stamp `auto_repeat` when the DocType has that field.
async fn create_repeated(
    ctx: &AppContext,
    db: &TursoConnection,
    registry: &DocTypeRegistry,
    rule: &Document,
    admin: &UserContext,
) -> EngineResult<()> {
    let reference_doctype = rule.get_str("reference_doctype").unwrap_or("").trim();
    let reference_document = rule.get_str("reference_document").unwrap_or("").trim();
    let rule_name = rule.get_str("name").unwrap_or("");
    if reference_doctype.is_empty() || reference_document.is_empty() {
        return Err(EngineError::Validation(
            "Auto Repeat needs a reference DocType and document".to_string(),
        ));
    }
    let source =
        document_service::get(db, registry, reference_doctype, reference_document, admin).await?;
    let mut copy = source.as_json();
    let Some(map) = copy.as_object_mut() else {
        return Ok(());
    };
    for key in [
        "name",
        "owner",
        "creation",
        "modified",
        "modified_by",
        "docstatus",
        "idx",
        "amended_from",
        "_seen",
        "_assign",
        "_liked_by",
        "_comments",
        "_user_tags",
        "localname",
    ] {
        map.remove(key);
    }
    map.insert("docstatus".to_string(), json!(0));
    let meta = document_service::meta(registry, reference_doctype)?;
    if meta.field("auto_repeat").is_some() {
        map.insert("auto_repeat".to_string(), json!(rule_name));
    }
    let created = document_service::create(
        ctx,
        db,
        registry,
        reference_doctype,
        Document::from_value(Json::Object(map.clone())),
        admin,
    )
    .await?;
    if rule.get_i64("submit_on_creation").unwrap_or(0) != 0 && meta.is_submittable {
        if let Some(name) = created.name() {
            document_service::submit(ctx, db, registry, reference_doctype, name, admin).await?;
        }
    }
    Ok(())
}
