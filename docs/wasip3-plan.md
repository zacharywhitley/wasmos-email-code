# WASI Preview 3 (wasip3) support across the tegmentum ecosystem

**Status (2026-09-10):** Phases 1-7 LANDED (native-host async). Rust
nightly `wasm32-wasip3` target is live (rustc 1.100.0-nightly 2026-09-07)
and validated end-to-end against the wasi-rs `wasi-p3-*-cm` stack.
Phase 6 shipped both the WIT reshape (`browser:fetch-async` /
`browser:websocket-async` resource shape) AND the JS-side reference
impls + wire adapters in `@tegmentum/wasmos-host-js`. Phase 7's
native-host async is complete (adapter-wasmtime → `Func::call_async`;
`e2e_nested_cm_async` green). Only guest-observable CM async remains
deferred, blocked on two external upstream gates (wit-bindgen ↔
wasm-tools kebab-case; wasmtime nested `&mut Store`). See the
current-status table below.

Plans the addition of WASI 0.3 (aka wasip3, "Preview 3") support to
the tegmentum wasm ecosystem. wasip3 is the async-native successor
to wasip2 — poll/pollable is replaced by Component Model async
primitives (`future<T>`, `stream<T>`, `error-context`). wasi-http
lands here as its natural home rather than being retrofitted into
wasip2.

## 0. Current status (2026-09-08)

| Phase | Status | Landed |
|---|---|---|
| 1 — design signoff on §5.1–5.4 | DONE | wasmos `91f960f` |
| 2 — vendor wasip3 WITs into wasi-rs | DONE | wasi-rs `0be329b` (2026-07-24) — WITs from WebAssembly/WASI SHA `6408017`. **Bumped to `wasi:*@0.3.1` on 2026-09-08** — every vendored WIT (wit/wasip3/ + `-cm` crate `wit/deps/`) advanced through the RC0.3.0 → RC0.3.1 tag change. Doc-comment fidelity with upstream is imperfect (stripped at the original vendor time; not restored here) — separate follow-up if fully faithful vendoring matters. |
| 3 — wasi-p3-* Rust crates | DONE | wasi-rs main — cli/clocks/filesystem/random/sockets + all 6 -cm siblings + wasi-p3-async + wasi-p3-http (roster placeholder — no host-primitive leaves; delegates to wasi-p3-http-cm per §5.4). |
| 3.5 — wasm32-wasip3 rustc target validation | DONE | 2026-09-08. All 6 `-cm` components + `wasi-p3-async` build clean against wasm32-wasip3 on nightly 1.100.0. |
| 4 — `wasmos:runtime` async signatures | DONE (stubs) | 2026-09-08. `invoke-async: async func(...) -> result<...>` added to `wasmos:runtime/component-model.instance` in all 3 vendored WIT copies. Adapter stubs land in the same commit (all 4 adapters delegate to sync `invoke`). |
| 5 — wasmjs async surface | REFRAMED — no reshape needed | 2026-09-09 investigation: wasmjs's Instance surfaces `wasmInstance.exports` directly (not through an `Instance.invoke` method), and wit-js-bindgen already emits async JS functions for WIT `async func` exports. So the plan's "Promise<Value> from Instance.invoke" landing zone doesn't exist — async fns just work as async JS methods on `exports`. Deferred: an `Instance.invoke` abstraction paralleling `wasmos:runtime/component-model.instance.invoke` (which would align wasmjs with the wasmos abstraction layer) is a real reshape but not in the original plan's scope. Subtask/waitable-set scheduler (§5.3) is also deferred — no wasmjs consumer needs it today, and `wasm-cm/hosts/js` has only a stub JSPI comment. |
| 6 — browser-wit streaming variants | DONE + full end-to-end wire adapters landed | 2026-09-09 (WIT reshape) → 2026-09-10 (tagged-wire routers end-to-end). browser-wit `7b27fcd` → `dca5f07`: `browser:fetch-async@0.3.0` + `browser:websocket-async@0.3.0` with resource-based `send-open -> in-flight` / `connect -> connection` shapes; streams live on resource-method returns. `browser:web-stream@0.1.0` shared vocabulary. wasmos-host-js: `browser-fetch-async.ts` / `browser-websocket-async.ts` (native `fetch` / `WebSocket` refs), `cm-stream-bridge.ts`, `fetch-async-wire.ts` / `websocket-async-wire.ts` (createImportBag impl bags). wit-js-bindgen impls-key camelCase fix (`dae29f4`). **Tagged-wire router factories** (`runtime-guest-router-{fetch,websocket}.ts`) service all six funcIdx paths on both interfaces; both `inbound()` (host produces → guest reads) and `outbound()` (guest writes → host consumes) directions closed end-to-end. Backed by three new wasm-cm runtime-guest exports (`wasmcm_stream_new_pair_host` + `_write_host_bytes` + `_write_host_items` + `_close_writer_host`) with JS driver bindings in wasmos-browser. Real cargo-built Rust guest fixtures in `wasmos/examples/guest-demo-{fetch,websocket}-async/` prove the loop through actual componentized wasm. Coexists with `browser:fetch@0.2.0`. |
| 7 — adapter async wiring | DONE for native-host async (adapter-wasmtime); guest-observable async deferred | 2026-09-08. **Real body for adapter-wasmtime landed** — `host:wasmtime/component-func.call-async: func(...)` primitive added on the host WIT, host-side impl is `async fn call_async` that awaits `wasmtime::component::Func::call_async` under `bindgen!`'s `async` config. `adapter-wasmtime.invoke_async` now routes through `hw::component::Func::call_async` (not `.call`) — the shared `invoke_via` helper takes an `async_call: bool` flag that switches the underlying host method. Wasm-tools validates the componentized wasm; `wasm-tools component wit adapter_wasmtime.wasm` shows `call-async` on the import surface, confirming the adapter actually uses it. All 4 adapters compile; wamr/js/wasm-cm's `invoke_async` legitimately equals `invoke` (backends have no native async primitive). **Guest-observable CM async** (subtask/waitable-set on the adapter side, multiple outstanding invocations per instance) remains deferred pending TWO independent upstream unblocks: (1) wit-bindgen + wasm-tools convergence on canonical-ABI-legal `[async method]…` encoding for `async func` on resources (currently rejected as non-kebab-case by wasm-tools 1.254), and (2) a wasmtime API primitive letting a Host trait impl hold `&mut Store` across a nested `Func::call_async().await` — `Accessor::with` disallows and `Accessor::spawn`'s `JoinHandle<Output = ()>` doesn't carry a value. Distinct WIT method names give the divergent-behavior landing spot when both gates lift. |
| 8 — deprecate wasip2 (deferred) | — | 12-24 month observation window post-7. |

**ADR-0029 Phase 5.3 fixture-level exercise — DONE (2026-09-10).** `runtime/fixtures-p3/` — a bare-cargo + `wasm-tools component new` fixture crate exporting `list<tuple<string, u32>>` + `future<u32>` + `stream<u8>` — is landed and its integration test `runtime/wasmtime/v48/tests/preview3_val_fixture.rs` passes. Plus: **host-produced streams infrastructure** in wasm-cm exposes `stream<u8>` and `stream<T>` (typed variants) from the host side too (`wasmcm_stream_new_pair_host` + `_write_host_bytes` + `_write_host_items` + `_close_writer_host`), enabling wire-adapter routers to service guest-consumed streams. Caveat: `[async method]` link-name encoding on resources IS still rejected by wasm-tools; only plain-func `future<T>` / `stream<T>` are fixture-viable.

**wasm32-wasip3 validation findings (2026-09-08):**
- Bare `wasi-p3-{clocks,cli,filesystem,random,sockets}` had `crate-type = ["cdylib", "rlib"]`. The cdylib componentize step fails against wasm32-wasip3 because raw `#[link(wasm_import_module = "wasip2_host")]` externs aren't WIT-declared imports and `wasm-component-ld` rejects them. **Fixed 2026-09-08**: crate-type reduced to `["rlib"]` — matches how the crates are actually consumed (linked into `-cm` siblings, never built as components directly).
- Components built with wasm32-wasip3 automatically import `wasi:cli/*@0.3.0` and `wasi:clocks/*@0.3.0` via Rust std. Downstream composition (wac plug) and host wiring (Phase 7) must satisfy these p3 imports, not the p1/p2 preview surfaces.
- Stale sysroot gotcha: a `wasm32-wasip3` dir left by a prior `-Zbuild-std` attempt blocks `rustup target add wasm32-wasip3` with a `crt1-command.o` conflict. Fix: `rm -rf $(rustc +nightly --print sysroot)/lib/rustlib/wasm32-wasip3` then retry.

## 1. Executive summary

WASI 0.3 is officially designated "the current preview" by the WASI
project ([WebAssembly/WASI README](https://github.com/WebAssembly/WASI)).
Component-model async infrastructure is defined in
[design/mvp/Concurrency.md](https://github.com/WebAssembly/component-model/blob/main/design/mvp/Concurrency.md);
`wit-js-bindgen@dafa8a0` already emits the `future<T>`/`stream<T>`/
`error-context` shape with a caller-supplied subtask scheduler.

wasi-http, the poster child, was archived out to
[proposals/http/](https://github.com/WebAssembly/WASI/tree/main/proposals/http)
in the WASI umbrella repo. Its 0.3 WIT ([`types.wit`](https://github.com/WebAssembly/WASI/blob/main/proposals/http/wit/types.wit))
uses `future<T>` and `stream<u8>` natively — no `wasi:io/streams`,
no `wasi:io/poll`. Both request and response constructors return
`(resource, future<result>)` tuples, enabling immediate body
streaming while tracking transmission status asynchronously.

**Adoption stance: addition, not migration.** wasip2 stays supported
indefinitely — a huge external ecosystem (wasi-preview2, wasmtime-
wasi, wasi-preview2-rs, jco) targets it. We *add* wasip3 crates and
WITs alongside; downstream consumers pick the version they need. A
future decision to deprecate wasip2 (post-1.0 stabilization) is out
of scope here.

**Ecosystem impact scope:** wasip3 touches 6 repos, similar to the
wasm-cm integration (also 6). Unlike wasm-cm — which was pure
plumbing — wasip3 is a **content addition**: new WIT interfaces,
new crates, new type kinds on the runtime path. Bigger surface, but
each individual delta is bounded.

## 2. wasip3 shape (spec survey)

### 2.1 The async primitives

Per [Component Model async spec (Concurrency.md)](https://github.com/WebAssembly/component-model/blob/main/design/mvp/Concurrency.md):

- **`future<T>`** — one-shot value produced asynchronously. Guest
  produces a `future` handle (i32); host reads/writes via
  `future.new`/`future.read`/`future.write`/`future.close-*`
  canonical intrinsics.
- **`stream<T>`** — bounded/unbounded sequence of values. Analogous
  wire shape to `future` but multi-element.
- **`error-context`** — standardized error-carrier for async
  cancellation/failure. Emitted as a JS `Error`-shaped object with a
  `.debugMessage()` accessor per spec.
- **Subtask scheduler** — `task.wait` / `task.yield` /
  `waitable-set` primitives coordinate concurrent subtasks.
  jco/wit-js-bindgen leave the scheduler caller-supplied.

Guest components use `async` in WIT function signatures; the
canonical ABI runs those on subtask boundaries.

### 2.2 wasip3 interface roster (from WebAssembly/WASI proposals)

Currently in Phase 3 (Implementation Phase) at wasip3-shaped versions:

| Interface | Location | Version | Notes |
|---|---|---|---|
| wasi:http | [proposals/http](https://github.com/WebAssembly/WASI/tree/main/proposals/http) + [wasi-http repo](https://github.com/WebAssembly/wasi-http) | 0.3.0-rc-2025-09-16 | Latest RC. `future<T>`/`stream<u8>` native. Old wasi-http repo archived; content lives in WASI umbrella. |
| wasi:cli | [proposals/cli](https://github.com/WebAssembly/WASI/tree/main/proposals/cli) | 0.3 | README template — actual WIT lives in wit/ subdir |
| wasi:clocks | [proposals/clocks](https://github.com/WebAssembly/WASI/tree/main/proposals/clocks) | 0.3 | Poll removed; async intrinsics |
| wasi:filesystem | [proposals/filesystem](https://github.com/WebAssembly/WASI/tree/main/proposals/filesystem) | 0.3 | Streams native |
| wasi:random | [proposals/random](https://github.com/WebAssembly/WASI/tree/main/proposals/random) | 0.3 | Minor changes; still core |
| wasi:sockets | [proposals/sockets](https://github.com/WebAssembly/WASI/tree/main/proposals/sockets) | 0.3 | Async connect/accept via future/stream |

### 2.3 Deprecated / eliminated from wasip2

- **wasi:io/streams** — replaced by native `stream<T>`. Every wasip2
  interface that took an `input-stream`/`output-stream` handle now
  takes a `stream<u8>` directly.
- **wasi:io/poll** — replaced by subtask scheduler + waitable-set.
  No more `pollable` resource; `future<T>` carries the same
  "eventually ready" semantics natively.
- **wasi:io/error** — replaced by `error-context`.

wasi:io itself effectively disappears in wasip3 as an importable
interface — its semantics migrate into CM async primitives.

## 3. Per-repo impact matrix

Sized by "how much needs to change to support wasip3."

| Repo | Impact | What changes |
|---|---|---|
| **wasi-rs** | HIGH | New `wasi-p3-*` crate family alongside existing wasi-p2-* (cli, clocks, filesystem, random, sockets, http). May share host-primitives.wit or extend with async leaves. |
| **wasm-cm** | MEDIUM | runtime-guest already handles CM async at some level per prior work, but exercising `future<T>`/`stream<T>`/`error-context` end-to-end via a wasip3 guest is uncharted. adapter-wasm-cm's Instance::invoke needs an async variant. |
| **wasmtime-wit (this repo)** | LOW-MEDIUM | `wasmos:runtime/component-model` invoke is sync (`func(name, args) -> result<list<value>, error>`). Add async sibling (`invoke-async` returning `future<result<...>>`) OR grow `value` with `v-future`/`v-stream` arms OR add a `component-model-async` interface. **Design decision — see §5.** |
| **wasmjs** | MEDIUM | Invoke returns `Value` directly. Async funcs need `Promise<Value>` and stream returns need `AsyncIterable<Value>`. wit-js-bindgen already emits this shape; wasmjs needs a subtask-scheduler default (JSPI in browsers/workerd; polyfill elsewhere). |
| **wit-js-bindgen** | LOW | Async shape already lands (`dafa8a0`). Additions: ergonomic subtask-scheduler default (JSPI-preferred) baked into the `--wasm-marshal` and `--role=implementer` outputs. |
| **browser-wit** | LOW | Adds streaming-shaped variants for `browser:fetch` (already ships response-body-stream as a `body-stream` resource — that becomes `stream<u8>` in an async version). Other interfaces likely stay sync — no browser global is inherently async for time/random/console. |
| **wasi-polyfill** | LOW (external) | Referenced from ecosystem, existing project. Async wasip3 semantics inform its long-term migration to wasm components. Not touched by this plan. |
| **adapter-wasmtime, adapter-wamr, adapter-js, adapter-wasm-cm** | MEDIUM | Component-model.instance.invoke async signature (see §5); adapters implement or stub per backend. |

Note: `browser-wit` doesn't need to *implement* wasip3 — that's
wasi-p3-rs's job in wasm. browser-wit's async grows only where
browser globals themselves warrant streaming semantics
(fetch response body, WebSocket messages, ReadableStream sources).

## 4. Proposed phased plan

Follows the wasm-cm-integration.md phase-numbering pattern.

### Phase 1 — vendor wasip3 WIT + design decisions locked (this doc + signoff)

Design signoff on:
- Coexistence policy (wasip2 stays; wasip3 alongside).
- `wasmos:runtime/component-model` async shape choice (§5.1).
- browser-wit async variant policy (§5.2).
- Subtask-scheduler default in wasmjs (§5.3).

### Phase 2 — vendor + parse wasip3 WITs

- **wasi-rs:** vendor `wit/wasip3/` alongside existing `wit/wasi/`.
  Copy from WebAssembly/WASI@main/proposals/{cli,clocks,filesystem,
  random,sockets,http}/wit at pinned RC (2025-09).
- Verify wit-parser + wit-js-bindgen accept the vendored WITs.

Acceptance: `wit-js-bindgen` emits `.mjs`+`.d.ts` for
`wasi:cli/imports@0.3.0` without error. Byte counts recorded.

### Phase 3 — new wasi-p3-* Rust crates

For each vendored WIT (cli, clocks, filesystem, random, sockets,
http), add a sibling `wasi-p3-*` crate to wasi-rs modeled on the
existing wasi-p2-* crate. Same sandwich: crate implements wasip3
semantics in wasm above `wasip2:host/primitives` (extended with async
leaves ONLY where required — see §5.4).

Acceptance: `cargo build --workspace --target wasm32-wasip1` clean.
End-to-end smoke test per crate parallels the existing
`WasiP2ClocksSmokeTest` on Endive.

### Phase 4 — `wasmos:runtime` async signatures

Whichever async shape lands from §5.1 gets added to wasmos:runtime.
Bump to `wasmos:runtime@0.3.0` (breaking change gets a package bump).
adapter-* crates gain async variants of their invoke impls.

Acceptance: A new `e2e_nested_cm_async` smoke test analogous to
`e2e_nested_cm.rs`. Nested guest calls Instance::invoke-async on an
inner component with a `future<T>`-returning export. Full loop passes.

### Phase 5 — wasmjs async surface

- Async funcs (marked `async` in WIT) return `Promise<Value>` from
  wasmjs's Instance.invoke.
- Stream returns lift to `AsyncIterable<Value>`.
- Subtask scheduler defaulted per §5.3.

Acceptance: `test/async.test.mjs` — invoke returns real Promise,
resolves correctly, error paths surface `error-context` as JS Error.
Cross-runtime (Node/Deno/browser/Workers via existing test matrix).

### Phase 6 — browser-wit streaming variants

- Add `browser:fetch/async` (or bump `browser:fetch@0.2.0`) with
  `stream<u8>` bodies.
- Add `browser:web-stream` for the general ReadableStream/WritableStream
  contract (needed by WebSocket, MediaStream etc. future work).
- Optionally add async variants of stdio (`stream<u8>` inputs).

Acceptance: `wit-js-bindgen --role=implementer` on the new packages
emits clean; adapters/browser gets the type surface without breaking
existing tests.

### Phase 7 — adapter async wiring (per-backend)

- adapter-wasmtime: implement invoke-async by delegating to
  wasmtime's async Component API.
- adapter-wasm-cm: implement invoke-async via runtime-guest's async
  ABI. May require runtime-guest updates (see §5.5).
- adapter-wamr, adapter-js: stub as Unsupported per pattern; real
  impls when their component-model story matures.

Acceptance: `e2e_nested_cm_async` passes across all adapters that
claim async support.

### Phase 8 (deferred) — deprecate wasip2

Not tackled in this plan. Wait for wasip3 stabilization + ecosystem
adoption. Probably 12-24 months from Phase 7 acceptance.

## 5. Design decisions to make

### 5.1 wasmos:runtime component-model async shape — CHOOSE

**Option A: `invoke-async` sibling method.**
Add to `component-model.instance`:
```wit
invoke-async: func(export-name: string, args: list<value>)
    -> future<result<list<value>, error>>;
```
Adapters that don't support async stub as Unsupported. Adapters that
do support wire natively.

Pros: minimal impact on sync callers; clear opt-in.
Cons: value type still can't carry future/stream args or returns
across the invoke boundary — the whole invocation is async but each
individual arg/result is still one of the 7 sync arms.

**Option B: extend `value` with `v-future` and `v-stream` arms.**
```wit
variant value {
    // ... existing 7 arms ...
    v-future(future<value>),
    v-stream(stream<value>),
}
```
Async funcs can be invoked with sync `invoke` returning
`list<v-future(inner)>`.

Pros: unified surface; args and results can be async values.
Cons: recursive type definition (future<value> where value contains
future) — spec question mark; big codec change.

**Option C: new `component-model-async` interface.**
Sibling interface with its own Component/Instance/invoke, all async.
Consumers pick sync or async at world-import time.

Pros: cleanest separation; sync path stays untouched.
Cons: forks the API surface (violates the "one surface" pillar
softly — still one WIT contract per side, but two contracts).

**Recommendation (weak):** Option A. Additive to existing sync
callers, adapter opt-in, doesn't force value type surgery. Option B
is elegant but the recursive `future<value>` may not parse under
wit-parser without workarounds. Option C over-partitions.

### 5.2 browser-wit async variant policy

**Question:** Does browser-wit grow async siblings (fetch-async,
stdio-async) or does async replace sync at a version bump
(fetch@0.2.0 with stream<u8>)?

**Recommendation:** Sibling packages initially (`browser:fetch-async`)
so existing wasip2-shaped consumers stay green. Consolidate at
browser-wit 1.0 by making stream-based the primary and sync a
subset. Pattern: `browser:fetch` (sync-response), `browser:fetch-async`
(stream-response). Not a version bump — a new package.

### 5.3 Subtask scheduler default in wasmjs

**Question:** What runs the subtask polling loop on the JS side?

Options:
- **JSPI (JS Promise Integration)** — Stage 3 / Stage 4 JS proposal.
  Proven to work in workerd via a 6-line probe per earlier work.
  Requires opt-in via `WebAssembly.Suspending` and support in the
  JS engine. Chrome/Node have it under flags; Safari partial;
  workerd yes.
- **Yield-loop polyfill** — plain JS setTimeout/Promise-then loop
  that drains subtasks. Slower, more overhead, but universal.
- **Runtime-detected hybrid** — JSPI where available, polyfill
  otherwise.

**Recommendation:** Hybrid. wasmjs detects JSPI at startup; falls
back to polyfill. User can force either via `Runtime.withScheduler()`.
Same API across runtimes (pillar 2b enforced).

### 5.4 host-primitives.wit — extend or leave alone?

wasip3 semantics live above host-primitives. Do they need new leaf
ops?

**Recommendation:** No changes to host-primitives.wit for wasip3
implementation itself. Async coordination is a guest-side concern
(the wasi-p3-* crate uses runtime-guest's async runtime or a
Rust-side executor compiled to wasm). The host-primitives boundary
stays sync — same set of ~30 leaves. This preserves the sandwich's
"engines don't know WASI" property.

If a specific op absolutely requires a host-side async leaf (e.g.
timer-fire-callback), add it as a single well-scoped extension —
not a wholesale async surface at the host boundary.

### 5.5 adapter-wasm-cm's runtime-guest — async today?

Runtime-guest per its README supports "standard synchronous
Component Model binaries end-to-end." async is unclear.

**Recommendation:** Investigate in Phase 7 kickoff. If runtime-guest
already handles CM async (walls 6-11 in prior wasm-cm work suggest
partial), Phase 7 is small. If not, either extend runtime-guest OR
mark adapter-wasm-cm async as deferred to a Phase 7+ subphase.

## 6. Sequenced delta plan

Ready for mechanical execution once §5 design signoff lands.

### Phase 2 (WIT vendoring)

1. `[wasi-rs]` create `wit/wasip3/{cli,clocks,filesystem,random,sockets,http}/` directories.
2. `[wasi-rs]` copy WITs from WebAssembly/WASI@main/proposals/*/wit at pinned RC (2025-09-16 for http, latest for others).
3. `[wasi-rs]` verify: for each, run `wit-js-bindgen` — must emit clean.

### Phase 3 (wasi-p3-* crates)

4. `[wasi-rs]` scaffold `crates/wasi-p3-clocks/` mirroring `crates/wasi-p2-clocks/`.
5. `[wasi-rs]` implement wasip3-clocks semantics on top of `wasip2:host/primitives` (only monotonic-now-ns and wall-now-ns needed).
6. `[wasi-rs]` smoke test: `WasiP3ClocksSmokeTest` — Endive loads wasi-p3-clocks.wasm, calls monotonic.now, asserts advance.
7. `[wasi-rs]` repeat for random, cli, filesystem in that order.
8. `[wasi-rs]` sockets + http: gated on §5.4 verification that no async leaves are needed.
9. `[wasi-rs]` add `-cm` sibling crates matching the wasi-p2-*-cm pattern.

### Phase 4 (wasmos:runtime async)

10. `[wasmos]` amend `wit/deps/wasmos-runtime/component-model.wit` with the chosen §5.1 shape. Bump to `wasmos:runtime@0.3.0`.
11. `[wasmos]` update consumer WITs across adapters (as with the 0.2 split — see wasm-cm-integration.md phase D).
12. `[wasmos]` update wit-alignment.md if the async additions surface any drift with wasm-cm or wasip3.

### Phase 5 (wasmjs)

13. `[wasmjs]` add async-invoke path returning Promise<Value>.
14. `[wasmjs]` add stream lifting to AsyncIterable<Value>.
15. `[wasmjs]` add runtime-detected JSPI/polyfill scheduler (§5.3).
16. `[wasmjs]` add async tests to the existing test matrix.

### Phase 6 (browser-wit)

17. `[browser-wit]` add `fetch-async.wit` package.
18. `[browser-wit]` add `web-stream.wit` if warranted.
19. `[browser-wit]` update README package table.

### Phase 7 (adapter async)

20. `[wasmos]` adapter-wasmtime — async invoke via wasmtime async Component API. **DONE** — routes through `host:wasmtime/component-func.call-async` (see status row 7).
21. `[wasmos]` adapter-wasm-cm — async invoke via runtime-guest's async ABI (may block on runtime-guest capabilities). *DEFERRED* — status row 7 (guest-observable CM async, two upstream gates).
22. `[wasmos]` adapter-wamr, adapter-js — stub as Unsupported. **DONE** — both delegate to sync `invoke` (no native async primitive).
23. `[wasmos]` `e2e_nested_cm_async.rs` smoke test. **DONE** — `tests/e2e_nested_cm_async.rs` (2 tests, green) drives the async guest fixture at `tests/e2e-fixtures/composed_nested_cm_async.wasm` through `Instance::invoke_async` → `Func::call_async`.

## 7. Deliberately out of scope

- **WASI Preview 4** — doesn't exist yet.
- **Deprecating wasip2** — needs 12-24 month observation window
  post-Phase 7. Not tackled here.
- **Migrating existing wasi-rs guest code to wasip3** — additive
  crate family; migration is per-consumer decision.
- **Custom subtask schedulers beyond JSPI + polyfill** — third-party
  scheduler plugin API is a wasmjs future feature.
- **wasi:sockets 0.3 UDP semantics** — TCP-only for Phase 3
  initial; UDP is a Phase 3.5 add if needed.
- **Async in host-primitives.wit** — see §5.4. Leaf boundary stays
  sync unless a specific op forces the change.
- **wasip3 in wasi-polyfill** — external project; informs but
  doesn't block this plan.

## 8. Signal to start execution

All of:
- Signoff on §5.1 shape (Option A recommended).
- Signoff on §5.2 (sibling packages).
- Signoff on §5.3 (hybrid JSPI/polyfill).
- Signoff on §5.4 (leave host-primitives.wit alone).
- Acceptance that wasip3 stabilization is ongoing (RC tags dated
  2025-09) and this plan may need refresh as RCs land.

## References

- [WebAssembly/WASI](https://github.com/WebAssembly/WASI) — canonical WASI project.
- [WebAssembly/WASI/proposals/http](https://github.com/WebAssembly/WASI/tree/main/proposals/http) — wasi-http proposal (Phase 3, v0.3.0-rc-2025-09-16).
- [WebAssembly/wasi-http](https://github.com/WebAssembly/wasi-http) — legacy repo, archived, content mirrored into WASI umbrella.
- [Component Model — Concurrency.md](https://github.com/WebAssembly/component-model/blob/main/design/mvp/Concurrency.md) — async spec (replaces the old Async.md).
- [Component Model — CanonicalABI.md](https://github.com/WebAssembly/component-model/blob/main/design/mvp/CanonicalABI.md) — lift/lower rules including async.
- `tegmentum/wit-js-bindgen@dafa8a0` — existing async emission scaffold.
- `tegmentum/wasmos/docs/wasm-cm-integration.md` — prior integration design; this doc follows its structure.
- `tegmentum/wasmos/docs/wit-alignment.md` — prior alignment work; wasip3 additions get an alignment pass in Phase 4.
