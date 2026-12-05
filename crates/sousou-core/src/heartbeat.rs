//! Last success / last error of each background job, for the admin overview. Background
//! loops fail quietly (a panic once killed the TGCred loop unnoticed); this makes it visible.

use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::LazyLock;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Beat {
    pub last_ok: Option<DateTime<Utc>>,
    pub detail: Option<String>,
    pub last_error_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

static BEATS: LazyLock<RwLock<BTreeMap<&'static str, Beat>>> = LazyLock::new(|| RwLock::new(BTreeMap::new()));

/// Records a successful run of `job`.
pub fn ok(job: &'static str, detail: impl Into<Option<String>>) {
    let mut beats = BEATS.write();
    let b = beats.entry(job).or_default();
    b.last_ok = Some(Utc::now());
    b.detail = detail.into();
}

/// Records a failed run of `job`.
pub fn err(job: &'static str, error: impl ToString) {
    let mut beats = BEATS.write();
    let b = beats.entry(job).or_default();
    b.last_error_at = Some(Utc::now());
    b.last_error = Some(error.to_string().chars().take(300).collect());
}

pub fn snapshot() -> BTreeMap<&'static str, Beat> {
    BEATS.read().clone()
}

#[cfg(test)]
mod tests {
    #[test]
    fn records_successes_and_errors_per_job() {
        super::ok("test_job", Some("12 peers".to_string()));
        super::err("test_job", "boom");
        let s = super::snapshot();
        let b = &s["test_job"];
        assert!(b.last_ok.is_some() && b.last_error_at.is_some());
        assert_eq!(b.detail.as_deref(), Some("12 peers"));
        assert_eq!(b.last_error.as_deref(), Some("boom"));
    }
}
