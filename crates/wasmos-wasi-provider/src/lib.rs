//! `wasmos-wasi-provider` — WASI 0.2 subsystems expressed as
//! capability providers.
//!
//! Task 77 (ADR-0006 §"Missing services" → `wasi-preview2`):
//!
//! > **`wasi-preview2`** — filesystem, clocks, random, sockets, io.
//! > Providers: existing wasi-rs crates (component form) or native host
//! > bindings (browser fetch, Node fs, Wasmtime WASI ctx).
//!
//! Same Phase 8 pattern as [`wasmos_cm_provider`]: this crate is a bag
//! of factory functions producing [`Provider`] values. Boot orchestrators
//! register them into the shared [`wasmos_capability::ProviderRegistry`];
//! the resolver picks between them by its normal rank / policy pass.
//!
//! ## What "WASI 0.2 subsystem" means here
//!
//! The vocabulary tracks the split the wasi-rs repository actually uses
//! (`~/git/wasi-rs/crates/wasi-p2-*`). WASI 0.2's `wasi:*` namespace
//! is split at the WIT-package boundary: `wasi:filesystem`,
//! `wasi:clocks` (monotonic + wall), `wasi:random`, `wasi:sockets`,
//! `wasi:io` (streams + poll), plus `wasi:cli` for env / stdio / exit.
//! Each subsystem gets a distinct [`CapabilityId`] under the
//! [`caps`] module so a policy that admits *filesystem* but not
//! *sockets* has a place to speak.
//!
//! ## Three provenance lanes (the ADR's own text)
//!
//! For every subsystem the ADR names three ways it can be satisfied:
//!
//! | Lane                | Provenance                              | Where it comes from                                   |
//! |---------------------|-----------------------------------------|-------------------------------------------------------|
//! | wasi-rs portable    | [`ProviderProvenance::WasmosService`]   | wasi-rs's `wasi-p2-*` crates componentized (see below)|
//! | wasmtime host ctx   | [`ProviderProvenance::HostNative`]      | `wasmtime-wasi` compiled into the outer Rust embedder |
//! | jco / workerd shim  | [`ProviderProvenance::HostInterface`]   | browser jco shim or Cloudflare Workers native APIs    |
//!
//! Provenance is stamped in the row itself; the resolver sees a
//! [`Provider`] and doesn't have to know these three names — but the
//! rank pass and the operator-facing bootstrap log both rely on them.
//!
//! ## Trust
//!
//! WASI is *effect-carrying*, not crypto. The trust set is
//! [`TrustProperty::Ephemeral`] for almost every row — the state a
//! WASI syscall touches is per-boot process state, not attested and
//! not persistent. The exception is `wasi.filesystem` when the caller
//! turns on the `persistence` flag: the on-disk state does survive the
//! process, so the provider carries [`TrustProperty::Persistent`] and
//! the audit log will pick it up under §14.
//!
//! ## Discovery
//!
//! [`discover_wasi_providers`] takes a [`RuntimeHint`] — one of
//! [`adopt-only browser`, `adopt-only workerd`, `provision wasmtime`]
//! per ADR-011's runtime-hint pattern — and returns only the lanes
//! that make sense for that runtime. On wasmtime, all three lanes
//! show up (the portable wasi-rs row still works as a fallback). In
//! a browser we skip the wasmtime host-native rows. On Cloudflare
//! Workers we skip everything wasmtime-shaped and lean on the workerd
//! runtime's built-in surface.
//!
//! ## No fake success
//!
//! Where wasi-rs does not yet ship a componentized subsystem in the
//! tree (see the per-constant citations below), the [`caps`] constant
//! stays but no `WasmosService`-provenance row is emitted for it. The
//! host-native / host-interface rows still appear because the outer
//! embedder is responsible for those. Historically the only skipped
//! `WasmosService` lane was `wasi.sockets` — wasi-rs still has no
//! `wasi-p2-sockets` crate — but the sockets capability is now
//! satisfied under the `Wasmtime` runtime hint via the
//! `wasmos-native` `HostNative` lane (see
//! [`wasmos_native_wasip2_host_provider`]) which routes
//! wasi:sockets@0.3.0 through the `wasi-p3-sockets-cm` componentized
//! adapter on top of wasmos's native `wasip2:host/primitives` impl.

#![no_std]
#![warn(clippy::pedantic)]
#![warn(missing_docs)]
// Doc-comment prose deliberately uses vocabulary names (WasmOS, WasmCM,
// WASI, jco, wasi-rs, WasmosService) without backticks — they are brand /
// concept nouns, not rustdoc-linkable items. Matches the crate-root
// allow pattern in `wasmos-machine` / `wasmos-runtime-provider`. The
// `Cargo.toml` [lints.clippy] table pins the same override; the
// attribute here belts-and-braces it so a bare `cargo clippy` invocation
// still respects the intent.
#![allow(clippy::doc_markdown)]
#![allow(clippy::module_name_repetitions)]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::vec::Vec;

use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust, TrustProperty,
};

// ---------------------------------------------------------------------
// Capability vocabulary (ADR-0006 §"Missing services": wasi-preview2)
// ---------------------------------------------------------------------

/// Namespaced [`CapabilityId`] strings this crate produces providers
/// for. Kept as `pub const &str` so callers can match on them without
/// pulling in the factory functions.
///
/// The set mirrors the WIT-package split in `~/git/wasi-rs/wit/wasi/` —
/// one capability per top-level WASI 0.2 subsystem, with the two
/// clocks and the two `wasi:io` interfaces broken out because they
/// are policy-relevant on their own (monotonic time is unconditional;
/// wall-clock leaks host TZ; poll is the reactor-scheduling axis;
/// streams is the byte-transport axis).
pub mod caps {
    /// `wasi:cli` — environment, stdio, exit
    /// (`~/git/wasi-rs/crates/wasi-p2-cli/`).
    pub const CLI: &str = "wasi.cli";
    /// `wasi:filesystem` — file / directory descriptors, path resolution
    /// (`~/git/wasi-rs/crates/wasi-p2-filesystem/`). Carries the
    /// `persistence` bit when the on-disk state must survive the boot.
    pub const FILESYSTEM: &str = "wasi.filesystem";
    /// `wasi:clocks/monotonic-clock` — steady clock, no wall-time
    /// leakage (`~/git/wasi-rs/crates/wasi-p2-clocks/`).
    pub const CLOCKS_MONOTONIC: &str = "wasi.clocks.monotonic";
    /// `wasi:clocks/wall-clock` — wall time / date. Distinct capability
    /// because a strict policy may admit monotonic but forbid wall.
    pub const CLOCKS_WALL: &str = "wasi.clocks.wall";
    /// `wasi:random/random` — cryptographically strong random bytes
    /// (`~/git/wasi-rs/crates/wasi-p2-random/`). Distinct from the
    /// `crypto.random` capability owned by wasmos-security: this row
    /// is the *WASI-shaped* interface, not the underlying RNG source.
    pub const RANDOM: &str = "wasi.random";
    /// `wasi:sockets` — TCP / UDP / name-lookup. `~/git/wasi-rs/`
    /// only has `wasi-p3-sockets` (WASI 0.3 componentized), not a p2
    /// crate, so no `WasmosService`-provenance row lands for the 0.2
    /// surface. **However**, as of 2026-07-30 wasmos ships a native
    /// `wasip2:host/primitives` impl (see
    /// `wasmos/src/wasip2_host.rs`) that lets `wasi-p3-sockets-cm`
    /// run on wasmtime end-to-end. That surfaces as the
    /// `wasmos-native-sockets` `HostNative` row emitted alongside
    /// `wasmtime-wasi-sockets` on the `Wasmtime` runtime hint —
    /// closes `TODO(task-77.wasi-sockets)` from the WASI-0.3-native
    /// direction rather than the WASI-0.2-portable direction.
    pub const SOCKETS: &str = "wasi.sockets";
    /// `wasi:io/streams` — the byte-stream ABI shared by filesystem,
    /// sockets, stdio, and http (`~/git/wasi-rs/crates/wasi-p2-io/`).
    pub const IO_STREAMS: &str = "wasi.io.streams";
    /// `wasi:io/poll` — pollable resource ABI, sits under streams
    /// (`~/git/wasi-rs/crates/wasi-p2-io/`).
    pub const IO_POLL: &str = "wasi.io.poll";
}

/// The full [`caps`] vocabulary in a stable order. Test helpers and
/// the discovery pass both iterate over this.
pub const WASI_CAPS: &[&str] = &[
    caps::CLI,
    caps::FILESYSTEM,
    caps::CLOCKS_MONOTONIC,
    caps::CLOCKS_WALL,
    caps::RANDOM,
    caps::SOCKETS,
    caps::IO_STREAMS,
    caps::IO_POLL,
];

// ---------------------------------------------------------------------
// RuntimeHint (ADR-011 pattern applied to WASI discovery)
// ---------------------------------------------------------------------

/// Which runtime the embedder is on. Discovery uses this to filter out
/// lanes that can't work — the wasi-rs portable row needs core-Wasm +
/// component-model, wasmtime-wasi needs the wasmtime engine, and the
/// jco / workerd rows need the surrounding JS host.
///
/// Same categorisation `wasmos-runtime-provider` uses for its
/// adopt / provision split (`~/git/wasmos/crates/wasmos-runtime-provider/src/lib.rs`
/// §"The two runtime modes"), narrowed to the runtimes WASI is
/// implemented against today.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeHint {
    /// A native Rust host that owns a wasmtime engine (provision mode).
    /// All three lanes are eligible: wasmtime-wasi as the fast path,
    /// wasi-rs's componentized row as a portable fallback, no browser
    /// jco or workerd rows.
    Wasmtime,
    /// A browser (or Node.js) embedder consuming jco-shimmed WASI.
    /// The wasi-rs portable row is still eligible (jco can host a
    /// componentized wasi-rs module directly); the wasmtime-wasi row
    /// is not.
    Browser,
    /// A Cloudflare Workers isolate (`workerd`). The runtime's own
    /// WASI-shaped surface is preferred; the wasi-rs portable row is
    /// eligible as a fallback for guest components that ship their own
    /// WASI; wasmtime-wasi is not applicable.
    Workerd,
}

impl RuntimeHint {
    /// True iff `wasmtime-wasi` rows should be emitted for this hint.
    /// Currently equivalent to `hint == Wasmtime` but kept as a helper
    /// so future engines (e.g. WAMR with its own host ctx) can join
    /// this set without touching every call site.
    #[must_use]
    pub const fn admits_wasmtime_wasi(self) -> bool {
        matches!(self, Self::Wasmtime)
    }

    /// True iff jco / browser-shim rows should be emitted.
    #[must_use]
    pub const fn admits_jco_shim(self) -> bool {
        matches!(self, Self::Browser)
    }

    /// True iff Cloudflare Workers native surface rows should be
    /// emitted.
    #[must_use]
    pub const fn admits_workerd_native(self) -> bool {
        matches!(self, Self::Workerd)
    }
}

// ---------------------------------------------------------------------
// Provider ids — one string per (lane, subsystem). Kept as constants
// so log lines and matches don't have to reconstruct them.
// ---------------------------------------------------------------------

/// Stable id prefix for the wasi-rs `WasmosService` lane. Combined
/// with the subsystem short name to produce the final [`ProviderId`]
/// (`wasi-rs-cli`, `wasi-rs-filesystem`, ...).
pub const WASI_RS_PROVIDER_PREFIX: &str = "wasi-rs";

/// Stable id prefix for the `wasmtime-wasi` `HostNative` lane
/// (`wasmtime-wasi-cli`, `wasmtime-wasi-filesystem`, ...).
pub const WASMTIME_WASI_PROVIDER_PREFIX: &str = "wasmtime-wasi";

/// Stable id prefix for the browser / jco `HostInterface` lane
/// (`jco-shim-cli`, `jco-shim-filesystem`, ...).
pub const JCO_SHIM_PROVIDER_PREFIX: &str = "jco-shim";

/// Stable id prefix for the Cloudflare Workers native `HostInterface`
/// lane (`workerd-cli`, ...).
pub const WORKERD_PROVIDER_PREFIX: &str = "workerd";

/// Stable id prefix for the wasmos-native `HostNative` lane —
/// subsystems routed through `wasi-p3-*-cm` componentized adapters
/// running on wasmos's native `wasip2:host/primitives` impl
/// (`wasmos-native-sockets`, ...).
///
/// Distinct from `wasmtime-wasi` because it satisfies the WASI 0.3
/// surface (`wasi:sockets@0.3.0`, `wasi:filesystem@0.3.0`, etc.)
/// via the componentized adapters, whereas `wasmtime-wasi` ships
/// WASI 0.2. On the same wasmtime engine both are eligible; the
/// resolver picks by whichever version the guest imports.
pub const WASMOS_NATIVE_PROVIDER_PREFIX: &str = "wasmos-native";

// ---------------------------------------------------------------------
// Version pins
// ---------------------------------------------------------------------

/// WASI-preview2 spec version the componentized wasi-rs providers
/// target. Sourced from `~/git/wasi-rs/wit/wasi/` — the vendored
/// snapshot is WASI 0.2.3 per `wasi-rs/README.md` §"Repository layout".
pub const WASI_P2_SPEC_VERSION: &str = "0.2.3";

/// `wasmtime-wasi` crate version the outer Rust embedder is expected
/// to link. Matches the pin in the workspace root `Cargo.toml`
/// (`wasmtime-wasi = "47.0.2"`). Bump in lock-step; a mismatch here is
/// diagnostic-only — the resolver does not enforce it.
pub const WASMTIME_WASI_VERSION: &str = "47.0.2";

/// WASI 0.3 spec version the componentized `wasi-p3-*-cm` adapters
/// target. Vendored WIT lives under
/// `~/git/wasi-rs/wit/wasip3/`. Bump in lock-step with a wasi-rs
/// WIT refresh; diagnostic-only, resolver does not enforce.
pub const WASI_P3_SPEC_VERSION: &str = "0.3.0";

// ---------------------------------------------------------------------
// Subsystem metadata table
// ---------------------------------------------------------------------

/// One row of the subsystem table: a capability id plus the short
/// suffix used to build provider ids (`cli`, `filesystem`, …). The
/// short suffix is intentionally not derived from the capability id
/// because the capability strings are dotted (`wasi.clocks.monotonic`)
/// but provider ids must stay whitespace-and-dot-free-ish for log
/// legibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Subsystem {
    /// The capability id (one of [`caps`]).
    cap: &'static str,
    /// The short suffix used to build provider ids.
    short: &'static str,
    /// True iff the wasi-rs tree ships a componentized wasi-p2 crate
    /// implementing this subsystem today. If false, the
    /// `WasmosService` lane is skipped for this row per §"No fake
    /// success".
    portable_available: bool,
}

/// The subsystem table, in the same order as [`WASI_CAPS`].
///
/// The `portable_available` flag is a source citation, not a
/// preference:
///
/// * `wasi-p2-cli` — `~/git/wasi-rs/crates/wasi-p2-cli/`.
/// * `wasi-p2-filesystem` — `~/git/wasi-rs/crates/wasi-p2-filesystem/`
///   (README §"Repository layout" lists it as stubbed; the crate ships
///   with a real Cargo.toml and src/, so the row is emitted).
/// * `wasi-p2-clocks` — `~/git/wasi-rs/crates/wasi-p2-clocks/`
///   (covers both monotonic and wall in one crate).
/// * `wasi-p2-random` — `~/git/wasi-rs/crates/wasi-p2-random/`.
/// * `wasi-p2-sockets` — **absent**. Only `wasi-p3-sockets` exists.
///   `portable_available: false` here reflects that literal state.
///   The sockets capability is nonetheless satisfied under the
///   `Wasmtime` runtime hint via the `wasmos-native` `HostNative`
///   lane (see [`wasmos_native_wasip2_host_provider`]) — that
///   routes wasi:sockets@0.3.0 through the `wasi-p3-sockets-cm`
///   componentized adapter on wasmos's native `wasip2:host/
///   primitives` impl, closing the historical
///   `TODO(task-77.wasi-sockets)` from the WASI-0.3-native side.
/// * `wasi-p2-io` — `~/git/wasi-rs/crates/wasi-p2-io/`
///   (covers both `streams` and `poll` in one crate).
const SUBSYSTEMS: &[Subsystem] = &[
    Subsystem {
        cap: caps::CLI,
        short: "cli",
        portable_available: true,
    },
    Subsystem {
        cap: caps::FILESYSTEM,
        short: "filesystem",
        portable_available: true,
    },
    Subsystem {
        cap: caps::CLOCKS_MONOTONIC,
        short: "clocks-monotonic",
        portable_available: true,
    },
    Subsystem {
        cap: caps::CLOCKS_WALL,
        short: "clocks-wall",
        portable_available: true,
    },
    Subsystem {
        cap: caps::RANDOM,
        short: "random",
        portable_available: true,
    },
    Subsystem {
        cap: caps::SOCKETS,
        short: "sockets",
        portable_available: false,
    },
    Subsystem {
        cap: caps::IO_STREAMS,
        short: "io-streams",
        portable_available: true,
    },
    Subsystem {
        cap: caps::IO_POLL,
        short: "io-poll",
        portable_available: true,
    },
];

// ---------------------------------------------------------------------
// Requires vocabulary
// ---------------------------------------------------------------------

/// The `component-model` prerequisite for every `WasmosService`-lane
/// wasi-rs row. Each `wasi-p2-*` crate is a `cdylib` compiled to
/// `wasm32-unknown-unknown` and componentized; running it requires an
/// engine with Component Model support (the same capability
/// wasmos-cm-provider produces rows for).
pub const REQ_COMPONENT_MODEL: &str = "component-model";

/// The `wasi.io` prerequisite tag used by the WASI-http and by any
/// subsystem row that carries byte streams via `wasi:io`. Filesystem,
/// sockets, and stdio all sit on top.
pub const REQ_WASI_IO: &str = "wasi.io.streams";

/// The `engine.wasmtime` prerequisite for `wasmtime-wasi` rows —
/// mirrors the string `wasmos-cm-provider::native_cm_component_model_provider`
/// uses for its own native-CM row.
pub const REQ_ENGINE_WASMTIME: &str = "engine.wasmtime";

/// The `runtime.workerd` prerequisite for Cloudflare Workers rows.
/// Free-form runtime name matching the vocabulary
/// `wasmos-runtime-provider` uses in its `RuntimeSnapshot` docs
/// (`runtime_name: "workerd"`, see that crate's §"AdoptOnlyRuntimeProvider").
pub const REQ_RUNTIME_WORKERD: &str = "runtime.workerd";

/// The `runtime.browser` prerequisite for jco-shim rows. Symmetric
/// with `runtime.workerd`; matches `wasmos-runtime-provider` snapshot
/// vocabulary for a browser embedder (`runtime_name: "browser"`).
pub const REQ_RUNTIME_BROWSER: &str = "runtime.browser";

// ---------------------------------------------------------------------
// Provider builders — one per lane. Each takes the subsystem row and
// returns a Provider ready for registration.
// ---------------------------------------------------------------------

fn cap(id: &str) -> CapabilityId {
    CapabilityId::new(id).expect(
        "wasmos-wasi-provider: capability id must be a compile-time constant \
         satisfying CapabilityId::new (bug — check the caps module)",
    )
}

fn wasi_provider_id(prefix: &str, short: &str) -> ProviderId {
    let mut s = alloc::string::String::with_capacity(prefix.len() + 1 + short.len());
    s.push_str(prefix);
    s.push('-');
    s.push_str(short);
    ProviderId::new(s)
        .expect("wasmos-wasi-provider: prefix + short must combine to a valid ProviderId")
}

/// Compute the trust set for a subsystem row. Every WASI row is
/// [`TrustProperty::Ephemeral`] by default; filesystem *plus* the
/// `persistence` bit flips it to [`TrustProperty::Persistent`] because
/// on-disk state survives the boot.
fn trust_for(cap_id: &str, persistence: bool) -> ProviderTrust {
    if persistence && cap_id == caps::FILESYSTEM {
        ProviderTrust::only(TrustProperty::Persistent)
    } else {
        ProviderTrust::only(TrustProperty::Ephemeral)
    }
}

/// Build the wasi-rs portable [`Provider`] for one subsystem.
///
/// Returns `None` when the subsystem does not ship as a wasi-p2 crate
/// in the wasi-rs tree today (currently only `wasi.sockets` per the
/// subsystem-table doc).
///
/// # Panics
///
/// Only on static-vocabulary invariant violation — the constants in
/// [`caps`] and the id prefix consts satisfy [`ProviderId::new`] /
/// [`CapabilityId::new`] at compile time.
#[must_use]
pub fn wasi_rs_provider(cap_id: &str, persistence: bool) -> Option<Provider> {
    let row = SUBSYSTEMS.iter().find(|s| s.cap == cap_id)?;
    if !row.portable_available {
        return None;
    }
    let id = wasi_provider_id(WASI_RS_PROVIDER_PREFIX, row.short);
    Some(
        Provider::new(id, cap(row.cap), ProviderProvenance::WasmosService)
            .with_trust(trust_for(row.cap, persistence))
            .with_version(WASI_P2_SPEC_VERSION)
            .with_requires(cap(REQ_COMPONENT_MODEL))
            .with_configuration("lane", "wasi-rs")
            .with_configuration("spec", WASI_P2_SPEC_VERSION),
    )
}

/// Build the `wasmtime-wasi` host-native [`Provider`] for one subsystem.
///
/// Always emitted for any subsystem in [`SUBSYSTEMS`] — `wasmtime-wasi`
/// implements the full WASI 0.2 surface today (the workspace root's
/// `Cargo.toml` pins `wasmtime-wasi = "47.0.2"`, which ships all seven
/// entries above).
///
/// # Panics
///
/// Only on static-vocabulary invariant violation — see
/// [`wasi_rs_provider`].
#[must_use]
pub fn wasmtime_wasi_provider(cap_id: &str, persistence: bool) -> Option<Provider> {
    let row = SUBSYSTEMS.iter().find(|s| s.cap == cap_id)?;
    let id = wasi_provider_id(WASMTIME_WASI_PROVIDER_PREFIX, row.short);
    Some(
        Provider::new(id, cap(row.cap), ProviderProvenance::HostNative)
            .with_trust(trust_for(row.cap, persistence))
            .with_version(WASMTIME_WASI_VERSION)
            .with_requires(cap(REQ_ENGINE_WASMTIME))
            .with_configuration("lane", "wasmtime-wasi")
            .with_configuration("crate-version", WASMTIME_WASI_VERSION),
    )
}

/// Build the jco / browser-shim host-interface [`Provider`] for one
/// subsystem.
///
/// Emitted for every subsystem in [`SUBSYSTEMS`] — jco's WASI shim
/// covers the full 0.2 surface via `@bytecodealliance/preview2-shim`.
///
/// # Panics
///
/// Only on static-vocabulary invariant violation — see
/// [`wasi_rs_provider`].
#[must_use]
pub fn jco_shim_provider(cap_id: &str, persistence: bool) -> Option<Provider> {
    let row = SUBSYSTEMS.iter().find(|s| s.cap == cap_id)?;
    let id = wasi_provider_id(JCO_SHIM_PROVIDER_PREFIX, row.short);
    Some(
        Provider::new(id, cap(row.cap), ProviderProvenance::HostInterface)
            .with_trust(trust_for(row.cap, persistence))
            .with_version(WASI_P2_SPEC_VERSION)
            .with_requires(cap(REQ_RUNTIME_BROWSER))
            .with_configuration("lane", "jco-shim")
            .with_configuration("spec", WASI_P2_SPEC_VERSION),
    )
}

/// Build the Cloudflare Workers native [`Provider`] for one subsystem.
///
/// `workerd` does not implement the full WASI 0.2 surface — only the
/// subset that maps onto Workers primitives (clocks, random, io).
/// Filesystem and sockets are not emitted here.
/// `TODO(task-77.workerd-wasi-scope)`: revisit once workerd expands
/// its WASI compatibility beyond the current subset. Re-audited
/// 2026-07-27 against <https://github.com/cloudflare/workers-wasi>
/// and Cloudflare Workers WebAssembly docs: workers-wasi is still a
/// WASI Preview 1 (`wasi_snapshot_preview1`) shim with
/// `sock_recv` / `sock_send` / `sock_shutdown` returning `ENOSYS`
/// and filesystem limited to an ephemeral littlefs (preview 1 only);
/// workerd itself still exposes no native WASI 0.2 filesystem or
/// sockets interfaces, so the emitted subset is unchanged.
///
/// # Panics
///
/// Only on static-vocabulary invariant violation — see
/// [`wasi_rs_provider`].
#[must_use]
pub fn workerd_wasi_provider(cap_id: &str, persistence: bool) -> Option<Provider> {
    // Workerd's WASI implementation covers only the leaves the Workers
    // runtime already exposes natively: monotonic + wall time (via the
    // isolate clock), random (via crypto.getRandomValues), and the
    // wasi:io byte-stream ABI (mapped to Response bodies). Everything
    // else is deliberately excluded so we don't advertise a lane the
    // resolver could pick and then find bare.
    match cap_id {
        caps::CLOCKS_MONOTONIC
        | caps::CLOCKS_WALL
        | caps::RANDOM
        | caps::IO_STREAMS
        | caps::IO_POLL
        | caps::CLI => {}
        _ => return None,
    }
    let row = SUBSYSTEMS.iter().find(|s| s.cap == cap_id)?;
    let id = wasi_provider_id(WORKERD_PROVIDER_PREFIX, row.short);
    Some(
        Provider::new(id, cap(row.cap), ProviderProvenance::HostInterface)
            .with_trust(trust_for(row.cap, persistence))
            .with_requires(cap(REQ_RUNTIME_WORKERD))
            .with_configuration("lane", "workerd")
            .with_configuration("scope", "workerd-wasi-subset"),
    )
}

/// Build the wasmos-native [`Provider`] for one subsystem, backed
/// by a `wasi-p3-*-cm` componentized adapter running on wasmos's
/// native `wasip2:host/primitives` impl.
///
/// Emitted only for subsystems that have a landed `wasi-p3-*-cm`
/// adapter in the sibling wasi-rs repo AND for which the wasmos
/// native impl covers the imports. As of 2026-07-30 that's
/// clocks / random / filesystem / sockets — the four `-cm` adapters
/// that pass `wasip3_native_link.rs` smoke.
///
/// Same wasmtime engine requirement as `wasmtime-wasi`; distinct
/// provenance because the surface is WASI 0.3 rather than 0.2 and
/// the code path is the componentized adapter, not the built-in
/// `wasi:sockets` / `wasi:filesystem` etc. that `wasmtime-wasi`
/// exposes. Both lanes are eligible on the same host; the resolver
/// picks by whichever spec version the guest imports.
///
/// # Panics
///
/// Only on static-vocabulary invariant violation — see
/// [`wasi_rs_provider`].
#[must_use]
pub fn wasmos_native_wasip2_host_provider(cap_id: &str, persistence: bool) -> Option<Provider> {
    // The four subsystems whose -cm adapter passes wasip3_native_link
    // smoke on wasmtime AND whose imports the native wasip2:host
    // covers. cli isn't listed because wasi-p3-cli-cm's exports are
    // more shape-only in the smoke (see wasip3_smoke.rs); http-cm
    // also carries no expected_imports (self-contained).
    match cap_id {
        caps::CLOCKS_MONOTONIC
        | caps::CLOCKS_WALL
        | caps::RANDOM
        | caps::FILESYSTEM
        | caps::SOCKETS => {}
        _ => return None,
    }
    let row = SUBSYSTEMS.iter().find(|s| s.cap == cap_id)?;
    let id = wasi_provider_id(WASMOS_NATIVE_PROVIDER_PREFIX, row.short);
    Some(
        Provider::new(id, cap(row.cap), ProviderProvenance::HostNative)
            .with_trust(trust_for(row.cap, persistence))
            .with_version(WASI_P3_SPEC_VERSION)
            .with_requires(cap(REQ_ENGINE_WASMTIME))
            .with_requires(cap(REQ_COMPONENT_MODEL))
            .with_configuration("lane", "wasmos-native-wasip2-host")
            .with_configuration("spec", WASI_P3_SPEC_VERSION)
            .with_configuration("adapter", "wasi-p3-cm"),
    )
}

// ---------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------

/// Options for [`discover_wasi_providers`].
///
/// The current knobs:
///
/// * `persistence` — flip on when the filesystem row must claim
///   [`TrustProperty::Persistent`] (design §17 last paragraph: the
///   trust set drives which providers the resolver ranks first when a
///   policy demands a persistent backing store).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WasiDiscoveryOptions {
    /// Whether the surrounding embedder guarantees persistent
    /// filesystem storage for this boot.
    pub persistence: bool,
}

/// Enumerate every WASI provider that should be considered by the
/// resolver on this boot.
///
/// Ordering (all rows deterministic; the resolver's insertion-order
/// tie-break sees this exact sequence):
///
/// 1. wasi-rs portable rows for every subsystem that has a wasi-p2
///    crate (skips `wasi.sockets`).
/// 2. `wasmtime-wasi` rows for every subsystem, iff `hint` admits
///    wasmtime.
/// 3. `wasmos-native` rows for every subsystem covered by a landed
///    `wasi-p3-*-cm` adapter (clocks / random / filesystem /
///    sockets), iff `hint` admits wasmtime. These satisfy the WASI
///    0.3 surface via the componentized adapters + wasmos's native
///    `wasip2:host/primitives` impl.
/// 4. jco-shim rows for every subsystem, iff `hint` admits browser.
/// 5. `workerd` rows for the subset workerd exposes, iff `hint`
///    admits workerd.
///
/// `hint == Wasmtime` therefore returns lanes 1+2+3; `hint ==
/// Browser` returns lanes 1+4; `hint == Workerd` returns lanes 1+5.
/// Lane 1 is always present because a componentized wasi-p2 module
/// can run on any CM-capable engine; wasmtime happens to be one,
/// workerd is one via jco, and the browser is one via jco.
#[must_use]
pub fn discover_wasi_providers(hint: RuntimeHint, options: WasiDiscoveryOptions) -> Vec<Provider> {
    let mut out = Vec::new();
    for s in SUBSYSTEMS {
        if let Some(p) = wasi_rs_provider(s.cap, options.persistence) {
            out.push(p);
        }
    }
    if hint.admits_wasmtime_wasi() {
        for s in SUBSYSTEMS {
            if let Some(p) = wasmtime_wasi_provider(s.cap, options.persistence) {
                out.push(p);
            }
        }
        for s in SUBSYSTEMS {
            if let Some(p) = wasmos_native_wasip2_host_provider(s.cap, options.persistence) {
                out.push(p);
            }
        }
    }
    if hint.admits_jco_shim() {
        for s in SUBSYSTEMS {
            if let Some(p) = jco_shim_provider(s.cap, options.persistence) {
                out.push(p);
            }
        }
    }
    if hint.admits_workerd_native() {
        for s in SUBSYSTEMS {
            if let Some(p) = workerd_wasi_provider(s.cap, options.persistence) {
                out.push(p);
            }
        }
    }
    out
}

/// Convenience: run [`discover_wasi_providers`] and register every
/// row into the caller's [`wasmos_capability::ProviderRegistry`].
///
/// Returns the number of rows registered.
pub fn register_discovered(
    hint: RuntimeHint,
    options: WasiDiscoveryOptions,
    registry: &mut wasmos_capability::ProviderRegistry,
) -> usize {
    let rows = discover_wasi_providers(hint, options);
    let n = rows.len();
    for row in rows {
        registry.register(row);
    }
    n
}

/// All wasi-rs portable providers, in [`WASI_CAPS`] order. Emitted for
/// callers that only want the portable lane (e.g. a bootstrap phase
/// that runs before the runtime hint is known).
#[must_use]
pub fn wasi_rs_providers(options: WasiDiscoveryOptions) -> Vec<Provider> {
    let mut out = Vec::new();
    for s in SUBSYSTEMS {
        if let Some(p) = wasi_rs_provider(s.cap, options.persistence) {
            out.push(p);
        }
    }
    out
}

// ---------------------------------------------------------------------
// Compile-time floors — a shrinking cap set or subsystem table almost
// certainly means someone loosened the resolver's admission surface
// without meaning to.
// ---------------------------------------------------------------------

const _: () = {
    assert!(
        WASI_CAPS.len() >= 8,
        "WASI_CAPS lost an entry; WASI 0.2 has 8 subsystem capabilities in this crate's split",
    );
    assert!(
        SUBSYSTEMS.len() == WASI_CAPS.len(),
        "SUBSYSTEMS and WASI_CAPS drifted; keep them in lock-step",
    );
};

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;
    use wasmos_capability::ProviderRegistry;

    fn cid(s: &str) -> CapabilityId {
        CapabilityId::new(s).unwrap()
    }

    #[test]
    fn caps_vocabulary_is_grammar_valid() {
        for c in WASI_CAPS {
            assert!(
                CapabilityId::new(*c).is_ok(),
                "{c} rejected by CapabilityId"
            );
        }
    }

    #[test]
    fn subsystems_and_caps_lists_match() {
        let cap_set: Vec<&str> = WASI_CAPS.to_vec();
        let sub_set: Vec<&str> = SUBSYSTEMS.iter().map(|s| s.cap).collect();
        assert_eq!(cap_set, sub_set);
    }

    #[test]
    fn wasi_rs_row_skipped_for_sockets() {
        assert!(
            wasi_rs_provider(caps::SOCKETS, false).is_none(),
            "wasi-rs does not ship a p2-sockets crate; row must not appear",
        );
    }

    #[test]
    fn wasi_rs_row_shape_matches_documented_matrix() {
        let p = wasi_rs_provider(caps::FILESYSTEM, false).expect("filesystem portable row");
        assert_eq!(p.id.as_str(), "wasi-rs-filesystem");
        assert_eq!(p.capability.as_str(), caps::FILESYSTEM);
        assert_eq!(p.provenance, ProviderProvenance::WasmosService);
        assert_eq!(p.version.as_deref(), Some(WASI_P2_SPEC_VERSION));
        assert!(p.requires.iter().any(|c| c.as_str() == REQ_COMPONENT_MODEL));
        assert!(p.trust.contains(TrustProperty::Ephemeral));
        assert!(!p.trust.contains(TrustProperty::Persistent));
    }

    #[test]
    fn filesystem_gets_persistent_trust_only_with_flag() {
        let ephemeral = wasi_rs_provider(caps::FILESYSTEM, false).unwrap();
        let persistent = wasi_rs_provider(caps::FILESYSTEM, true).unwrap();
        assert!(ephemeral.trust.contains(TrustProperty::Ephemeral));
        assert!(!ephemeral.trust.contains(TrustProperty::Persistent));
        assert!(persistent.trust.contains(TrustProperty::Persistent));
        assert!(!persistent.trust.contains(TrustProperty::Ephemeral));
    }

    #[test]
    fn persistence_flag_does_not_flip_non_filesystem_rows() {
        let clocks = wasi_rs_provider(caps::CLOCKS_MONOTONIC, true).unwrap();
        assert!(clocks.trust.contains(TrustProperty::Ephemeral));
        assert!(!clocks.trust.contains(TrustProperty::Persistent));
    }

    #[test]
    fn wasmtime_wasi_row_shape() {
        let p = wasmtime_wasi_provider(caps::RANDOM, false).unwrap();
        assert_eq!(p.id.as_str(), "wasmtime-wasi-random");
        assert_eq!(p.provenance, ProviderProvenance::HostNative);
        assert!(p.requires.iter().any(|c| c.as_str() == REQ_ENGINE_WASMTIME));
        assert_eq!(p.version.as_deref(), Some(WASMTIME_WASI_VERSION));
    }

    #[test]
    fn jco_shim_row_shape() {
        let p = jco_shim_provider(caps::IO_STREAMS, false).unwrap();
        assert_eq!(p.id.as_str(), "jco-shim-io-streams");
        assert_eq!(p.provenance, ProviderProvenance::HostInterface);
        assert!(p.requires.iter().any(|c| c.as_str() == REQ_RUNTIME_BROWSER));
    }

    #[test]
    fn workerd_row_only_for_supported_subset() {
        // Supported.
        for c in [caps::CLOCKS_MONOTONIC, caps::RANDOM, caps::IO_STREAMS] {
            assert!(
                workerd_wasi_provider(c, false).is_some(),
                "workerd should cover {c}"
            );
        }
        // Not supported by workerd today.
        for c in [caps::FILESYSTEM, caps::SOCKETS] {
            assert!(
                workerd_wasi_provider(c, false).is_none(),
                "workerd must not claim {c} it doesn't back",
            );
        }
    }

    #[test]
    fn discovery_wasmtime_hint_returns_portable_plus_native() {
        let rows = discover_wasi_providers(RuntimeHint::Wasmtime, WasiDiscoveryOptions::default());
        // 7 portable (sockets skipped) + 8 wasmtime-wasi + 5
        // wasmos-native (2 clocks + random + filesystem + sockets)
        // = 20.
        assert_eq!(rows.len(), 7 + 8 + 5);
        assert!(rows
            .iter()
            .all(|r| !r.id.as_str().starts_with(JCO_SHIM_PROVIDER_PREFIX)));
        assert!(rows
            .iter()
            .all(|r| !r.id.as_str().starts_with(WORKERD_PROVIDER_PREFIX)));
        // wasmos-native rows land in the emitted set.
        assert!(
            rows.iter()
                .any(|r| r.id.as_str().starts_with(WASMOS_NATIVE_PROVIDER_PREFIX)),
            "wasmos-native lane must appear under Wasmtime hint"
        );
    }

    #[test]
    fn discovery_browser_hint_returns_portable_plus_jco() {
        let rows = discover_wasi_providers(RuntimeHint::Browser, WasiDiscoveryOptions::default());
        assert_eq!(rows.len(), 7 + 8);
        assert!(rows
            .iter()
            .all(|r| !r.id.as_str().starts_with(WASMTIME_WASI_PROVIDER_PREFIX)));
        assert!(rows
            .iter()
            .all(|r| !r.id.as_str().starts_with(WORKERD_PROVIDER_PREFIX)));
    }

    #[test]
    fn discovery_workerd_hint_returns_portable_plus_workerd_subset() {
        let rows = discover_wasi_providers(RuntimeHint::Workerd, WasiDiscoveryOptions::default());
        // 7 portable + 6 workerd (cli + 2 clocks + random + 2 io) = 13.
        assert_eq!(rows.len(), 7 + 6);
        assert!(rows
            .iter()
            .all(|r| !r.id.as_str().starts_with(WASMTIME_WASI_PROVIDER_PREFIX)));
        assert!(rows
            .iter()
            .all(|r| !r.id.as_str().starts_with(JCO_SHIM_PROVIDER_PREFIX)));
    }

    #[test]
    fn discovery_is_deterministic() {
        let a = discover_wasi_providers(RuntimeHint::Wasmtime, WasiDiscoveryOptions::default());
        let b = discover_wasi_providers(RuntimeHint::Wasmtime, WasiDiscoveryOptions::default());
        assert_eq!(a, b);
    }

    #[test]
    fn discovery_insertion_order_puts_wasi_rs_first_within_capability() {
        // For a capability that has both a wasi-rs and a wasmtime-wasi
        // row (e.g. filesystem), the portable row lands first so the
        // resolver's tie-break picks it as the deterministic default
        // when no policy differentiates.
        let rows = discover_wasi_providers(RuntimeHint::Wasmtime, WasiDiscoveryOptions::default());
        let mut reg = ProviderRegistry::new();
        for r in rows {
            reg.register(r);
        }
        let fs = reg.providers_for(&cid(caps::FILESYSTEM));
        assert!(fs.len() >= 2);
        assert_eq!(fs[0].provenance, ProviderProvenance::WasmosService);
        assert_eq!(fs[1].provenance, ProviderProvenance::HostNative);
    }

    #[test]
    fn register_discovered_returns_row_count() {
        let mut reg = ProviderRegistry::new();
        let n = register_discovered(
            RuntimeHint::Wasmtime,
            WasiDiscoveryOptions::default(),
            &mut reg,
        );
        assert_eq!(n, 7 + 8 + 5);
        // Every subsystem has *some* provider under it.
        for c in WASI_CAPS {
            if *c == caps::SOCKETS {
                // Sockets: no portable row, but wasmtime-wasi AND
                // wasmos-native both cover it.
                assert!(reg.has_provider_for(&cid(c)));
            } else {
                assert!(
                    reg.has_provider_for(&cid(c)),
                    "no provider registered for {c}"
                );
            }
        }
    }

    #[test]
    fn wasmos_native_covers_sockets_and_the_other_landed_p3_cm_subsystems() {
        // Explicit citation for the wasi-p3 native lane. Any change
        // to which subsystems the wasmos-native path covers should
        // be a deliberate edit to this list.
        for c in [
            caps::CLOCKS_MONOTONIC,
            caps::CLOCKS_WALL,
            caps::RANDOM,
            caps::FILESYSTEM,
            caps::SOCKETS,
        ] {
            let p = wasmos_native_wasip2_host_provider(c, false)
                .unwrap_or_else(|| panic!("wasmos-native must cover {c}"));
            assert_eq!(p.provenance, ProviderProvenance::HostNative);
            assert_eq!(p.version.as_deref(), Some(WASI_P3_SPEC_VERSION));
        }
        // Not covered by the wasmos-native lane today: cli
        // (wasi-p3-cli-cm's smoke is shape-only, no expected imports);
        // io.streams / io.poll (bundled inside the other adapters,
        // not standalone -cm crates).
        for c in [caps::CLI, caps::IO_STREAMS, caps::IO_POLL] {
            assert!(
                wasmos_native_wasip2_host_provider(c, false).is_none(),
                "wasmos-native must not claim {c} it does not back with a landed -cm",
            );
        }
    }

    #[test]
    fn provider_id_prefixes_are_stable() {
        // A rename here means every consumer of these constants (log
        // lines, resolver policy files, docs) has to move in lock-step.
        // Freezing the strings in the test catches accidental drift.
        assert_eq!(WASI_RS_PROVIDER_PREFIX, "wasi-rs");
        assert_eq!(WASMTIME_WASI_PROVIDER_PREFIX, "wasmtime-wasi");
        assert_eq!(JCO_SHIM_PROVIDER_PREFIX, "jco-shim");
        assert_eq!(WORKERD_PROVIDER_PREFIX, "workerd");
    }

    #[test]
    fn wasi_rs_providers_helper_returns_seven_rows() {
        let rows = wasi_rs_providers(WasiDiscoveryOptions::default());
        // 8 subsystems, sockets skipped → 7 rows.
        assert_eq!(rows.len(), 7);
        assert!(rows
            .iter()
            .all(|r| r.provenance == ProviderProvenance::WasmosService));
    }

    #[test]
    fn all_rows_carry_lane_configuration_key() {
        // The `lane` config tag lets the bootstrap log render provider
        // rows in a two-column view without re-parsing the id.
        let rows = discover_wasi_providers(RuntimeHint::Wasmtime, WasiDiscoveryOptions::default());
        for r in &rows {
            assert!(
                r.configuration.get("lane").map(String::as_str).is_some(),
                "row {} missing `lane` configuration key",
                r.id,
            );
        }
    }

    #[test]
    fn runtime_hint_predicates_are_mutually_exclusive() {
        // A hint admits exactly one of {wasmtime-wasi, jco-shim,
        // workerd-native}. Prevents accidentally emitting the same
        // subsystem under two host-facing lanes.
        for h in [
            RuntimeHint::Wasmtime,
            RuntimeHint::Browser,
            RuntimeHint::Workerd,
        ] {
            let count = usize::from(h.admits_wasmtime_wasi())
                + usize::from(h.admits_jco_shim())
                + usize::from(h.admits_workerd_native());
            assert_eq!(
                count, 1,
                "hint {h:?} admits {count} host lanes; expected exactly 1"
            );
        }
    }

    #[test]
    fn caps_constants_string_content_pinned() {
        // Provider-id log lines and downstream policy files reference
        // these strings verbatim; freeze them here so a rename is a
        // conscious diff-review moment.
        assert_eq!(caps::CLI, "wasi.cli");
        assert_eq!(caps::FILESYSTEM, "wasi.filesystem");
        assert_eq!(caps::CLOCKS_MONOTONIC, "wasi.clocks.monotonic");
        assert_eq!(caps::CLOCKS_WALL, "wasi.clocks.wall");
        assert_eq!(caps::RANDOM, "wasi.random");
        assert_eq!(caps::SOCKETS, "wasi.sockets");
        assert_eq!(caps::IO_STREAMS, "wasi.io.streams");
        assert_eq!(caps::IO_POLL, "wasi.io.poll");
    }

    #[test]
    fn wasi_rs_provider_id_is_prefix_short_form() {
        // Freeze the composition rule so consumers who match on
        // ProviderId prefixes have a stable substring guarantee.
        let p = wasi_rs_provider(caps::CLI, false).unwrap();
        assert_eq!(p.id.as_str(), "wasi-rs-cli");
        assert_eq!(ProviderId::new("wasi-rs-cli").unwrap(), p.id);
    }
}
