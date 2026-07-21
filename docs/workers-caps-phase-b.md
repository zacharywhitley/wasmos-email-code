# Workers caps Phase B — JSPI vs WIT-bump design memo

> Status: design proposal, no code yet. Phase A landed the wiring
> (grant registry, `envRef` push/pop, `lookupKv` scope enforcement) but
> every `kv-namespace` method still throws
> `workers:kv methods require host:js@0.2.0 async support — deferred`.
> This memo picks the path that lets those methods actually reach
> `env.MY_KV.get(k)` and return real bytes.

## 1. Executive summary

**Recommendation: JSPI.** An empirical probe (see § 3) confirmed
workerd already ships JSPI with no compat flag required — the current
`compatibility_date: "2025-01-01"` is enough — and jco already exposes
`--async-mode jspi` + `--async-imports` for exactly this shape. The
WIT-bump path is a whole-repo change (host:js@0.2.0, four repos, three
adapter targets, migration doc); JSPI is a build-flag change plus a
handful of `Suspending` wrappers, and can ship without touching the
WIT surface at all.

The `host:js` @0.1.0 shape stays. Adapter-js keeps its existing sync
Rust bindings; nothing in the outer world file changes.

## 2. Investigation results

### 2.1 Does workerd support JSPI?

**Yes, unconditionally.** The `WebAssembly.Suspending` and
`WebAssembly.promising` globals are present with no compat flag, and
the stack-switch actually round-trips a value.

Evidence — probe run against `wrangler dev --local` at
`compatibility_date: "2025-01-01"`, wrangler 4.107.0, workerd
1.20260714.1:

```
GET /features → {
  "hasSuspending": true,
  "hasPromising":  true,
  "webAssemblyKeys": [
    "CompileError","Exception","Global","Instance","JSTag","LinkError",
    "Memory","Module","RuntimeError","SuspendError","Suspending",
    "Table","Tag","compile","instantiate","promising","validate"
  ]
}

GET / → { "ok": true, "answer": 42, "typeofAnswer": "number" }
```

The probe (`experiments/jspi-probe/` in wasmworkers, gitignored) is a
6-line `.wat` importing `env.async_get_answer -> i32` and a JS Worker
that wraps `async () => (await Promise.resolve(), 42)` in
`WebAssembly.Suspending`, then wraps the wasm export in
`WebAssembly.promising`. That the returned value is `42` (not
`undefined` or a Promise) proves V8 actually suspended the wasm stack
across a real microtask boundary and resumed with the resolved value.

Historical corroboration — cloudflare/workerd PRs:

- `#1685 Get JSPI working` (Nov 2024) — per-isolate JSPI toggle
  backported to workerd's V8 branch.
- `#3990 Make JSPI work correctly` (merged 2025-04-23) — fixed
  new-module lookup and sync-handler stack-switch bugs.
- `#4028 Support JSPI in durable objects` (merged 2025-04-25) —
  extended past pyodide-only into general durable-object handlers.
- Existing user: `nilslice/workers-zig` explicitly relies on JSPI to
  call async Workers APIs (KV, Fetch, Sockets) from sync Zig code, and
  their docs say "standard on Cloudflare Workers" — no flag needed.

**Node version.** `vitest-pool-workers` bundles a workerd binary and
doesn't rely on Node's V8 for wasm execution — JSPI runs inside
workerd. The `package.json` `engines: node >=18` we already have is
fine; no bump required.

### 2.2 Does jco support JSPI?

**Yes, via three flags surfaced by `jco transpile --help` (jco 1.x):**

```
--async-mode [mode]           choices: "sync" | "jspi"  (preset: "sync")
--async-imports <imports...>  e.g. "wasi:io/poll@0.2.0#poll"
                                    "wasi:io/poll#[method]pollable.block"
--async-exports <exports...>  e.g. "wasi:cli/run@#run", "handle"
```

The syntax matches the WIT canonical form:
`<pkg>:<iface>@<ver>#<funcname>` for free functions, and
`<pkg>:<iface>@<ver>#[method]<resource>.<method>` for resource
methods.

`--async-mode` is orthogonal to `--instantiation`. We already use
`--instantiation async` for the outer composed component (see
`wasmworkers/scripts/prep.mjs`), so no change there. Nested guests
transpiled with `--instantiation sync` stay sync — JSPI is opt-in per
import/export.

`--import-bindings hybrid` (which host-js.ts and wasmbrowsers already
pass) is compatible; the "hybrid" mode picks per-export shape based on
what's declared async.

**Flags marked EXPERIMENTAL in jco.** This is worth flagging in the
memo but not blocking: the flag has been present since 1.0-ish, is
actively exercised by the bytecode alliance's own preview2-shim, and
the surface we need (three method decls) is tiny.

### 2.3 Smallest end-to-end proof

Aimed for slice-1 (§ 5): a real `env.MY_KV.get("k")` call reaching
adapter-js and returning bytes to the control plane guest.

Setup:

1. Uncomment the `kv_namespaces` line in
   `wasmworkers/wrangler.jsonc` and run
   `wrangler kv namespace create MY_KV`; paste the id back.
   (Alternatively `wrangler dev --local` with a `--kv MY_KV` flag
   spins up a fake in-memory KV — enough to prove wiring.)
2. Rebuild `adapter-js.wasm` unchanged (see § 3 for the invocation
   change).
3. Re-run `npm run prep` with the invocation change from § 3.
4. Write a nested guest that grants `workers:kv=MY_KV` and issues
   `kv.get("hello")` via `host:js/workers/kv-namespace.get`.
5. `wrangler dev` then `curl / → { result: <bytes>|null }`.

This is a two-hour experiment once the invocation change is wired.

## 3. JSPI path (recommended)

### 3.1 jco transpile invocation

**`wasmworkers/scripts/prep.mjs`** — step 5 (outer composed):

```diff
- run(`jco transpile ${composed} --instantiation async ...`, ...)
+ run(
+   `jco transpile ${composed} \
+      --instantiation async \
+      --import-bindings hybrid \
+      --async-mode jspi \
+      --async-imports \
+        'host:js/workers@0.1.0#[method]kv-namespace.get' \
+        'host:js/workers@0.1.0#[method]kv-namespace.put' \
+        'host:js/workers@0.1.0#[method]kv-namespace.delete' \
+      --async-exports 'wasi:cli/run@0.2.0#run' \
+      ...`,
+   ...,
+ )
```

The nested (`--instantiation sync`) transpile in step 6 also needs
`--async-mode jspi` + the same `--async-imports`. Sync instantiation
is fine — `--async-mode` operates on individual functions.

**No changes to the outer WIT** — `host:js/workers` stays at 0.1.0.
The async marker is a jco-generation-time decision, not a WIT
declaration.

### 3.2 adapter-js/src/lib.rs

**Effectively none.** cargo-component emits wit-bindgen bindings that
treat all imports as sync Rust calls, and that's what we want — from
Rust's point of view `kv_namespace_get(&kv, key)` is a normal
function. JSPI is transparent: the wasm-level call is a plain
`call $import`, the JS side is a `Suspending` wrapper, V8 does the
stack switch under both.

The one gotcha: `wasi:cli/run@0.2.0#run` (our export) must be entered
through a `promising` wrapper because the wasm callee will suspend.
`--async-exports` above handles this — jco's generated `instantiate`
returns exports where `run` is already promising-wrapped, so the JS
caller (`WasmOsWorker.run()`) already awaits a real Promise.

### 3.3 host-js.ts's ComponentFunc.call

Currently sync (`host-js.ts:304`). The `ComponentFunc` path is used
by the *nested* component-model surface (the control plane
instantiating additional guests through `wasmos:runtime`). If any of
those guests want async imports, `ComponentFunc.call` will need an
`Suspending`-aware sibling — but that's a slice-3 concern, not
slice-1.

For slice-1 (real KV via outer composed), nothing in `host-js.ts`
changes. The workers-caps import bundle is provided directly by
`makeWorkersImports()`; jco applies `Suspending` to it at instantiate
time based on the `--async-imports` markers.

### 3.4 wasmworkers/src/workers-caps.ts

Two edits:

1. Delete the three sentinel-throw method bodies. Replace with real
   `async` methods that call the underlying binding:

   ```ts
   async get(key: string): Promise<Uint8Array | undefined> {
     const kv = this.binding as KVNamespace
     const val = await kv.get(key, 'arrayBuffer')
     return val === null ? undefined : new Uint8Array(val)
   }
   async put(key: string, value: Uint8Array): Promise<void> {
     await (this.binding as KVNamespace).put(key, value)
   }
   async delete(key: string): Promise<void> {
     await (this.binding as KVNamespace).delete(key)
   }
   ```

2. `makeWorkersImports()` returns the same shape, but each method is
   now `async`. jco's `--async-imports` wraps them in
   `WebAssembly.Suspending` — no manual wrapping.

The `envRef` machinery, `withRequest`, `grantAllowsBinding`, and
`lookupKv` are unchanged. `lookupKv` itself stays *sync* — it returns
the KvNamespace resource handle synchronously; only the methods on
that resource are async.

### 3.5 Shared package (`wasmos-host-js/src/host-js.ts`)

The `StubKvNamespace` in `makeWorkersStubImports()` needs the same
`async` signature update — wasmbrowsers routes through this stub, and
if the outer transpile marks the methods async, jco expects the stub
to be a Suspending-wrappable async function. Since the stub always
throws, marking it `async` costs nothing.

### 3.6 Compat requirements

- **workerd:** any ≥ `1.20250501.0` (post-PR #3990). Current pinned
  `1.20260714.1` is well past this.
- **compat_date:** any date works; JSPI has no compat gate.
- **compat_flags:** none required. `nodejs_compat` (already on) is
  unrelated.
- **wrangler:** ≥ 4.x for the workerd bundling shape we use;
  4.107 known-good.
- **Node:** the vitest-pool-workers path uses embedded workerd, so
  Node's own V8 JSPI status is irrelevant. `>=18` remains fine.
- **wasmbrowsers:** Chromium ≥ 137, Firefox ≥ 132, Safari ≥ 18.5 —
  but wasmbrowsers only sees the *stub* Kv path, so JSPI-ness never
  activates there.

### 3.7 Concrete failure modes and detection

| Symptom | Root cause | Detection |
| --- | --- | --- |
| `TypeError: WebAssembly.Suspending is not a constructor` at instantiate | workerd too old | Startup probe: `typeof WebAssembly.Suspending === 'function'` in `WasmOsWorker.load`. Log + fall back to Phase A sentinel throws. |
| `TypeError: cannot suspend a non-promising invocation` at first `kv.get()` | `wasi:cli/run` not in `--async-exports` | Deterministic on first call; caught by `workers-caps.test.ts` end-to-end run in workerd. |
| Silent hang | `WebAssembly.Suspending` wrapper wasn't applied — method returned a Promise into wasm which treats it as a garbage i32 | jco version too old for `--async-imports`. Pin jco ≥ 1.10 in `package.json`. |
| KV returns bytes but wasm side sees `null` | jco's `arrayBuffer` marshalling — CF KV returns `null` for miss, we currently map to `undefined`; keep that mapping in the WIT return type (`option<list<u8>>`). | Existing test coverage in slice-1. |

## 4. WIT-bump path (rejected)

Sketched for completeness so future readers can see why it lost.

### 4.1 host:js@0.2.0 world shape

Introduce async component functions at the WIT level. The 0.2.0 world
would replace `host:js/workers`'s kv methods with a `future`-returning
form:

```wit
package host:js@0.2.0;
interface workers {
    resource kv-namespace {
        get: async func(key: string) -> result<option<list<u8>>, error>;
        put: async func(key: string, value: list<u8>) -> result<_, error>;
        delete: async func(key: string) -> result<_, error>;
    }
    lookup-kv: func(name: string) -> option<kv-namespace>;
}
```

(Actual syntax depends on the component-model async proposal's final
form — as of writing it's `future<T>` at the surface, `async func`
sugar in wit-bindgen. Either way it's a real spec change.)

### 4.2 Interfaces bumped vs held

Realistically you'd only bump `workers` (kv is the only async cap
today). But WIT packages version as a whole — bumping one interface
forces the *package* to 0.2.0. Every consumer either:

- Depends on the whole `host:js@0.2.0`, or
- Splits `workers` into its own package `host:js-workers@0.1.0` first.

Both are wide changes touching every host and every guest.

### 4.3 adapter-js coexistence

adapter-js's world imports `host:js/component@0.1.0` etc. Options:

- **Only 0.2.0:** every JS host must ship 0.2.0 (breaking).
- **Both:** two separate WIT worlds and two separate adapter builds
  (`adapter_js_v01.wasm`, `adapter_js_v02.wasm`) — doubles build
  complexity and every consumer picks one at prep-time.

Either shape means two more crates in `crates/` and a matrix
extension in the prep script.

### 4.4 Migration cost across the four repos

| Repo | Change |
| --- | --- |
| `wasmtime-wit` | new WIT package/version, adapter-js v02 crate, new host bindings, deps/ updates for every downstream WIT that uses host:js |
| `wasmos-host-js` | duplicate all resource wrappers for 0.2.0, publish under new package export |
| `wasmbrowsers` | pick 0.1.0 (no workers surface anyway) or 0.2.0 for parity; if the latter, ship a Suspending-shaped stub since browsers *do* have JSPI |
| `wasmworkers` | pick 0.2.0, ship the async KV path |

Estimated effort: **6-8x** the JSPI path once you count contract
review, compat guarantees, and the multi-adapter build matrix.

### 4.5 What the WIT-bump path buys you

- Portability across non-JS runtimes that don't have JSPI (wasmtime
  native, wamr). Real if you want an async cap in a native host —
  but wasmtime already models component-model async via
  wasmtime-wit-bindgen's `--async` flag, so we'd still be writing
  runtime-specific glue.
- Explicit contract that a method is async — self-documenting.

Neither buys us anything in the *Workers* path we're actually
shipping.

## 5. Comparison

| Dimension | JSPI | WIT-bump (host:js@0.2.0) |
| --- | --- | --- |
| Engineering effort | ~1 day (prep flag + 3 method bodies + stub sig) | ~5-8 days across four repos + adapter build matrix |
| Backward compat | Zero-break — 0.1.0 WIT stays; hosts w/o JSPI hit the startup probe and fall back to Phase A throws | Breaking — every consumer picks 0.1.0 vs 0.2.0 explicitly, or we double the adapter set |
| Runtime requirements | workerd ≥ 1.20250501, Chrome ≥ 137, Node 22+ (browsers only need it if we later expose Kv there) | Any runtime — but the JS-side host still needs a way to fulfil an `async func`; jco always uses JSPI or asyncify for that anyway |
| Adapter crates touched | 0 | adapter-js-v02 (+1 crate), possibly adapter-wamr for parity |
| WIT surface changes | None | New package version + async func syntax |
| Risk | jco `--async-imports` marked EXPERIMENTAL; workerd JSPI marked stable in-repo but "experimental" in some docs | Component-model async proposal still evolving |
| Ships portable-across-hosts | No — wasmbrowsers keeps the stub | Yes, in theory |

## 6. Recommended slice-1 (Phase B.1)

Smallest chunk that lands `env.MY_KV.get("hello")` end-to-end.

Scope:

1. **`wasmworkers/scripts/prep.mjs`** — add `--async-mode jspi
   --async-imports host:js/workers@0.1.0#[method]kv-namespace.get
   --async-exports wasi:cli/run@0.2.0#run` to the outer transpile.
   Do the same for the nested transpile.
2. **`wasmworkers/src/workers-caps.ts`** — replace the `get` sentinel
   with a real `async get`. Leave `put` / `delete` as sentinels; they
   throw with a new message referencing slice-2. Update the imports
   list in step 1 to include only `.get`.
3. **`wasmos-host-js/src/host-js.ts`** — mark `StubKvNamespace.get` as
   `async` and have it throw synchronously in the async function
   body. Publish (github: URL install) → wasmworkers picks up.
4. **`wasmworkers/wrangler.jsonc`** — enable `kv_namespaces` for
   `MY_KV` (documented steps already in the file's comment).
5. **`wasmworkers/test/workers-caps.test.ts`** — replace the
   "get throws Phase A sentinel" case with an end-to-end
   `expect(await kv.get('hello')).toEqual(new Uint8Array([...]))` run
   inside vitest-pool-workers with an in-memory KV. Add a startup
   probe test that fails fast if `WebAssembly.Suspending` is missing.
6. **New guest example** — `examples/guest-demo-kv-get` that grants
   `workers:kv=MY_KV`, calls `kv.get`, and prints the value. This
   becomes the "real" wasmworkers demo and doubles as the CI
   regression test.

Estimated: 4-6 hours implementation + 2-3 hours writing the test
guest + wiring CI.

## 7. Slice sequence to Phase B.N

- **B.1** — `kv.get` only, single binding, jco async flags landed
  (above).
- **B.2** — `kv.put` + `kv.delete`, `KVNamespace.list`, TTL /
  metadata support. Same wiring, adds three methods + one variant to
  the workers WIT.
- **B.3** — R2. Same shape as KV but with streaming
  (`ReadableStream` on the JS side); WIT gains an `object-body`
  resource with an `async read` returning `option<list<u8>>`.
- **B.4** — D1. Prepared statements + query results. Larger surface
  but no new async pattern — every method is one Suspending call.
- **B.5** — Queues / Workflows / Analytics Engine. These are
  producer-only APIs, one-shot async sends — trivial once B.3's
  streaming shape is in.
- **B.6** — Nested-guest access. Today workers-caps only supplies
  the outer composed component. To let a control-plane-loaded nested
  guest import `host:js/workers`, `host-js.ts`'s nested-instantiation
  path (`configureHostJs({ nestedComponents })`) needs to receive per-
  nested `workersImports` bundles built from that nested's grants.
  Also mostly wiring.
- **B.7** — `browser:*` async caps (fetch, storage) mirrored on
  wasmbrowsers. Same JSPI path, different bindings.

Each slice is independent, testable in isolation, and builds on the
same JSPI mechanism.

## 8. Open questions

1. **jco `--async-imports` for resource methods**: the help text
   example uses `wasi:io/poll#[method]pollable.block` — no version tag
   in that example. Do we write `host:js/workers@0.1.0#[method]kv-
   namespace.get` or drop the `@0.1.0`? Slice-1 should try both;
   whichever jco accepts becomes the pattern. If neither works we
   file a jco issue.
2. **Suspending on nested-component paths**: `ComponentFunc.call`
   in `host-js.ts` is sync-only. If a slice-B.6 nested guest imports
   an async host func, we'd need a `ComponentFunc.callAsync` sibling.
   Doable; call it out when B.6 lands.
3. **CF KV `arrayBuffer` vs `stream` return mode**: KV returns
   `null` for miss, `ArrayBuffer` for hit. WIT models this as
   `option<list<u8>>`. But KV values > 25 MB stream — do we want a
   later slice to expose a streaming variant, or is
   `option<list<u8>>` enough for the manifest-runner use case? Punt
   to whoever writes the first > 1 MB use case.
4. **Cost of the sync-fallback path**: if we ship the startup probe
   from § 3.7 and workerd JSPI is somehow absent, we fall back to
   the Phase A sentinel throws. Does the control-plane guest expect
   `kv.get` to always succeed or does it have a "no caps granted"
   branch? Verify against manifest-runner's KV use case.
5. **`--async-exports` scope**: we only need it on the exports we
   actually call from JS (`wasi:cli/run`). If the control plane
   later exposes other exports (e.g. a health-check function), each
   one that transitively touches a Suspending import needs
   `--async-exports`. Track this in prep.mjs comments.
