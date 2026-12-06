// SPDX-License-Identifier: GPL-3.0-only

//! Per-rule replication health for Prometheus: how far each rule is behind
//! (its event backlog and the age of the oldest pending event), when its
//! reconcile run last finished clean, the last parity verdict, and objects
//! copied / failed by trigger (`event`, `reconcile`).
//!
//! Node-local, like the config DB tables the gauges read: config sync carries
//! only IAM, so each node has its own outbox and cursor, and a reconcile run
//! or a parity audit records only on the node that ran it. Aggregate across
//! instances with `max by (rule)`.
//!
//! A task of its own refreshes the gauges every `replication.tick_interval`
//! ([`spawn_refresher`]), so a slow drain cannot freeze them; the counters
//! are bumped where a copy settles ([`count`]). Statics: the consumer and
//! the worker have no `Metrics` handle.

use super::event_consumer::{match_rules, REPLICATION_LISTENER};
use super::state_store::ParityResultRow;
use crate::config::SharedConfig;
use crate::config_db::ConfigDb;
use crate::config_sections::ReplicationRule;
use crate::event_outbox::current_unix_seconds;
use prometheus::{IntCounterVec, IntGaugeVec, Opts, Registry};
use std::sync::{Arc, LazyLock};
use tokio::sync::Mutex;

/// The most outbox rows past the cursor one refresh reads. With more, the
/// per-rule backlog gauges are lower bounds and [`EVENTS_PAST_CURSOR`] reads
/// this value.
// ponytail: bounded scan; count exactly if alerts ever need values above it.
pub const PENDING_SCAN_CAP: u32 = 10_000;

fn gauge(name: &str, help: &str) -> IntGaugeVec {
    IntGaugeVec::new(Opts::new(name, help), &["rule"]).expect("valid metric")
}

fn counter(name: &str, help: &str) -> IntCounterVec {
    IntCounterVec::new(Opts::new(name, help), &["rule", "trigger"]).expect("valid metric")
}

pub static RULE_ENABLED: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_rule_enabled",
        "1 for an enabled rule, 0 for a disabled one, from config alone",
    )
});
pub static PENDING_EVENTS: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_pending_events",
        "Outbox events the rule's drain routes, among the first 10000 past the replication cursor",
    )
});
pub static OLDEST_PENDING_AGE: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_oldest_pending_event_age_seconds",
        "Age of the earliest event the rule's drain routes, among the first 10000 past the replication cursor (0 when none)",
    )
});
pub static LAST_RUN_TIMESTAMP: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_last_run_timestamp_seconds",
        "When the rule's last reconcile run on this node finished (unix seconds)",
    )
});
pub static LAST_RUN_ERRORS: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_last_run_errors",
        "Object errors of the rule's last reconcile run on this node",
    )
});
pub static LAST_SUCCESS_TIMESTAMP: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_last_success_timestamp_seconds",
        "When a reconcile run of the rule last succeeded with no error on this node (unix seconds)",
    )
});
pub static PARITY_TIMESTAMP: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_parity_timestamp_seconds",
        "When the rule's last parity audit on this node scanned (unix seconds)",
    )
});
pub static PARITY_MISSING: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_parity_missing_objects",
        "Source objects missing on the destination in the rule's last parity audit",
    )
});
pub static PARITY_MISMATCHED: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_parity_mismatched_objects",
        "Objects whose checksum differs between source and destination in the last parity audit",
    )
});
pub static PARITY_IN_SYNC: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_parity_in_sync",
        "1 when the rule's last parity audit found the copies in sync (strict: unverifiable objects and truncated scans count against it)",
    )
});
pub static EVENTS_PAST_CURSOR: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    // No labels, but a Vec: absent until the first sample, so a node whose
    // refresher never started exports nothing rather than a false 0.
    IntGaugeVec::new(
        Opts::new(
            "deltaglider_replication_events_past_cursor",
            "Outbox events past the shared replication cursor, any bucket (capped at 10000)",
        ),
        &[],
    )
    .expect("valid metric")
});
pub static OBJECTS_COPIED: LazyLock<IntCounterVec> = LazyLock::new(|| {
    counter(
        "deltaglider_replication_objects_copied_total",
        "Objects the rule copied, by trigger (event, reconcile)",
    )
});
pub static FAILURES: LazyLock<IntCounterVec> = LazyLock::new(|| {
    counter(
        "deltaglider_replication_failures_total",
        "Failed object copies or deletes of the rule, by trigger (an event retry counts again)",
    )
});

fn gauges() -> [&'static IntGaugeVec; 10] {
    [
        &RULE_ENABLED,
        &PENDING_EVENTS,
        &OLDEST_PENDING_AGE,
        &LAST_RUN_TIMESTAMP,
        &LAST_RUN_ERRORS,
        &LAST_SUCCESS_TIMESTAMP,
        &PARITY_TIMESTAMP,
        &PARITY_MISSING,
        &PARITY_MISMATCHED,
        &PARITY_IN_SYNC,
    ]
}

/// Register every health metric in `registry`.
pub fn register(registry: &Registry) -> prometheus::Result<()> {
    for g in gauges() {
        registry.register(Box::new(g.clone()))?;
    }
    registry.register(Box::new(EVENTS_PAST_CURSOR.clone()))?;
    registry.register(Box::new(OBJECTS_COPIED.clone()))?;
    registry.register(Box::new(FAILURES.clone()))
}

/// Count `copied` / `failed` objects of `rule` for `trigger`. Touches both
/// series, so a rule that never failed still exports a 0.
pub fn count(rule: &str, trigger: &str, copied: u64, failed: u64) {
    OBJECTS_COPIED
        .with_label_values(&[rule, trigger])
        .inc_by(copied);
    FAILURES.with_label_values(&[rule, trigger]).inc_by(failed);
}

/// Refresh the gauges every `replication.tick_interval` from the current
/// config. Replication off: no gauge. Counters stay until restart, so a
/// rule's totals never vanish under a config change.
pub fn spawn_refresher(config: SharedConfig, db: Arc<Mutex<ConfigDb>>) {
    tokio::spawn(async move {
        loop {
            let tick = {
                let cfg = config.read().await;
                super::scheduler::scheduler_tick(&cfg.replication)
            };
            tokio::time::sleep(tick).await;
            let replication = config.read().await.replication.clone();
            if replication.enabled {
                refresh(
                    &*db.lock().await,
                    &replication.rules,
                    current_unix_seconds(),
                );
            } else {
                for g in gauges() {
                    g.reset();
                }
                EVENTS_PAST_CURSOR.reset();
            }
        }
    });
}

/// Recompute the gauges of `rules` from `db`. A read that fails leaves that
/// gauge unset for this round; removed rules' gauges drop out.
pub fn refresh(db: &ConfigDb, rules: &[ReplicationRule], now: i64) {
    // Read everything first, then update in place: a scrape never sees the
    // gauges empty while the reads run.
    let mut values: Vec<(&IntGaugeVec, &str, i64)> = Vec::new();
    // One bounded read past the cursor for every rule. No cursor yet: the
    // consumer seeds it at the newest event, so nothing is pending. A failed
    // read reports a full window, so a saturation alert fails safe.
    let (tail, past_cursor) = match db
        .listener_cursor_load_full(REPLICATION_LISTENER)
        .map(|c| c.map(|c| db.event_outbox_keys_since(c.last_event_id, PENDING_SCAN_CAP)))
    {
        Ok(None) => (None, 0),
        Ok(Some(Ok(rows))) => {
            let n = rows.len() as i64;
            (Some(rows), n)
        }
        Ok(Some(Err(_))) | Err(_) => (None, i64::from(PENDING_SCAN_CAP)),
    };
    // Duplicate names: the workers run every enabled entry, so a name is
    // enabled if any entry is, and its backlog covers all enabled entries.
    let mut names: Vec<&str> = Vec::new();
    for rule in rules {
        if !names.contains(&rule.name.as_str()) {
            names.push(&rule.name);
        }
    }
    for name in names {
        let enabled: Vec<ReplicationRule> = rules
            .iter()
            .filter(|r| r.enabled && r.name == name)
            .cloned()
            .collect();
        values.push((&RULE_ENABLED, name, i64::from(!enabled.is_empty())));
        if let (false, Some(rows)) = (enabled.is_empty(), &tail) {
            let (pending, oldest) = backlog(&enabled, rows);
            values.push((&PENDING_EVENTS, name, pending));
            let age = oldest.map_or(0, |t| now.saturating_sub(t).max(0));
            values.push((&OLDEST_PENDING_AGE, name, age));
        }
        if let Ok(Some((finished_at, errors))) = db.replication_last_settled_run(name) {
            values.push((&LAST_RUN_TIMESTAMP, name, finished_at));
            values.push((&LAST_RUN_ERRORS, name, errors));
        }
        if let Ok(Some(at)) = db.replication_last_clean_run_at(name) {
            values.push((&LAST_SUCCESS_TIMESTAMP, name, at));
        }
        if let Ok(Some(row)) = db.parity_result_load(name) {
            if let Some(p) = parity_gauges(&row) {
                values.push((&PARITY_TIMESTAMP, name, p.at));
                values.push((&PARITY_MISSING, name, p.missing));
                values.push((&PARITY_MISMATCHED, name, p.mismatched));
                values.push((&PARITY_IN_SYNC, name, i64::from(p.in_sync)));
            }
        }
    }
    EVENTS_PAST_CURSOR
        .with_label_values(&[] as &[&str])
        .set(past_cursor);
    for (g, name, v) in &values {
        g.with_label_values(&[name]).set(*v);
    }
    for g in gauges() {
        for (rule, _) in series(g) {
            if !values
                .iter()
                .any(|(vg, n, _)| std::ptr::eq(*vg, g) && *n == rule)
            {
                let _ = g.remove_label_values(&[&rule]);
            }
        }
    }
}

/// `(rule, trigger)` of every series `c` exports (`trigger` empty on gauges).
fn series(c: &dyn prometheus::core::Collector) -> Vec<(String, String)> {
    c.collect()
        .iter()
        .flat_map(|f| f.get_metric())
        .map(|m| {
            let label = |name: &str| {
                m.get_label()
                    .iter()
                    .find(|l| l.name() == name)
                    .map_or(String::new(), |l| l.value().to_string())
            };
            (label("rule"), label("trigger"))
        })
        .collect()
}

/// Pure: of `rows` (`(occurred_at, bucket, key)` past the cursor), how many
/// the drain routes to `rule` (the same [`match_rules`] predicate: globs are
/// applied later, by the planner) and the earliest `occurred_at` among them.
fn backlog(rules: &[ReplicationRule], rows: &[(i64, String, String)]) -> (i64, Option<i64>) {
    let mut pending = 0i64;
    let mut oldest: Option<i64> = None;
    for (at, bucket, key) in rows {
        if !match_rules(rules, bucket, key).is_empty() {
            oldest = Some(oldest.map_or(*at, |o| o.min(*at)));
            pending += 1;
        }
    }
    (pending, oldest)
}

#[derive(Debug, PartialEq)]
struct Parity {
    at: i64,
    missing: i64,
    mismatched: i64,
    in_sync: bool,
}

/// Pure: the gauges of a settled audit; `None` before the first verdict.
fn parity_gauges(row: &ParityResultRow) -> Option<Parity> {
    /// The fields of a `ParityOutcome` the gauges show.
    #[derive(serde::Deserialize)]
    struct Outcome {
        missing_on_dest: u64,
        checksum_mismatch: u64,
        #[serde(default)]
        in_sync: bool,
    }
    let at = row.scanned_at?;
    let o: Outcome = serde_json::from_str(row.outcome_json.as_deref()?).ok()?;
    let n = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
    Some(Parity {
        at,
        missing: n(o.missing_on_dest),
        mismatched: n(o.checksum_mismatch),
        in_sync: o.in_sync,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_sections::ReplicationEndpoint;

    fn rule(prefix: &str, exclude: &[&str]) -> ReplicationRule {
        let mut r: ReplicationRule = serde_yaml::from_str(
            "name: r\nsource: {bucket: releases}\ndestination: {bucket: releases-dr}\n",
        )
        .unwrap();
        r.source = ReplicationEndpoint {
            bucket: "releases".into(),
            prefix: prefix.into(),
        };
        r.exclude_globs = exclude.iter().map(|s| s.to_string()).collect();
        r
    }

    fn rows(keys: &[(i64, &str, &str)]) -> Vec<(i64, String, String)> {
        keys.iter()
            .map(|(t, b, k)| (*t, b.to_string(), k.to_string()))
            .collect()
    }

    #[test]
    fn backlog_counts_the_keys_the_drain_routes_to_the_rule() {
        let rows = rows(&[
            (10, "releases", "other/a"),              // outside the prefix
            (11, "releases", "fw/dir/"),              // directory marker
            (13, "releases", "fw/a.bin"),             // routed
            (9, "elsewhere", "fw/x"),                 // another bucket
            (12, "releases", "fw/skip.tmp"),          // routed: globs are the planner's
            (14, "releases", "fw/.deltaglider/x.db"), // internal
            (8, "releases", "fw/b.bin"),              // routed, earliest (a late batch row)
        ]);
        assert_eq!(backlog(&[rule("fw", &["**/*.tmp"])], &rows), (3, Some(8)));
        assert_eq!(backlog(&[rule("", &[])], &rows), (4, Some(8)));
        assert_eq!(backlog(&[rule("none", &[])], &rows), (0, None));
        // Enabled entries sharing a name: a row counts once, from any entry.
        let shared = [rule("fw", &[]), rule("other", &[]), rule("fw", &[])];
        assert_eq!(backlog(&shared, &rows), (4, Some(8)));
    }

    fn has_series(g: &IntGaugeVec, name: &str) -> bool {
        series(g).iter().any(|(r, _)| r == name)
    }

    #[test]
    fn refresh_reports_backlog_and_runs_per_rule() {
        use crate::event_outbox::{EventKind, EventSource, NewEvent};
        // The gauges are process-wide statics: a name no other test uses.
        const NAME: &str = "health-refresh-test";
        let db = ConfigDb::in_memory("k").unwrap();
        let mut r = rule("", &[]);
        r.name = NAME.into();

        // No cursor yet: nothing pending.
        refresh(&db, std::slice::from_ref(&r), 400);
        assert!(!has_series(&PENDING_EVENTS, NAME));

        db.listener_cursor_advance(REPLICATION_LISTENER, 0, 0)
            .unwrap();
        for (bucket, key, at) in [
            ("releases", "a", 100),
            ("elsewhere", "c", 120),
            ("releases", "b", 150),
        ] {
            let ev = NewEvent::new(
                EventKind::ObjectCreated,
                bucket,
                key,
                EventSource::S3Api,
                at,
                serde_json::json!({}),
            );
            db.event_outbox_insert(&ev).unwrap();
        }
        // A clean run, then a newer one with errors.
        db.replication_ensure_state(NAME, 0).unwrap();
        let clean = db.replication_begin_run(NAME, 200, "scheduler").unwrap();
        db.replication_finish_run(clean, NAME, "succeeded", 210, Default::default(), 0)
            .unwrap();
        let bad = db.replication_begin_run(NAME, 300, "scheduler").unwrap();
        let totals = crate::replication::state_store::RunTotals {
            errors: 2,
            ..Default::default()
        };
        db.replication_finish_run(bad, NAME, "succeeded", 310, totals, 0)
            .unwrap();
        // Same-second retry: the newer row wins the finish-time tie.
        let retry = db.replication_begin_run(NAME, 310, "scheduler").unwrap();
        db.replication_finish_run(retry, NAME, "failed", 310, Default::default(), 0)
            .unwrap();

        // A disabled duplicate, before or after, does not hide the rule.
        let mut dup = r.clone();
        dup.enabled = false;
        refresh(&db, &[r.clone(), dup.clone()], 400);
        assert_eq!(RULE_ENABLED.with_label_values(&[NAME]).get(), 1);
        refresh(&db, &[dup, r.clone()], 400);
        let get = |g: &IntGaugeVec| g.with_label_values(&[NAME]).get();
        assert_eq!(get(&RULE_ENABLED), 1);
        assert_eq!(get(&PENDING_EVENTS), 2);
        assert_eq!(get(&OLDEST_PENDING_AGE), 300);
        assert_eq!(
            EVENTS_PAST_CURSOR.with_label_values(&[] as &[&str]).get(),
            3
        );
        assert_eq!(get(&LAST_RUN_TIMESTAMP), 310);
        assert_eq!(get(&LAST_RUN_ERRORS), 0);
        assert_eq!(get(&LAST_SUCCESS_TIMESTAMP), 210);

        // Past event 1, only `b` is pending.
        db.listener_cursor_advance(REPLICATION_LISTENER, 1, 0)
            .unwrap();
        refresh(&db, std::slice::from_ref(&r), 400);
        assert_eq!(get(&PENDING_EVENTS), 1);
        assert_eq!(get(&OLDEST_PENDING_AGE), 250);

        // A removed rule's gauges drop out; its counters stay.
        count(NAME, "event", 1, 0);
        refresh(&db, &[], 400);
        assert!(!has_series(&PENDING_EVENTS, NAME));
        assert!(!has_series(&LAST_RUN_TIMESTAMP, NAME));
        assert!(series(&*OBJECTS_COPIED).iter().any(|(r, _)| r == NAME));
    }

    #[test]
    fn the_reference_page_lists_every_health_metric() {
        let doc = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("docs/product/reference/metrics.md"),
        )
        .unwrap();
        use prometheus::core::Collector;
        let names: Vec<String> = gauges()
            .iter()
            .flat_map(|g| g.desc())
            .chain(EVENTS_PAST_CURSOR.desc())
            .chain(OBJECTS_COPIED.desc())
            .chain(FAILURES.desc())
            .map(|d| d.fq_name.clone())
            .collect();
        assert_eq!(names.len(), 13);
        for name in names {
            assert!(
                doc.contains(&format!("`{name}`")),
                "{name} missing in metrics.md"
            );
        }
    }

    #[test]
    fn parity_gauges_read_the_settled_verdict() {
        let row = |scanned_at, json: Option<&str>| ParityResultRow {
            status: "idle".into(),
            scanned_at,
            progress_scanned: 0,
            outcome_json: json.map(str::to_string),
            last_error: None,
        };
        assert_eq!(parity_gauges(&row(None, None)), None);
        let json = r#"{"rule_name":"r","source_bucket":"a","dest_bucket":"b",
            "source_objects":5,"dest_objects":3,"matched":2,"missing_on_dest":3,
            "orphan_on_dest":0,"checksum_mismatch":1,"unverifiable":0,"truncated":false}"#;
        assert_eq!(
            parity_gauges(&row(Some(9), Some(json))),
            Some(Parity {
                at: 9,
                missing: 3,
                mismatched: 1,
                in_sync: false
            })
        );
        let clean = json.replace(
            r#""truncated":false"#,
            r#""truncated":false,"in_sync":true"#,
        );
        assert!(parity_gauges(&row(Some(9), Some(&clean))).unwrap().in_sync);
    }
}
