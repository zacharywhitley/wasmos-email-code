---
milestone: M1c-zenoh-util-restructuring
date: 2026-07-29
topic: foundation
status: shipped
patches:
  - patches/0002-zenoh-util-wasm.patch
scripts:
examples:
prerequisite_milestones:
followup_milestones:
  - M2-link-abstraction
summary: |
  `zenoh-util` wasm restructuring — cfg-gates `home`/`libloading`/
  `shellexpand` and `tokio::net`/`spawn_blocking` sites in
  `commons/zenoh-util/` so client-mode consumers (orchestrator,
  timer, `LibLoader`, `zenoh_home`) compile against `wasm32-*`
  while the native surface is preserved. Lands as
  `patches/0002-zenoh-util-wasm.patch` after two earlier split-file
  attempts were merged into one, and clears the last runtime-primitive
  wasm hostility before the M2 link abstraction.
---
# Milestone 1c — `zenoh-util` wasm restructuring

Status: prototype landed as `patches/0002-zenoh-util-wasm.patch`.

Note: this doc was originally written when the M1c work was split across
two files — `patches/0002-zenoh-util-wasm-featureset.patch` (M1c-mech,
owning the `tokio` dep line) and `patches/0007-zenoh-util-wasm-arch.patch`
(M1c-arch, owning everything else). During integration the two turned out
to be fragile to compose (both modify the same `Cargo.toml` block, and
M1c-arch's cfg gates had gaps once `home`/`libloading`/`shellexpand` were
actually excluded from wasm builds). They were merged into a single
`patches/0002-zenoh-util-wasm.patch` that covers Cargo.toml, all src cfg
gates, and additionally excludes the whole `timer` module from wasm
because tokio's wasm featureset is `["time"]` only — which `timer.rs`'s
use of `sync::Mutex` / `task::spawn` / `select!` / `runtime::Handle` is
not compatible with. References to "patch 0007" below should be read as
"the src portion of the merged patch 0002-zenoh-util-wasm.patch."

This is a decision record for the architectural split. It refines
`docs/wasm-portability-audit.md` §3 (Buckets C, D, K), §5 step 5, and §8.

---

## 1. What lives in `commons/zenoh-util/`

Modules (2.6k lines total; line counts as observed):

- `src/lib.rs` — re-exports plus `zenoh_home() -> &'static Path`,
  which is the only fs-touching function this crate exposes at the top
  level. `home::home_dir()` is the wasm-hostile call.
- `src/ffi/mod.rs` — `pwstr_to_string`, `pstr_to_string` (pure-Rust
  raw-pointer utilities; wasm-safe), `JsonValue`, `JsonKeyValueMap`
  (serde-only wrappers; wasm-safe). Submodule `ffi::win` is
  `#[cfg(windows)]`.
- `src/lib_loader.rs` — `LibLoader` struct + `Default` impl.
  `libloading::Library` is used by `load_file`, `search_and_load`,
  `load_all_with_prefix`; `shellexpand::full` is used by
  `str_to_canonical_path`. `plugin_name`, `search_paths`, `empty` are
  pure and portable.
- `src/lib_search_dirs.rs` — `LibSearchDirs`, `LibSearchDir`,
  `LibSearchSpec`, `LibSearchSpecKind`, plus serde impls. Only
  `LibSearchSpec::into_path` reaches wasm-hostile code
  (`shellexpand::full`, `env::current_exe`, `Path::canonicalize`).
- `src/net/mod.rs` — 8 pub fns for interface discovery
  (`get_interface`, `get_multicast_interfaces`, `get_local_addresses`,
  `get_unicast_addresses_of_multicast_interfaces`,
  `get_unicast_addresses_of_interface`, `get_index_of_interface`,
  `get_interface_names_by_addr`, plus IP-flavor filters
  `get_ipv4_ipaddrs` / `get_ipv6_ipaddrs`) and 2 pub fns
  (`set_bind_to_device_tcp_socket`, `set_bind_to_device_udp_socket`)
  taking `tokio::net::{TcpSocket, UdpSocket}`. Every function body
  is a `#[cfg(unix)] { … } #[cfg(windows)] { … }` pair — on wasm both
  branches drop out, so an empty body is left behind with a non-`()`
  return type. `#[cfg(unix)]` uses `pnet_datalink::interfaces()`;
  `#[cfg(windows)]` uses `winapi::um::iphlpapi::GetAdaptersAddresses`.
- `src/log.rs` — `try_init_log_from_env`, `init_log_from_env_or`,
  `init_log_with_callback`, `init_log_test`. Uses `tracing`,
  `tracing_subscriber`, and `std::thread`. Wasm-portable in practice
  (tracing_subscriber compiles on wasm; `std::thread::current().id()`
  works, single-threaded).
- `src/time_range.rs` — `TimeRange`, `TimeExpr`, `TimeBound`. Only
  `humantime` + `std`. Wasm-safe as-is.
- `src/timer.rs` — `Timer`, `TimedEvent`, `TimedHandle`, `Timed`
  trait. Uses `tokio::{runtime::Handle, select, sync::Mutex, task,
  time}`. The wasm hazard is `task::spawn_blocking` (requires
  `rt-multi-thread`, not in tokio's wasm-supported featureset). Every
  other tokio symbol lives in `{sync, macros, io-util, rt, time}`.

Wasm-hostile dependency map (in `Cargo.toml`):

| Dep            | Where it's used                     | Wasm-safe? |
|----------------|-------------------------------------|-----------|
| `home`         | `lib.rs::zenoh_home` only           | No — no wasm/wasip2 backend (audit §3 Bucket C) |
| `libloading`   | `lib_loader.rs` (3 methods)         | No — no wasm backend (audit §3 Bucket D) |
| `shellexpand`  | `lib_loader.rs`, `lib_search_dirs.rs` | Transitively pulls `dirs` → `dirs-sys` → `home` |
| `pnet_datalink`| `net/mod.rs`                        | `cfg(unix)` gated; excluded on wasm |
| `libc`         | (not directly used in src)          | `cfg(unix)` gated |
| `winapi`       | `net/mod.rs`, `ffi/win.rs`          | `cfg(windows)` gated |
| `tokio` (`net`) | `net/mod.rs` (`TcpSocket/UdpSocket`); `timer.rs` | `net` feature: no wasm backend (audit §3 Bucket A) — owned by M1c-mech |

## 2. Consumer analysis (client-mode reachability)

Non-test, non-CI callers of `zenoh_util::*` (grep `zenoh_util::` under
`upstream/zenoh/`, ranked):

| Public item                   | Callers (client-mode-reachable in bold) |
|-------------------------------|----------------------------------------|
| `zenoh_util::net::*`          | **`zenoh/src/net/runtime/orchestrator.rs`** (`get_interfaces`, `get_multicast_interfaces` in `start_client`'s scouting branch), `io/zenoh-link-commons/{tcp,quic/socket,unicast,listener}.rs`, `io/zenoh-links/zenoh-link-{udp,ws}/…`, `io/zenoh-transport/…` — all link/transport callers are behind transport features (`transport_tcp`, `transport_udp`, `transport_ws`, `transport_quic`), which the wasm client does not enable. Orchestrator is compiled unconditionally. |
| `zenoh_util::ffi::{JsonValue, JsonKeyValueMap}` | `plugins/…`, `zenoh/src/api/plugins.rs`. All gated behind `feature = "plugins"`. Not compiled in wasm client. |
| `zenoh_util::{LibLoader, LibSearchDirs}` | `commons/zenoh-config/src/lib.rs::Config::libloader()` (compiled unconditionally, but only meaningful when `plugins_loading.enabled`), `plugins/zenoh-plugin-trait/src/manager*.rs` (behind plugins), `zenohd/src/main.rs` (daemon binary — not built on wasm). `zenoh/src/lib.rs` re-exports `LibLoader` in the internal `internal` module. |
| `zenoh_util::{Timed, Timer, TimedEvent, TimedHandle}` | **`zenoh/src/net/routing/dispatcher/{interests,queries}.rs`** (compiled unconditionally), transport reliability code, plus the `internal` re-export. |
| `zenoh_util::zenoh_home`, `ZENOH_HOME_ENV_VAR` | Re-exported from `zenoh/src/lib.rs::internal`; no direct in-tree callers. Compiled unconditionally. |
| `zenoh_util::{init_log_from_env_or, try_init_log_from_env, init_log_test}` | `zenoh/src/lib.rs`, plugin examples, CI. Wasm-safe. |
| `zenoh_util::time_range::TimeRange` | `zenoh/src/api/selector.rs` (compiled unconditionally). Wasm-safe. |
| `zenoh_util::concat_enabled_features!` | `zenoh/src/lib.rs`, `plugins/zenoh-backend-traits`. Pure macro; wasm-safe. |
| `zenoh_util::zerror` | `io/zenoh-transport/src/unicast/universal/reliability.rs` (transport-gated). |

**Client-mode-reachable, unconditionally compiled** items that touch
wasm-hostile code: `net::*`, `Timer`, `Timed`, `zenoh_home`,
`LibLoader::empty/new/Default`. Everything else is either transport-
or plugins-gated and therefore not compiled in the wasm-client
featureset (`--no-default-features`, later `+ link-memory`).

## 3. Options considered

### (a) Module + item cfg-gating **[recommended]**

Keep the crate monolithic. Move wasm-hostile deps to
`[target.'cfg(not(target_family = "wasm"))'.dependencies]` and gate
individual `use` sites and impls with `#[cfg(…)]`. Provide wasm
stubs (empty vecs, error returns, current-thread `spawn`) so public
signatures stay identical across target families.

- **Pro:** zero downstream API break. Every existing caller —
  `zenoh-config::Config::libloader()`, orchestrator's `get_interfaces`,
  routing's `TimedEvent`, `zenoh/src/lib.rs`'s `pub use LibLoader` —
  compiles unmodified on both native and wasm. No churn in the
  dozens of transport-crate call sites that never run on wasm anyway.
- **Pro:** patch is small, contiguous, plausibly upstreamable (matches
  the shape of `0001-zenoh-runtime-wasm-featureset.patch`).
- **Con:** wasm binaries still carry the `LibLoader` type and the
  interface-discovery function symbols as no-op stubs. Dead code the
  linker will strip, but source-level dead surface.

### (b) Crate split — extract `zenoh-util-native`

Move `lib_loader.rs`, `lib_search_dirs.rs`, and the `net/` module into
a new `commons/zenoh-util-native/` crate. `zenoh-util` proper keeps
`log`, `timer`, `time_range`, `ffi`, `zenoh_home`, macros.

- **Pro:** clean physical separation; wasm builds literally cannot
  reach the native-only symbols.
- **Con:** every consumer of `LibLoader`/`net::*`/`LibSearchDirs`
  must update its imports. In this tree: `zenoh-config`, `zenohd`,
  `zenoh-plugin-trait`, `zenoh/src/api/loader`,
  `zenoh/src/net/runtime/orchestrator`, seven link/transport crates,
  the `internal` re-export in `zenoh/src/lib.rs`. That is far more
  than option (a) touches, and it drags in a workspace `Cargo.toml`
  edit for the new member. Upstream would push back on the churn.
- **Con:** the boundary is a lie for `zenoh-util-native::net` —
  orchestrator uses it in the always-compiled client path; it would
  have to become a hard dep of `zenoh` regardless, wasm or not.

### (c) Feature gate — `native-fs` / `native-loader`

Introduce e.g. `native-fs` and `native-loader` features on
`zenoh-util` that pull in `home`, `libloading`, `shellexpand`; the
Cargo tree turns them off for wasm consumers.

- **Pro:** the mechanism is explicit and self-documenting; a wasm
  user knows exactly which features to disable.
- **Con:** cargo features are additive, not subtractive. Any workspace
  member that mentions `zenoh-util = { …, features = ["native-fs"] }`
  or any downstream that turns them on unconditionally would poison
  the wasm build. Coordinating "off by default, on for native" across
  seven downstream crates is fragile and easy to regress.
- **Con:** we would still need the source-level `#[cfg]`-gates to
  hide `home::` and `libloading::` uses when the feature is off — the
  feature alone doesn't remove the `use` statements. That is the same
  work as (a) plus a permanent feature surface.
- **Con:** a permanent user-visible feature on an "internal crate for
  zenoh" (README's phrasing) is a maintenance liability with no
  upside for native consumers, who always want it on.

## 4. Recommendation: option (a)

Concrete rules the patch follows:

1. Wasm-hostile deps move to
   `[target.'cfg(not(target_family = "wasm"))'.dependencies]`:
   `home`, `libloading`, `shellexpand`. The `tokio` line stays put
   (owned by M1c-mech).
2. `zenoh_home()`: the `home::home_dir()` fallback is
   `#[cfg(not(target_family = "wasm"))]`; wasm builds fall through to
   `PathBuf::from(DEFAULT_ZENOH_HOME_DIRNAME)`. `ZENOH_HOME` env-var
   lookup is preserved on wasm (wasip2 supplies env).
3. `LibLoader`: type, `empty()`, `search_paths()`, `plugin_name`,
   `Default` stay on wasm; `new()` is split (native reads `LibSearchDirs`
   as before, wasm ignores the argument and returns
   `LibLoader{ search_paths: None }` to avoid touching
   `shellexpand`/`current_exe`); `load_file`,
   `search_and_load`, `load_all_with_prefix`, `str_to_canonical_path`
   are gated to `#[cfg(not(target_family = "wasm"))]` because they
   return `libloading::Library`.
4. `LibSearchSpec::into_path`: native impl unchanged; wasm impl
   returns `Err(InvalidLibSearchDir{…})` with a "not supported on
   wasm" message.
5. `net`: `tokio::net::{TcpSocket, UdpSocket}` import gated to
   non-wasm. Every `pub fn` with a `#[cfg(unix)] { … } #[cfg(windows)]
   { … }` body gains a `#[cfg(target_family = "wasm")] { … }` branch
   that returns an empty vec / `Ok(None)` / a "no interfaces on wasm"
   error, preserving the signature exactly. `set_bind_to_device_*`
   already gated by `#[cfg(any(target_os = …))]` groups that exclude
   wasm; no change needed at the item level, only the import.
6. `timer.rs`: `Handle` import gated to non-wasm; the `if
   spawn_blocking { task::spawn_blocking(|| Handle::current()
   .block_on(fut)); } else { task::spawn(fut); }` block gains a
   sibling wasm arm that ignores the flag and unconditionally
   `task::spawn`s. Motivation: `spawn_blocking` requires
   `rt-multi-thread`, absent from tokio's wasm featureset, and the
   wasm executor is single-threaded so the distinction is moot.

Rationale for (a) over (b)/(c): the client-mode-reachable symbols
that touch wasm-hostile code (`net::*`, `Timer`, `LibLoader::empty`)
are already stable public API called from many places. Preserving
their signatures across target families is the smallest possible
delta for downstream, matches the audit's "excise `home`/`dirs`
from client-mode code paths" wording (excise the *code paths*, not
the *types*), and mirrors the shape of the accepted
`0001-zenoh-runtime-wasm-featureset.patch` — same pattern of
per-target `Cargo.toml` split plus `#[cfg]`-branched impls.

## 5. Prototype summary

`patches/0007-zenoh-util-wasm-arch.patch` — six files, ~230 lines
inserted / ~50 removed, all inside `commons/zenoh-util/`:

- `Cargo.toml`: `home`/`libloading`/`shellexpand` moved to the
  non-wasm `[target.…]` table. No change to the `tokio` line, no
  change to `winapi`/`libc`/`pnet_datalink` gates. **Does not
  overlap** with M1c-mech's patch 0002 (which owns tokio).
- `src/lib.rs`: `zenoh_home()` gains a wasm branch.
- `src/lib_loader.rs`: split `use`s, split `new()` (native vs. wasm
  stub), gated the three `Library`-returning methods, gated
  `str_to_canonical_path`.
- `src/lib_search_dirs.rs`: gated `env`/`FromStr` imports (only used
  in native `into_path`), added wasm-stub `into_path`.
- `src/net/mod.rs`: gated `tokio::net`/`bail!` imports, added wasm
  arm to each interface-discovery function.
- `src/timer.rs`: gated `Handle` import, added wasm arms to the two
  `spawn_blocking` sites in `Timer::new` and `Timer::start`.

## 6. Verified consumers

Verification ran against 1.9.0 with `0001-zenoh-runtime-wasm-featureset.patch`
applied, using a *local* per-target tokio featureset stand-in in
`commons/zenoh-util/Cargo.toml` for the wasm compile (the stand-in
was reverted before extracting `0007`; the final patch does not touch
the tokio dep). See §Coordination for the true wasm-run gate.

Native (`cargo check -p <crate> --no-default-features`, host
`aarch64-apple-darwin`) **passes** for:

- `zenoh-util` (this crate)
- `zenoh-config` (uses `LibLoader`, `LibSearchDirs`)
- `zenoh-link-commons` (uses `zenoh_util::net`)
- `zenoh-link-udp` (uses `zenoh_util::net`)
- `zenoh-link-ws` (uses `zenoh_util::net`)
- `zenoh-plugin-trait` (uses `LibLoader`)
- `zenoh` (top-level; touches `Timer`, `LibLoader`, `zenoh_home`,
  `net::get_interfaces` in orchestrator)

Wasm (`cargo check -p zenoh-util --no-default-features --target
{wasm32-wasip2,wasm32-unknown-unknown}`) **passes** with the local
tokio stand-in in place. Without the stand-in, it fails at tokio's
`compile_error!("Only features sync,macros,io-util,rt,time are
supported on wasm.")` — precisely what M1c-mech's patch 0002 is
supposed to fix.

Still to be re-checked once patches 0002–0006 land (M1c-mech's
work): a joint wasm compile of `zenoh-util` with both patches
applied simultaneously, from a clean submodule.

## 7. Coordination with M1c-mech

Assumption baked into this patch: patch 0002 will split
`tokio = { workspace = true, features = ["net", "time"] }` into
`[target.'cfg(not(target_family = "wasm"))'.dependencies]` with the
current featureset, and a `[target.'cfg(target_family = "wasm")']`
entry with at least `{io-util, macros, rt, sync, time}` (or the
maximal subset of that permitted by tokio on wasm). `timer.rs` needs
`sync` (for `tokio::sync::Mutex`), `macros` (`select!`), `rt`
(`task::spawn`), and `time` (`time::sleep`); dropping `net` is
required to unblock wasm.

If M1c-mech instead settles on a smaller wasm featureset than that,
`timer.rs` will need additional `#[cfg]`-gating and the two crates'
changes will need re-verification jointly.

## 8. Not-in-scope for this milestone

- Excising the `zenoh_util::net::get_interfaces` call from
  `zenoh/src/net/runtime/orchestrator.rs::start_client`. The current
  wasm stub returns an empty vec, which is functionally correct for
  a client that never wants multicast scouting. A separate
  refactor could gate scouting-multicast off entirely on wasm in the
  orchestrator; that belongs to the audit's step 4 (link abstraction)
  work, not to `zenoh-util`.
- Replacing `home`/`dirs` with a `ConfigSource` trait (audit §3
  Bucket C "proposed abstraction"). The wasm stub of `zenoh_home()`
  is enough to compile; the actual capability plumbing is a later
  milestone.
- WIT interfaces for `zenoh-discovery` / `zenoh-net-info` (audit §3
  Bucket K "proposed abstraction") — deferred until the link
  abstraction lands.
