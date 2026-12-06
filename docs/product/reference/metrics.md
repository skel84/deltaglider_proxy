# Metrics

*Every Prometheus metric the proxy exposes, with labels, types, and bucket boundaries.*

![Storage analytics dashboard](/_/screenshots/analytics.jpg)

`GET /_/metrics` returns Prometheus text format on the same port as the S3 API. Counters use atomics on the request path. On scrape, multipart size takes a read lock over the bounded upload store; it does not read file contents.

For scrape configuration, Grafana panels, and alerting rules, see [How to monitor with Prometheus and Grafana](../how-to/monitor-with-prometheus.md).

## Quick sanity check

```bash
curl -s http://localhost:9000/_/metrics | head -20

# If you have promtool:
curl -s http://localhost:9000/_/metrics | promtool check metrics
```

## Process and build

| Metric | Type | Labels | Description |
|---|---|---|---|
| `process_start_time_seconds` | Gauge | — | Unix timestamp when the process started |
| `deltaglider_build_info` | Gauge | `version`, `backend_type` | Always 1; labels carry build metadata |
| `process_peak_rss_bytes` | Gauge | — | Peak resident set size (updated on scrape) |
| `process_*` (Linux only) | various | — | Standard process collector: RSS, CPU seconds, open FDs, virtual memory |

## HTTP requests

| Metric | Type | Labels | Description |
|---|---|---|---|
| `deltaglider_http_requests_total` | Counter | `method`, `status`, `operation` | Total requests by method, HTTP status code, S3 operation |
| `deltaglider_http_request_duration_seconds` | Histogram | `method`, `operation` | Request latency distribution |
| `deltaglider_http_request_size_bytes` | Histogram | `method` | Request body size distribution |
| `deltaglider_http_response_size_bytes` | Histogram | `method` | Response body size distribution |

### `operation` label values (bounded)

| Value | Meaning |
|---|---|
| `list_buckets` | `GET /` |
| `head_root` | `HEAD /` |
| `list_objects` | `GET /:bucket` |
| `create_bucket` | `PUT /:bucket` |
| `delete_bucket` | `DELETE /:bucket` |
| `head_bucket` | `HEAD /:bucket` |
| `post_bucket` | `POST /:bucket` (batch delete) |
| `get_object` | `GET /:bucket/*key` |
| `put_object` | `PUT /:bucket/*key` |
| `delete_object` | `DELETE /:bucket/*key` |
| `head_object` | `HEAD /:bucket/*key` |
| `post_object` | `POST /:bucket/*key` (multipart) |
| `health` | `GET /health` |
| `stats` | `GET /stats` |
| `metrics` | `GET /_/metrics` |

### Histogram buckets

- Duration: default Prometheus buckets (0.005s … 10s)
- Body sizes: exponential `[1KB, 10KB, 100KB, 1MB, 10MB, 100MB]`

## Delta compression

| Metric | Type | Labels | Description |
|---|---|---|---|
| `deltaglider_delta_compression_ratio` | Histogram | — | Ratio distribution (`delta_size / original_size`). Lower = better; 0.1 = 90% saved |
| `deltaglider_delta_bytes_saved_total` | Counter | — | Cumulative bytes saved by delta compression |
| `deltaglider_delta_encode_duration_seconds` | Histogram | — | Time spent in xdelta3 encode |
| `deltaglider_delta_decode_duration_seconds` | Histogram | — | Time spent in xdelta3 decode |
| `deltaglider_delta_decisions_total` | Counter | `decision` | Storage decision counts |

### `decision` label values

- `delta` — stored as a delta patch against the reference baseline
- `passthrough` — stored as-is (non-eligible file type, or poor compression ratio)
- `reference` — new reference baseline created for a deltaspace

### Histogram buckets

- Codec duration: `[1ms, 5ms, 10ms, 25ms, 50ms, 100ms, 250ms, 500ms, 1s, 2.5s, 5s, 10s, 30s]`
- Compression ratio: `[0.01, 0.05, 0.1, 0.15, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0]`

## Cache

| Metric | Type | Labels | Description |
|---|---|---|---|
| `deltaglider_cache_hits_total` | Counter | — | Reference cache hits (cheap `Bytes` refcount clone) |
| `deltaglider_cache_misses_total` | Counter | — | Reference cache misses (triggers backend read) |
| `deltaglider_cache_size_bytes` | Gauge | — | Current weighted cache size (updated on scrape) |
| `deltaglider_cache_entries` | Gauge | — | Current number of cached reference entries |
| `deltaglider_cache_max_bytes` | Gauge | — | Configured max capacity (constant, set at startup) |
| `deltaglider_cache_utilization_ratio` | Gauge | — | `weighted_size / max_capacity` (0.0–1.0) |
| `deltaglider_cache_miss_rate_ratio` | Gauge | — | `misses / (hits + misses)` since startup (0.0–1.0) |

The ratio gauges are pre-computed so dashboards + alerts don't need PromQL arithmetic:

```promql
deltaglider_cache_utilization_ratio > 0.9   # cache nearly full
deltaglider_cache_miss_rate_ratio > 0.5     # cache thrashing
```

## Codec concurrency

| Metric | Type | Labels | Description |
|---|---|---|---|
| `deltaglider_codec_semaphore_available` | Gauge | — | Available xdelta3 subprocess permits. `0` = all slots busy |

## Multipart uploads

For the 8 GiB native-object profile, alert above 6 GiB and 7 GiB using
`max_over_time(deltaglider_multipart_largest_upload_bytes[15m])`. Alert on an
increase in `deltaglider_multipart_object_size_refusals_total` for a reached
ceiling. These signals cover uploads observed by this proxy, not files still
on a database's local disk. Completed and aborted uploads leave the size gauge;
use a range window so the warning survives completion. No object keys,
upload IDs, bucket names, or credentials become metric labels.


| Metric | Type | Labels | Description |
|---|---|---|---|
| `deltaglider_multipart_uploads_inflight` | Gauge | — | Current in-flight multipart upload count |
| `deltaglider_multipart_largest_upload_bytes` | Gauge | — | Largest retained upload, including completion; zero when none remain |
| `deltaglider_multipart_object_size_refusals_total` | Counter | — | Monotonic refusal count since process start; resets on restart |
| `deltaglider_multipart_sweep_runs_total` | Counter | `phase` | Multipart sweeper runs by phase |
| `deltaglider_multipart_sweep_duration_seconds` | Histogram | `phase` | Sweeper run duration in seconds |
| `deltaglider_multipart_swept_uploads_total` | Counter | `state` | Uploads reclaimed by sweeper, by upload state |
| `deltaglider_multipart_sweep_reclaimed_bytes_total` | Counter | — | Cumulative bytes reclaimed by the sweeper |
| `deltaglider_multipart_sweep_orphan_relay_dirs_total` | Counter | — | Orphan multipart relay directories removed |
| `deltaglider_multipart_sweep_orphan_relay_files_total` | Counter | — | Orphan multipart relay files removed |
| `deltaglider_multipart_sweep_last_uploads_reclaimed` | Gauge | — | Uploads reclaimed in the latest sweep run |
| `deltaglider_multipart_sweep_last_reclaimed_bytes` | Gauge | — | Bytes reclaimed in the latest sweep run |

## Auth

| Metric | Type | Labels | Description |
|---|---|---|---|
| `deltaglider_auth_attempts_total` | Counter | `result` | Auth attempts: `success` or `failure` |
| `deltaglider_auth_failures_total` | Counter | `reason` | Failure breakdown: `missing_header`, `invalid_presigned`, `invalid_signature` |

Auth metrics stay at zero when SigV4 is disabled.

## Replication health

Per-rule health, labelled only by `rule`. A background task refreshes the gauges every `replication.tick_interval`, independently of the event drain, so a slow copy does not freeze them. The values are per instance. Config sync may upload the whole config DB, but peers merge only its IAM tables, so each instance keeps its own event outbox and replication cursor, and a reconcile run or a parity audit is recorded only on the instance that ran it. Aggregate the lag gauges across instances with `max by (rule)` and the counters with `sum by (rule, trigger)`. For the last run, take the error count from the instance with the newest finish (see the examples below); a separate `max by (rule)` of the errors is the worst-instance view. A removed rule's gauges drop out; its counters stay until the process restarts.

| Metric | Type | Labels | Description |
|---|---|---|---|
| `deltaglider_replication_rule_enabled` | Gauge | `rule` | `1` for an enabled rule, `0` for a disabled one. It comes from config alone, so every configured rule has it while replication is on |
| `deltaglider_replication_events_past_cursor` | Gauge | — | Events past the instance's one shared replication cursor, in any bucket, capped at 10,000. At 10,000 the per-rule backlog gauges below are lower bounds. It also reads 10,000 when the outbox cannot be read, and it is absent until the first sample and while replication is off |
| `deltaglider_replication_pending_events` | Gauge | `rule` | Cursor-relative backlog: of the first 10,000 events past the cursor, those the drain routes to the rule (user objects of the source bucket under the source prefix; include and exclude globs are applied later and do not reduce it). The cursor stops at the first event a rule failed on, so the gauge counts events every rule already handled until the failing key settles. Compaction folds a key's events into one action, and a failed action holds the key's last event, so the key's earlier events in the same drain can fall behind the cursor and out of the gauge |
| `deltaglider_replication_oldest_pending_event_age_seconds` | Gauge | `rule` | Age of the earliest `occurred_at` among those events; 0 when there are none. It grows while a held key fails, and while the instance runs the rule's reconcile (the consumer holds the rule's events until the run ends) |
| `deltaglider_replication_last_run_timestamp_seconds` | Gauge | `rule` | When the rule's last reconcile run finished, with any status, among its newest 1,000 runs |
| `deltaglider_replication_last_run_errors` | Gauge | `rule` | Object errors of that run |
| `deltaglider_replication_last_success_timestamp_seconds` | Gauge | `rule` | When a reconcile run of the rule last finished `succeeded` with no object error, among its newest 1,000 runs. Absent when none of those runs was clean |
| `deltaglider_replication_parity_timestamp_seconds` | Gauge | `rule` | When the rule's last parity audit scanned |
| `deltaglider_replication_parity_missing_objects` | Gauge | `rule` | Source objects missing on the destination in that audit |
| `deltaglider_replication_parity_mismatched_objects` | Gauge | `rule` | Objects whose checksum differs between source and destination in that audit |
| `deltaglider_replication_parity_in_sync` | Gauge | `rule` | `1` when that audit found the copies in sync, else `0`. Strict: unverifiable objects and truncated scans count against it, so it can read `0` while the missing and mismatched counts are 0 |
| `deltaglider_replication_objects_copied_total` | Counter | `rule`, `trigger` | Objects the rule copied (a skip is not a copy); `trigger` is `event` or `reconcile`. Each copy counts as soon as its transfer succeeds, also when its run fails later |
| `deltaglider_replication_failures_total` | Counter | `rule`, `trigger` | Failures: for `event`, each failed copy or delete attempt of a key (a retried key counts again); for `reconcile`, the errors of a run that reached its end, listing errors included. A run cut short by a config DB error adds none |

The last-run and parity gauges are absent until the rule has run or been audited on that instance.

A parity audit runs on one instance and its gauges stay on that instance until its next audit, so an older verdict on another instance can disagree. Read the verdict of the instance with the newest `deltaglider_replication_parity_timestamp_seconds`, or alert when `min by (rule)` of `deltaglider_replication_parity_in_sync` is 0.

```promql
# Lag of each rule, across instances: a lower bound while
# max(deltaglider_replication_events_past_cursor) reads 10000
max by (rule) (deltaglider_replication_oldest_pending_event_age_seconds)
# Errors of each rule's newest finished run, across instances
max by (rule) (
  deltaglider_replication_last_run_errors
  and on (rule, instance)
  (deltaglider_replication_last_run_timestamp_seconds
     == on (rule) group_left
   max by (rule) (deltaglider_replication_last_run_timestamp_seconds))
)

# Seconds since the last clean reconcile of each enabled rule, across
# instances; +Inf with no clean run among its newest 1,000 (or none at all)
(
  time() - max by (rule) (deltaglider_replication_last_success_timestamp_seconds)
  or max by (rule) (deltaglider_replication_rule_enabled) * 0 + Inf
)
and on (rule) (max by (rule) (deltaglider_replication_rule_enabled) == 1)
# Objects copied per second, by trigger, across instances
sum by (rule, trigger) (rate(deltaglider_replication_objects_copied_total[5m]))
```

## Label cardinality

All label sets are bounded by config, except the replication counters noted below:

| Label | Max values |
|---|---|
| `method` | ~5 (GET, PUT, HEAD, DELETE, POST) |
| `status` | ~15 HTTP status codes in practice |
| `operation` | 15 (see table above) |
| `decision` | 3 (delta, passthrough, reference) |
| `result` | 2 (success, failure) |
| `reason` | 3 (missing_header, invalid_presigned, invalid_signature) |
| `rule` | one per configured replication rule on gauges; on counters, one per rule name seen since the process started |
| `trigger` | 2 (event, reconcile) |

No object keys in labels; replication rule names are operator-chosen config. The replication counters keep every rule name seen since the process started, so renaming rules adds series until a restart.

## What's NOT in `/_/metrics`

`/_/stats` returns aggregate storage statistics (`total_objects`, `total_original_size`, `total_stored_size`, `savings_percentage`). These are intentionally excluded from `/_/metrics`: they are read from a per-bucket running counter (object count, logical bytes, stored bytes) maintained inline on every PUT and DELETE, not derived from the Prometheus collectors. The read is O(1) — there is no object scan, no 1,000-object cap, and no `truncated` field (both were retired when the counter shipped). The endpoint keeps a **10-second server-side cache** for the all-buckets aggregate; `?bucket=NAME` reads one bucket's counter uncached. The counter is per-instance and approximate across a fleet; reconcile it against ground truth with `POST /_/api/admin/usage/refresh?bucket=NAME` (an uncapped full scan that overwrites the counter). Use `/_/stats` for admin dashboards; use `/_/metrics` for Prometheus.

## Implementation details

- Counters and histograms use the `prometheus` crate's atomic collectors — no mutex on the hot path.
- Gauges requiring state inspection (`cache_size_bytes`, `codec_semaphore_available`, `process_peak_rss_bytes`) are computed lazily on each scrape via O(1) atomic reads.
- The HTTP metrics middleware sits between `TraceLayer` and auth, so it captures the full request lifecycle including auth time.
- The `process` feature of the prometheus crate adds standard Linux process metrics. On macOS, only `process_peak_rss_bytes` is populated (via `getrusage`).
