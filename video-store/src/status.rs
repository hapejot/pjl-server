//! Laufzeitstatus der Tag-Facetten fuer den fiori-server (`/status`, 3270): Treffer und
//! Neuaufbau des Ranking-Caches.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

static TAG_HITS: AtomicU64 = AtomicU64::new(0);
static TAG_REFRESHES: AtomicU64 = AtomicU64::new(0);
static TAG_LAST_REFRESH_MS: AtomicU64 = AtomicU64::new(0);

pub fn tag_cache_hit() {
    TAG_HITS.fetch_add(1, Ordering::Relaxed);
}

pub fn tag_cache_refreshed() {
    TAG_REFRESHES.fetch_add(1, Ordering::Relaxed);
    TAG_LAST_REFRESH_MS.store(now_ms(), Ordering::Relaxed);
}

/// Abschnitt Tag-Facetten mit dem 60-s-Ranking-Cache.
pub fn tags_json() -> Value {
    let last = TAG_LAST_REFRESH_MS.load(Ordering::Relaxed);
    let age = if last == 0 {
        Value::Null
    } else {
        json!(now_ms().saturating_sub(last) / 1000)
    };
    json!({
        "cache": "Ranking, TTL 60 s",
        "hits": TAG_HITS.load(Ordering::Relaxed),
        "refreshes": TAG_REFRESHES.load(Ordering::Relaxed),
        "age_s": age,
    })
}
