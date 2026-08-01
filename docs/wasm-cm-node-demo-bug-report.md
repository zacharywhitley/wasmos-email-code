# wasm-cm bug report — Node demo: bag-of-exports CoreFunc picks empty-type handle for memory-mode kv imports

**Filed:** 2026-07-29
**Filed by:** wasm-continuity / wasmos maintainers (mail@zacharywhitley.com)
**Component:** `wasm-cm/crates/wasmcm-runtime` (bag-of-exports resolution + canon-lower synthesis cache)
**Blast radius:** blocks the canonical wit-js-bindgen ecosystem path — a Node.js host cannot instantiate any cargo-component-produced Rust guest that imports a memory-mode host interface.

---

## Summary

`wasmcm_instantiate_with_imports_v2` refuses (guest err tag=2, non-trap) to instantiate our `guest-continuity-counter` component with the message *"core-instance #3 import #1 (wasmos:continuity/kv@0.1.0::create-namespace): declared FuncType FuncType { params: [I32, I32], results: [I32] } but the bag-of-exports source picked a CoreFunc handle whose stored FuncType is FuncType { params: [], results: [] }"*. The exact same runtime-guest instantiates our sandwich-shaped fixture, and this same counter component instantiates cleanly under wasmtime (see the sibling `tests/e2e_continuity_wasmtime.rs`). The regression sits inside `wasm-cm`'s bag-of-exports resolution / canon-lower synthesis path when the guest's imported interface has *memory-mode* leaves (string / list parameters). This blocks the wit-js-bindgen Node demo (`wasmos/tests/e2e_node_to_wasmtime.rs`), which is the canonical ecosystem path that gets us to a **cross-runtime freeze/restore handoff** demo — a real workload leaving V8 and landing in Wasmtime.

---

## Reproducer

Adjacent-repo layout is assumed: `~/git/wasm-cm`, `~/git/wasmos`, `~/git/wasm-continuity`, `~/git/wit-js-bindgen`, `~/git/wasmos-host-js` are all siblings.

### 1. State assumption — critical

The reproducer **depends on the current unstaged working tree** of `~/git/wasm-cm`. `git status --short` at the time of writing shows:

```
 M Cargo.lock
 M crates/wasmcm-runtime/src/lib.rs
 M crates/wasmcm-runtime/src/marshal.rs
 M crates/wasmcm-runtime/tests/holdout3_memory_mode.rs
 M crates/wasmcm-runtime/tests/holdout3_memory_mode_wasmtime.rs
 M crates/wasmcm-runtime/tests/wall11_gap_closures.rs
 M crates/wasmcm-selector/Cargo.toml
 M crates/wasmcm-selector/src/lib.rs
 M hosts/wamr-cm/Cargo.toml
 M hosts/wamr-cm/src/lib.rs
```

`git diff --stat` totals **+2999 / -521 lines** (see `git diff --stat` output further down for per-file numbers). These are in-flight fixes we (and other agents in this session) have been landing against Walls 11c / 12 / 15 / 16 and the M12c task.return + holdout-3.5 memory-mode paths — some of which have already made it to `HEAD` (`9c2d606`, `77806a4`, `483bfe8`, `b3fbfc7`, `111f614`, and follow-ups `19a57c6` / `084cb86` / `cf60c07` / `c110564`). Reverting the working tree to `HEAD` alone may not reproduce — the failure has been moving during the session as fixes land and diagnostics tighten.

The `wasmcm_runtime_guest.wasm` blob loaded by the Node harness therefore must be built against the current (unstaged) tree:

```
cargo build -p wasmcm-runtime-guest --release \
    --target wasm32-unknown-unknown \
    --manifest-path /Users/zacharywhitley/git/wasm-cm/Cargo.toml
```

### 2. Build the guest counter component (Rust, via cargo-component)

```
cd ~/git/wasmos/examples/guest-continuity-counter
CARGO_TARGET_DIR=/private/tmp/claude-501/-Users-zacharywhitley-git-wasm-continuity/cfc16cbb-d91b-4986-8925-3acafe10fc5a/scratchpad/target-guest-counter \
    cargo component build --release
```

Result: `guest_continuity_counter.wasm` (~238 KB) at
`/private/tmp/.../scratchpad/target-guest-counter/wasm32-unknown-unknown/release/guest_continuity_counter.wasm`.

Instantiates cleanly under wasmtime (`cargo test --test e2e_continuity_wasmtime`).

### 3. Install the Node-side fixture dependencies

```
cd ~/git/wasmos/tests/fixtures/e2e-node-to-wasmtime
npm install --no-audit --no-fund
```

Depends on `@tegmentum/wasmos-host-js` via `file:` link (sibling checkout at `~/git/wasmos-host-js/`).

### 4. Run the failing Node harness in isolation

The Rust orchestrator (`cargo test --test e2e_node_to_wasmtime`) forks a Node subprocess and captures its stderr. The Node subprocess alone reproduces the failure without needing the HTTP destination up:

```
cd ~/git/wasmos
GUEST_WASM=/private/tmp/claude-501/-Users-zacharywhitley-git-wasm-continuity/cfc16cbb-d91b-4986-8925-3acafe10fc5a/scratchpad/target-guest-counter/wasm32-unknown-unknown/release/guest_continuity_counter.wasm \
HANDOFF_URL=http://127.0.0.1:1/handoff \
EXPECTED_VALUE=5 \
node tests/fixtures/e2e-node-to-wasmtime/src/source.mjs
```

### 5. Expected vs actual

**Expected:** the Node process reaches step 4 (`instantiateWithImports(counter)`), drives the counter to 5, freezes, POSTs the envelope, prints `[source.mjs] handoff activated in Nms ...`, exits 0.

**Actual:** the Node process fails at step 4 with the failure trace in the next section. Exits 2. The verified working state during this session landed twice (370 ms cold; 587 ms cold via the diagnostic agent's run) — this is a *regression*, not a first-time integration.

---

## Precise failure trace (verbatim from the current run, 2026-07-29)

Captured by running the source.mjs invocation above with the newest tree + the `111f614` / `19a57c6` / `084cb86` / `cf60c07` diagnostic commits merged.

```
[source.mjs] runtime-guest instantiateWithImports(counter) failed: wasmcm_instantiate_with_imports_v2: guest err tag=2 trap=0 msg=unsupported feature at this milestone: core-instance #3 import #1 (wasmos:continuity/kv@0.1.0::create-namespace): declared FuncType FuncType { params: [I32, I32], results: [I32] } but the bag-of-exports source picked a CoreFunc handle whose stored FuncType is FuncType { params: [], results: [] }. Inline funcs bag:
    'apply' -> FuncType { params: [], results: [] }  from CoreFunc(CoreFuncIdx(2)) Alias(#2)
    'create-namespace' -> FuncType { params: [], results: [] }  from CoreFunc(CoreFuncIdx(1)) Alias(#1)
Module imports (target):
    #0 ('wasmos:continuity/substrate@0.1.0'::'verify-active') -> Func(FuncType { params: [], results: [I64] })
    #1 ('wasmos:continuity/kv@0.1.0'::'create-namespace') -> Func(FuncType { params: [I32, I32], results: [I32] })
    #2 ('wasmos:continuity/kv@0.1.0'::'apply') -> Func(FuncType { params: [I32, I32, I32, I32, I32, I32, I32, I32, I32, I32, I32, I32], results: [I32] })
Canon space:
    #0 -> Lower { func: FuncIdx(0), opts: CanonOpts { memory: None, realloc: None, post_return: None, string_encoding: Utf8, async_: false, callback: None, always_task_return: false } }
    #1 -> Lower { func: FuncIdx(1), opts: CanonOpts { memory: Some(CoreMemIdx(0)), realloc: None, post_return: None, string_encoding: Utf8, async_: false, callback: None, always_task_return: false } }
    #2 -> Lower { func: FuncIdx(2), opts: CanonOpts { memory: Some(CoreMemIdx(0)), realloc: None, post_return: None, string_encoding: Utf8, async_: false, callback: None, always_task_return: false } }
    #3 -> Lift { core_func: CoreFuncIdx(6), opts: CanonOpts { memory: None, realloc: None, post_return: None, string_encoding: Utf8, async_: false, callback: None, always_task_return: false }, ty: TypeIdx(3) }
    #4 -> Lift { core_func: CoreFuncIdx(7), opts: CanonOpts { memory: None, realloc: None, post_return: None, string_encoding: Utf8, async_: false, callback: None, always_task_return: false }, ty: TypeIdx(4) }
    #5 -> Lift { core_func: CoreFuncIdx(8), opts: CanonOpts { memory: Some(CoreMemIdx(0)), realloc: Some(CoreFuncIdx(3)), post_return: Some(CoreFuncIdx(9)), string_encoding: Utf8, async_: false, callback: None, always_task_return: false }, ty: TypeIdx(10) }
    #6 -> Lift { core_func: CoreFuncIdx(10), opts: CanonOpts { memory: Some(CoreMemIdx(0)), realloc: Some(CoreFuncIdx(3)), post_return: Some(CoreFuncIdx(11)), string_encoding: Utf8, async_: false, callback: None, always_task_return: false }, ty: TypeIdx(33) }
    #7 -> Lift { core_func: CoreFuncIdx(12), opts: CanonOpts { memory: Some(CoreMemIdx(0)), realloc: None, post_return: Some(CoreFuncIdx(13)), string_encoding: Utf8, async_: false, callback: None, always_task_return: false }, ty: TypeIdx(35) }
    #8 -> Lift { core_func: CoreFuncIdx(14), opts: CanonOpts { memory: None, realloc: None, post_return: None, string_encoding: Utf8, async_: false, callback: None, always_task_return: false }, ty: TypeIdx(36) }
```

The `111f614` diagnostic also dumps the Aliases table + per-type flats + per-type alias-projection paths (roughly 100 additional lines) — the shape that matters most for triangulation is:

```
Aliases:
    #1 -> CoreInstanceExport { sort: CoreFunc, instance: 0, name: StringId(98) }
    #2 -> CoreInstanceExport { sort: CoreFunc, instance: 0, name: StringId(99) }
    ... (36 more)
```

`StringId(98)` = `"create-namespace"`, `StringId(99)` = `"apply"`. So the CoreFunc entries whose type came back empty were both resolved via a `CoreInstanceExport{sort: CoreFunc, instance: 0, name: <import-name>}` alias — i.e. their engine-reported `FuncType` came from **whatever handle is already stored under that name in `core_instances[0]`'s inline-funcs bag**. The full trace lives at `/Users/zacharywhitley/.claude/projects/-Users-zacharywhitley-git-wasm-continuity/cfc16cbb-d91b-4986-8925-3acafe10fc5a/tool-results/b9xuljrzf.txt` on the reporter's machine — happy to attach it.

### Trace history during this session

The failure has moved as fixes landed. Two intermediate shapes we captured before the current one:

1. Earliest (pre-holdout-3.5): trap deep in the runtime-guest's type-materialisation path — `wasm-function[1736]` recurses into a stack overflow. This is what the comment block in `source.mjs` at line 254–280 documents. Fixed by `9c2d606` (memory-mode landing) + Walls 15 / 16.
2. Mid (post-`b3fbfc7`, pre-`111f614`): the bag-of-exports mismatch surfaced without the per-name Inline funcs dump — you saw the mismatched FuncTypes but not which alias produced each handle. `111f614` + `19a57c6` closed that gap and produced the trace above.
3. Verified working states landed twice during the session — 370 ms cold on one iteration and 587 ms cold on the diagnostic agent's follow-up. So the code paths **do** compose correctly with the right combination of unstaged fixes.

---

## Isolation — where in wasm-cm the bug sits

Path through the stack for the counter demo:

```
Node source.mjs (~git/wasmos/tests/fixtures/e2e-node-to-wasmtime/src/source.mjs)
  → bootRuntimeGuest(rawBytes)                    -- ~git/wit-js-bindgen/examples/wasmos-embedder/src/wasmcm-runtime-guest-loader.mjs
  → wasmcm_parse_v2                               -- ~git/wasm-cm/crates/wasmcm-runtime-guest/src/exports.rs
  → wasmcm_register_host_provider (×2 — substrate, kv)
  → wasmcm_host_provider_attach_memory (×2)       -- exports.rs:943 (holdout-3.5 landing, 9c2d606)
  → wasmcm_instantiate_with_imports_v2
     → RuntimeGuest::instantiate_with_ref_imports -- crates/wasmcm-runtime/src/lib.rs:2714
       → per-core-instance loop, `CoreInstance::InlineExports(items)` arm  -- lib.rs:3186
         → for item in items { resolve_core_func_with_synth(...) } -- lib.rs:3225
             → matches Origin::Alias → resolve_core_func_via_alias  -- lib.rs:4407
                → looks up core_instances[instance].funcs[name] on Inline  -- lib.rs:4450
             → OR matches Origin::Canon → synthesize_canon_lower_func  -- lib.rs:4491
                (cached in synthesized_canon_lower_cache; declared at lib.rs:2843)
       → validate picked handle's FuncType against the target module import  -- lib.rs:3140–3173
         (this is where the current failure fires — the `111f614` validator)
```

Related source paths that were touched by our in-flight fixes and are load-bearing on this path:

- `resolve_type_def_alias_ref_inner` — `crates/wasmcm-runtime/src/lib.rs:424` (Wall 16 landing, `Origin::Import` chase at line 454).
- `resolve_type_def_through_aliases_inner` — `crates/wasmcm-runtime/src/lib.rs:~500` (Wall 16 mirror at line 565).
- `store_value_at_dyn` — `crates/wasmcm-runtime/src/marshal.rs:4049` (Wall 12 memfull-result store).
- `size_of_vt` and friends — `crates/wasmcm-runtime/src/marshal.rs:235` (Wall 16 layout helpers).
- `wasmcm_host_provider_attach_memory` — `crates/wasmcm-runtime-guest/src/exports.rs:943` (holdout-3.5 provider-memory bridge).
- Bag-of-exports resolution + validation — `crates/wasmcm-runtime/src/lib.rs:3186–3290` (bag build) and `lib.rs:3115–3175` (post-resolve type-mismatch validator introduced by `111f614`).
- Synthesis cache — `crates/wasmcm-runtime/src/lib.rs:2843` (declaration), `lib.rs:4386–4396` (consumers).

The runtime-guest side (`crates/wasmcm-runtime-guest/`) is not implicated — it correctly registers the two providers, correctly attaches memory to each, and correctly hands the instantiation call across the C-ABI. The failure is upstream of the `RuntimeError` bubbling out — inside `wasmcm-runtime`'s CM interpreter.

The JS host loader (`wit-js-bindgen/examples/wasmos-embedder/src/wasmcm-runtime-guest-loader.mjs`) is not implicated — the same loader instantiates the sandwich fixture cleanly (see `wasmos-embedder`'s own `npm test`).

The guest component is not implicated — it instantiates cleanly under `wasmtime` via the sibling `tests/e2e_continuity_wasmtime.rs` test (which was passing at the time of this writing) using the same `.wasm` bytes.

---

## Minimal test case

**TODO (not built by this agent):** we did not construct a stand-alone minimal WIT world + Rust guest + JS host that reproduces this in isolation. Below is what such a min-repro should look like, and the smaller-than-the-counter starting point we'd suggest.

**Suggested starting point: extend `wit-js-bindgen/examples/wasmos-embedder/`'s sandwich fixture.** The current sandwich imports a scalar-only `wasi:host/primitives` interface (`clock-monotonic: func() -> u64` is representative) — its imports lower via `CanonOpts { memory: None, ... }`, so it never exercises the memory-mode canon-lower synthesis path. Add a **single memory-mode leaf** to it:

1. Extend `wasi:host/primitives` (or add a new interface) with `record-str: func(msg: string) -> u32` — one string param is enough to force `memory: Some(CoreMemIdx(0))` on the canon-lower.
2. Have the sandwich guest import that new function and call it once in its `elapsed` body.
3. Re-run `npm test` on the wasmos-embedder harness.

If the current bug reproduces on that shape, the maintainer has a min-repro that's ~1 KB of WAT/WIT away from the fixtures already in-tree. If it doesn't, the counter's richer type graph (nested records + variants + `use` across four interfaces) is contributing something we haven't isolated yet — likely fine to defer to `e2e_node_to_wasmtime` as the smallest known-failing case.

**Full min-repro sketch** (if the sandwich extension doesn't trigger it):

```wit
// world.wit
package demo:min;

interface kv {
    record-str: func(msg: string) -> u32;
}

world m {
    import kv;
    export ping: func() -> u32;
}
```

```rust
// guest lib.rs (cargo component build --release)
wit_bindgen::generate!({ world: "m" });
struct Guest;
impl Guest for M {
    fn ping() -> u32 {
        demo::min::kv::record_str("hello")
    }
}
export!(Guest);
```

```js
// host.mjs (uses the wit-js-bindgen embedder loader as the reference)
import { bootRuntimeGuest } from ".../wit-js-bindgen/examples/wasmos-embedder/src/wasmcm-runtime-guest-loader.mjs";
const boot = await bootRuntimeGuest(await readFile(RUNTIME_GUEST_RAW));
const kvProviderHandle = boot.driver.registerHostProvider("demo:min/kv", {
    "record-str": (msg) => 42,
});
boot.driver.attachMemory(kvProviderHandle, boot.memory, /* utf8 */ 0, boot.ex.cabi_realloc);
const c = boot.driver.parseComponent(await readFile(GUEST_WASM));
const inst = boot.driver.instantiateWithImports(c, [kvProviderHandle]);
// ↑ expected to fail with the same bag-of-exports mismatch shape
```

We can build this out if it would help the maintainer.

---

## What we already fixed in wasm-cm during this session

These are already merged to `wasm-cm` `HEAD` and shipped in the runtime-guest blob the harness loads:

| Wall / commit | File + line | What changed |
|---|---|---|
| Wall 1 / Wall 2 | (throughout `crates/wasmcm-runtime/src/lib.rs`) | The original `HostCallback` bridge and canon-lower synthesis foundation — pre-session, referenced for context only. |
| Wall 11c | `crates/wasmcm-runtime/src/lib.rs:3337`, `lib.rs:3389`, `lib.rs:3880` | Pre-resolve every canon-lift-arg's binding + canon-opt handles before invocation. |
| Wall 12 | `crates/wasmcm-runtime/src/marshal.rs:4049` (`store_value_at_dyn`), `lib.rs:1674` (`build_resource_id_index`), `lib.rs:2794` (`Canon::ResourceDrop` accepts imported resources) | Memory-mode result store + resource-drop-on-imported-resource. |
| Wall 15 | `crates/wasmcm-runtime/src/marshal.rs:495` (`variant_case_flats` alias-aware sibling), `marshal.rs:4711` | Local-aware variant case flattening — memory-mode variants with cross-interface `use` types. |
| Wall 16 (2026-07-28) | `crates/wasmcm-runtime/src/lib.rs:454` (`resolve_type_def_alias_ref_inner` `Origin::Import` chase), `lib.rs:565` (mirror), `marshal.rs:235` (layout helpers), `marshal.rs:2539` (outer-fallback via `Origin::Import`) | Import→Import→Definition chain walking for `(import "..." (type (eq $t)))` at the outer component level. |
| Holdout-3.5 (`9c2d606`) | `crates/wasmcm-runtime-guest/src/exports.rs:943` (`wasmcm_host_provider_attach_memory`), `runtime_state.rs:131` | Host-provider `attach-memory` primitive that lets the runtime-guest bridge JS-side memory into memory-mode canon options. |
| `77806a4` | `crates/wasmcm-runtime/src/lib.rs` (M12c task.return arm) | `Canon::TaskReturn` memory-mode via opts-derived `HostCallbackMemory`. |
| `483bfe8` | endive loader | `imports-frame TABLE` binding kind wiring. |
| `b3fbfc7` | endive/adapter | Dumps both types on core-func binding mismatch — the diagnostic scaffold that all later diagnostics built on. |
| `111f614` / `19a57c6` / `084cb86` / `cf60c07` | `crates/wasmcm-runtime/src/lib.rs` bag-of-exports validator + dump | Validates CoreFunc bag-of-exports picks against declared type; dumps module imports + per-name origin + canon space + types + aliases + flats + alias-projection paths on mismatch. This is what surfaced the current failure so cleanly. |
| `c110564` | `crates/wasmcm-runtime/src/lib.rs` (cross-scope InstanceExport projection) | Re-export short-circuit for `Type(Eq(target))` when the outer preimage exists. |

The runtime-guest binary at `~/git/wasm-cm/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm` (last rebuild: `Jul 29 20:33:56 2026`) includes all of the above landed to `HEAD` **plus** the ~2600 unstaged lines noted below.

---

## Unstaged working-tree state

At the time of writing (2026-07-29):

```
$ git status --short
 M Cargo.lock
 M crates/wasmcm-runtime/src/lib.rs
 M crates/wasmcm-runtime/src/marshal.rs
 M crates/wasmcm-runtime/tests/holdout3_memory_mode.rs
 M crates/wasmcm-runtime/tests/holdout3_memory_mode_wasmtime.rs
 M crates/wasmcm-runtime/tests/wall11_gap_closures.rs
 M crates/wasmcm-selector/Cargo.toml
 M crates/wasmcm-selector/src/lib.rs
 M hosts/wamr-cm/Cargo.toml
 M hosts/wamr-cm/src/lib.rs

$ git diff --stat
 Cargo.lock                                         |    3 +
 crates/wasmcm-runtime/src/lib.rs                   | 1746 ++++++++++++++++----
 crates/wasmcm-runtime/src/marshal.rs               |  626 +++++--
 crates/wasmcm-runtime/tests/holdout3_memory_mode.rs   |  809 ++++++++-
 crates/wasmcm-runtime/tests/holdout3_memory_mode_wasmtime.rs |   66 +-
 crates/wasmcm-runtime/tests/wall11_gap_closures.rs |   66 +
 crates/wasmcm-selector/Cargo.toml                  |   19 +
 crates/wasmcm-selector/src/lib.rs                  |   38 +-
 hosts/wamr-cm/Cargo.toml                           |   11 +
 hosts/wamr-cm/src/lib.rs                           |  136 ++
 10 files changed, 2999 insertions(+), 521 deletions(-)
```

**Warning to the maintainer:** the two files most implicated in this bug (`lib.rs` and `marshal.rs`) have +1746 / +626 lines of pending work each. Some of this is refinement of the Wall 16 chases; some is potentially a regression. Reverting either file to `HEAD` may make the failure move, disappear (into a different Wall), or reappear as the earlier `wasm-function[1736]` overflow trace. If you'd like, we can bisect at any commit / branch you name — see the *Contact* section.

Recent commits on wasm-cm main (last 10):

```
c110564 fix(runtime): re-export short-circuit in cross-scope InstanceExport projection
cf60c07 diag(runtime): dump types + aliases + flats on bag mismatch; chase Type(Eq(K)) in resolve_resource_slot
084cb86 diag(runtime): dump component.canon space on bag-of-exports mismatch
19a57c6 diag(runtime): dump module imports + per-name origin on bag-of-exports mismatch
111f614 diag(runtime): validate CoreFunc bag-of-exports picks against declared type
3950ba2 feat(endive/loader): wire host-func-type-{size,of} WIT primitives
b3fbfc7 diag(endive/adapter): dump both types on core-func binding mismatch
483bfe8 feat(endive/loader): wire imports-frame TABLE binding kind (HOST_EBK_TABLE)
77806a4 feat(runtime): M12c task.return memory-mode via opts-derived HostCallbackMemory
44bed66 feat(hosts/rust): wire host-provider.attach-memory WIT primitive
```

---

## What we THINK the fix looks like (HYPOTHESIS, not authoritative)

Reading the trace:

- The failing target module (core-instance #3) imports (`create-namespace`, `apply`) with rich core signatures `(I32, I32) -> I32` and `(I32×12) -> I32`.
- The bag-of-exports it pulls those imports from — `core_instances[0]` — stores handles under those names whose engine-reported FuncType is `() -> ()`.
- Each of those handles was resolved via `CoreFunc(CoreFuncIdx(N))` whose `.origin = Origin::Alias(#N)` — and Alias `#N` = `CoreInstanceExport { sort: CoreFunc, instance: 0, name: <name> }`, which projects back into the *same* inline bag.
- Meanwhile the component's canon space has canon `#1` and `#2` as `Lower { func: FuncIdx(1|2), opts.memory: Some(CoreMemIdx(0)), ... }` — exactly the memory-mode lower ops that should produce the `(I32, I32) -> I32` / `(I32×12) -> I32` core signatures.

Reading `crates/wasmcm-runtime/src/lib.rs` around the `resolve_core_func_with_synth` cache (line 2843) and `resolve_core_func_via_alias` (line 4407):

The `synthesized_canon_lower_cache: BTreeMap<u32, FuncHandle>` is keyed by `canon_ordinal`. When two bag items resolve via `Origin::Alias` to `CoreInstanceExport{instance: 0, name: X}` — where instance 0 is itself the currently-being-built inline bag — the alias resolver ends up reading `core_instances[0].inline.funcs.get(name)`. If those entries were populated earlier in the *same* loop iteration with the *wrong* handle (a `() -> ()` stub, presumably synthesized somewhere as a placeholder), the alias reader picks the wrong handle.

**Our hypothesis:** the loader is choosing bag entries by name-based alias projection when it should be walking `component.canon[]` by ordinal and matching those to the target module imports positionally (or by canon-ordinal-to-import-index).

**Two possible fixes, in decreasing order of confidence:**

1. **Key the bag by position, not by name** — when the alias origin is `CoreInstanceExport { instance: X, name: N }` and instance X is an inline bag, the alias resolver should walk the bag items IN ORDER (positional index) and pick the entry whose position matches the alias's declared position, rather than reading `inline.funcs.get(name)`. If two entries share a name for legitimate CM-spec reasons (which the diagnostic at `lib.rs:3244` guards against overwrites of), the name lookup returns whichever was inserted last.
2. **Fall back to canon synthesis when the alias projection produces a `() -> ()` stub** — the mismatch validator at `lib.rs:3115–3175` fires *after* the bag is populated; it could instead detect the fall-through case (alias into own-bag) and re-synthesize via `component.canon[]` before validating.

We're **not confident** in either — the maintainer sees the code and the CM-spec constraints on bag-of-exports self-projection that we don't. But the trace strongly suggests the CoreFunc handles were being read from a source that had them stubbed to `() -> ()` before the real canon-lowers finished synthesizing.

---

## Contact / next steps

- Reporter: `mail@zacharywhitley.com`.
- Reproducer paths (from an already-set-up local checkout):
  - Rust orchestrator: `~/git/wasmos/tests/e2e_node_to_wasmtime.rs`
  - Node harness: `~/git/wasmos/tests/fixtures/e2e-node-to-wasmtime/src/source.mjs`
  - Continuity-provider bridge: `~/git/wasmos/tests/fixtures/e2e-node-to-wasmtime/src/continuity-provider.mjs`
  - Codec: `~/git/wasmos/tests/fixtures/e2e-node-to-wasmtime/src/codec.mjs`
  - Guest counter Rust crate: `~/git/wasmos/examples/guest-continuity-counter/`
  - Wasmtime-only sibling (passes): `~/git/wasmos/tests/e2e_continuity_wasmtime.rs`
  - Runtime-guest loader (shared with the wasmos-embedder example, verbatim): `~/git/wit-js-bindgen/examples/wasmos-embedder/src/wasmcm-runtime-guest-loader.mjs`
  - Runtime-guest raw blob path (built from wasm-cm): `~/git/wasm-cm/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm`
- **We can rerun the test at any wasm-cm commit / branch you name.** Bisecting between (say) `HEAD~10` and the current unstaged tree — or between a maintainer-provided branch and either — is a matter of a couple of `cargo build -p wasmcm-runtime-guest --release --target wasm32-unknown-unknown` + `node source.mjs` cycles. Sub-minute per iteration; we can hand back verbatim stderr for each point.
- The full un-truncated diagnostic dump (with all Types, Aliases, Flats, and Alias-projection paths sections) is available on request — ~200 lines, kept intentionally out of this file to keep it grep-friendly.
