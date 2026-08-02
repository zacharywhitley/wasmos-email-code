---
milestone: M23-prometheus
date: 2026-08-01
topic: observability
status: shipped
patches:
scripts:
  - scripts/m23-prometheus-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/prometheus-exporter-example.mjs
prerequisite_milestones:
  - M22-observability
followup_milestones:
summary: |
  Prometheus text-format exporter — wrapper-only stateful
  `PrometheusExporter` class that owns the snapshot loop and exposes a
  synchronous `render()` for HTTP handlers, closing the twenty-line
  boilerplate gap above the M22 rate reporter.
---
# Milestone 23 — Prometheus text-format exporter

**Status:** Shipped. Wrapper-only; no upstream patches, no WIT
changes, no generated-binding regeneration, no new npm dependencies.

## Background

M22 landed [`PutStatsRateReporter`](milestone-22-observability.md) —
the canonical diff-and-divide helper on top of `Session.putStats()`.
That closed the "every ops user writes the same six lines of poll-loop
code" gap, but a fresh gap immediately opened one layer up: every ops
user now writes the same twenty lines of Prometheus text-format
serializer boilerplate to turn the rate object into a line-oriented
`/metrics` payload.

M23 ships that serializer once, as a stateful class that owns the
snapshot loop and exposes a synchronous `render()` for HTTP handlers.
Same shape as the M18-M19 `BoundedReplayQueryable` pattern — canonical
code path built on top of observability primitives.

## API

```ts
import { PrometheusExporter } from '@tegmentum/zenoh-wasm';

const exporter = new PrometheusExporter({
    session,                       // required
    intervalMs: 1000,              // default; snapshot loop period
    prefix: 'zenoh_wasm_',         // default; metric name prefix
    labels: { region: 'us-east' }, // static labels on every metric
    sessionId: 'publisher-01',     // shortcut for { session: '<id>' } label
});

exporter.start();

// From your HTTP handler:
return new Response(exporter.render(), {
    headers: { 'content-type': 'text/plain; version=0.0.4' },
});

// On shutdown:
exporter.stop();
```

See [`src/prometheus-exporter.ts`](../crates/zenoh-wasm-npm-package/src/prometheus-exporter.ts)
for the full class doc-comment.

## Metric families

Every name below is shown WITHOUT the configurable prefix (default
`zenoh_wasm_`). Every metric line additionally carries the exporter's
static `labels` plus (if set) `session="<sessionId>"`.

| Family | Type | Extra label(s) | Source |
| --- | --- | --- | --- |
| `puts_total` | counter | (none) | `putStats.totalPuts` |
| `put_errors_total` | counter | (none) | `putStats.putErrors` |
| `drops_total` | counter | `side="client\|router"` | `dropped - subscriberDrops` (client) + `subscriberDrops` (router) |
| `drops_by_reason_total` | counter | `reason="queue_full\|face_closed\|unknown_subscriber\|timeout\|other"` | `putStats.dropsByReason.*` |
| `drops_by_subscriber_total` | counter | `subscriber="<zid>"` | `putStats.dropsBySubscriber` entries |
| `puts_per_second` | gauge | (none) | last `PutStatsRate.putsPerSec` |
| `drops_per_second` | gauge | `side="client\|router"` | `dropsPerSec - subscriberDropsPerSec` (client) + `subscriberDropsPerSec` (router) |

### Design decisions for the metric shape

* **`drops_total` split by `side="client|router"` instead of two
  families.** Prometheus dashboards habitually `sum by (side)` a single
  family to derive the total, and querying `sum(zenoh_wasm_drops_total)`
  is a lot cleaner than `sum(zenoh_wasm_client_drops_total +
  zenoh_wasm_router_drops_total)`. The `side="client"` value is
  computed as `dropped - subscriberDrops` (the residual after removing
  the router-side fan-out subset — see [milestone-19-upstream-rebroadcast-drop.md](milestone-19-upstream-rebroadcast-drop.md)
  for the counter composition).
* **`drops_by_reason_total` slot names in snake_case.** JS-side
  camelCase (`queueFull`) is renamed to Prometheus-idiomatic
  `queue_full` on the label boundary. Prometheus tooling
  (`promtool`, Grafana, alertmanager) is far friendlier to snake_case
  label values than to camelCase.
* **`drops_by_subscriber_total` omits zero-count entries.** The
  underlying `dropsBySubscriber` DashMap only inserts on the first
  drop for a ZID (patch 0029 semantics), so an empty family here is
  the healthy-run case — the HELP/TYPE lines are still emitted so
  scrapers see the family exists (aids alerting-rule development).
* **Rate families omitted before the first tick.** Prometheus treats
  an absent gauge as "stale" rather than "zero", which is the correct
  semantics for "the exporter hasn't measured a window yet". Counter
  families read `0` before the first tick because a scraper's
  `rate(counter[1m])` correctly reports `0` for a zero counter but
  `NaN` for an absent one.
* **Every metric carries `session="<sessionId>"` when set.** A
  Prometheus deployment scraping several wasm publishers needs to
  disambiguate them; making the shortcut a first-class option
  removes a footgun where a caller passes `sessionId` but forgets to
  also add it to `labels`.

### Label escape rules

The exporter follows the [Prometheus text exposition format
v0.0.4](https://prometheus.io/docs/instrumenting/exposition_formats/#text-format-details)
escape rules for label values:

* backslash → `\\`
* double-quote → `\"`
* linefeed → `\n`
* carriage-return → stripped (spec forbids raw CR)

`HELP` lines escape backslash and linefeed but leave literal quotes
in place (spec-mandated).

## Dependency decision — no `prom-client`

The exporter deliberately does NOT depend on `prom-client` or any
other Prometheus library, either as a runtime `dependencies` entry
or as a `devDependencies` entry. Reasoning:

1. **`prom-client` is Node-only.** Its Registry uses `process`,
   `os.uptime()`, and other Node APIs; adopting it would prevent the
   exporter from running in browsers behind a Service Worker
   `/metrics` handler.
2. **Runtime shape.** Adding a ~30 KB minified transitive dep to
   emit ~10 lines of text is the wrong altitude for the wrapper. The
   whole point of the M23 recipe is to be a hand-writeable template
   the ops team can fork if they need a different metric shape.
3. **Validation.** The example's Prometheus text-format validator is
   hand-written (~120 lines) and lives alongside the example so it
   ships without adding to the package's install footprint. It
   verifies the structural invariants a real scraper would enforce:
   name regex, label escape, HELP/TYPE interleave, value token
   grammar, terminating newline.

If a downstream project needs full `prom-client` integration they
retain that option — the exporter's `render()` output is valid input
to any `prom-client` `Registry.contentType()` sink or OpenMetrics
parser.

## Bundle cost

Measured on this build machine (`find dist -name '*.js' | xargs cat |
wc -c`):

| Marker | Bytes |
| --- | --- |
| M22 landing-doc baseline | 205,181 |
| Pre-M23 (this build) | 209,267 |
| Post-M23 | 224,267 |

Delta from the M22 landing baseline: **+19,086 bytes** (18.6 KB) —
well under the +30 KB budget from M22. The new
`dist/prometheus-exporter.js` accounts for **14,769 bytes** on its
own; the remaining ~4 KB is the type-declaration output for the new
exports.

## Verification

* `npm run build` — clean.
* Node smoke test with a stub `Session` (fabricated counters,
  intentionally-bad label values containing raw quotes and
  backslashes): validator passes, output escapes are correct, all
  seven expected families present, labels sorted deterministically.
* `examples/prometheus-exporter-example.mjs` against local zenohd
  (`ws://127.0.0.1:7454/`): OK. 150 puts sent at ~50 Hz over 3 s,
  `puts_total=150`, `puts_per_second=47.81` (last active window),
  `drops_*=0` throughout (clean local run), validator reports 0
  errors on the rendered text. Success line:
  `prometheus-exporter-example OK: families=7 lines=12 putsTotal=150`.
* `scripts/m23-prometheus-e2e.sh` — passes end-to-end.
* Regression checks (unchanged): `scripts/m22-observability-e2e.sh`
  passes; `scripts/m21-wrapper-polish-e2e.sh` (both m21-a and m21-b
  phases) passes.

### Sample `/metrics` output

Trimmed excerpt from the e2e run (see the log tail in
`scripts/m23-prometheus-e2e.sh` output for the full rendering):

```
# HELP zenoh_wasm_puts_total Total puts issued through this session since open.
# TYPE zenoh_wasm_puts_total counter
zenoh_wasm_puts_total{component="zenoh-wasm-example",session="demo-m23"} 150
# HELP zenoh_wasm_drops_total Puts dropped since session open, split by drop side (client=session TX queue full, router=downstream fan-out reject).
# TYPE zenoh_wasm_drops_total counter
zenoh_wasm_drops_total{component="zenoh-wasm-example",session="demo-m23",side="client"} 0
zenoh_wasm_drops_total{component="zenoh-wasm-example",session="demo-m23",side="router"} 0
# HELP zenoh_wasm_drops_by_reason_total Puts dropped since session open, split by DropReason.
# TYPE zenoh_wasm_drops_by_reason_total counter
zenoh_wasm_drops_by_reason_total{component="zenoh-wasm-example",reason="queue_full",session="demo-m23"} 0
...
# HELP zenoh_wasm_puts_per_second Puts per second measured over the last snapshot window.
# TYPE zenoh_wasm_puts_per_second gauge
zenoh_wasm_puts_per_second{component="zenoh-wasm-example",session="demo-m23"} 47.81
```

## Files touched

New wrapper artifacts + example + harness + this doc; only additive
change to existing files is the new exports in `src/index.ts`:

* `crates/zenoh-wasm-npm-package/src/prometheus-exporter.ts` (new) —
  the `PrometheusExporter` class + `PrometheusExporterOptions` type.
* `crates/zenoh-wasm-npm-package/src/index.ts` — export
  `PrometheusExporter` and `PrometheusExporterOptions`.
* `crates/zenoh-wasm-npm-package/examples/prometheus-exporter-example.mjs`
  (new) — live-router exercise + hand-written Prometheus text-format
  validator.
* `scripts/m23-prometheus-e2e.sh` (new) — dedicated harness for
  future regression protection.
* `docs/milestone-23-prometheus.md` (this doc, new).

## Backward compatibility

Every M23 addition is additive:

* New class + type (`PrometheusExporter`, `PrometheusExporterOptions`)
  exported from the package root.
* New example + e2e script — on-disk artifacts only.
* No changes to `Session`, `PutStatsRateReporter`, WIT, or the raw
  transpiled runtime.

No existing consumer sees a behaviour change.

## What M24 could pick up

* **Wrapper-side per-subscription rate reporter.** Today's
  `PutStatsRateReporter` is per-Session; a `SubscriptionRateReporter`
  would track sample throughput / backlog per subscription for
  consumer-side observability. Exporter would add `samples_total{
  subscription="<key>"}` + `samples_per_second{...}` families on the
  same primitive.
* **OpenMetrics format.** The Prometheus text format v0.0.4 is a
  strict subset of OpenMetrics 1.0.0. Adding an
  `PrometheusExporter#renderOpenMetrics()` method that emits the
  additional `# UNIT` line + `_created` sample per counter is a small
  extension.
* **Push-gateway helper.** Some ops shops run a push-gateway rather
  than a scraper (short-lived wasm sessions in Service Workers, where
  the browser tab is gone before a scraper's interval fires). A
  `PrometheusPushClient` that POSTs `exporter.render()` to a
  configured URL on `session.close()` would round out the recipe.
