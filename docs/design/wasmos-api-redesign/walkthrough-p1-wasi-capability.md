# Priority 1 walkthrough — WASI capability, via ducklink-runtime

**Companion to** [`ledger.md`](./ledger.md). The ledger identified WASI-past-basics as Priority 1 with 24 leak sites in ducklink-runtime; this walkthrough tests whether a capability-shaped abstraction actually makes those sites disappear.

The methodology is from §30 of the redesign doc: for every wasmtime-shaped call, translate *mechanism* back to *intent*, then ask whether the proposed abstraction lets the consumer express the intent without naming wasmtime. Sites that don't map cleanly are the abstraction being wrong; do not paper over.

**Headline finding.** The ledger's raw "24 wasmtime_wasi sites" count was correct as a grep but overstates the residual leak. After deduplicating comment sites, retired-but-still-imported types, and clean wasmos-side usage that just happens to sit near the retirement documentation, ducklink-runtime's genuine WASI escape hatch is **1 public fn** (`add_extension_interfaces_to_linker`) documented as a compatibility surface, plus **1 dead re-export module**. The ducklink-side WASI story is much closer to done than the ledger suggested; the remaining escape hatch is exactly the shape §23 of the design doc calls "explicit engine-specific escape hatch," so calling it "leakage" is overreach. The high-value abstraction gap is not WASI shape but a small set of adjacent primitives: **captured stdio buffers**, **network policy attributes**, and **wasi:http as a distinct capability from wasi:filesystem**.

---

## 1. Site inventory (Step 1)

Direct `wasmtime_wasi::…` refs in `ducklink-runtime/src/`, deduplicated and comment-filtered:

| Location | Concept | Note |
|---|---|---|
| `ducklink-runtime/src/lib.rs:40` | `pub use wasmtime_wasi::p2::pipe::{MemoryInputPipe, MemoryOutputPipe}` | Re-export shim. Only downstream consumer (ducklink-host/src/lib.rs:12416-12418) creates a MemoryInputPipe/MemoryOutputPipe that the SAME code block then drops in favour of the wasmos-side `capture_stdout`/`capture_stderr` fields (12435-12440). **Dead residual — the types are imported but no longer meaningfully wired.** |
| `ducklink-runtime/src/lib.rs:41` | `pub use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder}` | Same shape. `FsPerms` is never used post-migration; `WasiCtx`/`WasiCtxBuilder` uses in ducklink-host are all inside `#[cfg(...)]` compat-shim helpers waiting on final retirement. |
| `ducklink-runtime/src/extension.rs:6238` | `wasmtime_wasi::p2::add_to_linker_sync(linker)?` | Inside `add_extension_interfaces_to_linker` — a public fn documented as "retained as a public API escape hatch for consumers still building a `Linker<ExtensionStoreState>` out-of-band (the native-extension mirror re-exports the same shape)." Production path bypasses this. |
| `ducklink-runtime/src/extension.rs:6245` | `wasmtime_wasi_http::p2::add_only_http_to_linker_sync(linker)?` | Same fn as above — adds wasi:http/{types,outgoing-handler}@0.2.9 to a raw Linker. |

WASI-shaped sites in ducklink-runtime that are NOT leaks (wasmos-side, clean):

| Location | Call | Category |
|---|---|---|
| `ducklink-runtime/src/extension.rs:5334` | `WasiEnvironment::default().inherit_stderr()` | wasmos primitive; correct usage |

Downstream (ducklink-host) sites that surface through the `ducklink_runtime::wasi::*` re-export alias:

| Location | Call | Category |
|---|---|---|
| `ducklink-host/src/lib.rs:395` | `use ducklink_runtime::wasi::{FsPerms, MemoryInputPipe, MemoryOutputPipe, WasiCtx, WasiCtxBuilder}` | Import block; five types |
| `ducklink-host/src/lib.rs:6185-6188` | `wasi_env.inherit_env().inherit_stdin().inherit_stdout().inherit_stderr()` on `wasmos_runtime_api::WasiEnvironment::default()` | wasmos-side. Not a leak. |
| `ducklink-host/src/lib.rs:11771-11780` | `build_wasi_env_inherit(...)` — full clean wasmos WasiEnvironment builder chain | wasmos-side. Not a leak. |
| `ducklink-host/src/lib.rs:12416-12418` | `MemoryInputPipe::new("")` + `MemoryOutputPipe::new(64 * 1024)` twice | Legacy compat: comments 12428-12432 spell out that these are held alive but the actual capture flows through `cli_wasi.capture_stdout`/`capture_stderr` on wasmos-side. |
| `ducklink-host/src/lib.rs:12435-12440`, `12763-12764` | `cli_wasi.capture_stdout = Some(Arc<Mutex<Vec<u8>>>)`; `cli_wasi.inherit_stdout = false` | **wasmos-side** — reveals that `WasiEnvironment` already exposes `capture_stdout` + `capture_stderr` + `inherit_*` fields. The MemoryOutputPipe imports upstairs are dead. |
| `ducklink-host/src/handler.rs:89` | `WasiEnvironment::inherit_stdio().fold(envvars, ...)` | wasmos-side envvar setup |
| `ducklink-host/src/driver_exec.rs:413-424` | `build_driver_wasi_env(...)` — `WasiEnvironment::sandboxed().with_args(...).inherit_env().inherit_stdout().inherit_stderr().with_network()` | wasmos-side. `with_preopen(Preopen::read_write(...))` for filesystem grants. |
| `ducklink-host/src/lib.rs:6188-6198` | `wasi_env = wasi_env.with_network()` conditional on `grant_network` boolean | wasmos-side; network is a boolean toggle today |

**Dedup verdict.** After removing comment sites, retired-but-imported dead types, and clean wasmos usage, the genuine ducklink WASI leak surface is:
- The `add_extension_interfaces_to_linker` compatibility escape hatch (**1 public fn, 2 wasmtime_wasi calls inside it**).
- Dead re-export module `ducklink_runtime::wasi` that could be deleted after downstream imports are dropped.

Every other wasmtime_wasi mention is comment, retirement-doc, or bounded by an explicit compat-shim block on its way out.

---

## 2. Intent-shapes (Step 2)

Grouping the WASI-shaped operations across ducklink-runtime + ducklink-host by *what the caller was actually trying to accomplish*:

| Intent-shape | Sites | Description |
|---|---|---|
| **I1 — Grant filesystem access** to a set of host paths under given guest names, read/write or read-only. | 11771 (`with_preopen(Preopen::read_write(host, guest))`); 12414-onward preopen-vec construction; driver_exec.rs:422 | Already served cleanly by `WasiEnvironment::with_preopen(Preopen::read_write(host, guest))` / `Preopen::read_only`. Nothing here needs wasmtime types. |
| **I2 — Inherit stdio and env** from the host process for diagnostic transparency. | Every builder chain — driver_exec:416-418, lib.rs:6185-6188, 11771-11774 | Served by `WasiEnvironment::inherit_env()` / `.inherit_stdout()` / `.inherit_stderr()` / `.inherit_stdin()`. Some sites use `.inherit_stdio()` shortcut. Clean. |
| **I3 — Capture stdio into memory buffers** so the caller can read guest output back after the run. | lib.rs:12435-12440, 12763-12764 | Served by wasmos-side struct fields `capture_stdout: Option<Arc<Mutex<Vec<u8>>>>`, `capture_stderr: ...`, and `inherit_stdout = false` toggle. The `MemoryOutputPipe` imports 12416-12418 are vestigial — the caller comment (12428-12432) says the actual capture flows through the wasmos fields, and the pipes are only held alive because a deprecated API shape still refers to them. |
| **I4 — Grant outbound network** either as an all-or-nothing switch, plus IP name lookup. | driver_exec.rs:419 `.with_network()`; lib.rs:6193 `wasi_env = wasi_env.with_network()`; lib.rs:11774 `.with_network().with_ip_name_lookup()` | Served by `.with_network()` (bool) and `.with_ip_name_lookup()` (bool). Both live on `WasiEnvironment`. Coarse-grained but sufficient for ducklink's actual policy (no host-list scoping today). |
| **I5 — Pass argv** so the guest sees `wasi:cli/environment.get-arguments()`. | lib.rs:3693 `.args(&extra_args)`; 12417-vicinity `with_args(args.iter().cloned())`; 15397 `.args([...])`; ui_server.rs:343 `.args([...])`; driver_exec.rs:415 `.with_args(args...)` | Served by `WasiEnvironment::with_args(iter)`. Clean. |
| **I6 — Set specific envvars** (not just inherit-all) to configure the guest's runtime. | lib.rs:175 `.env("EMBED_EXTENSIONS", ...)` inside a `Command` chain (this is a spawn-a-subprocess site, NOT a wasi env — false hit); handler.rs:89 `WasiEnvironment::inherit_stdio().fold(envvars, |env, (k,v)| env.with_env(k, v))` | Served by `.with_env(key, value)` on WasiEnvironment, chainable. Clean. |
| **I7 — Wire wasi:filesystem, wasi:cli, wasi:clocks, wasi:random, wasi:sockets** onto a raw `wasmtime::component::Linker<T>` for a consumer still holding a Linker directly (the native-extension DuckDB side-loading path). | extension.rs:6238 `wasmtime_wasi::p2::add_to_linker_sync(linker)` | Explicit escape hatch. The comment above the fn body says: "retained as a public API escape hatch for consumers still building a `Linker<ExtensionStoreState>` out-of-band … the native-extension mirror re-exports the same shape". |
| **I8 — Wire wasi:http/{types,outgoing-handler}@0.2.9** onto the same raw Linker. | extension.rs:6245 `wasmtime_wasi_http::p2::add_only_http_to_linker_sync(linker)` | Same escape hatch. Note this is **wasi:http**, NOT wasi:filesystem — I7 and I8 are distinct capabilities under one shared escape hatch. |

Eight intent-shapes cover 100% of the WASI-adjacent code in both crates.

**Six of eight (I1-I6) are already served cleanly by `wasmos_runtime_api::WasiEnvironment`**. This is what the ledger missed by counting raw greps: the workload is mostly done, not mostly broken. The consumer picks `WasiEnvironment` methods, chains them, done.

**Two of eight (I7, I8)** exist inside one documented escape hatch (`add_extension_interfaces_to_linker`), which the fn's own docstring already frames as compatibility for out-of-band Linker consumers. This is exactly the design doc §23 shape. Not a leak in the "abstraction is wrong" sense — a leak in the "some consumers haven't fully migrated yet" sense.

---

## 3. Candidate abstraction sketch (Step 3)

English, not Rust. The design doc's Capability/grants vocabulary from §11 is a decent frame; testing whether it survives contact with the eight intent-shapes:

**S1 — Filesystem grant.** A capability the host constructs standalone ("this host path is available to guests as this guest name, with these access modes"), then attaches to an execution context by *granting*. Already almost fully modeled by `Preopen::read_write(host, guest)` + `WasiEnvironment::with_preopen`. Refinement worth considering: give `Preopen` a builder for the intermediate access-mode set (r, rw, r + no-write, read-only-exec, etc.) so consumers don't hit `FsPerms` as an escape hatch when they need something between read and read-write.

**S2 — Stdio grant.** Three sub-shapes: inherit-parent, redirect-to-buffer, redirect-to-null. All three already served by `.inherit_stdout()`/`.inherit_stderr()`/`.inherit_stdin()` and by the `capture_stdout`/`capture_stderr` struct fields. What's missing is a *clean* API for the redirect-to-buffer case: today ducklink-host constructs an `Arc<Mutex<Vec<u8>>>` externally and pokes it into `cli_wasi.capture_stdout`. A `.with_captured_stdout()` builder method returning the `Arc<Mutex<Vec<u8>>>` handle would eliminate the raw field poking AND retire the last MemoryInputPipe/MemoryOutputPipe hangover.

**S3 — Env grant.** Already `.with_env(k, v)` and `.inherit_env()`. Nothing to add.

**S4 — Args grant.** Already `.with_args(iter)`. Nothing to add.

**S5 — Network grant.** Coarse today (`.with_network()`, `.with_ip_name_lookup()`), both booleans. ducklink hasn't hit a wall here yet; the ledger's Priority 1 evidence supports leaving this coarse for now. If host-list scoping becomes real later (the wasmos surface already has `HttpAllowlist` + `SocketAllowlist` on `ExecutionContext`, so the parts exist), tighten via a `.with_network_policy(policy)` refinement.

**S6 — Interface-wiring escape hatch.** Distinct concept from S1-S5, and probably worth naming as such: consumers that hold a raw `wasmtime::component::Linker<T>` for their own reasons (native-extension side-loading, legacy binding sites in migration) currently get an escape hatch — a fn that takes a Linker and calls `wasmtime_wasi::p2::add_to_linker_sync`. This is **exactly** design doc §23. The abstraction should:
  - Name it as engine-specific (not just "the WASI wiring fn").
  - Split I7 (`wasi:filesystem`+`wasi:cli`+etc.) from I8 (`wasi:http`) — they're distinct capability sets, and the fn already discriminates (`add_to_linker_sync` vs `add_only_http_to_linker_sync`) but nothing surfaces that split to callers.
  - Live in the adapter crate (`wasmos-runtime-wasmtime-v48`), NOT in `wasmos-runtime-api`. Making a consumer pull the adapter directly for this is the correct portability signal — the design doc §23 rule 1 ("MUST be obvious that using it sacrifices portability").

**Does `FsPerms` need a peer abstraction?** No. In ducklink's actual code, `FsPerms` is imported but never referenced post-migration — `Preopen::read_write` and `Preopen::read_only` cover every real intent. If a future consumer needs finer perms (append-only, exec-but-not-read), grow `Preopen` with attributes rather than surfacing `FsPerms`.

**Does per-provider (compose-driven) WASI env need a distinct primitive from per-instance?** No — the compose_dynlink module retired `DynState` explicitly (`compose_dynlink.rs:60-78` documents this) and now composes through `datalink-dynlink-wasmos` end-to-end without any Store/Linker/WasiCtx exposure. So compose-driven WASI is served by the same `WasiEnvironment` per-instantiation. This was a real concern in the ledger; the walkthrough retires it.

**Does stdout inheritance belong to the same abstraction as filesystem grants?** They're peer capabilities — filesystem is "grant access to host paths"; stdio is "grant/redirect a specific process handle." Both attach to the execution context. The common vocabulary is "capability granted to an instance." Different construction shapes, same attachment point.

---

## 4. Friction-disappearance verification (Step 4)

Walking each concrete WASI-shaped site (dedup'd from §1) through the sketched abstraction, asking: can this line be written without naming `wasmtime_wasi::*`?

| # | Site | Under the sketch, wasmtime-free? | Notes |
|---|---|---|---|
| 1 | ducklink-runtime/lib.rs:40 pub use MemoryInputPipe/MemoryOutputPipe | **Yes — delete outright.** No downstream site meaningfully uses them post-`capture_stdout` migration. | Deletion, not abstraction. |
| 2 | ducklink-runtime/lib.rs:41 pub use FsPerms/WasiCtx/WasiCtxBuilder | **Yes — delete outright.** Same reason. | Deletion. |
| 3 | ducklink-runtime/extension.rs:6238 `wasmtime_wasi::p2::add_to_linker_sync(linker)` | **No** — this is the escape hatch. Under the sketch, `add_extension_interfaces_to_linker` moves to `wasmos-runtime-wasmtime-v48` (or a new `wasmos-runtime-wasmtime-v48-wasi-shim` crate) and is renamed to signal engine-specificity (e.g. `install_wasi_p2_into_raw_linker`). Consumers who need it keep working; those who go through the wasmos surface never see it. | S6 escape hatch. Correct outcome per §23. |
| 4 | ducklink-runtime/extension.rs:6245 `wasmtime_wasi_http::p2::add_only_http_to_linker_sync(linker)` | Same as 3, but the wasi:http capability set is distinct from wasi:filesystem+cli+etc. The escape hatch should surface this split. | S6. |
| 5 | ducklink-host/lib.rs:395 `use ducklink_runtime::wasi::{FsPerms, ...}` | **Yes — delete outright** after 1+2 land. Nothing in the file body uses these post-migration. | Deletion. |
| 6 | ducklink-host/lib.rs:12416-12418 `MemoryInputPipe::new` + `MemoryOutputPipe::new` × 2 | **Yes.** With S2 (`.with_captured_stdout()` returning the Arc handle), the caller writes `let (env, stdout_handle) = WasiEnvironment::default().with_captured_stdout();` instead of poking raw pipes. The current 5 lines of pipe construction + `let _ = stdin;` compat-drop retire cleanly. | Real API refinement — the smallest new surface in the walkthrough. |
| 7-25 (all remaining ducklink-host + handler.rs + driver_exec.rs sites) | Every `WasiEnvironment` method chain, `Preopen::read_write`, `.with_network()`, `.with_env()`, `.with_args()`, `.inherit_*()` call | **Yes** — already wasmos-side. Not leaks; the walkthrough finds them clean. | Zero abstraction work needed. |

**Sites where the abstraction breaks:** zero. Every ducklink WASI-shaped site either becomes a simple deletion, or resolves to an S1-S5 method already present on `WasiEnvironment`, or falls into the S6 explicit escape hatch that §23 endorses. The friction genuinely disappears.

---

## 5. Capability-vs-service split (Step 5)

Per design doc §10: a **service** answers "what implementation satisfies this WIT interface"; a **capability** answers "what is this component permitted to access." Sorting the intent-shapes:

| Intent | Capability, service, or both? | Rationale |
|---|---|---|
| I1 filesystem grant | **Capability** | Answers "which host paths?" — permission scoped to an instance. |
| I2 stdio inherit | **Capability** | Permission to write to host stdout/stderr / read host stdin. |
| I3 stdio capture | **Capability** | Permission redirected to a buffer instead of process handle — still a capability, just to a different sink. |
| I4 network grant | **Capability** | Permission to open outbound sockets + resolve DNS. |
| I5 args | **Not either** — passthrough data. | Not a permission (guests always see argv); not a service (no impl choice). It's guest-visible configuration. Attach it wherever `WasiEnvironment` lives; don't force it into the S1-S5 vocabulary. |
| I6 envvars | Same as I5 — passthrough. | Config, not policy. |
| I7 wasi:filesystem/cli/clocks/random/sockets wiring | **Service** — the wasi:* interfaces are WIT services being satisfied. | The escape hatch reflects "which implementation of these WIT services does the raw Linker get?" That's a service question, exposed engine-specifically because the linker is engine-specific. |
| I8 wasi:http/{types,outgoing-handler} wiring | **Service**, distinct from I7. | Same shape as I7 but the wasi:http package is a separate service (design doc §10 forbids conflating). |

**Split conclusion.** ducklink's WASI code has zero uses of the *capability vs service* distinction becoming confused — the wasmos `WasiEnvironment` today already IS a capability aggregate (grants: filesystem, network, stdio, envvars), and the escape hatch is a service-wiring shim. The redesign doc's fear (§10 "do not conflate these") isn't reflected in ducklink's actual code. The split is right; the sketch preserves it.

---

## 6. What this walkthrough did NOT resolve

Honest open questions before Phase 2 code work:

1. **The `capture_stdout` field ergonomics.** Sketch S2 proposes `.with_captured_stdout() -> (env, handle)` — but *which* handle? `Arc<Mutex<Vec<u8>>>` (what ducklink uses), `Arc<RwLock<Vec<u8>>>`, an `mpsc::Receiver<Bytes>` for streaming, a callback? ducklink's actual choice is `Arc<Mutex<Vec<u8>>>` for one specific reason (offline replay after run completes); other consumers might want streaming. Do not design the return shape until a second consumer's use case is on the table.

2. **The escape-hatch crate placement.** Sketch S6 says move `add_extension_interfaces_to_linker` down to `wasmos-runtime-wasmtime-v48` (or a wasi-shim sub-crate). But ducklink's escape-hatch users are ducklink's *own* native-extension mirror crate. Requiring them to add a new adapter-crate dep may be a bigger change than the current arrangement (import from ducklink-runtime). Decide against actual consumer breakage evidence, not principle.

3. **wasi:http as a distinct capability from wasi:filesystem** — the split shows up in the escape hatch (`add_to_linker_sync` vs `add_only_http_to_linker_sync`) but nowhere in `WasiEnvironment`. Currently a component that wants outbound HTTP gets it as a network capability (S4). Should there be a distinct `.with_http_client()` capability, or is `.with_network()` the right granularity? ducklink has no evidence either way — its wasi:http users go through the escape hatch, not through `WasiEnvironment`. Defer until a consumer surfaces a real distinction.

4. **The `pub use` retirement path.** Sketch says delete `ducklink_runtime::wasi` after downstream uses drop. But ducklink-host/src/lib.rs:395 currently *imports* the types even if it doesn't heavily use them (they're referenced in compat-shim function signatures). Retiring requires touching ducklink-host, which is not this walkthrough's scope. Sequence carefully.

5. **The native-extension mirror.** The extension.rs docstring says: "When the native-extension mirror also migrates off the wasmtime `Linker` shape this fn retires here alongside." That's a `native-extension/ducklink` submodule (kept as sibling per user's consolidation rules). It also uses the escape hatch. Any redesign of S6 should coordinate with its migration schedule.

---

## 7. Recommended next step

**Verdict: the abstraction shape is sound.** The candidate S1-S6 sketch survives contact with every ducklink WASI-shaped site. Six intent-shapes are already served by wasmos-side primitives (`WasiEnvironment` + `Preopen` + `capture_*` fields); one is a small ergonomic refinement (S2 `.with_captured_stdout()`); one is the explicit engine-specific escape hatch design doc §23 already endorses (S6).

**Proceed to code sketching, with the following scoping constraints:**

1. **Do not build a new `Capability` trait.** The current `WasiEnvironment` IS the aggregate capability; growing it (`.with_captured_stdout()`) is a smaller change than replacing it.
2. **Do build the S6 rename.** Move `wasmtime_wasi::p2::add_to_linker_sync` behind a `wasmos-runtime-wasmtime-v48` function whose name signals engine-specificity, split into I7/I8 sub-fns. This is the honest §23 escape hatch.
3. **Delete the `ducklink_runtime::wasi` re-export module** after S2 lands and ducklink-host's compat imports (line 395) drop.
4. **Do not** design speculative WASI-passthrough primitives (`wasi:http` distinct capability, streaming stdout, host-list network scoping) until a second consumer's evidence appears. The Priority 1 problem in ducklink is smaller than the ledger's raw count suggested; matching abstraction size to evidence size is the whole point of the §30 walkthrough exercise.

**Estimated code scope:** ~40 lines of new/moved code in `wasmos-runtime-api` (the `.with_captured_stdout()` builder method) + ~60 lines relocated from ducklink-runtime to `wasmos-runtime-wasmtime-v48` (the escape hatch). ~15 lines deleted from ducklink-runtime (the `pub use` re-export). This is a **days**, not weeks, refactor — small enough to do as one PR against wasmos + one PR against ducklink.

**Falsification test.** Before merging: verify `feature-creature/host-wasmtime` (already clean) still builds unchanged, and that ducklink-runtime's `add_extension_interfaces_to_linker` retirement compiles the native-extension mirror without changes. If either breaks, the abstraction is wrong.
