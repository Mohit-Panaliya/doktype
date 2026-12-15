//! In-process TTL cache with doctype/docname tags. Exposed through
//! `frappe.cache.*` methods and invalidated automatically whenever a document
//! is written, mirroring Frappe's "flush keys for this doctype" behaviour.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use loco_rs::prelude::*;
use serde_json::{json, Value as Json};

const DEFAULT_MAX_ENTRIES: usize = 4096;

fn max_entries() -> usize {
    static LIMIT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("DOKTYPE_CACHE_ENTRIES")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|&limit| limit > 0)
            .unwrap_or(DEFAULT_MAX_ENTRIES)
    })
}

struct Entry {
    value: Json,
    expires: Option<Instant>,
    inserted: Instant,
    tags: Vec<String>,
}

#[derive(Default)]
struct Inner {
    entries: HashMap<String, Entry>,
    hits: u64,
    misses: u64,
    sets: u64,
    deletes: u64,
    evictions: u64,
    invalidations: u64,
}

#[derive(Default)]
pub struct Cache {
    inner: Mutex<Inner>,
}

pub fn store(ctx: &AppContext) -> Arc<Cache> {
    match ctx.shared_store.get::<Arc<Cache>>() {
        Some(cache) => cache,
        None => {
            let cache = Arc::new(Cache::default());
            ctx.shared_store.insert(cache.clone());
            cache
        }
    }
}

fn namespaced(email: &str, key: &str) -> String {
    format!("{}:{}", email.to_lowercase(), key)
}

impl Cache {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn get_raw(&self, key: &str) -> Option<Json> {
        let mut inner = self.lock();
        let expired = match inner.entries.get(key) {
            Some(entry) => entry
                .expires
                .map(|deadline| deadline <= Instant::now())
                .unwrap_or(false),
            None => {
                inner.misses += 1;
                return None;
            }
        };
        if expired {
            inner.entries.remove(key);
            inner.misses += 1;
            return None;
        }
        inner.hits += 1;
        inner.entries.get(key).map(|entry| entry.value.clone())
    }

    fn set_raw(&self, key: String, value: Json, ttl: Option<Duration>, tags: Vec<String>) {
        let mut inner = self.lock();
        if inner.entries.len() >= max_entries() {
            if let Some(oldest) = inner
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.inserted)
                .map(|(key, _)| key.clone())
            {
                inner.entries.remove(&oldest);
                inner.evictions += 1;
            }
        }
        let now = Instant::now();
        inner.entries.insert(
            key,
            Entry {
                value,
                expires: ttl.map(|ttl| now + ttl),
                inserted: now,
                tags,
            },
        );
        inner.sets += 1;
    }

    fn delete_raw(&self, key: &str) -> bool {
        let mut inner = self.lock();
        let removed = inner.entries.remove(key).is_some();
        if removed {
            inner.deletes += 1;
        }
        removed
    }

    fn clear_raw(&self) -> usize {
        let mut inner = self.lock();
        let count = inner.entries.len();
        inner.entries.clear();
        inner.deletes += count as u64;
        count
    }

    /// Drop entries tagged with this doctype (and, when `name` is given, the
    /// docname tag). Called after every successful write.
    fn invalidate_tags(&self, tags: &[String]) -> usize {
        let mut inner = self.lock();
        let doomed: Vec<String> = inner
            .entries
            .iter()
            .filter(|(_, entry)| entry.tags.iter().any(|tag| tags.contains(tag)))
            .map(|(key, _)| key.clone())
            .collect();
        for key in &doomed {
            inner.entries.remove(key);
        }
        inner.invalidations += doomed.len() as u64;
        doomed.len()
    }

    fn stats_raw(&self) -> Json {
        let inner = self.lock();
        let now = Instant::now();
        let expired = inner
            .entries
            .values()
            .filter(|entry| {
                entry
                    .expires
                    .map(|deadline| deadline <= now)
                    .unwrap_or(false)
            })
            .count();
        json!({
            "entries": inner.entries.len(),
            "expired": expired,
            "hits": inner.hits,
            "misses": inner.misses,
            "sets": inner.sets,
            "deletes": inner.deletes,
            "evictions": inner.evictions,
            "invalidations": inner.invalidations,
            "max_entries": max_entries(),
            "ttl_supported": true,
        })
    }
}

pub fn get(ctx: &AppContext, email: &str, key: &str) -> Option<Json> {
    store(ctx).get_raw(&namespaced(email, key))
}

pub fn set(
    ctx: &AppContext,
    email: &str,
    key: &str,
    value: Json,
    ttl: Option<Duration>,
    tags: Vec<String>,
) {
    store(ctx).set_raw(namespaced(email, key), value, ttl, tags);
}

pub fn delete(ctx: &AppContext, email: &str, key: &str) -> bool {
    store(ctx).delete_raw(&namespaced(email, key))
}

pub fn clear(ctx: &AppContext) -> usize {
    store(ctx).clear_raw()
}

pub fn stats(ctx: &AppContext) -> Json {
    store(ctx).stats_raw()
}

/// Invalidate everything cached against a doctype (Frappe flushes the whole
/// doctype namespace on any write). `name` narrows the docname tag too.
pub fn invalidate_doc(ctx: &AppContext, doctype: &str, name: &str) -> usize {
    let cache = store(ctx);
    let doctype_tag = format!("d:{doctype}");
    let name_tag = format!("n:{doctype}:{name}");
    cache.invalidate_tags(&[doctype_tag, name_tag])
}

pub fn invalidate_doctype(ctx: &AppContext, doctype: &str) -> usize {
    store(ctx).invalidate_tags(&[format!("d:{doctype}")])
}

/// Tags understood by `set_value`: `doctype` and optional `docname`.
pub fn tags_for(doctype: Option<&str>, docname: Option<&str>) -> Vec<String> {
    let mut tags = Vec::new();
    if let Some(doctype) = doctype.filter(|value| !value.is_empty()) {
        tags.push(format!("d:{doctype}"));
        if let Some(docname) = docname.filter(|value| !value.is_empty()) {
            tags.push(format!("n:{doctype}:{docname}"));
        }
    }
    tags
}

/// Parse `expires_in_sec`; accepts fractional seconds.
pub fn ttl_from(params: &HashMap<String, String>) -> Option<Duration> {
    let raw = params.get("expires_in_sec")?;
    let secs: f64 = raw.parse().ok()?;
    if secs <= 0.0 {
        return None;
    }
    Some(Duration::from_secs_f64(secs))
}

/// Helper for controller wiring: invalidate a document's cache after writes.
pub fn touch(ctx: &AppContext, doctype: &str, name: &str) {
    invalidate_doc(ctx, doctype, name);
}
