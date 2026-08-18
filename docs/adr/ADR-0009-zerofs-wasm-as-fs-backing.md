# ADR 0009 — zerofs-wasm as a wac-composable S3 backing for wasi:filesystem

- **Status:** Accepted (Phases 1-5 landed 2026-07-26; Phase 6 deferred)
- **Date:** 2026-07-26
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0003-http-as-runtime-capability.md` (capability-layer pattern that Path 3 would follow),
  `docs/adr/ADR-0004-portable-adapter-owns-capability-semantics.md` (three-layer sandwich; this ADR consumes but does not extend it),
  `docs/adr/ADR-0005-browser-wasi-bridge.md` (sibling Layer-2 wasi:filesystem provider — OPFS-backed),
  `docs/adr/ADR-0007-websocket-capability.md` (per-backend vs capability-WIT tradeoff, mirrored here),
  `crates/wasmos-runtime-provider/src/lib.rs` (Phase 11 `RuntimeProvider` this ADR extends with a new mode)
- **Related repos:**
  `tegmentum/zerofs-wasm` (the log-structured S3 filesystem WebAssembly component — tegmentum-owned, no upstream fork question),
  `Barre/ZeroFS` (the underlying fs-core Rust library that the wasm build wraps — genuinely upstream, not tegmentum-owned),
  `tegmentum/browser-wasi` (the OPFS-backed sibling wasi:filesystem provider on the browser lane),
  `tegmentum/wasi-rs` (portable Rust wasi-p2 implementations composed on top of Layer-2 providers like this one)
- **Related memory:** `wasmos-portability-pillar` (Pillar 2 — implementation in wasm, native only at edges; this ADR takes the strict form of that)

## Context

wasmos guests that need a POSIX-shaped `wasi:filesystem` today have
two backings, and both are wired at the host layer:

1. **Native filesystem** — the wasmtime lane maps preopens onto real
   directories via `wasmtime-wasi`. Fast, but tied to the host's local
   disk; nothing persists across hosts or across deploy replicas.
2. **OPFS** — the browser lane, via `tegmentum/browser-wasi`
   (ADR-0005). Persists per-origin in the browser but is invisible to
   any server-side observer and does not survive an origin change or a
   private-mode session.

Neither option gives a wasmos guest **cloud-durable, cross-host,
multi-replica** persistence. That is the gap a serverless guest hits
first — it has no local disk worth writing to, and no browser to keep
its OPFS. The typical fixes are ad-hoc: bespoke object-store SDKs
inside the guest (per-provider, per-language), or a sidecar service
that speaks S3 on the guest's behalf (per-deployment, unversioned).

Neither belongs in a wasmos guest. Both violate Pillar 1 (one API
surface across backends) — the guest ends up importing something
S3-shaped instead of `wasi:filesystem`, and the same guest can no
longer run unchanged on the native or browser lanes.

**`Barre/zerofs-wasm` is a ready-made third backing.** It runs
[ZeroFS](https://github.com/Barre/ZeroFS) — a log-structured
filesystem whose primary storage is S3 — as a `wasm32-wasip2`
component. It **exports** the standard `wasi:filesystem` (+
`wasi:io/streams`) interface and **imports** a small async
`object-store` interface that a native host satisfies against the
Rust `object_store` crate (any S3-compatible bucket: AWS, MinIO,
Cloudflare R2, GCS via S3 API). Composition is standard `wac plug`:
any wasip2 guest that imports `wasi:filesystem` can be composed onto
zerofs-wasm and its file writes land in real object storage.

That is exactly the shape wasmos already ships against for other
Layer-2 wasi:\* providers (see ADR-0005). What is missing is the
wiring in `wasmos-runtime` that lets a guest opt into the S3 backing
without hand-rolling the composition step and without picking up a
one-off host-side implementation of `object-store`.

## Decision

**Adopt zerofs-wasm as a wac-composable `wasi:filesystem` backing for
wasmos guests. Provision it through a new `RuntimeProvider` mode
(`provision_zerofs`) added on top of the Phase 11 abstraction from
commit `9be3b6b`. Ship the `zerofs-wasm.component.wasm` artefact
vendored under `dist/`, alongside the existing
`adapter-wasm-cm.component.wasm`. The host-side `object-store`
implementation is a thin native shim over the `object_store` crate,
consistent with ADR-0004 Layer 1.**

Specifics:

- **Composition, not capability WIT.** zerofs-wasm already exports the
  right surface (`wasi:filesystem`). No new WIT is invented. The
  provisioning helper composes `user-guest.wasm --plug
  zerofs-wasm.component.wasm` and hands the result to the executor.
  All the wasi:filesystem behavior sits inside the composed artefact;
  wasmos-runtime only satisfies the remaining `object-store` import.
- **Native host: object-store shim, Layer 1 shape.** The wasmtime
  embedder implements `object-store` as a small `async` host function
  backed by `object_store::ObjectStore`. This matches the ADR-0004
  Layer-1 pattern (thin native primitive; heavy logic lives in the
  wasm component above it). Approximate LOC: ~150 for the shim plus
  the wit-bindgen glue.
- **Vendored artefact under `dist/`.** `dist/zerofs-wasm.component.wasm`
  ships as a pre-built binary — the same pattern
  `dist/adapter-wasm-cm.component.wasm` uses. Reproducing the build
  requires wasmtime 46 + `cargo-component` + the ZeroFS/slatedb wasm
  forks (see zerofs-wasm README §Dependencies); vendoring the binary
  isolates wasmos consumers from that toolchain surface.
- **Ownership stays upstream.** No fork of zerofs-wasm into the
  tegmentum org unless upstream stalls or the composition requires
  tegmentum-side patches. Track via a pinned SHA in
  `docs/vendored-components.md` (new file, one line per vendored dep).
- **The four integration paths compared.** The user framing surfaced
  four candidate paths:

  | Path | This ADR | Rationale |
  |---|---|---|
  | 1. Adopt into tegmentum org (fork/mirror) | **Already true** | zerofs-wasm is `tegmentum/zerofs-wasm` — no upstream fork question. Only `Barre/ZeroFS` (the underlying fs-core Rust library) is genuinely upstream. Version bumps to the wasm wrapper happen directly in-org. |
  | 2. Compose-as-backing via `wac plug` + provisioning helper | **Chosen (this ADR)** | Minimum viable. Uses the surface zerofs-wasm already exports. Zero new WIT. Zero changes to zerofs-wasm. Sits cleanly in the Phase 11 `RuntimeProvider` abstraction. |
  | 3. Mint `object-store` as a `wasmos:runtime` capability | Deferred (follow-up ADR if a caller surfaces) | Would parallel HTTP / timers / websocket. Justified only if guests want raw object-store access **without** the ZeroFS filesystem layer above it. No such caller today. Do not speculate. |
  | 4. All of the above | Not chosen | Rolls in Path 3's speculation cost and Path 1's fork-maintenance cost without a concrete need. Path 2 is a strict prefix of Path 4; picking Path 2 leaves Paths 1 and 3 landable later. |

  The decision is Path 2. Path 1 and Path 3 are called out explicitly
  in §Rollout as **follow-ups gated on real signal**, not rejected
  outright. Path 4 is rejected today for the reasons above.

## Architecture

zerofs-wasm slots into the ADR-0004 three-layer sandwich as an
**alternative Layer-2 wasi:filesystem provider**, parallel to the
native-fs adapter on the wasmtime lane and to browser-wasi on the
browser lane. It differs from those two in that its Layer-1
primitive is `object-store`, not native-fs or `browser:filesystem`.

```
              user-guest.wasm
              (imports wasi:filesystem)
                       │
                       │  wac plug
                       ▼
              zerofs-wasm.component.wasm       ← Layer 2 (this ADR)
              (owns wasi:filesystem semantics,
               log-structured, S3-backed)
                       │  imports object-store  (async)
                       ▼
              wasmos-runtime object-store shim  ← Layer 1
              (~150 LOC over the object_store crate)
                       │
                       ▼
              S3 / MinIO / R2 / GCS-via-S3-API
```

Comparison with the two existing wasi:filesystem backings:

| Provider | Layer-1 primitive | Persistence surface | Host reachability |
|---|---|---|---|
| **wasmtime-wasi** (native-fs) | POSIX syscalls | local disk | wasmtime only |
| **browser-wasi** (OPFS) | `browser:filesystem` | per-origin OPFS | browser lane |
| **zerofs-wasm** (this ADR) | `object-store` (async) | S3-compatible bucket | any host with the `object_store` crate — today: wasmtime; future: WAMR, JVM |

The three are **peers**, not layered. A guest picks one at
provisioning time; the wasi:filesystem surface it imports is
identical in all three cases.

**On the wasmos side, no new WIT lands.** wasmos-runtime already
knows how to hand wasi:filesystem to a guest; the change is that the
handed-in filesystem is now the zerofs-wasm composition, satisfied
through a host-side `object-store` shim rather than through
`wasmtime-wasi`'s native-fs preopens.

## The provisioning helper

The Phase 11 `RuntimeProvider` (see `crates/wasmos-runtime-provider`)
currently has two axes: **adopt** (browsers, workerd — can't
provision an engine) and **provision** (wasmtime — full
`wasmtime::Engine` construction from `RuntimeRequirements`). This
ADR adds a **backing** axis: given a provisioned runtime, wire the
zerofs-wasm composition into a builder that hands the guest a
S3-backed wasi:filesystem.

Sketch (final signatures land during rollout; this is the shape):

```rust
// crates/wasmos-runtime-provider/src/backings/zerofs.rs (new)

pub struct ZerofsBackingConfig {
    pub bucket_url: String,      // e.g. "s3://my-bucket" or "memory:///"
    pub region: Option<String>,
    pub endpoint: Option<String>,
    pub access_key: Option<SecretString>,
    pub secret_key: Option<SecretString>,
}

impl WasmtimeRuntimeProvider {
    /// Compose the user guest onto the vendored zerofs-wasm.component.wasm
    /// and satisfy the resulting `object-store` import from a native
    /// `object_store::ObjectStore` built against `config`.
    pub fn provision_zerofs(
        &self,
        guest: &[u8],
        config: ZerofsBackingConfig,
    ) -> Result<ProvisionedGuest, ProviderError> { ... }
}
```

`ProvisionedGuest` carries the composed component bytes plus the
`object_store::ObjectStore` handle the linker binds when the
component is instantiated.

`provision_zerofs` is a Layer-3 convenience on top of the composition
step; it is not the WIT contract. Advanced consumers that want to
compose manually (e.g. to layer additional providers between the
guest and zerofs-wasm) drive `wac` directly and register the
`object-store` shim through the existing linker plumbing.

## Rollout

Sequenced so each landing is independently useful.

1. **Phase 1 — ADR + scaffold, no runtime code.** This ADR ships.
   `docs/vendored-components.md` records the pinned upstream SHA and
   the recipe for reproducing `dist/zerofs-wasm.component.wasm`. The
   artefact itself does **not** land yet — see Phase 2 for the
   wasmtime version blocker.
2. **Phase 2 — resolve the wasmtime version skew.** **Done
   (2026-07-26).** `tegmentum/zerofs-wasm` bumped from
   `wasmtime = "=46.0.1"` to `wasmtime = "=47.0.2"` in `host/` and
   `v86-fs-host/`; both native crates build clean and both demos
   (`host` in-memory and `stdfs_runner` composed-with-wac) re-verified.
   No wasmtime 47 API migration was required — the only non-clean
   note is a pre-existing `Config::async_support` deprecation warning
   (still a no-op call, safe to remove in a follow-up cleanup). Since
   zerofs-wasm is already tegmentum-owned (see Context §Related repos
   and the Path 1 row in the alternatives table), this was an in-org
   bump — the earlier (a)/(b) upstream-vs-fork decision no longer
   applies. Note that this Phase only touched the **host** side; the
   component itself (`guest/`) is `wasm32-wasip2` and portable across
   wasmtime minor versions.
3. **Phase 3 — vendor the artefact.** **Done (2026-07-26).**
   `dist/zerofs-wasm.component.wasm` (6.4 MB, release build) landed
   from `tegmentum/zerofs-wasm@714e551` via
   `cargo component build --release -p guest --target wasm32-wasip2`.
   The `dist/zerofs-wasm.slots.json` sibling manifest is deferred to a
   follow-up — the shim registration in Phase 4 doesn't consume slot
   metadata (unlike adapter-wasm-cm, which does), so shipping it now
   would be documentation for a downstream tool that does not exist
   yet. Reproducibility is captured in the file docstring on
   `tests/e2e_zerofs.rs` §"Fixture rebuild recipe" until the slots
   manifest lands.
4. **Phase 4 — Layer-1 shim + `provision_zerofs`.** **Done
   (2026-07-26).** `src/zerofs.rs` in `wasmos-runtime` implements the
   `object-store` host function as a ~150 LOC thin async wrapper over
   `object_store::ObjectStore` (the same crate + mapping zerofs-wasm's
   own host uses; wasmos owns the copy so we do not pull in
   zerofs-wasm's wasmtime-46-pinned host crate). Public surface:
   `ZerofsBackingConfig` (bucket_url / region / endpoint / access_key
   / secret_key with `AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY`
   env-fallback), `make_object_store`, `ZerofsHostState`,
   `add_object_store_to_linker`, `provision_zerofs`,
   `build_store_and_linker`. New workspace dep: `object_store = "0.14"`
   with the `aws` feature (matches zerofs-wasm's host pin). Note: the
   builder does NOT live on `WasmtimeRuntimeProvider` — Phase 11's
   provider crate is `#![no_std]` and would balloon its scope. The
   provisioning helper is a top-level Rust API on `wasmos-runtime`;
   surfacing a `RuntimeProvider` mode axis for it is a follow-up if
   any caller wants provider-driven backing selection.
5. **Phase 5 — smoke test.** **Done (2026-07-26).**
   `tests/e2e_zerofs.rs::e2e_stdfs_over_zerofs_in_memory` composes
   `zerofs-wasm.component.wasm` with a Rust `std::fs` command
   consumer (`stdfs-consumer.wasm` from zerofs-wasm, wac-plugged
   at fixture-build time) and asserts writes land in an
   `object_store::memory::InMemory` backing: 10 objects / 2041 bytes
   observed on the round-trip (manifest + WAL + segments). Sibling
   `make_object_store_memory_backing_is_writable` exercises the shim
   directly.
6. **Phase 5b — real-S3 (MinIO) smoke test.** **Done (2026-07-26).**
   `tests/e2e_zerofs_minio.rs::e2e_stdfs_over_zerofs_minio` re-runs
   the same composed round-trip against a real S3-compatible endpoint
   (MinIO locally; also verified against AWS S3 / Cloudflare R2 with
   the appropriate env vars). Gated on the four env vars
   `WASMOS_ZEROFS_S3_{ENDPOINT,ACCESS_KEY,SECRET_KEY,BUCKET}` — skips
   cleanly with a helpful `SKIP:` message when unset so stock
   `cargo test` stays green without Docker. Local recipe:
   `scripts/minio-up.sh` spins up MinIO + creates the bucket +
   emits the env block for `eval`; `scripts/minio-down.sh` tears it
   back down. Independently verifies the bucket contents match the
   slatedb manifest + WAL + segments shape observed in the in-memory
   test. Full recipe in `docs/zerofs-testing.md`. This closes the
   `aws`-feature coverage gap the Phase-5 in-memory test could not
   exercise.
7. **Phase 6 (deferred) — capability WIT (Path 3).** Only if a caller
   surfaces wanting raw `object-store` without the ZeroFS filesystem
   above it. Would follow the ADR-0003 / ADR-0007 template: mint
   `wasmos:runtime/object-store@0.1.0`, Layer-2 impl in
   `adapter-wasm-cm`, Layer-1 primitive `wasmos:host/object-store`
   already exists (from Phase 4). This is not blocking; do not
   speculate a caller.

Phases 1-5b are the full landing of the compose-as-backing path.
Phase 6 is the follow-up ADR if it ever surfaces.

## Consequences

Positive:

- **Third wasi:filesystem backing.** Wasmos guests gain S3-durable
  persistence without changing their imports. Pillar 1 holds — the
  same guest runs unchanged on the native-fs, OPFS, and S3 lanes.
- **Zero new WIT.** No `wasmos:*` surface expands. The provisioning
  helper is a Rust API on the native embedder; nothing wasm-facing
  changes.
- **Composition-only integration.** zerofs-wasm is used as-is via
  `wac plug`. No changes to the upstream repo.
- **Reuses ADR-0004 discipline.** The `object-store` host shim is a
  Layer-1 primitive; the wasi:filesystem semantics live in wasm
  (inside zerofs-wasm). Same pattern the HTTP + timers + websocket
  work already validated.
- **Cross-cloud portable.** Any S3-compatible endpoint works: AWS
  S3, MinIO, Cloudflare R2, GCS via the S3 API, backblaze b2, etc.
  Bucket-URL config in `ZerofsBackingConfig` is the primary knob;
  path-style addressing is the default (compatible with MinIO + AWS
  regional endpoints), with `with_virtual_hosted_style(true)` for
  buckets that require virtual-host addressing (dotted bucket names
  behind wildcard TLS on production S3).

Negative / open:

- **Wasmtime version skew (`46.0.1` upstream vs `47.0.2` wasmos).**
  **Resolved 2026-07-26.** `tegmentum/zerofs-wasm` now pins
  `wasmtime = "=47.0.2"` in both native host crates; §Rollout Phase 2
  closed with no API migration needed. Phase 3 (vendoring
  `dist/zerofs-wasm.component.wasm`) is no longer blocked on this axis.
- **Serialized object-store ops** (documented in zerofs-wasm README
  §Key design decisions). One in-flight object-store op per fiber,
  even though slatedb wants concurrency. Cost of a synchronous-from-
  the-guest import; won't relax until wasip3 lands on the guest side.
  Acceptable for the initial landing.
- **fsync cost model.** ZeroFS buffers writes in slatedb's memtable;
  durability requires explicit `fsync`. Guests written against POSIX
  semantics already do the right thing; guests that assume "write
  returned → bytes on disk" (a POSIX violation, but common) need to
  add `fsync` calls to persist across process restarts. Document in
  the provisioning helper's Rustdoc.
- **AGPL-3.0 license.** ZeroFS is AGPL; zerofs-wasm follows. Wasmos
  is MIT/Apache-2.0. Because zerofs-wasm is composed at the wasm
  boundary (not linked into wasmos-runtime), the AGPL obligation
  falls on distributors of the composed guest, not on wasmos itself.
  Document in `docs/vendored-components.md` and in the Rustdoc of
  `provision_zerofs` so downstream users see it before shipping.
- **Wasmtime feature gate.** The Layer-1 shim depends on the
  `wasmtime` feature of `wasmos-runtime-provider` (already gated per
  the Phase 11 commit). Adopt-mode providers (browsers, workerd)
  cannot use `provision_zerofs`; they compile without the code path.
  This is correct — browsers use OPFS, workerd would use R2 through
  a Workers-specific binding, not through this path.

## Rejected alternatives

- **Path 3 alone — mint `wasmos:runtime/object-store` and skip
  composition.** Rejected as the primary path: forces zerofs-wasm
  itself to be rewritten to consume the new capability WIT (breaking
  the "no changes to zerofs-wasm" property), and demands a new WIT
  surface without a real caller. Kept as a Phase-6 follow-up if a
  caller ever surfaces.
- **Path 1 alone — fork zerofs-wasm into tegmentum without wiring
  it into wasmos.** Rejected: forks the maintenance surface without
  producing any integration value. If we adopt, we integrate. The
  fork is only justified if Phase-2 (a) fails — see §Rollout Phase 2.
- **Reimplement ZeroFS inside wasmos.** Rejected: duplicates a
  working, upstream-maintained log-structured filesystem. The whole
  point of composition is to avoid this.
- **Wire zerofs-wasm's embedded host directly into wasmos-runtime
  (import it as a crate).** Rejected: pulls in the wasmtime 46 pin
  transitively, breaking wasmos's wasmtime 47 baseline. The clean
  boundary is the `object-store` WIT import — we implement it, we
  don't reuse zerofs-wasm's host implementation.
- **Only support MinIO / only support AWS S3.** Rejected: the
  `object_store` crate already abstracts across every S3-compatible
  backend at zero cost. Restricting the config surface would be
  gratuitous.

## Non-goals

- **wasi:filesystem semantics tuning.** The exported surface is
  whatever zerofs-wasm exports today (open/read/write/stat/readdir/
  sync). Extending or narrowing that surface is upstream's job.
- **Bucket lifecycle management.** wasmos does not create, delete,
  or configure buckets. The `ZerofsBackingConfig` assumes the bucket
  exists and the credentials are valid. Bucket provisioning belongs
  in the deployment pipeline, not the runtime provider.
- **Multi-writer coordination across replicas.** ZeroFS's manifest +
  slatedb WAL provide single-writer durability semantics. Multi-
  writer concurrency across independent wasmos replicas against the
  same bucket is undefined here; if it ever becomes a requirement,
  it lands as a follow-up ADR against ZeroFS upstream's story.
- **Browser lane.** browser-wasi (ADR-0005) is the wasi:filesystem
  provider on browsers, backed by OPFS. zerofs-wasm on browsers would
  require `object_store` (Rust, native) running in the browser — not
  a workable primitive today. If a browser needs S3, the guest goes
  through `wasmos:runtime/http` (ADR-0003) directly.
