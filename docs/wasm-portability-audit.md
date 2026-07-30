# Zenoh → WebAssembly Portability Audit (Milestone 0)

Baseline: `eclipse-zenoh/zenoh` **tag `1.9.0`** vendored as a submodule at `upstream/zenoh/`.
Toolchain: Rust **1.93.0** (pinned by `upstream/zenoh/rust-toolchain.toml`), `cargo 1.97.1`.
Targets probed: `wasm32-unknown-unknown` (browser baseline) and `wasm32-wasip2` (WASI baseline).

The purpose of this document is to answer, in evidence terms, the question posed in the
implementation handoff §88: *why can Zenoh not currently build as a useful WebAssembly
target, and what portable abstraction does each blocker imply?*

Raw compiler output for every check listed here is preserved under `audit/` (gitignored so
it doesn't pollute the repo but reproducible via §6 below).

---

## 1. Executive summary

Zenoh 1.9.0 contains **zero** `#[cfg(target_arch = "wasm32")]` or
`#[cfg(target_family = "wasm")]` conditionals anywhere in its source tree. The codebase has
never been considered for a WebAssembly target. There is therefore no pre-existing partial
support to preserve; every portability decision here is greenfield.

That said, the damage is not evenly distributed. Bottom-of-stack pure-data crates already
compile to `wasm32-unknown-unknown` unchanged. The wasm-hostility is concentrated in a
small, well-defined set of intermediate dependencies:

| Layer | Wasm status | Root cause |
|---|---|---|
| Wire types (`zenoh-buffers`, `zenoh-collections`, `zenoh-macros`, `zenoh-result`) | ✅ Compiles as-is | Pure data / proc-macro |
| Keyexpr / codec / protocol (`zenoh-keyexpr`, `zenoh-codec`, `zenoh-protocol`) | 🟡 One blocker only (`getrandom` feature/cfg) | Transitive random via `ahash` |
| Runtime (`zenoh-runtime`) | ❌ Structural | Unconditional `tokio` with `net`, `fs`, `rt-multi-thread` |
| Everything above runtime (`zenoh-core`, `zenoh-sync`, `zenoh-task`, `zenoh-util`, `zenoh-config`, `zenoh-link-commons`, `zenoh-transport`, `zenoh`) | ❌ Cascades from runtime | Same tokio features poisoning the whole workspace, plus `home`/`dirs` in util |
| Shared memory (`zenoh-shm`) | ❌ Distinct blocker (POSIX shm) | Not on the critical path — disable via feature per handoff §31 |

**One and only one crate needs surgery to unblock the entire protocol/session layer:
`zenoh-runtime`.** Everything else either already builds or is downstream of that decision.

That is a materially better starting position than the handoff conservatively anticipated.

---

## 2. Compile matrix (as of this audit)

`cargo check -p <crate> --no-default-features --target <T>` from `upstream/zenoh/`.

| Crate | `wasm32-unknown-unknown` | `wasm32-wasip2` |
|---|---|---|
| `zenoh-result` | ✅ | (implied ✅) |
| `zenoh-buffers` | ✅ | (implied ✅) |
| `zenoh-collections` | ✅ | (implied ✅) |
| `zenoh-macros` | ✅ (proc-macro) | ✅ |
| `zenoh-keyexpr` | ❌ getrandom | (implied ✅) |
| `zenoh-codec` | ❌ getrandom | (implied ✅) |
| `zenoh-protocol` | ❌ getrandom | (implied ✅) |
| `zenoh-stats` | ❌ getrandom (both 0.2 & 0.3) | (implied ✅) |
| `zenoh-crypto` | ❌ getrandom 0.2 | (probably ✅) |
| `zenoh-sync` | ❌ getrandom + mio (via runtime) | ❌ tokio features |
| `zenoh-core` | ❌ mio (via runtime) | ❌ tokio features |
| `zenoh-runtime` | ❌ mio (via tokio `net`) | ❌ tokio `Only features sync,macros,io-util,rt,time are supported on wasm` |
| `zenoh-task` | ❌ mio (via runtime) | (blocked by runtime) |
| `zenoh-util` | ❌ mio + `home` | ❌ `home` + tokio |
| `zenoh-config` | ❌ mio | (blocked by runtime) |
| `zenoh-link-commons` | ❌ mio | (blocked by runtime) |
| `zenoh-transport` | ❌ getrandom + mio | (blocked by runtime) |
| `zenoh` (top-level, `--no-default-features`) | ❌ getrandom + tokio(mio) + others | ❌ tokio + `home` |
| `zenoh-shm` | ❌ getrandom + POSIX SHM | N/A — disable via feature |

"(implied ✅)" means the crate has no wasm-hostile dependency in its `--no-default-features`
tree once the getrandom cfg is set; not yet independently rechecked.

---

## 3. Blocker classification (per handoff §9 buckets)

### Bucket A — Networking

- **`mio 1.2.0`** pulled in unconditionally via `tokio 1.51` (feature `net`) via
  `zenoh-runtime`. Fails on `wasm32-unknown-unknown` with:
  > This wasm target is unsupported by mio. If using Tokio, disable the net feature.
- **`tokio 1.51.0`** on `wasm32-wasip2` fails outright with:
  > Only features `sync,macros,io-util,rt,time` are supported on wasm.
  Currently enabled by `zenoh-runtime`: `{fs, io-util, macros, net, rt-multi-thread, sync, time}`.
  Unsupported subset on wasm: `{fs, net, rt-multi-thread}`.
- **`socket2 0.5.10`** (indirect via tokio; also direct in some link crates) — POSIX socket
  wrapper, no wasm backend.

**Required semantic behavior:** connect-oriented byte transport (reliable ordered + eventual
best-effort/datagram + local endpoint metadata + close), currently supplied by TCP/UDP/QUIC/WS/TLS.
Must be relocated behind the portable link interface described in handoff §12.

**Proposed abstraction:** a `zenoh-link` trait consuming `AsyncRead + AsyncWrite` (or a
minimal `send/recv/close` async duplex) whose concrete constructors are cfg-gated per target
family. Browser hosts supply WebSocket/WebTransport implementations; WASI hosts supply
`wasi:sockets` (WASI Preview 2) implementations; in-memory paired channels satisfy tests
and the intra-component fabric.

**Status:** not started; blocker for Milestones 1–8.

### Bucket B — Async runtime

- **`tokio` `rt-multi-thread`** — requires threads, not available in `wasm32-unknown-unknown`
  nor `wasm32-wasip2` (until component-model threads stabilize + host support arrives).
- **`tokio` `fs`** — filesystem I/O; not offered by `wasm32-unknown-unknown` and
  gated in wasip2.

**Required semantic behavior:** ability to `spawn` cooperative tasks, `sleep`, run timers,
and `select!`. Everything except `spawn`-across-threads is available under `tokio` with only
`{sync, macros, io-util, rt, time}`, which tokio explicitly permits on wasm.

**Proposed abstraction:** a `zenoh-runtime` split into two feature-gated flavors:
- native: current tokio featureset (`rt-multi-thread`, `net`, `fs`).
- wasm/single-thread: tokio with only `{sync, macros, io-util, rt, time}` (or equivalently
  `wasm-bindgen-futures`/`futures-executor` under `wasm32-unknown-unknown`).
Per handoff §10, `Runtime` should expose `now / sleep / spawn` and nothing else that the
protocol layer touches. This is the single most consequential refactor in the whole audit.

**Status:** not started; on the critical path for every subsequent milestone.

### Bucket C — Filesystem

- **`home 0.5.12`** (via `dirs`/`dirs-sys` via `zenoh-util`) has no wasm/WASI backend and
  fails on `wasm32-wasip2` with:
  > cannot find function `home_dir_inner` in the crate root
- **`tokio fs`** — see Bucket B.

**Required semantic behavior:** locate config files, certificate files, plugin directories.
Handoff §34 already prescribes the fix: accept credentials/config as buffers or resources,
not paths. Client-mode Zenoh should require no filesystem at all.

**Proposed abstraction:** move `home::home_dir()` and related lookups behind a
`ConfigSource` trait; the native impl reads paths, the wasm impls receive prepared bytes
from the host (browser adapter or a WIT `zenoh-config` interface).

**Status:** not started; low-risk once the runtime split lands.

### Bucket D — Dynamic library loading

- **`zenoh-plugin-*`** and the `plugins`/`runtime_plugins` features of the top-level `zenoh`
  crate ultimately load shared objects on the native platform. Not attempted for
  `wasm32-*`; per handoff §44/§45 this should be replaced by Component Model composition,
  not ported.

**Required semantic behavior:** load routing extensions, storage backends, bridges.
**Proposed abstraction:** WIT interfaces per extension class (storage, bridge, interceptor,
auth, discovery) plus `wac`/`wasmcm`-driven composition. Cfg-gate the current dynamic loader
so the `plugins` feature is compiled out on wasm targets.

**Status:** not attempted; explicitly out of scope for Milestone 1.

### Bucket E — Threads

- **`std::thread`** usage inside `zenoh-runtime`, `zenoh-transport` batching, statistics.
  Not directly enumerated by this audit because compilation fails earlier on tokio/mio, but
  they follow from Bucket B and must be exposed by the same runtime abstraction.

**Proposed abstraction:** replace direct `std::thread::spawn` with the runtime `spawn`
call. Where a distinct "background thread" is semantically necessary, add a runtime
`spawn_blocking` that the wasm impl can refuse and callers can fall back on.

**Status:** requires the runtime split first.

### Bucket F — Synchronization

- Any use of `std::sync::Mutex` that assumes contended blocking on OS threads. On
  `wasm32-unknown-unknown` blocking mutexes hard-block the whole worker/thread and can
  deadlock the executor. This audit did not enumerate individual sites, but they will need
  auditing once compilation gets far enough for `cargo clippy` to run useful lints on wasm.

**Proposed abstraction:** prefer `tokio::sync::{Mutex, RwLock, Notify}` (available in
tokio's wasm featureset) over `std::sync::Mutex` in async contexts; keep `std` primitives
only for genuinely short critical sections that never `.await`.

**Status:** deferred until Bucket B unblocks compilation.

### Bucket G — Clocks / timers

- No independent blocker was surfaced by this audit; `std::time::Instant` is available on
  `wasm32-unknown-unknown` (backed by JS `performance.now()` when a wasm-bindgen shim is
  present) and on WASI. Handoff §32 nevertheless prescribes injecting a `Clock` capability
  so protocol code never uses wall-clock time for durations.

**Proposed abstraction:** WIT `zenoh-clock` with `monotonic-now` and `sleep`.

**Status:** blocked by runtime split (they live in the same crate).

### Bucket H — Randomness

- **`getrandom 0.3.4`** (via `ahash 0.8.12` feature `runtime-rng`) — on
  `wasm32-unknown-unknown` requires *both* the `wasm_js` cargo feature *and* the
  `--cfg getrandom_backend="wasm_js"` rustflag. Neither is set by the workspace.
- **`getrandom 0.2.17`** (via `nanorand` via `flume` async feature, and via `rand_core`
  via `rand`, and via `zenoh-crypto`) — on `wasm32-unknown-unknown` requires the `js`
  cargo feature; workspace's transitive activation shows `{js, js-sys, wasm-bindgen, rdrand, std}`
  in the tree, yet the crate still fails to compile, indicating an additive-feature
  interaction where at least one usage site is not requesting `js`.

Both crates work on `wasm32-wasip2` unchanged (WASI has a native random source).

**Required semantic behavior:** cryptographic-quality randomness for zenoh IDs and
protocol nonces. Handoff §33 forbids `Math.random()`-style fallbacks for identity.

**Proposed abstraction:** short-term, add explicit `getrandom` feature enablement and
`.cargo/config.toml` rustflags for the `wasm32-unknown-unknown` target in our workspace.
Longer-term, replace `ahash`'s `runtime-rng` in the direct zenoh dependencies to remove the
double-getrandom situation, and expose a WIT `zenoh-random` for hosts that don't provide
either.

**Status:** fixable by workspace config alone once we own the workspace root; does not
require upstream changes.

### Bucket I — Environment / process

- **`home` + `dirs-sys`** (see Bucket C).
- Any `std::env::var` / `hostname` calls in `zenoh-util` and `zenoh-config`. Not enumerated
  in this audit — compilation fails earlier.

**Proposed abstraction:** treat all `env` reads as configuration inputs, passed in through
the config resource. No `std::env` calls inside protocol/routing code.

**Status:** requires later inspection once earlier blockers clear.

### Bucket J — Shared memory

- **`zenoh-shm`** — POSIX shared memory, `advisory-lock`, memory-mapped regions. Not
  wasm-portable in its current form.

**Required semantic behavior:** zero-copy payload handoff between colocated processes.
Per handoff §31, this should be reframed as "negotiated host buffer capability" — on
browsers `SharedArrayBuffer` under cross-origin isolation; on WasmOS a host shared-buffer
resource.

**Proposed abstraction:** cfg-gate the `shared-memory` feature out on wasm targets;
introduce it later as a WIT capability rather than porting `zenoh-shm`.

**Status:** deferred; handoff §75 already recommends `shared-memory` off by default.

### Bucket K — Socket interface discovery

- Any listing of local network interfaces (used for multicast scouting and endpoint
  advertisement). Blocked upstream by the mio/tokio failures; not independently observable
  yet.

**Proposed abstraction:** WIT `zenoh-discovery`/`zenoh-net-info` capability providing local
endpoints and (optionally) multicast group membership. Browsers report none; WASI hosts
report what `wasi:sockets/network` allows.

**Status:** deferred until link layer lands.

### Bucket L — TLS

- **`rustls` / `webpki` / `tokio-rustls`** — pulled in by transports `tls`, `quic`,
  `quic_datagram`, `ws` (via `wss`). Not audited directly; likely compiles to
  `wasm32-unknown-unknown` in pure-Rust form but pointless there because the browser owns
  TLS for `wss:` and `webtransport:`.

**Proposed abstraction:** for browser links, TLS is a host concern (handoff §35). For
WASI, keep `rustls` if it compiles cleanly against `wasi:sockets`. Cfg-gate the current
native TLS glue.

**Status:** deferred until link layer lands.

### Bucket M — Unsupported dependencies (not covered above)

- **`zenoh-runtime` metadata declares `ron` as ignored/machete** — not a portability
  problem, just noting the presence.
- No other clearly-unsupported crate surfaced in this audit; every other transitive dep in
  the `--no-default-features` tree is pure Rust.

---

## 4. Feature-tree observations

From `cargo tree -p zenoh --no-default-features --target wasm32-unknown-unknown -e no-dev,no-build`
(`audit/11-zenoh-tree-nodefault.txt`), the direct dependency set of the *top-level* `zenoh`
crate at `--no-default-features` still pulls in:

- `tokio` with `{bytes, default, fs, io-util, libc, macros, mio, net, rt, rt-multi-thread, socket2, sync, time, tokio-macros}`
- `mio` with `{net, os-ext, os-poll}`
- `socket2 all`
- `tokio-util` with `{futures-util, rt}`

That is, **`--no-default-features` does not currently detach the top-level `zenoh` crate
from OS I/O.** The default features of the top-level crate turn on native *transports*
(tcp/udp/tls/quic/ws) — but the dependency on `zenoh-runtime` (and thus tokio-with-net)
happens regardless of features.

**Implication:** the first upstreamable PR is not "add a wasm target"; it is
"make `zenoh-runtime`'s tokio featureset conditional." Everything else follows.

---

## 5. Recommended sequencing (feeds Milestone 1)

Ordered by dependency, smallest surface first:

1. **Workspace-side workaround for `getrandom` (Bucket H).** In *our* workspace root's
   `.cargo/config.toml`, set:
   ```toml
   [target.wasm32-unknown-unknown]
   rustflags = ['--cfg', 'getrandom_backend="wasm_js"']
   ```
   plus `[patch.crates-io]` or feature unification to force `getrandom = { features = ["wasm_js"] }`.
   This alone should turn every 🟡 in §2 green.
2. **Split `zenoh-runtime` tokio featureset by target (Buckets A + B).** Cfg-gate:
   - native (`not(target_family = "wasm")`): current featureset.
   - wasm: tokio `{sync, macros, io-util, rt, time}` only; local-set executor for the browser worker case.
   This is likely a small, upstreamable PR (handoff §86 pattern).
3. **Feature-gate `zenoh-shm` out on wasm targets (Bucket J).**
4. **Add link abstraction (Bucket A).** Extract the existing `zenoh-link` trait (io/zenoh-link-commons)
   and add cfg-gated implementations for `mem://` and (later) `ws://` behind a `zenoh-link-wasm-*`
   crate lineage per handoff §5.
5. **Excise `home`/`dirs` from client-mode code paths (Bucket C).**
6. **Introduce `Clock` / `Random` traits and default them to `wasi:*` on WASI + host
   capabilities in the browser (Buckets G + H).**
7. **Compile top-level `zenoh` clean on `wasm32-unknown-unknown` and `wasm32-wasip2`,
   `--no-default-features` + `--features client,link-memory`.**

Steps 1–4 are what unblock Milestone 1 (§89). Steps 5–7 are what make Milestone 2
(browser interop over WS, §90) achievable without a second refactor pass.

---

## 6. Reproduction

From repo root:

```sh
git submodule update --init upstream/zenoh
rustup target add wasm32-unknown-unknown --toolchain 1.93.0-aarch64-apple-darwin
rustup target add wasm32-wasip2         --toolchain 1.93.0-aarch64-apple-darwin

cd upstream/zenoh

# Full picture (fails early on getrandom):
cargo check -p zenoh --no-default-features --target wasm32-unknown-unknown

# Green baseline:
cargo check -p zenoh-buffers     --no-default-features --target wasm32-unknown-unknown
cargo check -p zenoh-collections --no-default-features --target wasm32-unknown-unknown
cargo check -p zenoh-macros      --no-default-features --target wasm32-unknown-unknown
cargo check -p zenoh-result      --no-default-features --target wasm32-unknown-unknown

# Runtime blocker (identical error pattern for zenoh-core / zenoh-task / zenoh-util / etc.):
cargo check -p zenoh-runtime --no-default-features --target wasm32-unknown-unknown

# Tokio's wasm feature refusal (distinct error text):
cargo check -p zenoh-runtime --no-default-features --target wasm32-wasip2

# Dependency graph:
cargo tree -p zenoh --no-default-features --target wasm32-unknown-unknown \
  --edges no-dev,no-build -f "{p} {f}"
```

Raw output for each command was captured under `audit/` at the time of writing this
document. `audit/` is gitignored; regenerate with the commands above.

---

## 7. Exit criterion (§88)

Per the handoff:
> **Exit criterion:** We know exactly why Zenoh cannot currently build as a useful Wasm
> target.

**Met.** The wasm-blocking surface is confined to:
- `zenoh-runtime`'s unconditional tokio featureset (structural, one crate),
- `getrandom` cfg/feature activation (workspace-side, one config file),
- `home`/`dirs` in `zenoh-util` for filesystem paths (client mode should not need this),
- `zenoh-shm` for POSIX shared memory (already opt-in via feature).

Every remaining Zenoh crate either compiles or is a direct downstream consumer of these
four items. That defines the shape of Milestone 1.

---

## 8. Postscript — findings from Milestone 1 (steps 1 and 2)

Written after the first Milestone 1 pass landed. This section refines §5 in light of what
was actually observed.

### 8.1 The `zenoh-runtime` cfg-split works and is small

The prototype in `patches/0001-zenoh-runtime-wasm-featureset.patch` (142 lines against
tag 1.9.0) is enough to make `cargo check -p zenoh-runtime --no-default-features` succeed
on **all three** target triples we care about: `aarch64-apple-darwin` (native, unchanged),
`wasm32-unknown-unknown`, and `wasm32-wasip2`. Public API is preserved on both target
families, so downstream call sites need no changes to accept this patch. The shape is
plausibly upstreamable in the sense §86 asks for.

Surface of the patch:
- **`Cargo.toml`**: the `tokio` dep is moved from the shared `[dependencies]` table into
  two mutually-exclusive `[target.'cfg(...)'.dependencies]` tables. `cfg(not(target_family = "wasm"))`
  keeps the original featureset bit-for-bit; `cfg(target_family = "wasm")` reduces it to
  exactly `{io-util, macros, rt, sync, time}` — the intersection tokio's own
  `compile_error!` at `tokio/src/lib.rs:479` permits.
- **`src/lib.rs`**: three cfg gates. `RuntimeParam::build` splits into a native impl
  (multi-thread + `enable_io`) and a wasm impl (`new_current_thread` + `enable_time` only).
  `ZRuntime::block_in_place` splits similarly — the wasm impl delegates to `block_on`
  since tokio-wasm exposes no worker pool to yield. Two imports (`Ordering`,
  `RuntimeFlavor`) are moved into `#[cfg(not(target_family = "wasm"))]` sub-imports
  because they're only referenced from the native paths. The `block_in_place_fail_test`
  is gated out on wasm because its `should_panic` precondition no longer holds there.

### 8.2 Correction to §5 step 1 — the getrandom rustflag alone is not enough

The audit prescribed:
```toml
[target.wasm32-unknown-unknown]
rustflags = ['--cfg', 'getrandom_backend="wasm_js"']
```

That rustflag is **necessary but not sufficient** on `wasm32-unknown-unknown`. Both
versions of the crate that actually appear in Zenoh's tree also require a cargo
*feature* to be active:

- `getrandom 0.3` needs feature `wasm_js` (in addition to the rustflag above).
- `getrandom 0.2` needs feature `js` (the rustflag doesn't apply to 0.2 at all).

Concrete demonstration: `zenoh-keyexpr` (listed as 🟡 in §2) still fails on
`wasm32-unknown-unknown` with the rustflag alone, at `getrandom-0.2.17/src/lib.rs:346`,
"the wasm*-unknown-unknown targets are not supported by default, you may need to enable
the `js` feature."

Because cargo features are additive, forcing these on globally is straightforward once
we depend on any getrandom-consuming crate. Two viable tactics are documented in the
workspace root `Cargo.toml`'s `[patch.crates-io]` block:

  (1) Direct workspace deps like `getrandom = { version = "0.3", default-features = false, features = ["wasm_js"] }`
      (and the 0.2 equivalent) whose feature sets cargo merges into every transitive consumer.
  (2) `[patch.crates-io]` pointing at a fork that turns the feature on by default.

Tactic (1) is simpler and preferred until it demonstrably falls short. Neither is applied
today because our five stub crates don't yet depend on getrandom transitively.

Neither of these WASI targets need the fix at all: `wasm32-wasip1` and `wasm32-wasip2`
have native `random_get` / `wasi:random` implementations that both `getrandom` versions
use automatically.

### 8.3 Milestone 0 submodule pin — a hazard we removed

`.gitmodules` originally declared `branch = main` (a leftover from the initial
`git submodule add -b main` used to clone), which caused the first M1a agent worktree
run to initialize the submodule at `main`'s tip (`09ba4058ab`), not at our recorded
1.9.0 pointer (`81c6c933b`). The patch it produced happened not to apply cleanly against
1.9.0 because `main` had added a `fmt::Debug for ZRuntimePool` impl in the interim.

Fix: dropped the `branch = main` line from `.gitmodules`. The submodule is pinned by the
recorded commit hash alone; there is no branch to follow. Future `git submodule update
--init` will land the recorded 1.9.0 commit.

### 8.4 Toolchain and dependency drift is real but bounded

Between the M0 audit snapshot and the M1a verification run, tokio moved from 1.51.0 to
1.53.1 in Cargo.lock (a normal minor bump in the registry). The `compile_error!` that
gates tokio's wasm-supported featureset is unchanged at the same line and the same set;
the patch is unaffected. Recording the observation so future audits know a version-bump
delta of 0.02 in the tokio patch line was not a functional change.

### 8.5 Patch workflow

For now the `zenoh-runtime` change lives as a patch file in `patches/`. It is not
applied automatically. To use it during development:

```sh
git -C upstream/zenoh apply /path/to/patches/0001-zenoh-runtime-wasm-featureset.patch
# ...work...
git -C upstream/zenoh checkout -- commons/zenoh-runtime/    # revert when done
```

Longer-term choices per handoff §86 are: (a) submit the patch upstream and delete it
from `patches/` when accepted; (b) maintain a small permanent fork of `eclipse-zenoh/zenoh`
with the patch pre-applied and point the submodule at that fork; (c) use `[patch.crates-io]`
with a `git` source pointing at a fork branch for the specific crates we've modified. No
decision needed until M1b's stub crates start depending on modified upstream crates.

### 8.6 What still holds from §5

Steps 2–7 of §5 stand unchanged. What Milestone 1 fixed was step 1 (getrandom, refined
here) and step 2 (`zenoh-runtime` cfg-split, done). Step 3 (feature-gate `zenoh-shm`
out on wasm), step 4 (link abstraction — the reason `crates/zenoh-wasm-link` and
`crates/zenoh-wasm-link-memory` now exist as stubs), and steps 5–7 remain the shape of
the next milestones.

---

## 9. Milestone 1c postscript

After M1a (§8.1) landed, three parallel workstreams — mechanical, architectural, and
capability-mapping — extended the wasm work into the next layer of crates.

### 9.1 What landed

- **Patches `0002` through `0006`** — five more narrow, upstreamable target-cfg-splits
  applying M1a's Cargo.toml pattern to `zenoh-util`, `zenoh-link-commons`, `zenoh-task`,
  `zenoh-transport`, and `zenoh-ext`. All apply independently on top of 0001; the full
  six-patch chain applies clean to pristine 1.9.0. `git apply --check patches/000*.patch`
  exits 0.
- **`patches/0002-zenoh-util-wasm.patch` is more than a featureset split.** In addition
  to moving tokio's `["net", "time"]` behind `cfg(not(target_family = "wasm"))`, it moves
  `home`, `libloading`, and `shellexpand` there too and cfg-gates every wasm-facing
  source path in `zenoh-util` (module-level `pub mod timer` excluded on wasm; import
  gates on `libloading::Library`, `tokio::net::{TcpSocket, UdpSocket}`, `shellexpand`;
  wasm-shim arms on `zenoh_home`, `LibLoader`, `LibSearchSpec::into_path`, and every
  interface-discovery fn in `net/mod.rs`). The decision record is at
  `docs/milestone-1c-zenoh-util-restructuring.md`. Design choice: option (a) module +
  item cfg-gating over crate-split or feature-gate, because it preserves every
  consumer's imports unchanged and matches the M1a shape.
- **`docs/wasi-capability-map.md`** — systematic map from audit §3 buckets (A–M) to
  WASI Preview 2 interfaces, nascent proposals, and gaps. Ground-truthed against
  `WebAssembly/WASI/docs/Proposals.md`, wasmtime, and tokio's own `compile_error!`.
  Recommends three tiers (direct WASI use / wrap-with-WIT-defaulted-to-WASI /
  bespoke-WIT-only) and calls out where the audit currently under-differentiates
  `wasip2` from `unknown-unknown`.

### 9.2 The 0002 ↔ 0007 lesson

M1c-mech and M1c-arch initially produced two separate patches for `zenoh-util` —
M1c-mech's `0002` owned the tokio dep line, M1c-arch's `0007` owned the src changes and
the other native-only deps. That factoring turned out to be fragile: both needed to
touch the same `Cargo.toml` `[dependencies]` block, applying either shifted line numbers
so the other's context stopped matching, and M1c-arch's src gates had been tested
against a config where `home`/`libloading`/`shellexpand` were still resolvable on wasm
(so gaps in the top-level `use` statements were masked). A separate follow-up pass
merged the two into a single `patches/0002-zenoh-util-wasm.patch`; the merged patch
also has to exclude the whole `timer` module on wasm because tokio's wasm featureset is
`["time"]` only and `timer.rs` uses `sync::Mutex` / `task::spawn` / `select!` /
`runtime::Handle`.

**Lesson for future patches**: one patch per crate per concern. Splitting "featureset"
from "arch" for the same crate creates a coordination problem that only surfaces at
integration time.

### 9.3 The `wasip2 ≠ unknown-unknown` framing

The WASI capability map (`docs/wasi-capability-map.md` §5) reframes several of §5's
future steps. In short: `wasip2` gives Zenoh a real capability set (clocks, random,
sockets, filesystem, http, streams). Some of what the audit calls "blockers" — Bucket
G (clocks), Bucket H (randomness) — are already supplied by WASI transparently on
`wasip2`, and only need our attention on `unknown-unknown`. Step 4 (link abstraction)
gets a free wasip2 impl via `wasi:sockets/tcp` + `wasi:sockets/udp`. Step 6 (Clock /
Random traits) may not need to exist on wasip2 at all.

The map does not require us to revise the existing patches: `cfg(target_family =
"wasm")` remains the correct scope for what patches 0001–0006 do, because tokio's
`compile_error!` at `tokio/src/lib.rs:479` is target-family-wide. But future work
should consider `cfg(all(target_family = "wasm", not(target_os = "wasi")))` as a valid
third axis whenever WASI supplies the capability being gated.

### 9.4 Empirical result on §5 step 7

With the full six-patch chain (0001–0006) applied against pristine 1.9.0,
`cargo check -p zenoh --no-default-features --target wasm32-wasip2` still fails, at
**`socket2 0.5.10`**. socket2 is an unconditional dep in both:

- `zenoh/Cargo.toml:106` — `socket2 = { workspace = true }` at the top level.
- `io/zenoh-link-commons/Cargo.toml:61` — same.

Neither is gated behind a `transport_*` feature; both are pulled in regardless of
`--no-default-features`. That means socket2 is the next narrow patch. There will
almost certainly be more crates in this shape (`mio`, `libc`, `pnet_datalink`, and any
other native-only workspace dep unconditionally referenced from an always-pulled path)
before step 7 is achievable.

Full raw error at `audit/70-wasip2-zenoh-full-chain-v2.txt`.

### 9.5 Toolchain drift observation

Two of the M1c agents' worktrees initialized the `upstream/zenoh` submodule at `main`'s
tip (`09ba4058ab`) instead of the recorded 1.9.0 pointer (`81c6c933b`), even though
§8.3 already fixed `.gitmodules`. The `branch = main` line in `.gitmodules` is gone,
but git-worktree-created checkouts still landed on `main`. This is a distinct hazard
that is worth understanding before running more worktree-isolated subagents against
upstream; the agents worked around it manually with `git reset` but it cost time. Root
cause not yet fully investigated.

### 9.6 What still holds from §5

Steps 4, 5, 6, 7 of §5 remain open, with step 5 partially satisfied by patch 0002
(zenoh-util is now wasm-portable for client-mode paths). Step 3 (`zenoh-shm`) remains a
non-issue for the critical path — `shared-memory` is not in the default features of the
top-level `zenoh` crate. The next narrow patch is socket2, whose shape is likely
similar to M1a: target-cfg the dep line, cfg-gate any always-compiled call sites, add
wasm stubs where necessary.

---

## 10. Milestone 2 postscript

Milestone 2 pivots from the patch-oriented mechanical work of M1 to the *own-crate*
work of building the portable abstractions upstream deliberately doesn't have. Four
sub-milestones landed as parallel or sequential background work.

### 10.1 Sub-milestones landed

- **M2a — portable link trait + memory impl** (`crates/zenoh-wasm-link/`,
  `crates/zenoh-wasm-link-memory/`, `docs/milestone-2-link-abstraction.md`).
  The `Link` trait: byte-pipe with `mtu`/`local_addr`/`remote_addr`/`is_reliable`/
  `is_streamed`/`write`/`write_all`/`read`/`read_exact`/`close`. `LinkError` is a
  three-variant enum. No import of any upstream Zenoh type; compiles on all three
  targets. `Send` bound toggled per-build via a `send` Cargo feature (default on) so
  browser wasm executors and tokio `LocalSet` can opt out. `MemoryLink::pair()`
  returns two connected endpoints; 9 unit tests + 1 doctest cover roundtrip,
  ordering, backpressure, close semantics.
- **M2b — runtime + clock + random abstraction** (`crates/zenoh-wasm-runtime/`,
  `docs/milestone-2b-runtime-abstraction.md`).
  Three separate traits (per the WASI capability map's per-need injection
  recommendation): `Runtime` (`spawn`), `Clock` (`monotonic_now`, `sleep`), `Random`
  (`fill`). `RandomError` enum for the last. One `TokioRuntime` impl covers both
  native and wasip2 — tokio's `time` + `rt` featureset works on both, `std::time::
  Instant` routes to `wasi:clocks/monotonic-clock` on wasip2, and `getrandom` routes
  to `wasi:random` on wasip2, all transparently. Browser (`wasm32-unknown-unknown`)
  impl deferred pending wasm-bindgen infrastructure; 8 tests pass on native and
  under `!send` with a `LocalSet` helper.
- **M2c — native adapter for upstream `LinkUnicastTrait`**
  (`crates/zenoh-native-link-adapter/`, `docs/milestone-2c-native-link-adapter.md`).
  A wrapper struct that presents any upstream `LinkUnicastTrait` implementor as our
  `Link`. Enables consumption of all of upstream's native transports (TCP, UDP, TLS,
  QUIC, WS) through our portable interface without upstream changes. Error mapping:
  `std::io::Error::kind() == UnexpectedEof` → `LinkError::Closed` via the source
  chain; other io errors → `LinkError::Io`; non-io → `LinkError::Other`. 8 tests
  cover metadata pass-through, roundtrip, EOF, io-error mapping, `Send`-ness
  assertion. Excluded from the outer workspace (`workspace.exclude`) — see §10.3.
- **M2d — wasi:sockets/tcp Link impl** (`crates/zenoh-wasm-link-wasi-tcp/`,
  `docs/milestone-2d-wasi-tcp-link.md`).
  First non-memory `Link` impl. Backed by `std::net::TcpStream` on `wasm32-wasip2`,
  which routes to `wasi:sockets/tcp`. Sync-in-async bridge — wasip2's `std::net`
  API is synchronous, and none of tokio-wasm/`spawn_blocking`/`wasi:io/poll`
  reactor/WASI 0.3 native async were viable this milestone. Trade-off: two links
  on one task can't make concurrent progress; documented and reserved for a
  follow-up reactor milestone. 6 tests pass under `wasmtime run -S inherit-network
  -S tcp`.

Plus an accompanying doc, `docs/wasi-capability-map.md` (§9.3), landed earlier under
M1c and informed the M2 designs — specifically why M2b needs neither a bespoke Clock
nor Random on wasip2, and why M2c uses upstream's traits directly rather than
inventing new WIT-side interfaces for native links.

### 10.2 Empirical result on §5 step 7

Not achieved. Nor was it a milestone goal — after §9.4 established that step 7 needs
the link abstraction (step 4), M2's work moved *around* the top-level `zenoh` build
rather than *through* it. The current situation:

- Native (`aarch64-apple-darwin`) — top-level `zenoh --no-default-features` still
  builds cleanly (unchanged since M1c).
- `wasm32-wasip2` — top-level `zenoh --no-default-features` still fails at `socket2`
  (unchanged; §9.4). But the fix path is now clear: replace `zenoh`'s direct
  dependence on `zenoh-link-commons` with a dependence on `zenoh-native-link-adapter`
  (native-side) or a wasm-appropriate `Link` impl. That plumbing is Milestone 3
  territory.
- `wasm32-unknown-unknown` — same story.

### 10.3 Workspace-membership friction (Cargo 1.97.1 bug)

`zenoh-native-link-adapter`'s natural spelling — `[target.'cfg(not(target_family =
"wasm"))'.dependencies]` around `zenoh-link-commons` — hits a Cargo 1.97.1 bug: the
`workspace = true` inheritance inside the path-dep's transitive `Cargo.toml` is
resolved against our workspace instead of upstream's, and errors with
`workspace.package.version was not defined`. The adapter's Cargo.toml documents a
minimal repro. Workaround: declare it a standalone workspace (`[workspace]` at
package level) and exclude it from the outer workspace via `workspace.exclude`. Check
it standalone via `cargo check --manifest-path
crates/zenoh-native-link-adapter/Cargo.toml`. If a later Cargo release fixes the bug,
we can fold the adapter back into the outer members.

### 10.4 Toolchain drift observation, continued from §9.5

Three of the four M2 agents' worktrees again initialized `upstream/zenoh` at `main`'s
tip (`09ba4058ab`) rather than the recorded 1.9.0 pointer (`81c6c933b`) — same
hazard as §9.5. All three worked around it manually. The `LinkUnicastTrait` shape is
stable between `main` and 1.9.0, so M2c's adapter compiled unmodified against either.
But this is now five agents in a row who have hit this; root-causing the worktree-
init behavior is worth doing before the next round of parallel agent work.

### 10.5 What still holds from §5

Steps 5, 6, 7 remain open at the top-level `zenoh` layer, though the *abstractions*
step 6 and part of step 4 require now exist in our own crates and are ready to be
consumed. Step 4 is partially done — the trait exists; the native adapter exists; a
first wasm-side impl exists — but no downstream code actually consumes any of them
yet. Step 7 (top-level `zenoh` clean on both wasm targets with `client + link-memory`
features) is now the natural next architectural work: expose a way for the top-level
`zenoh` crate to accept a `Link` impl instead of hard-coding `zenoh-link-commons`.
That's the shape of Milestone 3.

---

## 11. Root cause of the recurring worktree drift (§9.5, §10.4)

Investigated after Milestone 2 landed. Supersedes the "not yet fully investigated"
notes in §9.5 and §10.4.

### 11.1 What the reflog shows

Every agent worktree that landed at `main` tip (`09ba4058a`) instead of the recorded
1.9.0 pointer (`81c6c933b`) had a branch reflog entry of the form:

```
09ba4058a worktree-agent-XXXXXXXXX@{0}: branch: Created from origin/main
```

The agent tool creates its isolation worktree by running `git worktree add` with
`origin/main` as the base commit — not the current HEAD, not the superproject-
recorded pointer. That is the entire mechanism.

### 11.2 Why the worktree was in the submodule, not the outer repo

When the agent tool creates a worktree, it operates on whichever git repository owns
the current working directory. The outer `zenoh-wasm` repo and the `upstream/zenoh`
submodule are two distinct git repositories sharing a filesystem path. If the parent
session's CWD has drifted into `upstream/zenoh/` (typically via a `cd upstream/zenoh
&& …` compound command earlier in the session — the Bash tool preserves CWD across
calls), then git-related tooling launched from that CWD sees the submodule as its
repo. The agent tool therefore created submodule worktrees under
`upstream/zenoh/.claude/worktrees/agent-XXX` rather than outer worktrees.

The `main`-tip drift and the wrong-repo drift compound. Even an outer worktree would
have picked up `origin/main` for the outer repo — but the outer repo's `origin/main`
already has the correct submodule pointer recorded, so `git submodule update --init`
inside it would have restored 1.9.0 correctly (verified experimentally). The failure
mode only manifests when both drifts fire together: (a) CWD is in the submodule, so
worktrees are of the submodule; and (b) the worktree base is `origin/main` of that
submodule, which is upstream Zenoh's `main` branch.

### 11.3 The two-part fix

1. **Session discipline (parent side).** Do not use `cd` in shell commands whose
   effect on the working directory should not persist. The Bash tool preserves CWD
   between calls, so a single `cd upstream/zenoh && cargo check` leaves every
   subsequent command — including agent launches — running from inside the
   submodule. Use `git -C <path>` / `cargo --manifest-path <path>` /
   `cargo -p <crate> --manifest-path <workspace-root>` instead. This is now a hard
   rule going forward.
2. **Agent-side defense.** Every agent prompt that touches `upstream/zenoh` must
   include a normalization step at the start:
   ```sh
   git -C upstream/zenoh checkout -- . 2>/dev/null || true
   git submodule update --init --recursive upstream/zenoh
   git -C upstream/zenoh describe --tags   # must print "1.9.0"; if not, fail loudly
   ```
   The last line is the check. If it prints anything other than `1.9.0`, the agent
   should hard-reset with `git -C upstream/zenoh reset --hard <pinned-commit>` and
   note the reset in its report so the parent can spot the drift immediately.

The five earlier agents worked around this manually (typically `git reset --hard
81c6c933b` inside the drift worktree). The two-part fix removes both the trigger
and the failure mode.

### 11.4 Cleanup

Stray branches from the drifting agents (`worktree-agent-ac19d14438dd64501`,
`worktree-agent-ac27a142ba56faf7b`, and stale worktree references) were pruned from
`.git/modules/upstream/zenoh/`. `git worktree list` in both the outer repo and the
submodule now shows only the intended entries.

---

## 12. Cargo workspace-inheritance bug identified as rust-lang/cargo#14645

Investigated after Milestone 2 landed. Confirms and supersedes §10.3 (which noted
"upstream Cargo issue worth filing").

### 12.1 Attribution

The bug M2c hit — misresolution of `{ workspace = true }` inheritance across
different workspaces — is [rust-lang/cargo#14645][14645], "Workspace inheritance
reads from wrong workspace when one is nested inside of another." Filed 2024-09;
OPEN as of 2025-11 with maintainer diagnosis. Original filer's scenario was
`[workspace.lints]`; our scenario extends the evidence to `[workspace.package]`
and to Cargo 1.97.1 (theirs was 1.74–1.81).

[14645]: https://github.com/rust-lang/cargo/issues/14645

### 12.2 Maintainer's diagnosis

@epage, Cargo team, 2024-10-07:

> The bug appears to be that our caching of parsed workspaces isn't taking into
> account all of the workspace load rules. This is a problem for all of workspace
> inheritance. I'm assuming this hasn't been found before as workspaces aren't
> usually nested but parallel to each other.

Our layout — outer workspace at repo root; standalone workspace
`crates/zenoh-native-link-adapter/`; path deps into a *third* workspace at
`upstream/zenoh/` — is precisely the "nested, not parallel" shape that trips the
caching. Cargo picks the wrong workspace root when resolving the dep-target's
`workspace = true` fields.

### 12.3 In-situ reproduction

Temporarily switch `crates/zenoh-native-link-adapter/Cargo.toml` to the natural
target-cfg spelling (delete the `native` feature and the `optional = true` flags;
move the upstream deps into `[target.'cfg(not(target_family = "wasm"))'.dependencies]`
directly). Then:

```
cargo check --manifest-path crates/zenoh-native-link-adapter/Cargo.toml \
            --target aarch64-apple-darwin
```

produces:

```
error: failed to load manifest for dependency `zenoh-link-commons`
Caused by: error inheriting `version` from workspace root manifest's
           `workspace.package.version`
Caused by: `workspace.package.version` was not defined
```

Restoring the shipped `optional = true` + `native` feature workaround clears the
error.

### 12.4 What this means for us

- **No new upstream issue to file** — #14645 already covers the class.
- **Workaround stays** until Cargo fixes the bug. When it does, we can remove the
  `optional = true` / `native` feature scaffolding and use the natural target-cfg
  spelling.
- **Fresh-evidence comment on #14645 may be worth posting** — the original issue
  was against `[workspace.lints]` on Cargo 1.74–1.81. Our repro extends coverage
  to `[workspace.package]` on 1.97.1, showing the bug is still live and affects a
  different subsystem. See `docs/milestone-2c-native-link-adapter.md` §6 for the
  workaround shape a future reader can copy.
