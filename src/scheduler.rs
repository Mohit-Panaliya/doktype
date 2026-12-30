//! Background jobs: interval jobs (`Scheduled Job Type`) and the persistent
//! `RQ Job` queue, both driven by the same tick.
//!
//! Misfires are recorded in `Scheduled Job Log`; queue jobs retry with
//! exponential backoff and keep their last error on the record. Methods are
//! either Server Script API methods (`script.<name>`) or the built-in
//! housekeeping jobs below.

use chrono::{Datelike, Duration as ChronoDuration, NaiveDateTime, Timelike};
use loco_rs::app::AppContext;
use loco_rs::Error;
use serde_json::{json, Value as Json};
use std::str::FromStr;

use crate::doctype::Document;
use crate::error::{EngineError, EngineResult};
use crate::permissions::UserContext;
use crate::{cache, document_service, realtime, scripts, shared};

const DATETIME: &str = "%Y-%m-%d %H:%M:%S";
const JOB_DOCTYPE: &str = "Scheduled Job Type";
const LOG_DOCTYPE: &str = "Scheduled Job Log";
const QUEUE_DOCTYPE: &str = "RQ Job";

/// Spawns the periodic tick: queue every 5 seconds, cron jobs on minute
/// boundaries (the tick checks both; only the queue benefits from the pace).
pub fn spawn(ctx: AppContext) {
    if std::env::var("DOKTYPE_SCHEDULER")
        .map(|v| v.eq_ignore_ascii_case("off"))
        .unwrap_or(false)
    {
        tracing::info!("scheduler disabled by DOKTYPE_SCHEDULER=off");
        return;
    }
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        loop {
            if let Err(err) = poll_queue(&ctx).await {
                tracing::warn!("queue tick failed: {err}");
            }
            if let Err(err) = crate::mail::poll(&ctx).await {
                tracing::warn!("mail tick failed: {err}");
            }
            if let Err(err) = tick(&ctx).await {
                tracing::warn!("scheduler tick failed: {err}");
            }
            if let (Ok(db), Ok(registry)) = (shared::turso_db(&ctx), shared::registry(&ctx)) {
                if let Err(err) =
                    crate::automation_engine::tick_scheduled(&ctx, db.connection(), &registry).await
                {
                    tracing::warn!("automation scheduled tick failed: {err}");
                }
                if let Err(err) =
                    crate::automation_engine::tick_waits(&ctx, db.connection(), &registry).await
                {
                    tracing::warn!("automation wait tick failed: {err}");
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
    });
}

fn system_user() -> UserContext {
    UserContext {
        email: "Administrator".to_string(),
        roles: vec!["Administrator".to_string()],
        is_admin: true,
    }
}

pub async fn tick(ctx: &AppContext) -> Result<(), Error> {
    let db = shared::turso_db(ctx)?;
    let registry = shared::registry(ctx)?;
    let user = system_user();
    let options = document_service::ListOptions {
        limit: 500,
        fields: vec![
            "name".into(),
            "method".into(),
            "cron_format".into(),
            "stopped".into(),
            "next_execution".into(),
        ],
        ..Default::default()
    };
    let (jobs, _) =
        document_service::list(db.connection(), &registry, JOB_DOCTYPE, &user, &options)
            .await
            .map_err(|err| Error::Message(format!("scheduler list: {err}")))?;

    let now = chrono::Utc::now().naive_utc();
    for job in jobs {
        let job = Document::from_value(job);
        let Some(name) = job.name().map(str::to_string) else {
            continue;
        };
        if job.get_i64("stopped").unwrap_or(0) != 0 {
            continue;
        }
        let method = job.get_str("method").unwrap_or("").trim().to_string();
        let expr = job.get_str("cron_format").unwrap_or("").trim().to_string();
        if method.is_empty() || expr.is_empty() {
            continue;
        }
        let parsed = match Cron::from_str(&expr) {
            Ok(cron) => cron,
            Err(err) => {
                tracing::warn!(job = %name, "invalid cron_format '{expr}': {err}");
                continue;
            }
        };
        let next = job
            .get_str("next_execution")
            .and_then(|value| NaiveDateTime::parse_from_str(value, DATETIME).ok());
        let Some(next) = next else {
            // First sight of the job: schedule it without running yet.
            let first = parsed.next_after(now);
            let mut patch = Document::new();
            if let Some(first) = first {
                patch.set("next_execution", first.format(DATETIME).to_string());
            }
            let _ = document_service::update(
                ctx,
                db.connection(),
                &registry,
                JOB_DOCTYPE,
                &name,
                patch,
                &user,
            )
            .await;
            continue;
        };
        if next > now {
            continue;
        }
        if let Err(err) = run_job(ctx, &name, &method, &parsed, now).await {
            tracing::warn!(job = %name, "scheduled job failed: {err}");
        }
    }
    prune_logs(db.connection()).await;
    if let Err(err) = crate::auto_repeat::run_due(ctx, db.connection(), &registry).await {
        tracing::warn!("auto repeat tick failed: {err}");
    }
    Ok(())
}

fn knob(name: &str, default: i64) -> i64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|v| *v >= 0)
        .unwrap_or(default)
}

/// Log retention: finished `RQ Job` rows and `Scheduled Job Log` rows are
/// capped by age and count (they previously grew unboundedly). Only
/// `finished` jobs are pruned, so queued/started work is never lost.
/// Knobs: `DOKTYPE_JOB_RETENTION_DAYS` (default 7), `DOKTYPE_JOB_CAP`
/// (default 1000 finished jobs), `DOKTYPE_JOB_LOG_CAP` (default 2000 logs).
async fn prune_logs(db: &sea_orm_turso::TursoConnection) {
    use sea_orm::{ConnectionTrait, DbBackend, Statement};
    let days = knob("DOKTYPE_JOB_RETENTION_DAYS", 7);
    let job_cap = knob("DOKTYPE_JOB_CAP", 1000);
    let log_cap = knob("DOKTYPE_JOB_LOG_CAP", 2000);
    let cutoff = (chrono::Utc::now() - ChronoDuration::days(days))
        .format(DATETIME)
        .to_string();
    let statements = [
        format!(
            "DELETE FROM \"tabRQ Job\" WHERE \"status\" = 'finished' AND \"creation\" < '{cutoff}'"
        ),
        format!(
            "DELETE FROM \"tabRQ Job\" WHERE \"status\" = 'finished' AND \"name\" NOT IN (SELECT \"name\" FROM \"tabRQ Job\" WHERE \"status\" = 'finished' ORDER BY \"creation\" DESC LIMIT {job_cap})"
        ),
        format!("DELETE FROM \"tabScheduled Job Log\" WHERE \"creation\" < '{cutoff}'"),
        format!(
            "DELETE FROM \"tabScheduled Job Log\" WHERE \"name\" NOT IN (SELECT \"name\" FROM \"tabScheduled Job Log\" ORDER BY \"creation\" DESC LIMIT {log_cap})"
        ),
    ];
    for sql in statements {
        if let Err(err) = db
            .execute_raw(Statement::from_string(DbBackend::Sqlite, sql))
            .await
        {
            tracing::warn!("log retention failed: {err}");
        }
    }
}

async fn run_job(
    ctx: &AppContext,
    name: &str,
    method: &str,
    cron: &Cron,
    now: NaiveDateTime,
) -> EngineResult<Json> {
    let db = shared::turso_db(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let registry = shared::registry(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let user = system_user();

    let (status, details) = match execute(ctx, method, json!({})).await {
        Ok(value) => ("Success".to_string(), summarize(&value)),
        Err(err) => ("Error".to_string(), err),
    };

    let mut log = Document::new();
    log.set("scheduled_job_type", name.to_string());
    log.set("status", status.clone());
    log.set("details", details.clone());
    let _ =
        document_service::create(ctx, db.connection(), &registry, LOG_DOCTYPE, log, &user).await;

    let next = cron
        .next_after(now)
        .map(|value| value.format(DATETIME).to_string())
        .unwrap_or_default();
    let mut patch = Document::new();
    patch.set("last_execution", now.format(DATETIME).to_string());
    if !next.is_empty() {
        patch.set("next_execution", next.clone());
    }
    let updated = document_service::update(
        ctx,
        db.connection(),
        &registry,
        JOB_DOCTYPE,
        name,
        patch,
        &user,
    )
    .await;

    cache::touch(ctx, JOB_DOCTYPE, name);
    match &updated {
        Ok(doc) => realtime::publish(ctx, "update", JOB_DOCTYPE, name, Some(&doc.as_json())),
        Err(_) => realtime::publish(ctx, "update", JOB_DOCTYPE, name, None),
    }

    Ok(json!({
        "scheduled_job_type": name,
        "status": status,
        "details": details,
        "last_execution": now.format(DATETIME).to_string(),
        "next_execution": next,
    }))
}

async fn execute(ctx: &AppContext, method: &str, args: Json) -> Result<Json, String> {
    if let Some(name) = method.strip_prefix("script.") {
        return scripts::run_method(ctx, name, args).map_err(|err| err.to_string());
    }
    match method {
        "doktype.cache.clear" => {
            let cleared = cache::clear(ctx);
            Ok(json!({ "cleared": cleared }))
        }
        "doktype.db.checkpoint" => {
            let db = shared::turso_db(ctx).map_err(|err| err.to_string())?;
            db.cacheflush()
                .await
                .map_err(|err| format!("checkpoint failed: {err}"))?;
            Ok(json!({ "checkpoint": "ok" }))
        }
        "doktype.db.backup" => {
            // Scheduled backup (bench parity): snapshot into
            // $DOKTYPE_BACKUP_DIR (default ./backups) with the usual
            // encryption-key behaviour; unique timestamped filename.
            let dir = std::env::var("DOKTYPE_BACKUP_DIR")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "backups".to_string());
            std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
            let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S").to_string();
            let mut dest = std::path::PathBuf::from(&dir).join(format!("doktype-{stamp}.db"));
            let mut suffix = 1;
            while dest.exists() {
                suffix += 1;
                dest = std::path::PathBuf::from(&dir)
                    .join(format!("doktype-{stamp}-{suffix}.db"));
            }
            let outcome = crate::tasks::db_maintenance::backup_to(ctx, &dest)
                .await
                .map_err(|err| err.to_string())?;
            Ok(json!({
                "backup": outcome.path.display().to_string(),
                "bytes": outcome.bytes,
                "encrypted": outcome.encrypted,
            }))
        }
        "." | "" => Err("method is empty".to_string()),
        _ => Err(format!(
            "Unsupported job method '{method}' (use script.<name>, doktype.cache.clear, doktype.db.checkpoint or doktype.db.backup)"
        )),
    }
}

fn summarize(value: &Json) -> String {
    let text = value.to_string();
    if text.chars().count() > 2000 {
        let mut short: String = text.chars().take(2000).collect();
        short.push('…');
        short
    } else {
        text
    }
}

/// Runs a job immediately, as the scheduler would. Used by the `Run Now`
/// Desk button and `doktype.scheduler.run_job`.
pub async fn run_named(ctx: &AppContext, name: &str) -> EngineResult<Json> {
    let db = shared::turso_db(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let registry = shared::registry(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let user = system_user();
    let doc = document_service::get(db.connection(), &registry, JOB_DOCTYPE, name, &user).await?;
    let method = doc
        .get_str("method")
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| EngineError::Validation("Scheduled Job Type has no method".into()))?
        .to_string();
    let expr = doc.get_str("cron_format").unwrap_or("").trim().to_string();
    if expr.is_empty() {
        return Err(EngineError::Validation(
            "Scheduled Job Type has no cron_format".into(),
        ));
    }
    let cron = Cron::from_str(&expr)
        .map_err(|err| EngineError::Validation(format!("invalid cron_format: {err}")))?;
    run_job(ctx, name, &method, &cron, chrono::Utc::now().naive_utc()).await
}

/// Enqueue a persistent job. `args` is stored as JSON and passed to
/// `script.<name>` methods; other methods ignore it.
pub async fn enqueue(
    ctx: &AppContext,
    method: &str,
    args: Json,
    max_retries: i64,
    delay_secs: i64,
) -> EngineResult<Json> {
    enqueue_in(ctx, method, args, max_retries, delay_secs, "default").await
}

/// Enqueue into a lane: `short`, `default` or `long` (Frappe queue names).
/// A deployment can run several doktype processes, each draining a subset
/// with DOKTYPE_QUEUE_LANES, so latency-sensitive work is not stuck behind
/// long jobs.
#[allow(clippy::too_many_arguments)]
pub async fn enqueue_in(
    ctx: &AppContext,
    method: &str,
    args: Json,
    max_retries: i64,
    delay_secs: i64,
    queue: &str,
) -> EngineResult<Json> {
    let db = shared::turso_db(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let registry = shared::registry(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let user = system_user();
    let queue = match queue {
        "short" | "long" => queue,
        _ => "default",
    };
    let mut doc = Document::new();
    doc.set("method", method.to_string());
    doc.set("args", args.to_string());
    doc.set("status", "queued");
    doc.set("queue", queue.to_string());
    doc.set("retry_count", 0);
    doc.set("max_retries", max_retries.clamp(0, 10));
    doc.set(
        "next_run",
        (chrono::Utc::now().naive_utc() + ChronoDuration::seconds(delay_secs.max(0)))
            .format(DATETIME)
            .to_string(),
    );
    let created =
        document_service::create(ctx, db.connection(), &registry, QUEUE_DOCTYPE, doc, &user)
            .await?;
    let name = created.name().unwrap_or_default().to_string();
    cache::touch(ctx, QUEUE_DOCTYPE, &name);
    realtime::publish(
        ctx,
        "create",
        QUEUE_DOCTYPE,
        &name,
        Some(&created.as_json()),
    );
    Ok(created.as_json())
}

async fn poll_queue(ctx: &AppContext) -> Result<(), Error> {
    let db = shared::turso_db(ctx)?;
    let registry = shared::registry(ctx)?;
    let options = document_service::ListOptions {
        limit: 50,
        order_by: "next_run asc".into(),
        fields: vec![
            "name".into(),
            "method".into(),
            "status".into(),
            "next_run".into(),
            "queue".into(),
        ],
        filters: json!([["status", "in", ["queued", "started"]]]),
        ..Default::default()
    };
    let (jobs, _) = document_service::list(
        db.connection(),
        &registry,
        QUEUE_DOCTYPE,
        &system_user(),
        &options,
    )
    .await
    .map_err(|err| Error::Message(format!("queue list: {err}")))?;
    // Lane separation: this process drains DOKTYPE_QUEUE_LANES (default all).
    // Within a poll, short-lane work runs before default, then long.
    let lanes: Vec<String> = std::env::var("DOKTYPE_QUEUE_LANES")
        .map(|raw| {
            raw.split(',')
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_else(|_| {
            vec![
                "short".to_string(),
                "default".to_string(),
                "long".to_string(),
            ]
        });
    fn lane_rank(queue: &str) -> u8 {
        match queue {
            "short" => 0,
            "long" => 2,
            _ => 1,
        }
    }
    let mut jobs: Vec<Document> = jobs
        .into_iter()
        .map(Document::from_value)
        .filter(|job| {
            let lane = job.get_str("queue").unwrap_or("default");
            lanes.iter().any(|l| l == lane)
        })
        .collect();
    jobs.sort_by_key(|job| {
        (
            lane_rank(job.get_str("queue").unwrap_or("default")),
            job.get_str("next_run").unwrap_or("").to_string(),
        )
    });
    let now = chrono::Utc::now().naive_utc();
    for job in jobs {
        let Some(name) = job.name().map(str::to_string) else {
            continue;
        };
        let due = job
            .get_str("next_run")
            .and_then(|value| NaiveDateTime::parse_from_str(value, DATETIME).ok())
            .map(|next| next <= now)
            .unwrap_or(true);
        if !due {
            continue;
        }
        if let Err(err) = process_job(ctx, &name).await {
            tracing::warn!(job = %name, "queue job failed: {err}");
        }
    }
    Ok(())
}

/// Runs a queued job immediately (Desk `Run Now` / `doktype.queue.run_job`).
pub async fn run_queued(ctx: &AppContext, name: &str) -> EngineResult<Json> {
    process_job(ctx, name).await
}

async fn process_job(ctx: &AppContext, name: &str) -> EngineResult<Json> {
    let db = shared::turso_db(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let registry = shared::registry(ctx).map_err(|err| EngineError::Validation(err.to_string()))?;
    let user = system_user();
    let job = document_service::get(db.connection(), &registry, QUEUE_DOCTYPE, name, &user).await?;
    if matches!(job.get_str("status"), Some("finished")) {
        return Ok(json!({ "job": name, "status": "finished", "result": job.get_str("result") }));
    }
    let method = job
        .get_str("method")
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| EngineError::Validation("RQ Job has no method".into()))?
        .to_string();
    let args = job
        .get_str("args")
        .filter(|value| !value.trim().is_empty())
        .and_then(|value| Json::from_str(value).ok())
        .unwrap_or_else(|| json!({}));
    let retries = job.get_i64("retry_count").unwrap_or(0);
    let max_retries = job.get_i64("max_retries").unwrap_or(3).clamp(0, 10);
    let now = chrono::Utc::now().naive_utc();

    let mut started = Document::new();
    started.set("status", "started");
    let _ = document_service::update(
        ctx,
        db.connection(),
        &registry,
        QUEUE_DOCTYPE,
        name,
        started,
        &user,
    )
    .await;

    let outcome = execute(ctx, &method, args.clone()).await;

    let mut patch = Document::new();
    patch.set("next_run", "");
    let (status, result, error) = match outcome {
        Ok(value) => {
            patch.set("status", "finished");
            patch.set("last_error", "");
            patch.set("result", summarize(&value));
            ("finished".to_string(), Some(value), None)
        }
        Err(err) => {
            let attempt = retries + 1;
            patch.set("retry_count", attempt);
            patch.set("last_error", summarize(&Json::String(err.clone())));
            if attempt < max_retries {
                let backoff = 15 * 2_i64.pow((attempt - 1).max(0) as u32);
                patch.set("status", "queued");
                patch.set(
                    "next_run",
                    (now + ChronoDuration::seconds(backoff.min(3600)))
                        .format(DATETIME)
                        .to_string(),
                );
                ("queued".to_string(), None, Some(err))
            } else {
                patch.set("status", "failed");
                ("failed".to_string(), None, Some(err))
            }
        }
    };
    let updated = document_service::update(
        ctx,
        db.connection(),
        &registry,
        QUEUE_DOCTYPE,
        name,
        patch,
        &user,
    )
    .await?;
    cache::touch(ctx, QUEUE_DOCTYPE, name);
    realtime::publish(ctx, "update", QUEUE_DOCTYPE, name, Some(&updated.as_json()));

    Ok(json!({
        "job": name,
        "method": method,
        "status": status,
        "retry_count": updated.get_i64("retry_count").unwrap_or(0),
        "next_run": updated.get_str("next_run").unwrap_or(""),
        "result": result,
        "error": error,
    }))
}

/// Minimal 5-field cron (minute hour day-of-month month day-of-week).
/// Supports `*`, numbers, ranges, lists and `/step`; day-of-week 0 or 7 is
/// Sunday. When both day fields are restricted the standard OR applies.
#[derive(Debug, Clone)]
pub struct Cron {
    minutes: [bool; 60],
    hours: [bool; 24],
    doms: [bool; 32],
    months: [bool; 13],
    dows: [bool; 7],
    dom_restricted: bool,
    dow_restricted: bool,
}

impl Cron {
    pub fn matches(&self, at: NaiveDateTime) -> bool {
        if !self.minutes[at.minute() as usize]
            || !self.hours[at.hour() as usize]
            || !self.months[at.month() as usize]
        {
            return false;
        }
        let dom = self.doms[at.day() as usize];
        let dow = self.dows[at.weekday().num_days_from_sunday() as usize];
        if self.dom_restricted && self.dow_restricted {
            dom || dow
        } else if self.dom_restricted {
            dom
        } else if self.dow_restricted {
            dow
        } else {
            true
        }
    }

    /// Next matching minute strictly after `from` (capped at ~2 years).
    pub fn next_after(&self, from: NaiveDateTime) -> Option<NaiveDateTime> {
        let start = (from + ChronoDuration::minutes(1))
            .with_second(0)?
            .with_nanosecond(0)?;
        let limit = start + ChronoDuration::days(366 * 2);
        let mut at = start;
        while at <= limit {
            if self.matches(at) {
                return Some(at);
            }
            at += ChronoDuration::minutes(1);
        }
        None
    }
}

impl FromStr for Cron {
    type Err = String;

    fn from_str(expr: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> = expr.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(format!("expected 5 fields, got {}", parts.len()));
        }
        let mut cron = Cron {
            minutes: [false; 60],
            hours: [false; 24],
            doms: [false; 32],
            months: [false; 13],
            dows: [false; 7],
            dom_restricted: false,
            dow_restricted: false,
        };
        fill_field(parts[0], 0, 59, &mut cron.minutes)?;
        fill_field(parts[1], 0, 23, &mut cron.hours)?;
        fill_field(parts[2], 1, 31, &mut cron.doms)?;
        fill_field(parts[3], 1, 12, &mut cron.months)?;
        let mut dows = [false; 8];
        fill_field(parts[4], 0, 7, &mut dows)?;
        for day in 0..7 {
            cron.dows[day] = dows[day] || dows[7];
        }
        cron.dom_restricted = parts[2] != "*";
        cron.dow_restricted = parts[4] != "*";
        Ok(cron)
    }
}

fn fill_field(part: &str, min: u32, max: u32, out: &mut [bool]) -> Result<(), String> {
    for item in part.split(',') {
        let item = item.trim();
        if item.is_empty() {
            return Err(format!("empty value in '{part}'"));
        }
        let (base, step) = match item.split_once('/') {
            Some((base, step)) => {
                let step: u32 = step.parse().map_err(|_| format!("bad step '{step}'"))?;
                if step == 0 {
                    return Err("step cannot be zero".to_string());
                }
                (base, step)
            }
            None => (item, 1),
        };
        let (start, end) = if base == "*" {
            (min, max)
        } else if let Some((a, b)) = base.split_once('-') {
            (
                a.parse::<u32>().map_err(|_| format!("bad value '{a}'"))?,
                b.parse::<u32>().map_err(|_| format!("bad value '{b}'"))?,
            )
        } else {
            let value: u32 = base.parse().map_err(|_| format!("bad value '{base}'"))?;
            (value, value)
        };
        if start < min || end > max || start > end {
            return Err(format!("'{item}' out of range {min}-{max}"));
        }
        let mut value = start;
        while value <= end {
            out[value as usize] = true;
            value += step;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap()
            .and_hms_opt(h, mi, 0)
            .unwrap()
    }

    #[test]
    fn every_minute() {
        let cron = Cron::from_str("* * * * *").unwrap();
        let base = at(2026, 12, 2, 10, 30);
        assert!(cron.matches(base));
        assert_eq!(cron.next_after(base).unwrap(), at(2026, 12, 2, 10, 31));
    }

    #[test]
    fn step_and_ranges() {
        let cron = Cron::from_str("*/15 9-17 * * 1-5").unwrap();
        assert!(cron.matches(at(2026, 12, 2, 9, 0))); // Wednesday
        assert!(cron.matches(at(2026, 12, 2, 17, 45)));
        assert!(!cron.matches(at(2026, 12, 2, 8, 0)));
        assert!(!cron.matches(at(2026, 12, 6, 9, 0))); // Sunday
        assert_eq!(
            cron.next_after(at(2026, 12, 2, 9, 14)).unwrap(),
            at(2026, 12, 2, 9, 15)
        );
    }

    #[test]
    fn sunday_alias() {
        let cron = Cron::from_str("0 12 * * 7").unwrap();
        assert!(cron.matches(at(2026, 12, 6, 12, 0)));
    }

    #[test]
    fn dom_or_dow() {
        let cron = Cron::from_str("0 0 1 * 1").unwrap();
        // The 1st of the month OR any Monday.
        assert!(cron.matches(at(2026, 12, 1, 0, 0)));
        assert!(cron.matches(at(2026, 12, 7, 0, 0))); // Monday
        assert!(!cron.matches(at(2026, 12, 8, 0, 0)));
    }

    #[test]
    fn rejects_bad_expressions() {
        assert!(Cron::from_str("* * *").is_err());
        assert!(Cron::from_str("61 * * * *").is_err());
        assert!(Cron::from_str("*/0 * * * *").is_err());
        assert!(Cron::from_str("5-1 * * * *").is_err());
    }
}
