# zenoh-wasm — project status

At-a-glance state of what works, what's blocked, and what the immediate
follow-ups are. Kept factual; every claim points at a doc, a patch, or
a crate. Updated post-Milestone 4.

- **Baseline**: upstream Zenoh 1.9.0 (`upstream/zenoh @ 81c6c933b`).
- **Patch chain**: 18 patches, all landed, apply clean to pristine
  1.9.0.
- **Live-verified targets**: `wasm32-wasip2` end-to-end against a
  native `zenohd` (M4b), and `wasm32-unknown-unknown` (browser)
  end-to-end via `wasm-bindgen-test-runner` + geckodriver + Firefox
  against a native `zenohd` WebSocket router (M4c).

## Target support matrix

Rows are Rust target triples. Columns: whether the top-level upstream
`zenoh` crate builds clean under our patch chain; whether a runtime
witness against native `zenohd` exists; the smallest known outstanding
blocker.

| Target | `cargo check -p zenoh` clean | Live end-to-end witness | Smallest known blocker |
|---|---|---|---|
| `aarch64-apple-darwin` (also x86_64-linux) | ✅ (no patches needed; default features) | ✅ M4a: outer binary opens session via `transport_external` path against `zenohd`, subscribe/put/echo (`docs/milestone-4a-native-zenohd-interop.md` §6) | — |
| `wasm32-wasip2` | ✅ `--no-default-features --features link-memory` (patches 0001–0018) | ✅ M4b: wasip2 guest under `wasmtime` opens Zenoh session over `wasi:sockets/tcp`, subscribe/put/echo (`docs/milestone-4b-end-to-end-run.md` §3.3) | Router/peer modes untested; `spawn_blocking` still panics in feature-gated paths (`docs/milestone-4b-spawn-blocking-audit.md` §2 rows 3–4) |
| `wasm32-unknown-unknown` | ✅ `--no-default-features --features link-memory` (patches 0001–0018) | ✅ M4c: browser wasm guest under `wasm-bindgen-test-runner` + Firefox opens Zenoh session over `web_sys::WebSocket` against native `zenohd` `ws/…` listener, subscribe/put/echo (`docs/milestone-4c-browser-run-follow-up.md` §4) | No keep-alive / lease-timeout on browser wasm (patch 0018 trade-off — safe for demos, revisit for long-running sessions); WSS (TLS-over-WS) not yet tested; router/peer modes not applicable |

Notes: wasip2 top-level `zenoh` builds with the audit's own exit
invocation, `--features client,link-memory` (`client` is a marker
feature today; `link-memory` = `transport_external` from patch 0007).
Both wasm targets share the patch chain and diverge only where WASI
supplies a capability (clocks / random / env / sockets).
`cargo check --workspace` is green on all three targets, so anything
below the top-level `zenoh` façade compiles for
`wasm32-unknown-unknown` too.

## Feature/capability matrix

Rows are Zenoh application-level capabilities. Columns are targets.
✅ = shipping and live-verified; 🟡 = compiles but not exercised
end-to-end; 🔴 = not attempted.

| Capability | Native (aarch64-apple-darwin) | `wasm32-wasip2` | `wasm32-unknown-unknown` |
|---|---|---|---|
| `zenoh::open` (client mode) | ✅ (upstream default) | ✅ M4b live: `docs/milestone-4b-end-to-end-run.md` §3.3 | ✅ M4c live: `docs/milestone-4c-browser-run-follow-up.md` §4 |
| Publish/Subscribe | ✅ (M4a exercises `put` + `subscribe.recv_async`) | ✅ M4b live: 33-byte echo through router | ✅ M4c live: 41-byte echo through router |
| Query/Reply | 🟡 upstream default; not directly exercised in the demos | 🟡 compiles; not exercised in M4b demo | 🟡 compiles; not exercised in M4c demo |
| Liveliness | 🟡 upstream default; untouched | 🟡 wasm branch untested; potential wasm-hostility latent | 🟡 wasm branch untested; potential wasm-hostility latent |
| Admin space | 🟡 upstream default (off by default in config) | 🔴 latent hazard: `local_data` still uses `block_in_place` (`docs/milestone-4b-nested-block-on-audit.md` §2 row 10) | 🔴 same latent hazard as wasip2 |
| Shared memory | ✅ upstream default off-by-default | 🔴 not portable — audit §3 bucket J; opt-out via feature | 🔴 not portable |
| Multicast scouting | ✅ upstream default (behind `--no-multicast-scouting` flag in demos) | 🔴 no capability (patches 0011/0014 cfg-gate the scouting code path to native) | 🔴 no capability |
| WebSocket link (`ws:` / `wss:`) | ✅ upstream native (`transport_ws`) | 🟡 M4b uses `wasi:sockets/tcp`; no WS impl for wasip2 yet | ✅ M4c live: `web_sys::WebSocket` via `BrowserWsLink` (`ws://` only; `wss://` untested) |
| TCP link | ✅ upstream native | ✅ M4b live over `wasi:sockets/tcp` via `WasiTcpLink` | 🔴 no TCP in browser |
| Session clean-close on drop | ✅ upstream native | 🟡 patch 0012 is fire-and-forget on wasm; callers must invoke `session.close().await` explicitly for a clean-close guarantee | 🟡 same fire-and-forget shape as wasip2 |
| Keep-alive / lease-timeout on client links | ✅ upstream native | ✅ M4b upstream default | 🟡 patch 0018 stubs `TimeoutTracker` on browser wasm — no keep-alive frames, no lease-timeout detection; safe for short-lived demos, revisit for long-running sessions (`docs/milestone-4c-browser-run-follow-up.md` §3) |

## Patch chain status

All 18 patches are **landed** and apply clean to pristine
`upstream/zenoh @ 1.9.0`. Every patch preserves native semantics
bit-for-bit — native halves are unchanged except where a cfg-split
requires a straightforward mirror. Per-patch verification is in
`docs/milestone-3-plan.md` §5.4/§5.5 and the M4b / M4c audits.

- **0001 zenoh-runtime-wasm-featureset** — tokio featureset split
  (`rt-multi-thread`/`net`/`fs` → `rt`/`sync`/`macros`/`io-util`/`time`);
  `block_in_place → block_on` on wasm. Landed.
- **0002 zenoh-util-wasm** — cfg-gate `home`, `libloading`,
  `shellexpand`, `tokio::net`, and the whole `timer` module on wasm;
  wasm-shim interface-discovery. Landed.
- **0003 zenoh-link-commons-wasm-featureset** — tokio featureset split.
  Landed.
- **0004 zenoh-task-wasm-featureset** — same shape. Landed.
- **0005 zenoh-transport-wasm-featureset** — same, plus cfg-gate
  `TransportUnicastLowlatency::get_links`/`get_auth_ids` (`block_in_place`
  from sync context). Landed.
- **0006 zenoh-ext-wasm-featureset** — same shape. Landed.
- **0007 zenoh-link-external** — M3 core. New upstream crate
  `io/zenoh-links/zenoh-link-external` with `ExternalLinkRegistry` +
  `LinkManagerUnicastExternal`; `LinkKind::External` + dispatch arms;
  user-facing `link-memory` feature. 542 lines / 7 files. Landed.
- **0008 socket2-wasm-cfg** — cfg-gate `socket2`, `set_dscp`, `pub mod
  tcp` on wasm. Landed.
- **0009 zenoh-sync-wasm-event-listener** — wasm stubs for
  `Waiter::wait{,_deadline,_timeout}` (upstream `event-listener` gates
  its sync `wait` off wasm); empty-return wasm variants of
  `TransportUnicastLowlatency::get_links`/`get_auth_ids`. Landed.
- **0010 zenoh-plugin-trait-wasm** — cfg-gate dynamic-plugin loader;
  static plugins path portable. Landed.
- **0011 zenoh-orchestrator-scouting-wasm** — cfg-gate multicast
  scouting, socket bind, interface enumeration on wasm. Landed.
- **0012 zenoh-session-drop-wasm-fix** (M4b bring-up #1) — cfg-split
  `impl Drop for Session`; wasm impl spawns `close().wait()`
  fire-and-forget instead of the panicking nested `Handle::block_on`.
  Landed.
- **0013 zenoh-link-external-canonical-key** — `canonical_key` helper
  + `register_endpoint`/`register_locator` convenience on
  `ExternalLinkRegistry`. Landed.
- **0014 zenoh-orchestrator-scouting-bail-refinement** (M4b bring-up
  #2) — reorder wasm `start_client` branches so peers-non-empty is the
  primary path (matches native), removing the spurious bail when
  scouting is enabled but explicit `connect.endpoints` are supplied.
  Landed.
- **0015 zenoh-wasm-dead-code-cleanup** — cfg-gate ~20 dead-code
  warnings surfaced by 0011/0012/0014; one `cfg_attr(allow(dead_code))`
  for a readers-are-native / writers-are-portable field. Landed.
- **0016 zenoh-nested-block-on-audit-fixes** — systematic cfg-split of
  every `ZRuntime::…block_in_place(async_expr)` site reachable from the
  M4b demo (six in `runtime/mod.rs`) plus the two
  `get_transports_{unicast,multicast}_blocking` accessors they route
  through. Closes the nested-`Handle::block_on` panic pattern.
  Landed. See `docs/milestone-4b-nested-block-on-audit.md`.
- **0017 zenoh-spawn-blocking-wasm-fix** — cfg-split the two
  wasm-reachable `tokio::task::spawn_blocking` sites
  (`notify_new_link_unicast`, `TransportUnicastUniversal::del_link`);
  wasm branch inlines the sync `TransportPeerEventHandler` callback.
  Delivers **M4b live end-to-end success**. See
  `docs/milestone-4b-spawn-blocking-audit.md`.
- **0018 zenoh-wasm-unknown-time-fix** — closes the browser-only
  (`wasm32-unknown-unknown`) closeout of M4c. Drops `.enable_time()`
  on the wasm-unknown branch of `RuntimeParam::build`; adds `web-
  time = "1.1.0"` as a wasm-unknown-only shim for
  `std::time::Instant`; cfg-gates every `tokio::time::*` site on the
  browser client-mode path (`open_transport_unicast` timeout,
  pipeline pull backoff, per-batch drain deadline, keep-alive /
  lease `TimeoutTracker`); cfg-splits `IntoFuture for OpenBuilder`
  so `.await` on `zenoh::open` yields to the browser microtask
  queue instead of `block_on`-ing the single no-threads shim
  thread. Also fixes `scripts/m4c-e2e.sh`'s runner discovery.
  Delivers **M4c live end-to-end success**. See
  `docs/milestone-4c-browser-run-follow-up.md`.

Nothing in the chain has been rejected, deprecated, or superseded.

## Known follow-ups

Ordered by imminence.

- ~~**Browser (M4c) end-to-end demo runner.**~~ **Done** — patch
  0018 closed M4c end-to-end. `scripts/m4c-e2e.sh` runs the demo
  under `wasm-bindgen-test-runner` + geckodriver + Firefox against
  a native `zenohd ws/…` router and verifies subscribe/put/echo.
  See `docs/milestone-4c-browser-run-follow-up.md`. Remaining
  browser-target concerns tracked below as follow-ups:
  - **Restore keep-alive / lease-tracker on browser wasm.** Patch
    0018 stubs `TimeoutTracker` (never fires) so browser sessions
    don't send keep-alives or detect expired leases. Fine for
    demos; long-running production sessions want proper timers via
    e.g. `gloo_timers` + `web_time::Instant`.
  - **WSS (TLS-over-WS) from browser wasm.** Demo speaks `ws://`
    loopback only.
  - **Cross-origin browser page with strict CSP.**
    `wasm-bindgen-test-runner` serves same-origin; production
    embeds will hit `connect-src` restrictions.
- **Cargo [#14645](https://github.com/rust-lang/cargo/issues/14645)
  upstream fix.** Blocks folding `zenoh-native-link-adapter`,
  `zenoh-wasm-link-external`, `zenoh-wasm-m4a-demo`,
  `zenoh-wasm-m4b-demo` back into `[workspace.members]`. Workaround
  is stable but adds four `--manifest-path` invocations to any
  full-tree check. Audit §12.
- **Latent `spawn_blocking` sites**
  (`docs/milestone-4b-spawn-blocking-audit.md` §2 rows 3–12) —
  gated behind `unstable` / `shared-memory` / `transport_unixpipe` /
  `is_lowlatency` / tests. Would re-fire on wasm if any of those is
  turned on.
- **Latent nested-`block_on` sites**
  (`docs/milestone-4b-nested-block-on-audit.md` §2 rows 10, 12, 13,
  15) — reachable only under `adminspace.enabled = true`, opt-in
  `SyncGroup::wait_callbacks`, explicit `session.close().wait()`
  inside a runtime, or `is_lowlatency = true`.
- **`Session::drop` clean-close guarantee on wasm.** Patch 0012 is
  fire-and-forget; callers wanting a clean-close guarantee must call
  `session.close().await` explicitly before the last strong reference
  drops.
- **Query/Reply, Liveliness, Admin space on wasm** — compile on
  wasip2 today, no live witness. Next likely wasm-side surprises are
  query-cleanup timers and admin-space handlers that reach
  `block_in_place`.
- **`getrandom` `wasm_js` unification for `wasm32-unknown-unknown`**
  (audit §5 step 1, refined §8.2). Root `Cargo.toml` reserves the
  `[patch.crates-io]` slot; bites when the top-level `zenoh` is first
  asked to build for the browser target.
- **Milestone 5: Component Model packaging.** Bundle upstream Zenoh
  + the portable capabilities into `zenoh.component.wasm` behind a
  stable WIT interface. Plan in `docs/milestone-5-plan.md`.
