# Milestone Index

Chronological + topical index for the M1c-M32 landing docs under
`docs/`. Every `docs/milestone-*.md` file is linked from at least one
of the topic sections below; the two non-milestone design records
(`docs/wasm-portability-audit.md`, `docs/wasi-capability-map.md`) are
listed under **Foundation**.

For the story arc of a particular subsystem, jump to the
[Topic index](#topic-index) below. For a raw one-line-per-doc list in
landing order, use the [Chronological table](#chronological-table).

---

## Chain highlights

Cross-milestone story arcs — each arc reads best in order.

### Chord multi-hop (M25 → M26 → M27 → M28 → M29 → M30 → M31)

Peer HAT is single-hop by construction; the arc trades peer HAT for
router HAT on wasm and then chases the scaling ceiling.

- **[M25-chord-multihop](milestone-25-chord-multihop.md)** — diagnosis:
  peer HAT caps N-browser Chord meshes at `distinct=2/4` (direct
  neighbours only). Fix deferred; requires wasm `WhatAmI::Router`.
- **[M26-wasm-router](milestone-26-wasm-router.md)** — patch 0038
  enables `WhatAmI::Router` on wasm, unblocking multi-hop via
  linkstate `Network` trees.
- **[M27-router-unblock](milestone-27-router-unblock.md)** — patch 0042
  fixes the wasm `Session.open` hang under router mode
  (`tokio::time::sleep` inside `tokio::select!` never resolves under
  wasm noop-waker spin; forces the fast-path).
- **[M28-chord-verify](milestone-28-chord-verify.md)** — crowning
  verification: three consecutive N=5 runs on Chromium headless each
  observe `distinct=4/4` per peer.
- **[M29-chord-scaling](milestone-29-chord-scaling.md)** — router-HAT
  Chord verified at N=7 and N=10.
- **[M30-chord-large](milestone-30-chord-large.md)** — N=15 and N=20.
- **[M31-chord-n30](milestone-31-chord-n30.md)** /
  **[M31-chord-multi-orch](milestone-31-chord-multi-orch.md)** —
  single-machine ceiling at N=30 (via CDP attach stagger); two-
  orchestrator harness pushes to N=40.
- **[M32-multi-machine](milestone-32-multi-machine.md)** — two
  sig-server instances federate a Chord mesh via Redis pub/sub,
  clearing the single-host bottleneck.

### DropReason coverage (M17-bc → M32)

Each patch widens what a publisher can see about *why* a sample got
dropped downstream.

- **[M17-bc](milestone-17bc-backpressure-batch.md)** — introduces
  publisher-side `putStats` + `nextSampleBatch`.
- **[M18-upstream](milestone-18-upstream-router-drop.md)** — patch
  0026: real router-drop counter in `putStats`.
- **[M19-upstream](milestone-19-upstream-rebroadcast-drop.md)** —
  patch 0027: router-side re-broadcast drop counter.
- **[M20-upstream](milestone-20-upstream-per-subscriber-drops.md)** —
  patch 0029: per-subscriber + drop-reason + reset (five-slot
  `DropReason` array).
- **[M22-upstream-drops](milestone-22-upstream-drops.md)** — patch
  0030: drop-reason enrichment (three of five slots go live via
  `send_push_with_reason`).
- **[M23-lru](milestone-23-lru.md)** / **[M23-epoch-reset](milestone-23-epoch-reset.md)** —
  bounded per-subscriber drop map via patch 0031; cursor-anchored
  `resetPutStats` (epoch reset).
- **[M24-shard-lru](milestone-24-shard-lru.md)** — patch 0033:
  per-shard LRU + configurable cap.
- **[M25-shard-cap-config](milestone-25-shard-cap-config.md)** — wires
  the cap through `zenoh::Config`.
- **[M25-faceclosed-test](milestone-25-faceclosed-test.md)** —
  deterministic `Mux::send_push_with_reason` FaceClosed unit test.
- **[M26-invariant-test](milestone-26-invariant-test.md)** /
  **[M27-invariant-queue](milestone-27-invariant-queue.md)** —
  counter-invariant integration tests at `route_data`; QueueFull +
  mixed-reason.
- **[M27-live-config](milestone-27-live-config.md)** /
  **[M28-live-config-hook](milestone-28-live-config-hook.md)** —
  live-resize `drops_by_subscriber` cap via `update_config`; wired
  through adminspace.
- **[M28-other-drop-test](milestone-28-other-drop-test.md)** —
  `DropReason::Other` integration test; full coverage matrix.
- **[M29-widen-schedule](milestone-29-widen-schedule.md)** — widens
  transport schedule so `SendOutcome` distinguishes `Timeout` from
  `QueueFull`.
- **[M29-enamespace-other](milestone-29-enamespace-other.md)** —
  `ENamespace`-wrapped `DropReason::Other` integration test.
- **[M29-wrapper-update-config](milestone-29-wrapper-update-config.md)** —
  exposes `Session.updateConfig()` on the wasm/js wrapper.
- **[M30-remote-enamespace](milestone-30-remote-enamespace.md)** —
  remote-peer `ENamespace(Mux)` integration test.
- **[M30-timeout-native](milestone-30-timeout-native.md)** — native
  `SendOutcome::Timeout` integration test.
- **[M30-wit-observability](milestone-30-wit-observability.md)** —
  surfaces `CongestionControl` on put + `PutStats.dropsBySubscriberCap`
  through WIT.
- **[M32-remote-router-design](milestone-32-remote-router-design.md)** —
  design doc: remote-router fan-out drop visibility (M33+ picks a
  path).

### CI hardening (M23 → M32)

Cross-browser + toolchain-drift + auto-issue lifecycle.

- **[M23-browser-smoke](milestone-23-browser-smoke.md)** — first real-
  browser `IndexedDBReplayStorage` smoke.
- **[M24-cross-browser](milestone-24-cross-browser.md)** — Firefox +
  WebKit IndexedDB smoke.
- **[M25-cross-browser-ci](milestone-25-cross-browser-ci.md)** —
  GitHub Actions matrix.
- **[M25-regen-canary](milestone-25-regen-canary.md)** — runtime-
  baseline drift check.
- **[M26-toolchain-check](milestone-26-toolchain-check.md)** — weekly
  regen + byte-compare for wasm toolchain drift.
- **[M26-canary-cache](milestone-26-canary-cache.md)** — closes a
  cargo incremental-cache gap in `regen-runtime.sh`.
- **[M26-trace-uploads](milestone-26-trace-uploads.md)** — Playwright
  traces on failure.
- **[M27-issue-dedupe](milestone-27-issue-dedupe.md)** — auto-issue on
  repeated drift + weekly cold-regen byte-compare.
- **[M27-video-capture](milestone-27-video-capture.md)** — opt-in WebM
  video on `workflow_dispatch`.
- **[M28-auto-close](milestone-28-auto-close.md)** — auto-close
  toolchain-drift tracking issue on two consecutive greens.
- **[M28-video-failonly](milestone-28-video-failonly.md)** — driver-
  side rolling buffer for fail-only WebM capture.
- **[M29-ci-polish](milestone-29-ci-polish.md)** — recurrence-comment
  gate + nightly scheduled video runs.
- **[M30-nightly-badge](milestone-30-nightly-badge.md)** — daily
  nightly-status issue update from `listWorkflowRuns`.
- **[M31-readme-badge](milestone-31-readme-badge.md)** — shields.io
  nightly badge in `README.md`.
- **[M32-issue-footer](milestone-32-issue-footer.md)** — machine-
  parseable JSON footer on nightly-status issue body.
- **[M32-sigport-fix](milestone-32-sigport-fix.md)** — pidfile-based
  sig-server port ownership.
- **[M32-throttle-probe](milestone-32-throttle-probe.md)** —
  throttled-loopback BlockFirst TX-drain probe.

### Net ZRuntime → distributed pub/sub (M10 → M15)

The wasm scheduler bring-up. Two "did NOT ship" landings and three
verify-what-didn't-work reproducers before M15 delivered a live
25/25 distributed run.

- **[M10-net-zruntime-investigation](milestone-10-net-zruntime-investigation.md)** —
  root-cause: net-side `ZRuntime` never drives.
- **[M10-interim-handover](milestone-10-interim-handover.md)** — patch
  0022: cfg-split ZRuntime handover on wasm.
- **[M10-interim-concurrency-guard](milestone-10-interim-concurrency-guard.md)** —
  per-Session JSPI concurrency mutex.
- **[M11-net-zruntime-fix](milestone-11-net-zruntime-fix.md)** —
  Option A infeasible.
- **[M12-net-zruntime-fix-path1](milestone-12-net-zruntime-fix-path1.md)** —
  Path 1 attempted; ship-gate not met, rolled back.
- **[M13-path2-attempt](milestone-13-path2-attempt.md)** — Option D
  identical failure to Path 1.
- **[M13-stall-investigation](milestone-13-stall-investigation.md)** —
  root cause: router lease expiry.
- **[M14-net-zruntime-pump](milestone-14-net-zruntime-pump.md)** —
  patch 0023: fast `Session.open` + JS-driven pump opt-in.
- **[M14-verify-unpark](milestone-14-verify-unpark.md)** /
  **[M14-verify-jco](milestone-14-verify-jco.md)** — hypothesis
  reproducers, both REFUTED.
- **[M15-verify-wake](milestone-15-verify-wake.md)** /
  **[M15-verify-h8](milestone-15-verify-h8.md)** — H8 CONFIRMED
  (JSPI-suspending host-import freezes wheel polling); wake alone
  REFUTED — need wake + yield_now.
- **[M15-net-zruntime-distributed-pubsub](milestone-15-net-zruntime-distributed-pubsub.md)** —
  ships: distributed pub/sub on wasm, 25/25 samples over three runs.

---

## Chronological table

Dates are the commit date the doc first landed on `main`. Rows sort
by (date, milestone number, sub-name). All 127 `milestone-*.md`
files are listed.

| Date | Milestone | Doc |
|------|-----------|-----|
| 2026-07-29 | M1c | [zenoh-util wasm restructuring](milestone-1c-zenoh-util-restructuring.md) |
| 2026-07-29 | M2a | [portable link abstraction](milestone-2-link-abstraction.md) |
| 2026-07-29 | M2b | [runtime + clock + random abstractions](milestone-2b-runtime-abstraction.md) |
| 2026-07-29 | M2c | [native LinkUnicastTrait adapter](milestone-2c-native-link-adapter.md) |
| 2026-07-29 | M2d | [wasi:sockets/tcp Link impl](milestone-2d-wasi-tcp-link.md) |
| 2026-07-29 | M3 | [session-open plumbing plan](milestone-3-plan.md) |
| 2026-07-29 | M3 | [outer reverse adapter](milestone-3-outer-reverse-adapter.md) |
| 2026-07-30 | M4a | [native zenohd interop](milestone-4a-native-zenohd-interop.md) |
| 2026-07-30 | M4b | [wasip2 TCP interop design](milestone-4b-wasip2-tcp-interop.md) |
| 2026-07-30 | M4b | [end-to-end run against real zenohd](milestone-4b-end-to-end-run.md) |
| 2026-07-30 | M4b | [nested block_on audit](milestone-4b-nested-block-on-audit.md) |
| 2026-07-30 | M4b | [spawn_blocking audit](milestone-4b-spawn-blocking-audit.md) |
| 2026-07-30 | M4c | [browser WebSocket Link impl](milestone-4c-browser-websocket-link.md) |
| 2026-07-30 | M4c | [browser WebSocket end-to-end run](milestone-4c-browser-websocket-run.md) |
| 2026-07-30 | M4c | [browser-run patch 0018 landing narrative](milestone-4c-browser-run-follow-up.md) |
| 2026-07-30 | M5 | [Component Model packaging plan](milestone-5-plan.md) |
| 2026-07-30 | M5-P1 | [link WIT round-trip](milestone-5-p1-link-wit-round-trip.md) |
| 2026-07-30 | M5-P2a | [WASI-passthrough clock](milestone-5-p2a-clock-component.md) |
| 2026-07-30 | M5-P2a | [WIT random component](milestone-5-p2a-random-component.md) |
| 2026-07-30 | M5-P2a | [zenoh:runtime/link over WasiTcpLink](milestone-5-p2a-wasi-tcp-component.md) |
| 2026-07-30 | M5-P2b | [split link WIT into three interfaces + two worlds](milestone-5-p2b-wit-split.md) |
| 2026-07-30 | M5-P2b | [browser WebSocket link component](milestone-5-p2b-ws-browser-component.md) |
| 2026-07-30 | M5-P3 | [session component design](milestone-5-p3-session-component-design.md) |
| 2026-07-30 | M5-P3 | [open questions needing human input](milestone-5-p3-open-questions.md) |
| 2026-07-30 | M5-P4 | [session component landing record](milestone-5-p4-session-component.md) |
| 2026-07-30 | M5-P5 | [browser session round-trip](milestone-5-p5-browser-session.md) |
| 2026-07-30 | M6 | [Node.js host session round-trip](milestone-6-node-session.md) |
| 2026-07-30 | M7 | [Deno host session round-trip](milestone-7-deno-session.md) |
| 2026-07-30 | M7 | [Get/Queryable functional completeness](milestone-7-get-queryable.md) |
| 2026-07-30 | M7 | [@tegmentum/zenoh-wasm npm package](milestone-7-npm-package.md) |
| 2026-07-30 | M7 | [browser WebRTC link transport](milestone-7-webrtc-transport.md) |
| 2026-07-30 | M8 | [close-async + reconnect logic](milestone-8-cleanup-close-reconnect.md) |
| 2026-07-30 | M8 | [publish infrastructure checklist](milestone-8-publish-checklist.md) |
| 2026-07-30 | M8 | [session component size optimisation](milestone-8-size-optimization.md) |
| 2026-07-30 | M8 | [two-browser WebRTC (Chromium bisection + link-level demo)](milestone-8-webrtc-two-browser.md) |
| 2026-07-30 | M8 | [TS wrapper catch-up for query/queryable](milestone-8-wrapper-catch-up.md) |
| 2026-07-30 | M9 | [application-layer close-ack goodbye protocol](milestone-9-close-ack.md) |
| 2026-07-30 | M9 | [realistic consumer application demo](milestone-9-demo-app.md) |
| 2026-07-30 | M9 | [GitHub Packages publish path](milestone-9-github-packages.md) |
| 2026-07-30 | M9 | [patch 0021 — wasm peer-mode start_peer](milestone-9-patch-0021-peer-mode-wasm.md) |
| 2026-07-31 | M10 | [Net ZRuntime drive investigation](milestone-10-net-zruntime-investigation.md) |
| 2026-07-31 | M10-interim | [ZRuntime handover pre-stage (patch 0022)](milestone-10-interim-handover.md) |
| 2026-07-31 | M10-interim | [JSPI concurrency guard in the TS wrapper](milestone-10-interim-concurrency-guard.md) |
| 2026-07-31 | M11 | [Net ZRuntime drive fix (Option A did NOT work)](milestone-11-net-zruntime-fix.md) |
| 2026-07-31 | M12 | [Net ZRuntime drive fix, Path 1 (partial success)](milestone-12-net-zruntime-fix-path1.md) |
| 2026-07-31 | M13 | [Net ZRuntime drive fix, Path 2 (did NOT ship)](milestone-13-path2-attempt.md) |
| 2026-07-31 | M13 | [sustained-throughput stall investigation](milestone-13-stall-investigation.md) |
| 2026-07-31 | M14 | [JS-driven pump architecture (partial ship)](milestone-14-net-zruntime-pump.md) |
| 2026-07-31 | M14-verify | [wasip2 no-cross-thread-unpark reproducer (H6)](milestone-14-verify-unpark.md) |
| 2026-07-31 | M14-verify | [jco/JSPI hypothesis reproducer (H7)](milestone-14-verify-jco.md) |
| 2026-07-31 | M15 | [distributed pub/sub on wasm — 25/25 samples](milestone-15-net-zruntime-distributed-pubsub.md) |
| 2026-07-31 | M15-verify | [wake injection fix candidate — REFUTED alone](milestone-15-verify-wake.md) |
| 2026-07-31 | M15-verify | [H8 CONFIRMED — JSPI-suspending host-import × tokio scheduler](milestone-15-verify-h8.md) |
| 2026-07-31 | M16a | [distributed consumer app friction record](milestone-16a-distributed-demo.md) |
| 2026-07-31 | M16b | [router-in-browser (session-level WebRTC)](milestone-16b-webrtc-session-in-browser.md) |
| 2026-07-31 | M16c | [auto-enable the pump for client / peer](milestone-16c-auto-pump.md) |
| 2026-07-31 | M16c | [wake polish (auto-pump + adaptive tuning + shared dispatcher)](milestone-16c-wake-polish.md) |
| 2026-07-31 | M16d | [WASI Preview 3 migration plan](milestone-16d-preview3-migration.md) |
| 2026-07-31 | M17a | [M16-b reproduction sensitivity investigation](milestone-17a-m16b-repro-investigation.md) |
| 2026-07-31 | M17-bc | [publisher-side observability + batch subscription API](milestone-17bc-backpressure-batch.md) |
| 2026-07-31 | M18 | [wrapper polish (pump priority + putBackoff + put_with_ack + replay)](milestone-18-wrapper-polish.md) |
| 2026-07-31 | M18 | [bundler examples (Vite / Webpack / esbuild)](milestone-18-bundlers.md) |
| 2026-07-31 | M18-deno | [Deno-side distributed publisher](milestone-18-deno-distributed.md) |
| 2026-07-31 | M18-upstream | [router-drop counter via patch 0026](milestone-18-upstream-router-drop.md) |
| 2026-07-31 | M19 | [wrapper polish 2 (five follow-ups on top of M18)](milestone-19-wrapper-polish-2.md) |
| 2026-07-31 | M19 | [WebRTC scale — STUN/TURN + N-browser mesh](milestone-19-webrtc-scale.md) |
| 2026-07-31 | M19-upstream | [router re-broadcast drop counter via patch 0027](milestone-19-upstream-rebroadcast-drop.md) |
| 2026-07-31 | M20 | [wrapper polish 3 — persistent ReplayStorage backends](milestone-20-wrapper-polish-3.md) |
| 2026-07-31 | M20-upstream | [per-subscriber + drop-reason + reset via patch 0029](milestone-20-upstream-per-subscriber-drops.md) |
| 2026-07-31 | M20-webrtc | [mesh scale — patch 0028 + topology utility + sig-server hardening](milestone-20-webrtc-mesh.md) |
| 2026-07-31 | M21 | [wrapper polish (post-M20 recovery + drop-observability)](milestone-21-wrapper-polish.md) |
| 2026-07-31 | M21 | [verification pass over M19 + M20 partial ships](milestone-21-verify.md) |
| 2026-07-31 | M22 | [observability polish (rate reporter + reset semantics)](milestone-22-observability.md) |
| 2026-07-31 | M22 | [wrapper-polish e2e harness fold](milestone-22-harness-fold.md) |
| 2026-07-31 | M22-upstream | [drop-reason enrichment via patch 0030](milestone-22-upstream-drops.md) |
| 2026-07-31 | M22-webrtc-fix | [restore m19-webrtc-mesh e2e](milestone-22-webrtc-fix.md) |
| 2026-08-01 | M23 | [browser IndexedDBReplayStorage smoke](milestone-23-browser-smoke.md) |
| 2026-08-01 | M23 | [cursor-anchored resetPutStats (epoch reset)](milestone-23-epoch-reset.md) |
| 2026-08-01 | M23 | [m18-a rate-floor flake fix](milestone-23-flake.md) |
| 2026-08-01 | M23-lru | [bounded per-subscriber drop map via patch 0031](milestone-23-lru.md) |
| 2026-08-01 | M23-mesh | [mesh-demo followups (patch 0028 consumer + Chord + p2p3 + sig-server debounce)](milestone-23-mesh.md) |
| 2026-08-01 | M23 | [Prometheus text-format exporter](milestone-23-prometheus.md) |
| 2026-08-01 | M24 | [cross-browser IndexedDBReplayStorage smoke](milestone-24-cross-browser.md) |
| 2026-08-01 | M24 | [PutStatsRateReporter.resetAtEpoch companion](milestone-24-rate-reset.md) |
| 2026-08-01 | M24 | [faceClosed probe + rate-floor knob docs](milestone-24-probe-doc.md) |
| 2026-08-01 | M24-mesh | [Chord unblock + DC-open buffering](milestone-24-mesh-unblock.md) |
| 2026-08-01 | M24-shard-lru | [per-shard LRU + configurable cap via patch 0033](milestone-24-shard-lru.md) |
| 2026-08-01 | M25 | [Chord multi-hop routing investigation](milestone-25-chord-multihop.md) |
| 2026-08-01 | M25 | [cross-browser IndexedDB smoke matrix in CI](milestone-25-cross-browser-ci.md) |
| 2026-08-01 | M25 | [deterministic Mux FaceClosed unit test](milestone-25-faceclosed-test.md) |
| 2026-08-01 | M25 | [regen-canary.sh runtime-baseline drift check](milestone-25-regen-canary.md) |
| 2026-08-01 | M25 | [wire drops_by_subscriber LRU cap through zenoh::Config](milestone-25-shard-cap-config.md) |
| 2026-08-01 | M26 | [close cargo incremental-cache gap in regen-runtime.sh](milestone-26-canary-cache.md) |
| 2026-08-01 | M26 | [counter-invariant integration tests](milestone-26-invariant-test.md) |
| 2026-08-01 | M26 | [weekly wasm-toolchain drift check](milestone-26-toolchain-check.md) |
| 2026-08-01 | M26 | [Playwright trace uploads on failure](milestone-26-trace-uploads.md) |
| 2026-08-01 | M26 | [enable WhatAmI::Router on wasm](milestone-26-wasm-router.md) |
| 2026-08-01 | M27 | [QueueFull + mixed-reason invariant tests](milestone-27-invariant-queue.md) |
| 2026-08-01 | M27 | [dedupe-aware auto-issue + cold-cache weekly regen](milestone-27-issue-dedupe.md) |
| 2026-08-01 | M27 | [live-update drops_by_subscriber_cap on running faces](milestone-27-live-config.md) |
| 2026-08-01 | M27 | [unblock wasm Session.open under router mode](milestone-27-router-unblock.md) |
| 2026-08-01 | M27 | [opt-in WebM video capture on workflow_dispatch re-runs](milestone-27-video-capture.md) |
| 2026-08-01 | M28 | [auto-close tracking issue on two-consecutive greens](milestone-28-auto-close.md) |
| 2026-08-01 | M28 | [Chromium headless verification of Chord multi-hop](milestone-28-chord-verify.md) |
| 2026-08-01 | M28 | [wire admin-space PUTs to TablesLock::update_config](milestone-28-live-config-hook.md) |
| 2026-08-01 | M28 | [DropReason::Other counter-invariant integration test](milestone-28-other-drop-test.md) |
| 2026-08-01 | M28 | [fail-only WebM capture via driver-side rolling buffer](milestone-28-video-failonly.md) |
| 2026-08-01 | M29 | [Chord multi-hop scales beyond N=5](milestone-29-chord-scaling.md) |
| 2026-08-01 | M29 | [CI polish (auto-close recurrence + nightly video runs)](milestone-29-ci-polish.md) |
| 2026-08-01 | M29 | [ENamespace-wrapped DropReason::Other integration test](milestone-29-enamespace-other.md) |
| 2026-08-01 | M29 | [widen transport schedule to distinguish Timeout from QueueFull](milestone-29-widen-schedule.md) |
| 2026-08-01 | M29 | [expose Session.updateConfig() on the wasm/js wrapper](milestone-29-wrapper-update-config.md) |
| 2026-08-01 | M30 | [Chord multi-hop scales to N=15 and N=20](milestone-30-chord-large.md) |
| 2026-08-01 | M30 | [nightly cross-browser matrix status roll-up](milestone-30-nightly-badge.md) |
| 2026-08-01 | M30 | [remote-peer ENamespace(Mux) integration test](milestone-30-remote-enamespace.md) |
| 2026-08-01 | M30 | [native SendOutcome::Timeout integration test](milestone-30-timeout-native.md) |
| 2026-08-01 | M30 | [WIT observability (M29 followups)](milestone-30-wit-observability.md) |
| 2026-08-01 | M31 | [two-orchestrator harness scales Chord to N=30 and N=40](milestone-31-chord-multi-orch.md) |
| 2026-08-01 | M31 | [single-machine Chord scales to N=30](milestone-31-chord-n30.md) |
| 2026-08-01 | M31 | [doubly-namespaced remote peer reachability analysis](milestone-31-double-namespace.md) |
| 2026-08-01 | M31 | [README shields.io badge for nightly status](milestone-31-readme-badge.md) |
| 2026-08-01 | M31 | [wasm BlockFirst TX-stall probe](milestone-31-wasm-blockfirst.md) |
| 2026-08-01 | M32 | [machine-parseable JSON footer on nightly-status issue body](milestone-32-issue-footer.md) |
| 2026-08-01 | M32 | [two sig-server instances coordinate a Chord mesh via Redis](milestone-32-multi-machine.md) |
| 2026-08-01 | M32 | [remote-router fan-out drop visibility (design doc)](milestone-32-remote-router-design.md) |
| 2026-08-01 | M32 | [pidfile-based sig-server port ownership](milestone-32-sigport-fix.md) |
| 2026-08-01 | M32 | [throttled-loopback BlockFirst TX-drain probe](milestone-32-throttle-probe.md) |

---

## Topic index

Every `docs/milestone-*.md` is linked from at least one topic below.
Some cross-cutting milestones (e.g. **M23-mesh** touches both Mesh
and Storage) are listed under their primary topic; the chain
highlights above tie the cross-cutting stories together.

### Foundation — audit, portable link, WASI

The "why wasm doesn't build" audit and the M1-M4 portable-link
groundwork. Reading order for a new maintainer.

- [`wasm-portability-audit.md`](wasm-portability-audit.md) — Milestone
  0's evidence-driven audit; postscripts §8-§12 record M1/M2 findings.
- [`wasi-capability-map.md`](wasi-capability-map.md) — WASI Preview 2
  cross-reference for the audit's buckets.
- [M1c — zenoh-util wasm restructuring](milestone-1c-zenoh-util-restructuring.md)
- [M2a — portable link abstraction](milestone-2-link-abstraction.md)
- [M2b — runtime + clock + random abstractions](milestone-2b-runtime-abstraction.md)
- [M2c — native LinkUnicastTrait adapter](milestone-2c-native-link-adapter.md)
- [M2d — wasi:sockets/tcp Link impl](milestone-2d-wasi-tcp-link.md)
- [M3 — session-open plumbing plan](milestone-3-plan.md)
- [M3 — outer reverse adapter](milestone-3-outer-reverse-adapter.md)
- [M4a — native zenohd interop](milestone-4a-native-zenohd-interop.md)
- [M4b — wasip2 TCP interop design](milestone-4b-wasip2-tcp-interop.md)
- [M4b — end-to-end run against real zenohd](milestone-4b-end-to-end-run.md)
- [M4b — nested block_on audit](milestone-4b-nested-block-on-audit.md)
- [M4b — spawn_blocking audit](milestone-4b-spawn-blocking-audit.md)
- [M4c — browser WebSocket Link impl](milestone-4c-browser-websocket-link.md)
- [M4c — browser WebSocket end-to-end run](milestone-4c-browser-websocket-run.md)
- [M4c — browser-run patch 0018 landing narrative](milestone-4c-browser-run-follow-up.md)

### Component Model / Session (M5)

Component Model packaging + session component. WIT surface, three
parallel components, split link WIT, browser session.

- [M5 — Component Model packaging plan](milestone-5-plan.md)
- [M5-P1 — link WIT round-trip](milestone-5-p1-link-wit-round-trip.md)
- [M5-P2a — clock component](milestone-5-p2a-clock-component.md)
- [M5-P2a — random component](milestone-5-p2a-random-component.md)
- [M5-P2a — zenoh:runtime/link over WasiTcpLink](milestone-5-p2a-wasi-tcp-component.md)
- [M5-P2b — split link WIT into three interfaces + two worlds](milestone-5-p2b-wit-split.md)
- [M5-P2b — browser WebSocket link component](milestone-5-p2b-ws-browser-component.md)
- [M5-P3 — session component design](milestone-5-p3-session-component-design.md)
- [M5-P3 — open questions needing human input](milestone-5-p3-open-questions.md)
- [M5-P4 — session component landing record](milestone-5-p4-session-component.md)
- [M5-P5 — browser session round-trip](milestone-5-p5-browser-session.md)

### Session hosts + packaging (M6, M7, M8-publish, M9-github-packages)

Node / Deno / browser session round-trips, npm publish path, size
optimisation.

- [M6 — Node.js host session round-trip](milestone-6-node-session.md)
- [M7 — Deno host session round-trip](milestone-7-deno-session.md)
- [M7 — Get/Queryable functional completeness](milestone-7-get-queryable.md)
- [M7 — @tegmentum/zenoh-wasm npm package](milestone-7-npm-package.md)
- [M8 — publish infrastructure checklist](milestone-8-publish-checklist.md)
- [M8 — session component size optimisation](milestone-8-size-optimization.md)
- [M9 — GitHub Packages publish path](milestone-9-github-packages.md)
- [M18 — bundler examples (Vite / Webpack / esbuild)](milestone-18-bundlers.md)
- [M18-deno — Deno-side distributed publisher](milestone-18-deno-distributed.md)

### Mesh / WebRTC / Chord

Two-browser WebRTC, N-browser mesh, Chord multi-hop, router HAT on
wasm, multi-machine sig-server federation.

- [M7 — browser WebRTC link transport](milestone-7-webrtc-transport.md)
- [M8 — two-browser WebRTC (Chromium bisection + link-level demo)](milestone-8-webrtc-two-browser.md)
- [M9 — patch 0021 wasm peer-mode start_peer](milestone-9-patch-0021-peer-mode-wasm.md)
- [M16a — distributed consumer app friction record](milestone-16a-distributed-demo.md)
- [M16b — router-in-browser (session-level WebRTC)](milestone-16b-webrtc-session-in-browser.md)
- [M17a — M16-b reproduction sensitivity investigation](milestone-17a-m16b-repro-investigation.md)
- [M19 — WebRTC scale (STUN/TURN + N-browser mesh)](milestone-19-webrtc-scale.md)
- [M20-webrtc — mesh scale (patch 0028 + topology utility + sig-server hardening)](milestone-20-webrtc-mesh.md)
- [M22-webrtc-fix — restore m19-webrtc-mesh e2e](milestone-22-webrtc-fix.md)
- [M23-mesh — mesh-demo followups (patch 0028 consumer + Chord + p2p3 + sig-server debounce)](milestone-23-mesh.md)
- [M24-mesh-unblock — Chord unblock + DC-open buffering](milestone-24-mesh-unblock.md)
- [M25-chord-multihop — Chord multi-hop routing investigation](milestone-25-chord-multihop.md)
- [M26-wasm-router — enable WhatAmI::Router on wasm](milestone-26-wasm-router.md)
- [M27-router-unblock — unblock wasm Session.open under router mode](milestone-27-router-unblock.md)
- [M28-chord-verify — Chromium headless verification of Chord multi-hop](milestone-28-chord-verify.md)
- [M29-chord-scaling — Chord multi-hop scales beyond N=5](milestone-29-chord-scaling.md)
- [M30-chord-large — Chord multi-hop scales to N=15 and N=20](milestone-30-chord-large.md)
- [M31-chord-n30 — single-machine Chord scales to N=30](milestone-31-chord-n30.md)
- [M31-chord-multi-orch — two-orchestrator harness at N=30 and N=40](milestone-31-chord-multi-orch.md)
- [M31-double-namespace — doubly-namespaced remote peer reachability analysis](milestone-31-double-namespace.md)
- [M32-multi-machine — two sig-server instances via Redis pub/sub](milestone-32-multi-machine.md)
- [M32-sigport-fix — pidfile-based sig-server port ownership](milestone-32-sigport-fix.md)

### Observability / PutStats / DropReason

Publisher-side observability, drop counters, drop-reason enrichment,
live-config, WIT observability surface.

- [M17-bc — publisher-side observability + batch subscription API](milestone-17bc-backpressure-batch.md)
- [M18-upstream — router-drop counter via patch 0026](milestone-18-upstream-router-drop.md)
- [M19-upstream — router re-broadcast drop counter via patch 0027](milestone-19-upstream-rebroadcast-drop.md)
- [M20-upstream — per-subscriber + drop-reason + reset via patch 0029](milestone-20-upstream-per-subscriber-drops.md)
- [M21 — verification pass over M19 + M20 partial ships](milestone-21-verify.md)
- [M22 — observability polish (rate reporter + reset semantics)](milestone-22-observability.md)
- [M22-upstream — drop-reason enrichment via patch 0030](milestone-22-upstream-drops.md)
- [M23 — cursor-anchored resetPutStats (epoch reset)](milestone-23-epoch-reset.md)
- [M23-lru — bounded per-subscriber drop map via patch 0031](milestone-23-lru.md)
- [M23 — Prometheus text-format exporter](milestone-23-prometheus.md)
- [M24 — PutStatsRateReporter.resetAtEpoch companion](milestone-24-rate-reset.md)
- [M24 — faceClosed probe + rate-floor knob docs](milestone-24-probe-doc.md)
- [M24-shard-lru — per-shard LRU + configurable cap via patch 0033](milestone-24-shard-lru.md)
- [M25-faceclosed-test — deterministic Mux FaceClosed unit test](milestone-25-faceclosed-test.md)
- [M25-shard-cap-config — wire drops_by_subscriber LRU cap through zenoh::Config](milestone-25-shard-cap-config.md)
- [M26 — counter-invariant integration tests](milestone-26-invariant-test.md)
- [M27 — QueueFull + mixed-reason invariant tests](milestone-27-invariant-queue.md)
- [M27-live-config — live-update drops_by_subscriber_cap](milestone-27-live-config.md)
- [M28-live-config-hook — wire admin-space PUTs to TablesLock::update_config](milestone-28-live-config-hook.md)
- [M28-other-drop-test — DropReason::Other invariant test](milestone-28-other-drop-test.md)
- [M29-enamespace-other — ENamespace-wrapped DropReason::Other test](milestone-29-enamespace-other.md)
- [M29-widen-schedule — distinguish Timeout from QueueFull](milestone-29-widen-schedule.md)
- [M29-wrapper-update-config — Session.updateConfig() on wasm/js wrapper](milestone-29-wrapper-update-config.md)
- [M30-remote-enamespace — remote-peer ENamespace(Mux) test](milestone-30-remote-enamespace.md)
- [M30-timeout-native — native SendOutcome::Timeout test](milestone-30-timeout-native.md)
- [M30-wit-observability — WIT observability (M29 followups)](milestone-30-wit-observability.md)
- [M31-wasm-blockfirst — wasm BlockFirst TX-stall probe](milestone-31-wasm-blockfirst.md)
- [M32-throttle-probe — throttled-loopback BlockFirst TX-drain probe](milestone-32-throttle-probe.md)
- [M32-remote-router-design — remote-router fan-out drop visibility (design)](milestone-32-remote-router-design.md)

### CI infrastructure

Cross-browser matrix, toolchain drift, auto-issue lifecycle, video
capture, nightly badge.

- [M23 — browser IndexedDBReplayStorage smoke](milestone-23-browser-smoke.md)
- [M24 — cross-browser IndexedDB smoke (Firefox + WebKit)](milestone-24-cross-browser.md)
- [M25 — cross-browser IndexedDB smoke matrix in CI](milestone-25-cross-browser-ci.md)
- [M25 — regen-canary.sh runtime-baseline drift check](milestone-25-regen-canary.md)
- [M26 — weekly wasm-toolchain drift check](milestone-26-toolchain-check.md)
- [M26 — cargo incremental-cache gap in regen-runtime.sh](milestone-26-canary-cache.md)
- [M26 — Playwright trace uploads on failure](milestone-26-trace-uploads.md)
- [M27 — dedupe-aware auto-issue + cold-cache weekly regen](milestone-27-issue-dedupe.md)
- [M27 — opt-in WebM video capture on workflow_dispatch re-runs](milestone-27-video-capture.md)
- [M28 — auto-close tracking issue on two-consecutive greens](milestone-28-auto-close.md)
- [M28 — fail-only WebM capture via driver-side rolling buffer](milestone-28-video-failonly.md)
- [M29 — CI polish (auto-close recurrence + nightly video runs)](milestone-29-ci-polish.md)
- [M30 — nightly cross-browser matrix status roll-up](milestone-30-nightly-badge.md)
- [M31 — README shields.io badge for nightly status](milestone-31-readme-badge.md)
- [M32 — machine-parseable JSON footer on nightly-status issue body](milestone-32-issue-footer.md)

### Wrapper polish / storage / harness

TS wrapper surface, ReplayStorage backends, e2e harness, flake fixes.

- [M8 — TS wrapper catch-up for query/queryable](milestone-8-wrapper-catch-up.md)
- [M8 — close-async + reconnect logic](milestone-8-cleanup-close-reconnect.md)
- [M9 — application-layer close-ack goodbye protocol](milestone-9-close-ack.md)
- [M9 — realistic consumer application demo](milestone-9-demo-app.md)
- [M18 — wrapper polish (pump priority + putBackoff + put_with_ack + replay)](milestone-18-wrapper-polish.md)
- [M19 — wrapper polish 2 (five follow-ups on top of M18)](milestone-19-wrapper-polish-2.md)
- [M20 — wrapper polish 3 (persistent ReplayStorage backends — SQLite/IndexedDB)](milestone-20-wrapper-polish-3.md)
- [M21 — wrapper polish (post-M20 recovery + drop-observability)](milestone-21-wrapper-polish.md)
- [M22 — wrapper-polish e2e harness fold](milestone-22-harness-fold.md)
- [M23 — m18-a rate-floor flake fix](milestone-23-flake.md)

### Net ZRuntime / scheduler bring-up (M10 → M15)

The wasm scheduler investigation. Two rolled-back ship attempts,
three hypothesis reproducers, then M15 delivers a live 25/25
distributed run.

- [M10 — Net ZRuntime drive investigation](milestone-10-net-zruntime-investigation.md)
- [M10-interim — ZRuntime handover pre-stage (patch 0022)](milestone-10-interim-handover.md)
- [M10-interim — JSPI concurrency guard in the TS wrapper](milestone-10-interim-concurrency-guard.md)
- [M11 — Net ZRuntime drive fix (Option A did NOT work)](milestone-11-net-zruntime-fix.md)
- [M12 — Net ZRuntime drive fix, Path 1 (partial success)](milestone-12-net-zruntime-fix-path1.md)
- [M13 — Path 2 attempted (did NOT ship)](milestone-13-path2-attempt.md)
- [M13 — sustained-throughput stall investigation](milestone-13-stall-investigation.md)
- [M14 — JS-driven pump architecture (partial ship)](milestone-14-net-zruntime-pump.md)
- [M14-verify — wasip2 no-cross-thread-unpark reproducer (H6, REFUTED)](milestone-14-verify-unpark.md)
- [M14-verify — jco/JSPI hypothesis reproducer (H7, REFUTED)](milestone-14-verify-jco.md)
- [M15 — distributed pub/sub on wasm (25/25 samples)](milestone-15-net-zruntime-distributed-pubsub.md)
- [M15-verify — wake injection fix candidate (REFUTED alone)](milestone-15-verify-wake.md)
- [M15-verify — H8 CONFIRMED (JSPI-suspending host-import × tokio)](milestone-15-verify-h8.md)

### Preview 3 / auto-pump / wake polish (M16c, M16d)

- [M16c — auto-enable the pump for client / peer](milestone-16c-auto-pump.md)
- [M16c — wake polish (auto-pump + adaptive tuning + shared dispatcher)](milestone-16c-wake-polish.md)
- [M16d — WASI Preview 3 migration plan](milestone-16d-preview3-migration.md)
