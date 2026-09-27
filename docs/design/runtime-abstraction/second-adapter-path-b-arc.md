# Second-adapter Path B arc — browser adapter via wit-js-bindgen + vela (2026-09-26)

**Scope:** open the second-adapter arc's queued Path B — a
browser-native wasmos-runtime-api adapter that composes
`wasm-cm`'s canonical ABI via `wit-js-bindgen` (the wasmos-native
WIT → JS/TS bindings generator, successor to `jco` in the wasmos
ecosystem) with the `vela-wasm` browser runtime infrastructure.
This closes the "prove the SPI on a non-Rust-native engine"
question that the WAMR path (Path A, closed 2026-09-26) only
proves for a Rust-native + C-native engine stack.

**Not started this arc.** Plan doc only (Slice 0). Execution
scope is 3-4 weeks per the Path B cost estimate in the original
second-adapter arc plan (`second-adapter-arc.md`); this opening
sets up the ordering + open questions + tool choices so a future
session can pick it up cleanly.

## Rationale

Path A (wamr-cm) proved the wasmos-runtime-api trait is
engine-independent between wasmtime and WAMR — both Rust
adapters running native. That's a strong signal but not the
strongest: two Rust-shaped adapters share more assumptions than
two arbitrary-language ones. A browser adapter would run
wasm through the host's own `WebAssembly.instantiate` +
JavaScript-native canon-ABI marshaling, with the wasmos-runtime-
api's Rust trait surfacing behind `wasm-bindgen` or a hand-
written FFI layer. If the trait accommodates THAT boundary
without breakage, the abstraction genuinely holds across any
engine shape.

The redesign proposal's §25 Test E explicitly calls the browser
path out: "a genuine JS-native engine e.g. [browser's own
`WebAssembly.instantiate`] runtime would" — this arc lands that.

## Toolchain choice — wit-js-bindgen + vela

**Not jco.** Original Path B plan named jco (Bytecode
Alliance's TypeScript/JS componentize-plus-glue tool). Revised
to use `wit-js-bindgen` — the wasmos-native equivalent. Rationale:

- **wasmos-canonical-ABI alignment.** `wit-js-bindgen` targets
  `@tegmentum/wasm-cm`'s canonical-ABI implementation (per the
  crate's README: "aligned with `@tegmentum/wasm-cm`'s
  canonical ABI implementation"). jco targets the upstream
  Bytecode Alliance CM spec, which drifts differently and
  would require maintenance to keep the adapter aligned with
  wasmos-side changes.
- **First-party surface.** vela-wasm's SDK
  (`vela-wasm/packages/sdk`) already consumes `wit-js-bindgen`
  via `@tegmentum/wasmos-browser` (`vela-wasm/packages/sdk/
  package.json`) — the browser adapter would layer on top of
  that existing binding.
- **Async / resources / streams.** wit-js-bindgen has landed
  MVP + interfaces + resources + async + include (per the
  crate README) — covers the async, resource-handle, and
  stream shapes wasmos-runtime-api requires without needing a
  jco-shaped async-shim layer.

**vela-wasm role.** Provides the browser-side runtime
scaffolding: `@wasmos/sdk` primitives, patch-stream consumption,
framework-agnostic reactive integration, capsule boundary
between browser and background execution. The second-adapter's
crate wraps a subset of vela-sdk's existing browser-instantiation
path + surfaces it as a `wasmos_runtime_api::Runtime`
implementation.

**Guest-side.** Rust guests keep using the standard
`wit-bindgen-rt` (already in the workspace at `wit-bindgen-rt =
"0.44.0"` per vela-wasm/PLAN.md:181) — no guest-side changes.

## Architecture (candidate)

```text
wasmos-runtime-api::Runtime           ← this arc implements
            ↓ (translate Value → JS-canonical + async marshal)
runtime/browser/                      ← new crate (adapter shell)
            ↓ (wasm-bindgen or napi-like FFI)
wit-js-bindgen output (@tegmentum/wasmos-browser)
            ↓
vela-wasm/packages/sdk (@wasmos/sdk) — instantiate + dispatch
            ↓
Browser native WebAssembly.instantiate  ← the actual engine
```

The adapter is a Rust crate compiled to wasm32-wasip2 (or
wasm32-unknown-unknown) that runs INSIDE a browser tab, exposes
the wasmos-runtime-api trait, and internally calls out to
JavaScript through wasm-bindgen to reach vela-sdk's instantiate
+ dispatch primitives.

## Open architectural questions

1. **Rust host running in browser.** The wasmos-runtime-api
   trait is Rust; consumers are Rust. In a browser, the
   "consumer" is either (a) also a Rust crate compiled to wasm
   running under this same adapter — circular — or (b) a
   JavaScript consumer using wit-js-bindgen'd glue. Path B
   likely wants shape (b): the TRAIT lives in Rust but is
   satisfied by a Rust-in-browser crate; consumers are either
   Rust-in-browser or JS. Needs a concrete stack diagram in
   Slice 1.
2. **Async model.** wit-js-bindgen requires JSPI (JS Promise
   Integration) or a shim to run async wire; wasmos-runtime-
   api's `Runtime` trait is async-native. How does an async
   Rust host running in-browser await into the async JS
   binding? `wasm-bindgen-futures` is the obvious answer —
   verify it composes cleanly.
3. **`!Send` challenge.** Browser main-thread JS objects are
   `!Send`; wit-js-bindgen'd handles live on the JS side. The
   adapter's worker-thread pattern (used by wamr + wamr-cm)
   doesn't apply because wasm-in-browser can't cross the
   main-thread boundary. Different pattern needed — perhaps
   single-threaded runtime + wasm-bindgen-futures for async.
4. **Resource marshaling.** wit-js-bindgen resources are JS
   `Symbol.dispose`-lifecycle objects; wasmos-runtime-api
   `Value::Resource` is `(store_id, handle_id)`. Bidirectional
   mapping needs a handle table on the Rust side.
5. **HostImports.** Same funcref-index-vs-interface-name
   bridging challenge Path A hit — but through wit-js-bindgen's
   JS-shaped import bindings. Recon needed.
6. **Build target.** wasm32-wasip2 gives more capability but
   restricts what host functions are available; wasm32-unknown-
   unknown is cleaner for pure wasm-bindgen. Pick one; document
   why.
7. **Testing infrastructure.** The workspace has no browser
   test harness today. The differential test that closes §25
   Test E for Path A can't run in a browser directly.
   Playwright / headless Chrome / wasm-bindgen-test? Slice 4
   answers this.

## Slice order (draft)

**Slice 0 landed** — this doc.
**Slice 1 landed** (`5c69b20f6`) — recon at
`second-adapter-path-b-recon.md` answers all 7 open architectural
questions.
**Slice 2 landed** — `runtime/browser/` skeleton crate + workspace
member entry, Runtime trait impl returning `CapabilityUnavailable`
from every gated method, feature `browser-sdk` off-by-default,
`Send + Sync` shim gated behind `#[cfg(all(target_arch = "wasm32",
feature = "browser-sdk"))]` (recon Q3), 2 native lib tests pass.
Session 3+ pending; blockers below.

**Slice 3 blockers** (revised 2026-09-27 — scaffold now landed,
see below): landing the first real browser roundtrip requires
(a) a wasm-pack test harness in the workspace (currently
absent — nearest precedent `wasm-continuity-engine-browser` is
host-side rlib only, no in-browser test suite), (b) a local
pnpm workspace entry for `@tegmentum/wasmos-browser` with the
runtime-guest binary served locally via `link:` /
`workspace:*` (the package is `private: true` — never
publishes, only reachable from other packages in this
checkout).

**Slice 3 scaffold + extern block landed 2026-09-27**. Both
(a) + (b) have concrete on-disk landing points:

* (a) `runtime/browser/tests/wasm_bindgen_smoke.rs` — one
  `#[wasm_bindgen_test]` that verifies `BrowserRuntime::new()`
  runs cleanly under wasm-bindgen. `wasm-bindgen-test` is
  already a target-scoped dev-dep and crate-type is
  `["rlib", "cdylib"]`. Run with `wasm-pack test --node
  runtime/browser` (Node.js V8; simplest) or
  `wasm-pack test --headless --firefox runtime/browser`
  (real browser). Developer needs `cargo install wasm-pack`;
  no CI-level toolchain wiring yet.

* (b) `@tegmentum/wasmos-browser` — realized this driver
  already exists in fully-working form at
  `wit-js-bindgen/examples/wasmos-browser/` (with
  `bootRuntimeGuest`, JSPI probe, precompiled-module
  registration, transport isolation). vela-wasm consumers
  already reach it via relative `file:` paths. The initial
  `packages/runtime-browser/` scaffold was a name-conflict
  duplicate and was removed; instead
  `wit-js-bindgen/examples/wasmos-browser` was added to root
  `pnpm-workspace.yaml` so consumers can migrate to
  `workspace:*` in a follow-on.

* **wasm-bindgen extern block** — `runtime/browser/src/sdk.rs`
  now types the real `RuntimeGuestDriver` surface:
  `bootRuntimeGuest` (returns a Promise wrapping
  `{ driver }`), `parseComponent`, `instantiateWithImports`,
  `callExport`, `introspect`,
  `provideprecompiledModule`. Compiles cleanly on
  `wasm32-unknown-unknown` under `--features browser-sdk`.

* **sdk_mode helpers** — `runtime/browser/src/lib.rs`'s
  `sdk_mode` module wraps the extern methods into ergonomic
  Rust functions: `boot_driver(bytes) -> Result<JsDriver>`
  (async, `await`s the boot Promise via
  `wasm-bindgen-futures`), `parse_component`,
  `instantiate_no_imports`, `call_export`. Not yet wired
  into `BrowserRuntime`'s `Runtime` trait — the bridging
  pieces (CompiledComponent state carrying the
  component_handle, ExecutionContext → import binding
  translation, canonical-ABI-encoded value framing for the
  call_export result) land in Slice 3.5.

**Slice 3.5 landed 2026-09-27**. Trait-impl wiring:

* `BrowserRuntime::try_new(runtime_guest_bytes)` — fallible
  async constructor that boots the driver once and caches it
  as `Option<SharedDriver>`. Adds `WASM_COMPONENT_MODEL` to
  the capability set (the skeleton path only carries
  `WASMOS_ASYNC`). `SharedDriver` is
  `Arc<JsDriver>` with `unsafe impl Send + Sync` matching
  `BrowserRuntime`'s existing browser-main-thread-singularity
  rationale.

* `BrowserCompiledComponent` (`CompiledComponentImpl`) —
  carries `component_handle: u32` + a clone of the
  `SharedDriver`. `compile_component` calls
  `sdk_mode::parse_component`, packs the handle. Only
  `ComponentSource::Bytes` supported for Slice 3.5;
  `Path` / `Precompiled` return a diagnostic.

* `BrowserInstance` (`InstanceImpl`) — carries
  `instance_handle: u32` + `SharedDriver` clone.
  `instantiate` calls `sdk_mode::instantiate_no_imports`
  (import-free path only; ExecutionContext ignored for
  Slice 3.5). `call_wasi_command` routes through
  `sdk_mode::call_export` with an empty arg frame.
  `call_export` supports zero-arg exports only — non-empty
  `args` return a diagnostic ("typed value framing is a
  Slice 3.7 follow-on").

Both native `cargo check --workspace` and `cargo check -p
wasmos-runtime-browser --features browser-sdk --target
wasm32-unknown-unknown` clean; 2 native lib tests + 1 doc test
pass.

**Slice 3.7 partial landing 2026-09-27**:

* **Slice 3.7(b) — scalar Value ↔ byte-frame codec** LANDED.
  `runtime/browser/src/codec.rs` implements
  `encode_value_frame` / `decode_value_frame` matching the JS
  transport-impl's `HOST_VT_*` wire (u32 count | { u32 tag,
  u32 pad, u64 lo, u64 hi } × count). Handles the SCALAR
  subset — Bool, S8/16/32/64, U8/16/32/64, F32, F64, Char.
  Complex types (String, List, Record, Variant, Option,
  Result, Resource) return an explicit "not a scalar" error
  rather than silently mis-framing. `BrowserInstance::
  call_export` + `call_wasi_command` route through it. 12
  codec unit tests pass on native.

* **Slice 3.7(d) — in-browser test harness** LANDED.
  `runtime/browser/tests/wasm_bindgen_smoke.rs` now runs three
  `#[wasm_bindgen_test]` cases against the real
  `wit-js-bindgen/examples/wasmos-browser/runtime-guest/`
  fixtures (both `include_bytes!`d for zero-runtime-fetch):
  * `skeleton_reports_browser_implementation` — Slice 2 signal.
  * `try_new_boots_and_advertises_component_model_capability`
    — end-to-end boot signal (extern block + JsFuture +
    `bootRuntimeGuest` all reach through).
  * `compile_component_parses_import_free_fixture` — parses
    the real `form-recovery.wasm` component and asserts the
    resulting `CompiledComponent` carries the expected name.
  Compiles cleanly under `cargo check -p wasmos-runtime-
  browser --features browser-sdk --target wasm32-unknown-
  unknown --tests`; running the tests needs
  `wasm-pack test --node runtime/browser --features browser-sdk`
  (developer installs wasm-pack; no CI wiring yet).

**Slice 3.9(a) landed 2026-09-27** — String + Bytes argument
lowering:

* `BootResult` extern block grew a `.memory: WebAssembly.Memory`
  getter; `SharedDriver` now holds both the driver and the
  guest memory, exposes `write_guest_bytes(ptr, bytes)` via
  `js_sys::Uint8Array` on `memory.buffer()`.
* `sdk::JsDriver` extern binds `alloc(size, align) -> u32` and
  `free(ptr, size)`.
* `codec` module gained a `GuestMemory` trait (`alloc` +
  `write_bytes`) and a memory-aware
  `encode_value_frame_with_memory` variant. `Value::String`
  and `Value::Bytes` lower to `(ptr, len)` slot pairs via
  `driver.alloc` + `write_guest_bytes`. Zero-length lowers to
  `(0, 0)` per canonical-ABI. Other complex types still
  return an explicit "not lowerable" error.
* `SharedDriver` implements `GuestMemory` on wasm32.
* `BrowserInstance::call_export` + `call_wasi_command` route
  through the memory-aware encoder.
* 5 new host-side unit tests using a `FakeGuestMemory` mock:
  string → (ptr, len), bytes → (ptr, len), empty-string
  → (0, 0), mixed scalar+string slot ordering, List still
  errors.

**Slice 3.9 remaining** (unblocks components with real
imports + list/record/variant args):

* **List<T>, Record, Variant, Option, Result** — canonical-
  ABI lowering with alignment machinery.

**Direction memo — `wasmcm-canonical` reuse vs. reimplement**
(2026-09-27):

`wasmcm-canonical` in-tree already implements the full
canonical ABI (lift/lower/load/store for scalar/list/record/
tuple/variant/option/result/flags/enum) as a `no_std` crate
depending only on `wasmcm-ir` + `thiserror`. Public surface
in `wasmcm-canonical/src/{flat,mem}.rs`:

- `flat_lift` / `flat_lower` (scalars)
- `flat_lift_record` / `_variant` / `_tuple` / `_flags` /
  `_enum` / `_option` (aggregates, higher-order — take
  closures)
- `store_string` / `load_string` / `store_list` in `mem`

The catch: `wasmcm-canonical` operates on its own
`ComponentValue` type — NOT `wasmos-runtime-api::Value`. A
converter layer (`Value ↔ ComponentValue`) is needed for
reuse. That's ~1-2 days for a complete bidirectional
converter covering all Value variants.

**Second architectural gap**: canonical-ABI codec needs WIT
type info at encode/decode time (to know "these 2 slots are
a (ptr, len) String" vs. "two u32s"). Today the browser
adapter has NO WIT type info flowing into `call_export`.
Options:

1. **Reuse wasmcm-canonical + thread WIT types** — full
   compliance, ~3-5 days. Needs API change to
   `Instance::call_export` (add expected signature param), or
   in-adapter lookup via `driver.introspect`.
2. **Extend codec.rs incrementally** — handle common cases
   (List<u8/u16/u32/etc>, Record with only-scalar fields)
   without needing full WIT typing. Faster but less
   complete; workloads with strings-in-records still fail.
3. **Freeze at Slice 3.9(a)** — String/Bytes lower work;
   documented "complex types not yet supported" for List/
   Record/Variant/etc. Wait until a real Path B workload
   asks for more.

**Recommendation**: Option 3 for now. Slice 3.9(a) covers
what a simple HTTP/JSON workload needs. When a workload
does justify more, Option 1 (full reuse) is the right
long-term direction — reimplementing in codec.rs would
duplicate wasmcm-canonical's tested logic.

**Path B 3.9 Option 1 started 2026-09-27** (though the
recommendation above says "for now" — the user directed
"do #1", so the arc is in motion). Two pieces landed:

* **First piece — Value ↔ ComponentValue converter**
  (`0382ccbc6`). `runtime/browser/src/value_convert.rs`
  bidirectionally maps all 12 scalar arms + String / Bytes /
  Unit / List / Record / Tuple / Variant / Enum / Option /
  Result / Flags / Resource between `wasmos-runtime-api::Value`
  and `wasmcm-canonical::ComponentValue`. Gaps flagged loudly
  (Map, FixedLengthList, ErrorContext, Future, Stream return
  explicit errors). `case_index` on Enum/Variant set to 0
  awaiting WIT type context. 12 host-side unit tests.

* **Second piece — introspect manifest wiring** (`d3f565ede`).
  `runtime/browser/src/manifest.rs` parses the JS
  `ComponentIntrospection` object via `js_sys::Reflect` into
  Rust structs. `BrowserRuntime::instantiate` now calls
  `driver.introspect(instance_handle)`, caches the full
  `ComponentManifest` on the resulting `BrowserInstance`, and
  populates the `CompiledComponent::imported_instance_names`
  lazy cache. Closes Slice 3.7(a) — imported instance names
  now come from the real WIT manifest, not `Vec::new()`.

**Option 1 pieces 3+4+6 landed 2026-09-27** (`03e52a2cf`,
tests extended):

* **Third — WIT signature parser** (`03e52a2cf`).
  `runtime/browser/src/wit_sig.rs` — mini WIT syntax parser.
  ParsedFuncSig + WitType (Bool, S8..S64, U8..U64, F32/F64,
  Char, String, List<T>, Option<T>, Result<T,E>, Tuple,
  Unknown). Malformed / opaque refs / records / variants
  degrade to `Unknown`; callers see `is_fully_known() ==
  false` and fall back. 12 unit tests.

* **Fourth — typed decode** (`03e52a2cf`).
  `GuestMemory::read_bytes(ptr, len)`;
  `SharedDriver::read_guest_bytes` uses js_sys::Uint8Array
  copy_to. `codec::decode_value_frame_typed` walks a
  `&[WitType]` return spec + slot list, reads String / Bytes
  from guest memory. BrowserInstance::call_export routes
  through typed decode when the manifest's export signature
  parses cleanly; falls back to untyped otherwise.

* **Sixth — in-browser wasm_bindgen_test** (tests extended).
  New `instantiate_populates_imported_instance_names_via_
  introspect` case verifies end-to-end instantiate + introspect
  wiring against form-recovery.wasm. Shape-only assertion (list
  may be empty or populated depending on the fixture's imports)
  — the key signal is instantiate runs clean and introspect
  doesn't panic.

**Piece 5 landed 2026-09-27** — variant/enum WIT parsing +
case_index computation. `wit_sig.rs` now parses `variant
{ case1, case2(u32), case3 }` and `enum { red, green, blue }`
inline syntax; new `WitType::Variant(Vec<VariantCase>)` +
`WitType::Enum(Vec<String>)` arms carry the case list.
`WitType::variant_case_index(label)` +
`enum_case_index(label)` look up the 0-based position.
`value_convert::value_to_component_with_type(v, Some(&ty))`
uses the WIT type to compute the correct case_index — recursing
through List/Option/Result/Tuple containers so a nested
variant still picks up the right index. Callers without WIT
context (`type = None`) still fall through to the case_index=0
diagnostic path. `codec::consume_typed` reconstructs case
labels on decode via the discriminant slot + case list.
`split_top_level` grew `{ }` depth tracking so signatures
with brace-wrapped inline types (`variant { a, b }`) split
cleanly.

57 native lib tests pass (12 new: variant parse + enum parse
+ case_index lookup on both + 4 variant/enum lower-with-type
+ nested-variant-in-list lower).

**Full complex-type payload decoding remaining**: Option/
Result payloads (Some(T), Ok(T)/Err(E)) currently decode the
discriminant only; the T body needs `wasmcm-canonical`'s
`flat_lift_option` / `flat_lift_result` (which take closure
callbacks for nested type lookup). Full wiring is the natural
next arc when a workload exercises the payload path.
* **Import bindings** — ExecutionContext's imports plumbed
  into the `imports: RuntimeImportBinding[]` array
  `instantiateWithImports` accepts. Requires the host-provider
  registration flow (`registerHostProvider` +
  `registerRouter`).
* **`imported_instance_names`** — populated via
  `driver.introspect(instance_handle)` at post-instantiate
  time and cached. Currently returns `Vec::new()` — safe for
  the import-free Slice 3 scope but misleading for real
  workloads.
* **First in-browser `#[wasm_bindgen_test]` roundtrip** —
  boots the driver via `include_bytes!` of the wasmcm-runtime-
  guest wasm + parses/instantiates/calls a small component
  fixture (nearest existing candidate:
  `wit-js-bindgen/examples/wasmos-browser/runtime-guest/
  form-recovery.wasm`) via `wasm-pack test --node`.

**Phantom-blocker retraction** (2026-09-26): an earlier draft
listed a third blocker — a `web-sys` pin bump for the
`FinalizationRegistry` binding needed by recon Q4's JS-GC
resource-handle release path. That was a lookup error:
`FinalizationRegistry` is a JS built-in exposed via
`js_sys::FinalizationRegistry`, not `web_sys::FinalizationRegistry`.
The workspace's transitive js-sys pin (0.3.104+ at this
writing) already covers it. The recon doc + runtime/browser
Cargo.toml doc-comment were both corrected in the same
landing that closed this note.

## Slice order (Path A)

- **Slice 0** — landed (plan + toolchain decision +
  architectural questions catalog).
- **Slice 1** — landed as `second-adapter-path-b-recon.md`
  (`5c69b20f6`). Recon answers all 7 open architectural questions.
- **Slice 2** — landed. `runtime/browser/` peer crate ships with
  `Runtime` trait impl returning `CapabilityUnavailable` from
  every gated method (same discipline as Path A Slice 2);
  `browser-sdk` feature off-by-default; 2 native lib tests pass.
  Workspace-member entry in root `Cargo.toml`.
- **Slice 3 — first roundtrip** (PENDING browser test infra +
  npm-linked `@tegmentum/wasmos-browser` + web-sys upgrade;
  see "Slice 3 blocker" above). Real bodies for
  `compile_component` + `instantiate` + one export call in a
  browser test harness. Success = the same `slice3_import_free_
  roundtrip` shape passes through the browser adapter.
- **Slice 4 — differential extension.** Add `browser` to
  `runtime/differential/tests/` — but the differential test
  itself may need to run headless-browser-hosted. Alternative:
  run the browser adapter under wasmtime-in-browser-emulator
  for CI (fake browser). Slice 4 answers this.
- **Slice 5 — selector integration.** Add `browser` feature to
  `wasmos-runtime-select` as a fourth `SelectedRuntime` variant.
  Mutual-exclusion + sync-facade compile_error alternations
  extended.
- **Slice 6 — cross-adapter smoke.** vela-wasm's own SDK
  smoke-test runs unchanged through the browser adapter. Docs
  update.

## Non-goals

- **Jco replacement.** wit-js-bindgen serves the wasmos side of
  this arc; jco stays a valid choice for consumers outside the
  wasmos ecosystem. This arc isn't arguing jco is wrong — just
  that wit-js-bindgen is the aligned choice HERE.
- **Full JS-native Rust rewrite.** The adapter is a Rust crate
  compiled to wasm running in the browser. JavaScript consumers
  reach it through wit-js-bindgen'd bindings — same shape they
  reach any other wasm module.
- **Performance parity with native.** Browser wasm through the
  spec-conformant `WebAssembly.instantiate` will not match
  native wasmtime's JIT for hot paths. Semantic parity is the
  target.

## Prerequisites

- vela-wasm's SDK stable (currently Phase 1 landed per
  README.md — sufficient).
- wit-js-bindgen MVP-plus feature set stable (currently
  interfaces + resources + async + include landed per
  README.md — sufficient).
- Browser test harness (Slice 4 blocker).

## Cross-references

- Path A companion arc:
  `docs/design/runtime-abstraction/second-adapter-arc.md`
- Redesign proposal §25 Test E — the "genuine JS-native engine"
  case this arc lands.
- vela-wasm SDK: `vela-wasm/packages/sdk/`
- wit-js-bindgen: `wit-js-bindgen/`
- ADAPTER_GUIDE:
  `docs/design/runtime-abstraction/ADAPTER_GUIDE.md`
