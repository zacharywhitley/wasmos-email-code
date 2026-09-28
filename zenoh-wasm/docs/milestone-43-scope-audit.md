---
milestone: M43-scope-audit
date: 2026-08-02
topic: process
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
followup_milestones:
summary: |
  Honest scope audit of M0-M42. Classifies all 173 milestones by
  bucket (core Zenoh capability / Tegmentum extension / test-CI infra /
  wasm-target enablement / docs) and produces a gap analysis vs
  Zenoh 1.9.0's actual public API. Finds that only ~25% of milestones
  advanced the stated goal ("Full Zenoh for WebAssembly, Zenoh 1.9.0
  as a Component Model artifact"); ~25% went to a bespoke Tegmentum
  DropNotice/put-stats observability family that is not in upstream
  Zenoh 1.9.0; ~24% to test/CI/build infrastructure; ~17% to
  WebRTC/mesh/NAT test-harness plumbing; and ~8% to design/process
  docs. Top missing Zenoh capabilities: Publisher declaration,
  Delete/Sample-Kind, Attachment, Priority, Reliability, Encoding on
  put, Liveliness, and Access Control — most of which require only a
  WIT method + a thin wrapper rather than any upstream patch.
---

# Milestone 43 — Scope audit: classify M0-M42 by bucket; gap analysis vs Zenoh 1.9.0

## Purpose

The stated project goal is:

> **Full Zenoh for WebAssembly** — shipping Zenoh 1.9.0 as a WebAssembly
> Component Model artifact runnable across wasmtime, browsers, Node.js,
> and Deno.

Recent milestones (M22 through M42) have drifted. This audit answers, honestly:

1. Where did the last 42 milestones actually go?
2. What of Zenoh 1.9.0's public API is shipped on the wasm target vs. missing?
3. What is the shortest path back to the stated goal?

## Buckets

- **A. Core Zenoh capability delivered on wasm target** — the milestone ships a Zenoh 1.9.0 feature (from the upstream public API: `zenoh::open`, `session::put`, `session::get`, `declare_subscriber`, `declare_queryable`, `declare_publisher`, `Sample`, `Encoding`, `Priority`, key expressions, transports, etc.) exposed via the wasm/WIT/JS API.
- **B. Tegmentum-specific extension** — features NOT in upstream Zenoh 1.9.0. The DropNotice family (patches 0026-0033, 0050-0062) and its wrapper surface (`putStats`, `resetPutStats`, `dropNoticeGateStats`, `cadenceHistory`, `PrometheusExporter`, `PutStatsRateReporter`, `ReplayStorage`, `putWithAck`, `putBackoff`) are the bulk. These are our own inventions.
- **C. Test/CI/build/dev infrastructure** — GitHub Actions, badges, canary scripts, trace uploads, video capture, sig-server hardening, patch-canary sweeps, browser smoke drivers, publish infrastructure.
- **D. Wasm-target enablement plumbing** — WebRTC link + STUN/TURN/ICE/SDP + N-browser mesh + Chord multi-hop + multi-machine orchestration. Distinct from A because a native Rust Zenoh caller wouldn't need any of it — it's the test harness we use to exercise browser-mode Zenoh at scale.
- **E. Documentation / process** — investigations, design docs, milestone-index generators, front-matter back-fills, verification reproducers.

## Part 1 — Classification of all 173 milestones

### Bucket A: Core Zenoh capability on wasm (44 milestones ≈ 25 %)

| Milestone | Rationale |
|-----------|-----------|
| M1c-zenoh-util-restructuring | cfg-gates upstream `zenoh-util` so client-mode compiles on `wasm32-*` |
| M2-link-abstraction | Portable `Link` trait — foundation for any wasm transport |
| M2b-runtime-abstraction | Runtime/Clock/Random abstractions for wasm target |
| M2c-native-link-adapter | Native `LinkUnicastTrait` → portable `Link` adapter |
| M2d-wasi-tcp-link | First non-memory Link — `wasi:sockets/tcp` |
| M3-outer-reverse-adapter | Portable `Link` → upstream `LinkUnicastTrait` — closes M2c loop |
| M3-plan | Session-open plumbing design for portable Link |
| M4a-native-zenohd-interop | First M3-loop consumer against real `zenohd` |
| M4b-end-to-end-run | wasip2 guest opens Zenoh session against native `zenohd` |
| M4b-nested-block-on-audit | Nested `block_on` audit + patch 0016 (wasm scheduler fix) |
| M4b-spawn-blocking-audit | `spawn_blocking` audit + patch 0017 (wasm scheduler fix) |
| M4b-wasip2-tcp-interop | wasip2-native TCP interop prototype |
| M4c-browser-websocket-link | `web_sys::WebSocket` link for `wasm32-unknown-unknown` |
| M4c-browser-websocket-run | End-to-end run against real `zenohd` from Firefox |
| M4c-browser-run-follow-up | patch 0018 `wasm32-unknown-unknown` time fix |
| M5-plan | Component Model packaging roadmap |
| M5-p1-link-wit-round-trip | First WIT round-trip for `zenoh:runtime/link` |
| M5-p2a-clock-component | `zenoh:runtime/clock` WASI passthrough |
| M5-p2a-random-component | `zenoh:runtime/random` WASI passthrough |
| M5-p2a-wasi-tcp-component | `zenoh:runtime/link` over `WasiTcpLink` |
| M5-p2b-wit-split | WIT split into link/link-network/link-memory |
| M5-p2b-ws-browser-component | Browser WebSocket link component |
| M5-p3-session-component-design | Session component design record |
| M5-p4-session-component | Session component landed against real `zenohd` |
| M5-p5-browser-session | Composed browser session round-trip |
| M6-node-session | Node.js host swap for the session component |
| M7-deno-session | Deno host swap |
| M7-get-queryable | Get / Queryable / Reply completeness on WIT |
| M7-npm-package | `@tegmentum/zenoh-wasm` npm package |
| M8-cleanup-close-reconnect | `close-async` + reconnect state machine on session |
| M8-wrapper-catch-up | TS wrapper for query/queryable |
| M9-close-ack | Application-layer close-ack goodbye protocol |
| M9-patch-0021-peer-mode-wasm | Wasm peer-mode `start_peer` |
| M10-interim-concurrency-guard | JSPI concurrency guard on Session |
| M10-interim-handover | ZRuntime handover pre-stage patch 0022 |
| M11-net-zruntime-fix | Attempted `block_on` swap (Option A) |
| M12-net-zruntime-fix-path1 | ZRuntime drive fix Path 1 — partial success |
| M13-path2-attempt | Path 2 spawn-site cfg-split (did not ship) |
| M14-net-zruntime-pump | JS-driven pump + `session.pump(park-ms)` WIT export |
| M15-net-zruntime-distributed-pubsub | Distributed pub/sub on wasm — wake + yield |
| M16c-auto-pump | Auto-enable pump for client/peer modes |
| M16c-wake-polish | Wake polish (adaptive + shared dispatcher) |
| M26-wasm-router | `WhatAmI::Router` on wasm (patch 0038) |
| M27-router-unblock | Unblock `Session.open` for peer/router (patch 0042) |
| M30-wit-observability | `CongestionControl` on `put-with-options` (real Zenoh feature) |

### Bucket B: Tegmentum-specific extension — DropNotice / putStats / ReplayStorage / put-with-ack (44 milestones ≈ 25 %)

None of these appear in upstream Zenoh 1.9.0. Every patch in the 0026-0033 and 0050-0062 range is downstream-only.

| Milestone | Rationale |
|-----------|-----------|
| M17bc-backpressure-batch | `Session.putStats()` — wrapper-level extension (not in upstream) |
| M18-upstream-router-drop | patch 0026 `Face::push_drops` — downstream extension |
| M18-wrapper-polish | putBackoff, putWithAck, replay-on-reconnect — Tegmentum wrapper |
| M19-upstream-rebroadcast-drop | patch 0027 rebroadcast drop counter |
| M19-wrapper-polish-2 | putWithAckBackoff, BoundedReplayQueryable, ReplayStorage |
| M20-upstream-per-subscriber-drops | patch 0029 per-subscriber + DropReason |
| M20-wrapper-polish-3 | SqliteReplayStorage, IndexedDBReplayStorage |
| M21-wrapper-polish | PerKeyInMemoryReplayStorage, TTL eviction, ack composition |
| M22-observability | PutStatsRateReporter |
| M22-upstream-drops | patch 0030 `send_push_with_reason` drop-reason enrichment |
| M23-epoch-reset | patch 0032 cursor-anchored resetPutStats |
| M23-lru | patch 0031 bounded per-subscriber drop map |
| M23-prometheus | Prometheus exporter over our drop counters |
| M24-rate-reset | resetAtEpoch companion |
| M24-shard-lru | patch 0033 per-shard LRU |
| M25-faceclosed-test | patch 0035 unit test for FaceClosed drop reason |
| M25-shard-cap-config | patch 0037 wire cap through Config |
| M26-invariant-test | patch 0039 drop-counter invariant tests |
| M27-invariant-queue | patch 0041 QueueFull invariant tests |
| M27-live-config | patch 0040 live-update drops_by_subscriber cap |
| M28-live-config-hook | patch 0044 admin-space PUT → update_config |
| M28-other-drop-test | DropReason::Other integration test |
| M29-enamespace-other | patch 0045 ENamespace Other-drop test |
| M29-widen-schedule | patch 0046 SendOutcome — extend transport::schedule return |
| M29-wrapper-update-config | Session.updateConfig — funnels observability/** only |
| M30-remote-enamespace | patch 0047 remote-peer ENamespace test |
| M30-timeout-native | patch 0048 SendOutcome::Timeout integration test |
| M31-double-namespace | Doubly-namespaced ENamespace reachability analysis |
| M31-wasm-blockfirst | Wasm BlockFirst TX-stall probe |
| M32-throttle-probe | Throttled-loopback BlockFirst probe |
| M33-dropnotice | patch 0050 DropNotice MVP (aggregator + receiver + wasm surface) |
| M34-dropnotice-wire | patch 0051 DropNotice OAM wire delivery |
| M35-dropnotice-capability | patch 0052 DropNotice capability negotiation |
| M35-stress-probe | Wasm-side stress probe for OAM_DROP_NOTICE |
| M36-initsyn-bit | patch 0053 InitSyn SupportsDropNotice bit |
| M37-gate-audit | patch 0054 DropNotice wire-flush gate-audit counter |
| M37-retune-face | patch 0055 per-task retune of DropNotice cadence |
| M38-gate-audit-wit | patch 0056 WIT surface for gate-outcome stats |
| M38-retune-override | patch 0057 per-face cadence override map |
| M39-gate-audit-integration | patch 0059 gate-audit integration test |
| M39-gate-outcome-widen | patch 0060 widen tri-state to four-way outcome |
| M40-cadence-stats-surface | patch 0061 surface cadence-ms on gate stats |
| M42-face-cadence-history | patch 0062 bounded per-face cadence-transition ring |
| M42-node-integration-test | Node integration probe for dropNoticeGateStats |

### Bucket C: Test / CI / build / dev infrastructure (41 milestones ≈ 24 %)

| Milestone | Rationale |
|-----------|-----------|
| M8-publish-checklist | CI regression gate + tag-triggered publish |
| M8-size-optimization | wasm-strip + wasm-opt shrink pass in regen-runtime.sh |
| M9-github-packages | Publish to GitHub Packages instead of npmjs.com |
| M17a-m16b-repro-investigation | Stale-artifact bypass root-cause in webrtc e2e script |
| M18-bundlers | Vite/Webpack/esbuild bundler examples |
| M18-deno-distributed | Deno-side test publisher |
| M21-verify | Verification pass — no source changes |
| M22-harness-fold | Wrapper-polish e2e harness fold |
| M23-browser-smoke | Playwright Chromium IndexedDB smoke |
| M23-flake | Rate-floor flake fix |
| M24-cross-browser | Extend IDB smoke to Firefox + WebKit |
| M24-probe-doc | faceClosed empirical probe + docs |
| M25-cross-browser-ci | GitHub Actions cross-browser matrix |
| M25-regen-canary | `regen-canary.sh` runtime-baseline drift check |
| M26-canary-cache | Fix cargo incremental-cache gap in regen-runtime.sh |
| M26-toolchain-check | Weekly wasm-toolchain drift check |
| M26-trace-uploads | Playwright trace uploads on failure |
| M27-issue-dedupe | Dedupe-aware auto-issue + cold-cache regen |
| M27-video-capture | Opt-in WebM video capture |
| M28-auto-close | Auto-close drift tracking issue |
| M28-video-failonly | Fail-only WebM capture via rolling buffer |
| M29-ci-polish | Auto-close recurrence + nightly video runs |
| M30-nightly-badge | Nightly cross-browser status roll-up |
| M31-readme-badge | README shields.io badge |
| M32-issue-footer | Machine-parseable JSON footer on nightly issue |
| M32-sigport-fix | Pidfile-based sig-server port ownership |
| M33-manifest | Per-shard sig-server manifest |
| M33-throttle-ci | Linux CI job for throttled BlockFirst probe |
| M34-redis-manifest | Cross-machine sig-server discovery via Redis |
| M34-throttle-inline | Inline throttle-probe classification on nightly issue |
| M35-redis-scan | Non-blocking SCAN for driver-side Redis manifest reads |
| M37-throttled-runs | Throttled-stress runs + CI wiring |
| M38-combined-stack-verify | Combined-stack verification of M37 tracks |
| M38-throttle-nightly | Throttled-stress promoted to nightly cell |
| M39-dead-code-audit | Dead-code audit for Face-side DropNotice surface |
| M40-combined-stack-verify-2 | Combined-stack verification of M39 tracks |
| M40-nightly-badge-live | Live validation of throttle-nightly badge |
| M41-badge-hosting-fix | Move badge JSON to gist for private-repo render |
| M41-combined-stack-verify-3 | Combined-stack verification of patch 0061 |
| M41-throttle-canary-fix | Distinguish already-applied from unclean-apply |
| M42-workflow-canary-sweep | Apply 4-way patch-canary check across workflows |

### Bucket D: Wasm-target enablement plumbing — WebRTC / Chord / NAT (29 milestones ≈ 17 %)

Distinct from A because a native Rust Zenoh caller does not need any of it. This is exclusively test-harness infrastructure to exercise browser-mode Zenoh at scale.

| Milestone | Rationale |
|-----------|-----------|
| M7-webrtc-transport | Bespoke `zenoh:host/webrtc` RTCDataChannel link |
| M8-webrtc-two-browser | Two-browser WebRTC link-level round-trip |
| M16b-webrtc-session-in-browser | Router-in-browser session-level WebRTC |
| M19-webrtc-scale | STUN/TURN + N-browser mesh (test scale) |
| M20-webrtc-mesh | patch 0028 mesh + JWT/wss/Redis signalling hardening |
| M22-webrtc-fix | Revert M20 unconditional teardown |
| M23-mesh | patch 0028 consumer + Chord + p2p3 race + debounce |
| M24-mesh-unblock | Chord unblock + DC-open buffering |
| M25-chord-multihop | Chord multi-hop investigation (diagnostic patch 0036) |
| M28-chord-verify | Chromium headless verification of Chord |
| M29-chord-scaling | Chord scales beyond N=5 |
| M30-chord-large | Chord N=15, N=20 |
| M31-chord-multi-orch | Two-orchestrator Chord N=30, N=40 |
| M31-chord-n30 | Single-machine Chord N=30 |
| M32-multi-machine | Two sig-server instances via Redis pub/sub |
| M33-mesh-scale | HOLD_AFTER_DONE_MS + N=60/N=80 |
| M34-mesh-verify | Mesh verification at N=80/N=100/N=120 |
| M35-chord-fragmentation | Chord ring collapse fix at N=100 |
| M36-chord-verify | Empirical N ≈ 50-60 same-machine RAM ceiling |
| M37-nat-design | Real-NAT WebRTC deployment design |
| M37-split-machine | Split-machine harness design |
| M38-nat-impl-phase1 | STUN reflexive-address discovery |
| M39-nat-impl-phase2 | TURN relay integration |
| M39-orchestrator-nat | Orchestrator STUN pass-through |
| M40-nat-impl-phase3 | ICE candidate trickling |
| M40-nat-impl-phase4 | SDP negotiation extensions |
| M41-nat-latency-instrument | Per-pair NAT trickle latency timing |
| M41-nat-turn-live | Real TURN verification with coturn |
| M42-nat-live-browser | Live-browser closeout for TURN + latency |

### Bucket E: Documentation / process (14 milestones ≈ 8 %)

| Milestone | Rationale |
|-----------|-----------|
| M5-p3-open-questions | Prioritised open questions design doc |
| M9-demo-app | Presence-board demo (not a shipped feature) |
| M10-net-zruntime-investigation | Design-only characterisation |
| M13-stall-investigation | Root-cause of the 1/25 delivery stall |
| M14-verify-jco | JSPI reproducer (H7) |
| M14-verify-unpark | wasip2 no-cross-thread-unpark reproducer |
| M15-verify-h8 | JSPI suspending host-import reproducer |
| M15-verify-wake | Wake-injection fix candidate reproducer |
| M16a-distributed-demo | Distributed demo friction record |
| M16d-preview3-migration | WASI Preview 3 migration plan (design only) |
| M32-remote-router-design | Remote-router fan-out drop-visibility design |
| M34-front-matter | YAML front-matter + docs/MILESTONES.md generator |
| M35-front-matter-backfill | Front-matter back-fill for M1-M21 |
| M42-observability-namespace | Design doc for WIT observability sub-interface |

### Bucket totals (172 classified + 1 unclassified index entry ≈ 173)

| Bucket | Count | Percent |
|--------|------:|--------:|
| A. Core Zenoh capability on wasm | 44 | 25 % |
| B. Tegmentum extension (DropNotice / putStats family) | 44 | 25 % |
| C. Test / CI / build infrastructure | 41 | 24 % |
| D. Wasm-target enablement plumbing (WebRTC / Chord / NAT) | 29 | 17 % |
| E. Documentation / process | 14 | 8 % |

## Part 2 — Zenoh 1.9.0 capability gap analysis

Capabilities enumerated from `upstream/zenoh/zenoh/src/api/session.rs` + `publisher.rs` + `liveliness.rs` + `builders/`.

### Status legend

- **Shipped** — a wasm caller can invoke the capability today through the WIT surface + JS wrapper.
- **Partial** — the wasm caller can invoke a subset, or upstream only, but a first-class surface is missing.
- **Missing** — no WIT method, no wrapper, no plan.

| Zenoh capability | Status | Reference (milestone / patch / file) |
|------------------|--------|--------------------------------------|
| `zenoh::open(config)` — session lifecycle | Shipped | M5-p4 (`wit/session.wit` `open`) |
| `session.close()` | Shipped | M8 (fire-and-forget) |
| `session.close_async()` (peer-ack) | Shipped | M8-cleanup-close-reconnect |
| `session.put(keyexpr, payload)` — basic put | Shipped | M5-p4 |
| `session.put(...).encoding(...)` | Missing | WIT `put` takes only key + payload; no `encoding` arg |
| `session.put(...).congestion_control(...)` | Shipped | M30-wit-observability (`put-with-options`) |
| `session.put(...).priority(...)` | Missing | no WIT method takes `priority` |
| `session.put(...).express(...)` | Missing | no WIT surface |
| `session.put(...).reliability(...)` | Missing | no WIT surface |
| `session.put(...).attachment(...)` | Missing | no WIT surface for attachment payload |
| `session.put(...).timestamp(...)` | Missing | inbound `sample.timestamp-ns` is present; put-side is not |
| `session.delete(keyexpr)` | Missing | no `delete` WIT method |
| `Sample::kind()` — Put vs Delete | Missing | WIT `sample` record has no `kind` field |
| `session.get(selector, ...)` — basic query | Shipped | M7-get-queryable |
| `session.get(...).consolidation(...)` | Shipped | M7-get-queryable (`query-consolidation`) |
| `session.get(...).target(...)` (BestMatching / All / AllComplete) | Missing | no WIT surface |
| `session.get(...).timeout(...)` | Missing | no WIT surface |
| `session.get(...).payload(...)` + `.encoding(...)` | Partial | `get` accepts `option<list<u8>>` payload; no encoding |
| `session.declare_subscriber(keyexpr, ...)` | Shipped | M5-p4 |
| Subscriber `allowed_origin` (`Locality::SessionLocal|Remote|Any`) | Missing | no WIT surface |
| `session.declare_queryable(keyexpr, ...)` | Shipped | M7-get-queryable |
| Queryable `complete(bool)` | Missing | not exposed on WIT |
| `session.declare_publisher(keyexpr, ...)` | Missing | no `declare-publisher` WIT method; a publisher-scoped `put`/`delete` object doesn't exist |
| `session.declare_querier(keyexpr, ...)` | Missing | no WIT surface |
| `session.declare_keyexpr(keyexpr)` (KE aliasing / interning) | Missing | no WIT surface; every put/subscribe re-parses |
| `session.liveliness().declare_token(...)` | Missing | no `liveliness` sub-interface |
| `session.liveliness().declare_subscriber(...)` | Missing | ditto |
| `session.liveliness().get(...)` | Missing | ditto |
| `session.info()` — zid, routers, peers | Missing | WIT has no `info` accessor |
| `session.zid()` | Missing | not exposed |
| `session.new_timestamp()` (HLC) | Missing | no HLC accessor |
| `session.hlc()` | Missing | ditto |
| KeyExpr operations — `includes`, `intersects`, `join`, `concat` | Missing | WIT accepts key exprs as strings; no operations |
| Encoding registry (application/json etc.) | Partial | inbound `sample.encoding` is a string; no send-side setter |
| Congestion control — `Drop`, `Block`, `BlockFirst` | Shipped | M30-wit-observability |
| Priority (RealTime … Background, 8 levels) | Missing | no WIT surface |
| Reliability (Reliable, BestEffort) | Missing | no WIT surface |
| Sample source-info (zid + sn) | Shipped | M5-p4 (`sample.source-info`) |
| Reply source-info | Shipped | M7-get-queryable |
| `MatchingListener` / `matching_status` | Missing | no WIT surface |
| Publisher declaration + publisher put/delete | Missing | ties to `declare_publisher` — none |
| Storage plugins (`zenoh_backend_traits`) | Missing | wasm has no plugin loader story |
| Admin-space read (`@/router/**` PUT/GET) | Partial | `update-config` writes observability/**; no read |
| Access Control Lists (ACL) | Missing | upstream config `access_control` block; no WIT surface |
| Namespaces (`Config::namespace`) | Missing | ENamespace plumbing exists for drop tests, not user config |
| Multicast scouting (`Config::scouting.multicast`) | Missing | wasm can't do UDP multicast; no plan |
| gossip scouting | Missing | no WIT surface |
| Transport: TCP (native to router) | Shipped (via WebSocket) | M4c-browser-websocket-link |
| Transport: WebSocket (browser dial) | Shipped | M4c |
| Transport: WasiTcp (wasmtime dial) | Shipped | M4b + M5-p2a |
| Transport: WebRTC (browser-to-browser) | Shipped | M7-webrtc-transport |
| Transport: UDP unicast | Missing | no WIT surface |
| Transport: TLS | Missing | no WIT surface (browsers get wss via M20 hardening, but no cert plumbing) |
| Transport: QUIC | Missing | no WIT surface |
| Transport: unixsock, serial, vsock | Missing | (native-only in upstream; not planned) |
| Auth: `usrpwd` | Missing | no WIT surface |
| Auth: TLS mutual | Missing | no WIT surface |
| Auth: `pubkey` | Missing | no WIT surface |
| Compression: `LZ4` on link | Missing | no WIT surface |
| Router mode (`WhatAmI::Router`) on wasm | Shipped | M26-wasm-router (patch 0038) |
| Peer mode on wasm | Shipped | M9-patch-0021-peer-mode-wasm |
| Client mode on wasm | Shipped | M4a onwards |
| Session `undeclare(...)` for a subscriber/queryable | Partial | subscription/queryable resources have `close()` — semantics roughly equivalent |
| Session cancellation token | Missing | no WIT surface |
| SHM (shared memory) | Missing | not applicable to wasm target; not planned |
| Downsampling interceptor / LowPassFilter / QoS interceptors | Missing | no WIT surface |
| Drop counters (`push_drop_count`, `drops_by_reason`, ...) | Shipped (Tegmentum extension) | patches 0026-0033 — but these are OUR patches, not upstream 1.9.0 |
| DropNotice OAM frame | Shipped (Tegmentum extension) | patches 0050-0062 — downstream-only |

## Part 3 — Distillation

### Bucket percentages

| Bucket | % of milestones |
|--------|----------------:|
| A. Core Zenoh capability on wasm | **25 %** |
| B. Tegmentum DropNotice / observability extension | **25 %** |
| C. Test / CI / build infrastructure | **24 %** |
| D. Wasm-target enablement (WebRTC / Chord / NAT) | **17 %** |
| E. Documentation / process | **8 %** |

Roughly three-quarters (66 %) of the last 42 milestones' effort went to work that does NOT advance the stated goal ("Full Zenoh for WebAssembly, Zenoh 1.9.0"). The single largest contributor is a bespoke DropNotice observability family (~25 %) that has no counterpart in upstream Zenoh 1.9.0 and no promised upstream contribution path.

### Top 5 missing Zenoh capabilities ranked by "distance from shipping"

Ordered smallest-delta first. Each item is a real feature a Rust caller of `zenoh` 1.9.0 can use today that a wasm caller cannot.

1. **`Publisher` declaration + publisher-scoped `put`/`delete`** — one WIT resource (`publisher`) with `put(payload)`, `delete()`, `undeclare()`. Session gets `declare-publisher(keyexpr) -> publisher`. **~1 WIT method + 1 resource + 1 wrapper class.** Upstream already provides everything; this is pure WIT plumbing.
2. **`session.delete(keyexpr)` + `sample.kind` (Put / Delete)** — the Delete half of Zenoh's pub/sub model is entirely missing. **~1 WIT method + 1 field on `sample` record + wrapper.**
3. **`Attachment` payload on put + get + reply + sample** — Zenoh's out-of-band metadata channel. Every `put`/`get`/`reply` in upstream takes an optional attachment; every `sample`/`reply` surfaces it. **~1 optional field on 4 WIT methods + 1 field on 2 records + wrapper.**
4. **`Priority` + `Reliability` on put + publisher declaration** — two enums, plumbed through the same builder chain as `CongestionControl` (which is already shipped via M30). **~2 variant additions + 2 optional fields on `put-with-options` + wrapper.**
5. **`Encoding` on put + publisher + reply** — inbound samples already carry encoding; setting it on send is missing. **~1 optional field on `put-with-options` + wrapper.**

Second tier (larger delta but still an incremental WIT method, no upstream patch):
- **Liveliness tokens + liveliness subscribers + liveliness get** — a whole `liveliness` sub-interface, but semantically it's put/subscribe on a special key space with an existence contract. ~1 WIT sub-interface, ~200 LOC wrapper.
- **`session.info()` — zid, routers, peers** — trivial accessor, useful for every diagnostic caller.
- **`declare_keyexpr` (KE aliasing / interning)** — perf feature, moderate wire-format work.
- **Get options: `target` + `timeout`** — two more fields on the `get` WIT method.

Third tier (real work, not just a WIT method):
- **UDP unicast, TLS, QUIC transports** — each requires a new host capability + link component + wire.
- **Auth (usrpwd, TLS mutual, pubkey)** — config surface + link-level integration.
- **Compression (LZ4)** — link-level negotiation.
- **Storage plugins** — no wasm plugin story exists; large architectural gap.
- **ACL / interceptors / downsampling** — config + interceptor chain plumbing.

### Honest assessment of scope drift M22-M42

The M1-M16 arc did what the project set out to do: it ported upstream Zenoh 1.9.0 to `wasm32-wasip2` and `wasm32-unknown-unknown`, packaged it as a WIT-boundaried Component Model artifact, and proved it end-to-end across wasmtime, Firefox, Chromium, Node.js, and Deno. That is genuine "Full Zenoh for WebAssembly" work.

From M17 onwards the project silently changed goals. The DropNotice observability family (patches 0026-0033, 0050-0062, roughly 25 % of all milestones and every patch we authored after 0026) is a Tegmentum-invented feature set that shipped as if it were upstream Zenoh — new WIT methods, new record fields, new counters, all documented in the codebase as if they were part of Zenoh 1.9.0. They are not. Meanwhile the actual Zenoh 1.9.0 surface remained frozen at its M5-M9 shape: no Publisher, no Delete, no Attachment, no Priority, no Reliability, no Liveliness, no Encoding-on-put, no session.info(), no declare_keyexpr. A wasm consumer today can put and get and subscribe and query, and that is nearly the entire public API they have access to — Zenoh 1.9.0's API surface as a Rust caller sees it is roughly 5x larger.

The WebRTC / Chord / NAT track (17 %) is a related but distinct drift: it is legitimate infrastructure for browser-to-browser Zenoh, but it grew a test-harness of its own (multi-orchestrator, multi-machine, Redis-backed sig-server, STUN/TURN/ICE/SDP verification) that is now larger than the surface it exercises. Whole milestones (M31-chord-multi-orch, M32-multi-machine, M33-manifest, M34-redis-manifest, M41-nat-turn-live) are about the harness, not about Zenoh.

The CI/build/dev-infra track (24 %) is defensible in isolation — nightly badges, cross-browser matrices, patch canaries — but 41 milestones is disproportionate to what it protects (a single WIT surface + 62 patches). Several milestones (M40-nightly-badge-live, M41-badge-hosting-fix, M41-throttle-canary-fix, M42-workflow-canary-sweep) are second- and third-order fixes to earlier CI milestones. This is a smell.

**Recommendation for the next milestone bucket (M43+):** freeze DropNotice, freeze WebRTC/NAT infra, freeze CI hygiene. Return to the stated goal by shipping the top-5 missing Zenoh 1.9.0 capabilities (Publisher, Delete/Kind, Attachment, Priority/Reliability, Encoding-on-put). Each is a well-scoped WIT + wrapper change (est. 1-3 milestones total), needs no upstream patch, and directly closes the largest gap between "Zenoh for WebAssembly" and "actual Zenoh 1.9.0 for WebAssembly". Deprecate or upstream-contribute the DropNotice family — carrying 12 downstream patches against an unmerged extension is unsustainable and the WIT surface it added (`putStats`, `dropNoticeGateStats`, `cadenceHistory`, `updateConfig`) is not what a Zenoh user expects.
