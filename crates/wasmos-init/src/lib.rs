//! `wasmos-init` — Phase 1 of the `WasmOS` bootstrap subsystem.
//!
//! ADR-0006 authorizes this crate as the core WebAssembly module that
//! turns "a host willing to load wasm and supply the minimal bootstrap
//! ABI" into "a running `WasmOS`." Its public shape is intentionally
//! narrow:
//!
//! ```c
//! u32 init(u32 config_ptr, u32 config_len);
//! ```
//!
//! The core invariant (design §34) is that everything above the
//! bootstrap floor must be discovered, verified, provisioned,
//! synthesized, or rejected explicitly. This crate encodes that as an
//! explicit state machine (design §25) that walks the config through
//! probing → planning → validating → foundation → instantiating →
//! handoff → running, with structured failure at every step.
//!
//! ## Phase 1 scope
//!
//! Phase 1 lands the skeleton — state machine, config decode, structured
//! error, integration with Phase 2 (`FeatureCreature` via
//! [`wasmos_machine`]), Phase 3 (bootstrap log via
//! [`wasmos_bootstrap_log`]), and Phase 4 (capability model via
//! [`wasmos_capability`]).
//!
//! Meaningful composition — resolver (Phase 5), graph representation
//! (Phase 6), security providers (Phase 7), `WasmCM` selection (Phase 8),
//! control-plane handoff (Phase 9), WIT introspection (Phase 10) —
//! lands in subsequent phases. This module gives them all a coherent
//! shape to slot into.
//!
//! ## ADR-014 §10 Phase-8 promotion (2026-07-28 follow-up)
//!
//! Behind the opt-in `cm-selector` Cargo feature, `run_bootstrap`
//! invokes `wasmcm-selector` at the INSTANTIATING slot and publishes
//! the result on the new [`BootResult::cm_selection`] and
//! [`BootResult::cm_info`] fields. This makes the ADR-014 selection
//! result a first-class piece of the single bootstrap entry point —
//! callers no longer need the Phase-8-only
//! `wasmos_cm_selector::run_bootstrap_with_cm` variant. The old
//! wrapper is retained as a deprecated compatibility shim for one
//! release cycle. Default builds (feature off) still satisfy the
//! Phase-1 invariant "wasmos-init MUST NOT depend on the Component
//! Model" — the field is compile-time absent and no wasm-cm dep is
//! pulled.
//!
//! ## Phase-9 handoff wiring (`handoff` feature)
//!
//! Behind the opt-in `handoff` Cargo feature (orthogonal to
//! `cm-selector`), `run_bootstrap` closes the HANDOFF slot by invoking
//! [`wasmos_handoff::perform_handoff`] with a
//! [`wasmos_handoff::StubOrchestrator`] default. The outcome is
//! captured on the new [`BootResult::handoff_report`] field; a
//! [`wasmos_handoff::HandoffError`] aborts the state machine with
//! `phase = Handoff` / `cause = HandoffFailure` (design §26). Callers
//! who want a real orchestrator use the additive
//! [`run_bootstrap_with_orchestrator`] entry — a superset of
//! `run_bootstrap` that accepts `&mut O: ControlPlaneOrchestrator`.
//! When both `cm-selector` and `handoff` are on, the Phase-8 selection
//! (`CmProviderInfo`) is projected into
//! [`wasmos_handoff::CmProviderSummary`] and attached to
//! [`wasmos_handoff::HandoffContext::cm_provider`] so the orchestrator
//! can verify the running CM provider matches its expectations.

#![cfg_attr(target_arch = "wasm32", no_std)]
#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
// no_std bump allocator: unsafe impl Sync + GlobalAlloc, reset_bump_heap,
// PostBootCell interior mutability. See workspace Cargo.toml
// [workspace.lints.rust] block.
#![allow(unsafe_code)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use wasmos_bootstrap_log::BootstrapLog;
use wasmos_capability::{CapabilityId, ProviderRegistry, Requirement};
use wasmos_graph::ResolvedGraph;
use wasmos_machine::{MachineGraph, ProbeSource};

// -- init_msg! --------------------------------------------------------------
//
// Build an `impl Into<String>` for an `InitError::explanation`, formatting
// dynamic content on host targets and dropping it on wasm32.
//
// The wasm32 `init` export (below) only ever calls `e.status_code()` — the
// explanation string is constructed and immediately dropped. Constructing
// it via `alloc::format!` on wasm32 drags the core::fmt machinery
// (`fmt::write`, `<Formatter>::pad_integral`, `<Formatter>::pad`, plus
// the `Display` implementations that formatter calls transitively) into
// the linked module — ~2 KiB of code before this shim.
//
// On host targets — the ones every test in this module exercises, and the
// one downstream tooling reads the structured error from — the macro
// falls through to `alloc::format!` verbatim, so `InitError::explanation`
// keeps its human-readable rendering.
//
// The wasm32 arm keeps a fixed human-readable fallback (no `{…}` sigils
// leaking into the binary as data), sacrifices dynamic content, and drops
// any typed args used for formatting. Not soundness: the structured
// `phase` / `cause` / `subsystem` fields and the numeric status code are
// unchanged.
//
// Shape: `init_msg!("wasm32 fallback", "host-fmt template")`. Format
// template must reference captured identifiers directly (`{name}`) —
// positional args aren't accepted, matching the "no external args"
// contract clippy enforces on the host arm.
#[cfg(target_arch = "wasm32")]
macro_rules! init_msg {
    ($fallback:literal, $fmt:literal $(,)?) => {
        $fallback
    };
}
#[cfg(not(target_arch = "wasm32"))]
macro_rules! init_msg {
    ($fallback:literal, $fmt:literal $(,)?) => {
        alloc::format!($fmt)
    };
}

// ADR-014 §10 Phase-8 follow-up (2026-07-28): re-export the
// selector-side types so `BootResult.cm_selection` / `.cm_info` have
// documented shapes without callers having to reach across the
// workspace boundary. Both are `no_std`-clean and gated by the
// `cm-selector` feature (see Cargo.toml).
#[cfg(feature = "cm-selector")]
pub use wasmcm_runtime_api::ProviderInfo as CmProviderInfo;
#[cfg(feature = "cm-selector")]
pub use wasmcm_selector::{SelectionConfig, SelectionError, SelectionMode, SelectionResult};

// Phase-9 handoff re-exports. Gated on `handoff` so a default build
// stays wasmos-handoff-free (the crate itself is `no_std` — the gate
// exists to preserve the Phase-1 "no CM dep" invariant on the outer
// crate, and to make handoff opt-in behavior explicit at the call site).
#[cfg(feature = "handoff")]
pub use wasmos_handoff::{
    CmProviderKind, CmProviderSummary, ControlPlaneOrchestrator, HandoffContext, HandoffError,
    StubOrchestrator,
};

// Phase 5 resolver — host-only (see Cargo.toml target-cfg). On wasm32
// `run_bootstrap` skips the resolver step and returns an empty
// `ResolvedGraph` because there is no host-side `ProviderRegistry` to
// resolve against inside the guest module.
#[cfg(not(target_arch = "wasm32"))]
use wasmos_resolver::system::{ResolveInitError, ResolveInitErrorCause, SystemResolver};

// wasm32 cdylib needs a panic handler + a global allocator. On host
// targets Rust's std handler + allocator apply automatically. On
// wasm32 we ship a tiny hand-rolled bump allocator so Phase 1 stays
// dependency-clean; a real deployment can swap `#[global_allocator]`
// for dlmalloc/lol_alloc later.
#[cfg(target_arch = "wasm32")]
mod wasm32_env {
    use core::alloc::{GlobalAlloc, Layout};
    use core::cell::UnsafeCell;

    #[panic_handler]
    fn panic(_info: &core::panic::PanicInfo) -> ! {
        core::arch::wasm32::unreachable()
    }

    const HEAP_SIZE: usize = 256 * 1024; // 256 KiB — comfortable for Phase-1 bootstrap.

    #[repr(align(16))]
    struct Heap(UnsafeCell<[u8; HEAP_SIZE]>);
    // Bootstrap is single-threaded per §2 of ADR-0006.
    unsafe impl Sync for Heap {}

    static HEAP: Heap = Heap(UnsafeCell::new([0u8; HEAP_SIZE]));
    static mut OFFSET: usize = 0;

    struct BumpAlloc;

    unsafe impl GlobalAlloc for BumpAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let base = HEAP.0.get() as *mut u8;
            let start = OFFSET;
            let aligned = (start + layout.align() - 1) & !(layout.align() - 1);
            let end = aligned + layout.size();
            if end > HEAP_SIZE {
                return core::ptr::null_mut();
            }
            OFFSET = end;
            base.add(aligned)
        }

        unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {
            // Bump allocator: bootstrap runs to completion or aborts;
            // memory is reclaimed by exiting the guest.
        }
    }

    #[global_allocator]
    static ALLOCATOR: BumpAlloc = BumpAlloc;

    /// Rewind the bump allocator to a clean state and zero the region it
    /// handed out. Called at the end of `wizer_initialize` so Wizer's
    /// linear-memory snapshot doesn't ship the transient bootstrap
    /// allocations as new data segments. The zero-fill matters because
    /// Wizer records the post-init memory image byte-for-byte; zeroed
    /// pages compress into wasm's "elide the zero data" shape that
    /// wasm-opt (post-wizer pass) collapses out. See
    /// `docs/design/wasmos-delivery.md` §12.4.2 for the size-budget
    /// rationale.
    ///
    /// # Safety
    ///
    /// Caller must ensure no live references point into the region
    /// `HEAP[..OFFSET]` — i.e. every value allocated on the bump heap
    /// since the last reset has been dropped. The `POST_BOOT` cell is
    /// deliberately kept out of the bump heap (it lives in the module's
    /// data section) so it survives this reset unharmed.
    #[cfg(feature = "wizer")]
    pub unsafe fn reset_bump_heap() {
        let used = OFFSET;
        if used > 0 {
            let base = HEAP.0.get().cast::<u8>();
            core::ptr::write_bytes(base, 0, used);
        }
        OFFSET = 0;
    }
}

// ---------------------------------------------------------------------
// POST_BOOT — Wizer-facing static cache (wasm32-only)
// ---------------------------------------------------------------------
//
// Rationale (docs/design/wasmos-delivery.md §12.4.2): `run_bootstrap`
// used to drop all state at return, so a Wizer-frozen linear memory
// image had no observable effect at runtime — the second `init` call
// re-did every allocation. `POST_BOOT` breaks that: `wizer_initialize`
// runs the state machine on a canned config, stores
// `(canned_bytes, status_code)` in a `'static` cell, and resets the
// bump heap. The resulting linear-memory snapshot carries only
// `POST_BOOT`'s tiny footprint plus a mostly-zero bump heap that
// wasm-opt collapses. At runtime, `init(ptr, len)` compares its
// caller-supplied config bytes against the cell: identical bytes hit
// the cache and return the frozen status without touching the state
// machine.
//
// Config equality (`option (a)` from the refactor plan) is the safe
// choice for Phase 1. Design §12.2 warns that resolver output depends
// on the target machine, so any cache that ignored config differences
// would risk silently returning a status derived from the build-time
// canned inputs when the runtime caller wanted something else.
#[cfg(target_arch = "wasm32")]
mod post_boot {
    use core::cell::UnsafeCell;
    use core::sync::atomic::{AtomicU32, Ordering};

    /// Upper bound on the cached config payload. Sized to comfortably
    /// hold the canned 12-byte "magic + version + zero fields" frame
    /// plus any reasonable Phase-1 runtime config. Configs bigger than
    /// this refuse to cache (the miss path re-runs bootstrap every
    /// call, matching pre-refactor behavior); we accept that trade to
    /// keep `POST_BOOT`'s static footprint bounded and inline (no heap
    /// references that would break the `reset_bump_heap` invariant).
    pub const CACHE_CAP: usize = 128;

    /// Sentinel for `state`: cell is empty.
    const STATE_EMPTY: u8 = 0;
    /// Sentinel for `state`: cell holds a valid (config, status) pair.
    const STATE_OCCUPIED: u8 = 1;

    struct Entry {
        state: u8,
        config_len: u16,
        status: u32,
        config_buf: [u8; CACHE_CAP],
    }

    /// Cache cell for the boot outcome. Not thread-safe (bootstrap is
    /// single-threaded per ADR-0006 §2 — the same invariant the bump
    /// allocator relies on above), so the `Sync` impl is trivial.
    pub struct PostBootCell {
        inner: UnsafeCell<Entry>,
    }

    unsafe impl Sync for PostBootCell {}

    pub static POST_BOOT: PostBootCell = PostBootCell {
        inner: UnsafeCell::new(Entry {
            state: STATE_EMPTY,
            config_len: 0,
            status: 0,
            config_buf: [0u8; CACHE_CAP],
        }),
    };

    /// Total `init()` calls served from the cache since Wizer's
    /// snapshot. Instrumentation for the runtime-win observation
    /// documented in §12.4.2; exposed via the `__wasmos_init_post_boot_hits`
    /// debug export (feature-gated on `wizer`).
    pub static HIT_COUNT: AtomicU32 = AtomicU32::new(0);

    impl PostBootCell {
        /// Store `(config, status)` in the cell. Overwrites any
        /// existing entry. Refuses configs larger than `CACHE_CAP` —
        /// the caller then treats the store as a no-op (miss path
        /// continues to re-run bootstrap on every call for that
        /// config).
        pub fn store(&self, config: &[u8], status: u32) {
            if config.len() > CACHE_CAP {
                return;
            }
            // Safety: single-threaded (ADR-0006 §2).
            let entry = unsafe { &mut *self.inner.get() };
            entry.status = status;
            // `config.len() <= CACHE_CAP == 128 < u16::MAX`, so the
            // cast cannot truncate.
            entry.config_len = u16::try_from(config.len()).unwrap_or(u16::MAX);
            entry.config_buf[..config.len()].copy_from_slice(config);
            // Publish last: readers see either the previous entry or
            // the fully-written new one, never a half-written mix.
            entry.state = STATE_OCCUPIED;
        }

        /// If the cell is occupied and its config bytes match, return
        /// the cached status. `None` for a miss (empty cell or config
        /// mismatch); the caller then runs bootstrap.
        pub fn lookup(&self, config: &[u8]) -> Option<u32> {
            // Safety: single-threaded (ADR-0006 §2).
            let entry = unsafe { &*self.inner.get() };
            if entry.state != STATE_OCCUPIED {
                return None;
            }
            let cached = &entry.config_buf[..entry.config_len as usize];
            if cached == config {
                HIT_COUNT.fetch_add(1, Ordering::Relaxed);
                Some(entry.status)
            } else {
                None
            }
        }
    }
}

// ---------------------------------------------------------------------
// InitState — bootstrap state machine (design §25)
// ---------------------------------------------------------------------

/// The bootstrap state machine per design §25. Every substantive step
/// transitions through here so failure can be reported with a specific
/// phase (design §26).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitState {
    /// Before `init` is called.
    Uninitialized,
    /// `FeatureCreature` probing the machine.
    Probing,
    /// Resolver planning the resolved graph.
    Planning,
    /// Resolver validating the plan against policy.
    Validating,
    /// Foundational services (log, audit, trust) coming up.
    Foundation,
    /// Selected providers instantiating.
    Instantiating,
    /// Control-plane handoff in progress.
    Handoff,
    /// Bootstrap complete; system is live.
    Running,
    /// Terminal failure.
    Failed,
}

impl fmt::Display for InitState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Uninitialized => "UNINITIALIZED",
            Self::Probing => "PROBING",
            Self::Planning => "PLANNING",
            Self::Validating => "VALIDATING",
            Self::Foundation => "FOUNDATION",
            Self::Instantiating => "INSTANTIATING",
            Self::Handoff => "HANDOFF",
            Self::Running => "RUNNING",
            Self::Failed => "FAILED",
        })
    }
}

// ---------------------------------------------------------------------
// InitError — structured init diagnostics (design §26)
// ---------------------------------------------------------------------

/// The design §26 shape: `phase`, `subsystem`, `requirement`,
/// `provider`, `cause`, `explanation`.
///
/// The status code returned by the exported `init` entry maps into
/// [`InitError::status_code`] one-to-one; the full structured record
/// stays in the bootstrap log and is retrievable by host tooling via
/// the Phase-10 introspection API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitError {
    /// Which bootstrap phase failed.
    pub phase: InitState,
    /// Optional narrower subsystem (`component-model`, `TPM`, …).
    pub subsystem: Option<String>,
    /// Optional requirement that could not be satisfied.
    pub requirement: Option<String>,
    /// Optional provider identifier the failure attaches to.
    pub provider: Option<String>,
    /// Categorical cause. See [`InitErrorCause`].
    pub cause: InitErrorCause,
    /// Human-readable explanation. Never omitted.
    pub explanation: String,
}

/// Categorical cause of init failure. The status code returned to the
/// host is derived from this. Kept intentionally small — every real
/// failure should map to one of these plus a specific `explanation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitErrorCause {
    /// Config bytes could not be decoded.
    ConfigDecode,
    /// `FeatureCreature` probing failed.
    ProbeFailure,
    /// Resolver could not satisfy a required capability.
    UnsatisfiedRequirement,
    /// Provider selection was blocked by policy.
    PolicyForbidden,
    /// A provider selected by the resolver failed to instantiate.
    ProviderInstantiationFailure,
    /// Control-plane handoff failed.
    HandoffFailure,
    /// Anything else. Prefer a specific variant when possible.
    Other,
}

impl InitErrorCause {
    /// Non-zero status code returned by the `init` entry. `0` is
    /// reserved for success.
    #[must_use]
    pub const fn status_code(self) -> u32 {
        match self {
            Self::ConfigDecode => 1,
            Self::ProbeFailure => 2,
            Self::UnsatisfiedRequirement => 3,
            Self::PolicyForbidden => 4,
            Self::ProviderInstantiationFailure => 5,
            Self::HandoffFailure => 6,
            Self::Other => 255,
        }
    }
}

impl InitError {
    /// Convenience constructor when only phase + cause + explanation
    /// are meaningful.
    #[must_use]
    pub fn new(phase: InitState, cause: InitErrorCause, explanation: impl Into<String>) -> Self {
        Self {
            phase,
            subsystem: None,
            requirement: None,
            provider: None,
            cause,
            explanation: explanation.into(),
        }
    }

    /// Chainable subsystem setter.
    #[must_use]
    pub fn with_subsystem(mut self, subsystem: impl Into<String>) -> Self {
        self.subsystem = Some(subsystem.into());
        self
    }

    /// Chainable requirement setter.
    #[must_use]
    pub fn with_requirement(mut self, requirement: impl Into<String>) -> Self {
        self.requirement = Some(requirement.into());
        self
    }

    /// Chainable provider setter.
    #[must_use]
    pub fn with_provider(mut self, provider: impl Into<String>) -> Self {
        self.provider = Some(provider.into());
        self
    }

    /// Non-zero status code returned by the `init` entry.
    #[must_use]
    pub fn status_code(&self) -> u32 {
        self.cause.status_code()
    }
}

impl fmt::Display for InitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "init failed at {} ({:?}): {}", self.phase, self.cause, self.explanation)?;
        if let Some(sub) = &self.subsystem {
            write!(f, " [subsystem={sub}]")?;
        }
        if let Some(req) = &self.requirement {
            write!(f, " [requirement={req}]")?;
        }
        if let Some(prov) = &self.provider {
            write!(f, " [provider={prov}]")?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------
// InitConfig — design §6.3
// ---------------------------------------------------------------------

/// The high-level shape from design §6.3 — desired state and policy.
/// Every field is an `Option` so callers only populate what they mean
/// to constrain; unset fields are resolver defaults.
///
/// The serialization format is deliberately not fixed by Phase 1. The
/// core-Wasm `init` entry takes a `(ptr, len)` byte frame; Phase 1
/// decodes a minimal TLV envelope carrying an `InitConfig` that later
/// phases can extend without ABI churn (see [`decode_config`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InitConfig {
    /// Desired runtime characteristics — memory limits, engine flags,
    /// provisioning intent. See design §4 (adopt vs provision modes).
    pub runtime: Option<RuntimeIntent>,
    /// Desired system: the capabilities the operator asked for.
    pub desired_system: Vec<Requirement>,
    /// Security / policy DSL. Free-form for Phase 1.
    pub security_policy: Vec<(String, String)>,
    /// Module load policy (signature enforcement, allowlist, …).
    pub module_policy: Vec<(String, String)>,
    /// Logging preferences.
    pub logging: Vec<(String, String)>,
    /// Audit preferences.
    pub audit: Vec<(String, String)>,
    /// Storage preferences.
    pub storage: Vec<(String, String)>,
    /// Networking preferences.
    pub networking: Vec<(String, String)>,
    /// Control-plane component identifier (Phase 9 consumer).
    pub control_plane: Option<String>,
}

/// Runtime intent as expressed in config. The distinction between
/// "want X" (here) and "have X" ([`BootstrapCapabilities`]) is design
/// §5's core clarity: they are three concepts (Wants, Capabilities,
/// Provisionability) and must not be conflated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeIntent {
    /// Which runtime provider the operator wants (Wasmtime, WAMR, …).
    pub provider: Option<String>,
    /// Feature flags the operator wants enabled (design §5 Wants).
    pub features_wanted: Vec<String>,
    /// Whether the runtime is adoptable-only (design §4.1) or the
    /// launcher can influence its creation (§4.2). Adopt mode = false;
    /// provision mode = true.
    pub allow_provisioning: bool,
}

// ---------------------------------------------------------------------
// Minimal TLV wire format for InitConfig
// ---------------------------------------------------------------------

// The wire format is intentionally the simplest thing that lets Phase
// 1 round-trip a config. The invariant is: it must not tie Phase 1 to
// any external serde dependency, must be legible in a hex dump, and
// must be extensible without breaking earlier consumers.
//
// Frame:
//   [u32 magic = 0x494E4954 "INIT"] [u32 version = 1] [u32 field_count]
//   { u32 field_id | u32 payload_len | payload_len bytes } × field_count
//
// Field ids used in Phase 1:
//   0x0100  runtime.provider           (utf-8)
//   0x0101  runtime.features_wanted    (utf-8, comma-separated)
//   0x0102  runtime.allow_provisioning (u8: 0/1)
//   0x0200  desired_system.required    (utf-8, comma-separated)
//   0x0201  desired_system.preferred   (utf-8, comma-separated)
//   0x0202  desired_system.optional    (utf-8, comma-separated)
//   0x0203  desired_system.forbidden   (utf-8, comma-separated)
//   0x0900  control_plane              (utf-8)
//
// Unknown field ids are silently skipped so future extensions don't
// break older decoders. Kept small because Phase 1 has a modest
// audience; a real serde format lands when the Component-Model
// introspection surface arrives in Phase 10.

const CONFIG_MAGIC: u32 = 0x4954_494E; // little-endian "INIT"
const CONFIG_VERSION: u32 = 1;

/// Decode an `InitConfig` from the Phase-1 TLV wire format.
///
/// # Errors
///
/// Returns [`InitError`] with `cause = ConfigDecode` on any parse
/// failure. The `explanation` names the offset and reason.
pub fn decode_config(bytes: &[u8]) -> Result<InitConfig, InitError> {
    let mut cur = 0usize;
    let magic = read_u32(bytes, &mut cur, "magic")?;
    if magic != CONFIG_MAGIC {
        return Err(config_decode_err("wrong magic (want 'INIT')"));
    }
    let version = read_u32(bytes, &mut cur, "version")?;
    if version != CONFIG_VERSION {
        return Err(config_decode_err("unsupported config version"));
    }
    let field_count = read_u32(bytes, &mut cur, "field_count")?;
    let mut cfg = InitConfig::default();
    for _ in 0..field_count {
        let field_id = read_u32(bytes, &mut cur, "field_id")?;
        let payload_len = read_u32(bytes, &mut cur, "payload_len")? as usize;
        if cur + payload_len > bytes.len() {
            return Err(config_decode_err("payload extends past buffer"));
        }
        let payload = &bytes[cur..cur + payload_len];
        cur += payload_len;
        apply_field(&mut cfg, field_id, payload)?;
    }
    Ok(cfg)
}

fn apply_field(cfg: &mut InitConfig, field_id: u32, payload: &[u8]) -> Result<(), InitError> {
    use wasmos_capability::RequirementClass;

    match field_id {
        0x0100 => {
            cfg.runtime.get_or_insert(RuntimeIntent::default()).provider =
                Some(read_utf8(payload, "runtime.provider")?);
        }
        0x0101 => {
            let s = read_utf8(payload, "runtime.features_wanted")?;
            let rt = cfg.runtime.get_or_insert(RuntimeIntent::default());
            for part in s.split(',').filter(|p| !p.is_empty()) {
                rt.features_wanted.push(String::from(part));
            }
        }
        0x0102 => {
            if payload.len() != 1 {
                return Err(config_decode_err("runtime.allow_provisioning must be 1 byte"));
            }
            cfg.runtime.get_or_insert(RuntimeIntent::default()).allow_provisioning = payload[0] != 0;
        }
        0x0200..=0x0203 => {
            let class = match field_id {
                0x0200 => RequirementClass::Required,
                0x0201 => RequirementClass::Preferred,
                0x0202 => RequirementClass::Optional,
                _ => RequirementClass::Forbidden,
            };
            let s = read_utf8(payload, "desired_system")?;
            for part in s.split(',').filter(|p| !p.is_empty()) {
                let cap = CapabilityId::new(part).map_err(|e| {
                    config_decode_err(init_msg!(
                        "invalid capability id",
                        "invalid capability id '{part}': {e:?}",
                    ))
                })?;
                cfg.desired_system.push(Requirement {
                    capability: cap,
                    class,
                    policy: alloc::collections::BTreeMap::new(),
                });
            }
        }
        0x0900 => {
            cfg.control_plane = Some(read_utf8(payload, "control_plane")?);
        }
        _ => {
            // Unknown field — silently ignore for forward compat.
        }
    }
    Ok(())
}

fn read_u32(bytes: &[u8], cur: &mut usize, what: &'static str) -> Result<u32, InitError> {
    if *cur + 4 > bytes.len() {
        return Err(config_decode_err(init_msg!(
            "short read",
            "short read at {what}",
        )));
    }
    let val = u32::from_le_bytes([
        bytes[*cur],
        bytes[*cur + 1],
        bytes[*cur + 2],
        bytes[*cur + 3],
    ]);
    *cur += 4;
    Ok(val)
}

fn read_utf8(bytes: &[u8], what: &'static str) -> Result<String, InitError> {
    core::str::from_utf8(bytes)
        .map(String::from)
        .map_err(|_| {
            config_decode_err(init_msg!(
                "invalid utf-8",
                "invalid utf-8 in {what}",
            ))
        })
}

fn config_decode_err(msg: impl Into<String>) -> InitError {
    InitError::new(InitState::Uninitialized, InitErrorCause::ConfigDecode, msg)
}

// ---------------------------------------------------------------------
// Bootstrap driver — the state machine walker
// ---------------------------------------------------------------------

/// Outcome of a successful `run_bootstrap`.
///
/// Phase 5 wires the boot-time resolver into the flow, so
/// [`BootResult::resolved`] now carries the [`ResolvedGraph`] the
/// resolver produced from `InitConfig::desired_system` +
/// [`BootResult::machine`] + the caller-supplied [`ProviderRegistry`].
/// The graph carries any `Preferred` warnings and `Optional` /
/// `Forbidden` skips on `resolved.warnings` / `resolved.skipped`;
/// callers that want to surface these to the operator project them
/// through Phase 6's `render_graph`.
///
/// On wasm32 targets the resolver crate (which is `std`-only) is not
/// linked and `resolved` is always [`ResolvedGraph::new`] — the wasm32
/// `init` export has no registered providers to resolve against.
///
/// # ADR-014 §10 Phase-8 fields
///
/// When the `cm-selector` feature is enabled, [`BootResult`] additionally
/// carries [`BootResult::cm_selection`] (the concrete
/// [`SelectionResult`] the Phase-8 selector produced) and
/// [`BootResult::cm_info`] (its [`CmProviderInfo`] descriptor). Both
/// are `Some(_)` iff the resolver bound the `component-model`
/// capability *and* a selection succeeded. Callers that used the
/// former Phase-8 wrapper `wasmos_cm_selector::BootstrapWithCm` should
/// migrate to reading these fields directly; the wrapper is retained
/// as a deprecated compatibility shim for one release cycle.
#[derive(Debug)]
pub struct BootResult {
    /// Final state (should be `Running` on success).
    pub state: InitState,
    /// Machine snapshot from `FeatureCreature`.
    pub machine: MachineGraph,
    /// Provider registry passed in by the caller, echoed back so
    /// downstream Phase 9 handoff has one shared handle.
    pub providers: ProviderRegistry,
    /// Resolver output — bound nodes plus non-fatal warnings/skips.
    /// Empty on wasm32 (see the type-level docs).
    pub resolved: ResolvedGraph,
    /// Bootstrap event log — hand to the normal logger post-boot.
    pub log: BootstrapLog,

    /// ADR-014 §10 Phase-8 selection result. `Some(_)` when the
    /// `cm-selector` feature is enabled *and* the resolver bound a
    /// `component-model` capability *and* the selector succeeded.
    /// `None` in every other case (feature off is compile-time absent,
    /// no CM in the desired system is runtime-absent).
    #[cfg(feature = "cm-selector")]
    pub cm_selection: Option<SelectionResult>,

    /// ADR-014 §10 Phase-8 selection descriptor. Mirrors
    /// [`BootResult::cm_selection`] via
    /// [`SelectionResult::describe`] for cheap read-only introspection
    /// (operator UX consumes only this, never has to unwrap the
    /// concrete provider variant).
    #[cfg(feature = "cm-selector")]
    pub cm_info: Option<CmProviderInfo>,

    /// Phase-9 handoff outcome. `Some(_)` when the `handoff` Cargo
    /// feature is enabled and the state machine reached the HANDOFF
    /// slot successfully; `None` when the feature is off (in which
    /// case the field itself is compile-time absent). See
    /// [`HandoffReport`] for the shape.
    #[cfg(feature = "handoff")]
    pub handoff_report: Option<HandoffReport>,
}

/// Phase-9 handoff outcome, published on [`BootResult::handoff_report`]
/// when the `handoff` feature is enabled. Compact by design — the
/// bootstrap log carries the full trail; this struct is the "one thing
/// operator UX prints on the RUNNING line" shape.
///
/// A failing handoff never lands here — the driver returns
/// `Err(InitError { phase = Handoff, cause = HandoffFailure, .. })`
/// which aborts `run_bootstrap` and surfaces to the caller. Successful
/// handoffs populate this struct with the orchestrator name and (when
/// both `cm-selector` and `handoff` are on and the Phase-8 selection
/// succeeded) the CM provider summary the orchestrator saw.
#[cfg(feature = "handoff")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffReport {
    /// The orchestrator's declared name (mirrors
    /// [`ControlPlaneOrchestrator::name`] at handoff time).
    pub orchestrator_name: String,
    /// The Component Model provider summary attached to
    /// [`wasmos_handoff::HandoffContext::cm_provider`]. `None` when the
    /// bootstrap ran without `cm-selector` OR the resolver did not bind
    /// `component-model`.
    pub cm_provider: Option<CmProviderSummary>,
}

/// Drive the bootstrap state machine end-to-end for a given config,
/// probe source, and provider registry. This is the host-facing entry
/// point wrapped by the core-Wasm `init` export below.
///
/// The `providers` handle is threaded verbatim into the returned
/// [`BootResult::providers`]; the resolver borrows it, and the caller
/// (Phase 9 control-plane handoff) then consumes both graphs against
/// the same registry so `resolved.provider_for(cap) == registry lookup`
/// invariantly.
///
/// # Errors
///
/// Returns [`InitError`] on the first failed transition. Resolver
/// failures land as `InitState::Planning` /
/// `InitErrorCause::UnsatisfiedRequirement` (missing candidate) or
/// `InitState::Validating` / `InitErrorCause::PolicyForbidden` (policy
/// denial), preserving `subsystem` / `requirement` / `provider` from
/// the underlying [`ResolveInitError`].
///
/// On success the returned [`BootResult`] has `state = Running` and
/// carries the [`ResolvedGraph`] on `resolved` (empty on wasm32 — see
/// [`BootResult`] docs).
#[allow(clippy::needless_pass_by_value)]
pub fn run_bootstrap<S: ProbeSource>(
    config: InitConfig,
    probe: &S,
    runtime_label: &str,
    providers: ProviderRegistry,
) -> Result<BootResult, InitError> {
    let mut log = BootstrapLog::new();
    log.info("boot", "WasmOS bootstrap entered");

    // PROBING
    log.info("boot", "state → PROBING");
    let machine = wasmos_machine::build_machine_graph(probe, runtime_label, None, &mut log)
        .map_err(|e| {
            InitError::new(
                InitState::Probing,
                InitErrorCause::ProbeFailure,
                init_msg!("FeatureCreature failed", "FeatureCreature failed: {e}"),
            )
            .with_subsystem("feature-creature")
        })?;

    // PLANNING — resolver picks providers for `desired_system`.
    log.info("boot", "state → PLANNING");
    let resolved = resolve_desired_system(&config, &machine, &providers, &mut log)?;

    // VALIDATING — Phase 7 will run the security-policy pass here.
    // Resolver-side policy denials already surfaced as `PolicyForbidden`
    // errors above; anything reaching this point passed the current
    // policy hook set.
    log.info("boot", "state → VALIDATING");

    // FOUNDATION
    log.info("boot", "state → FOUNDATION");
    // Phase 7 will bring up TPM / PKCS#11 / audit here.

    // INSTANTIATING
    log.info("boot", "state → INSTANTIATING");
    // ADR-014 §10 Phase-8: when the `cm-selector` feature is on and the
    // resolver bound a `component-model` capability, invoke the selector
    // with the machine-derived default mode. Failures land as
    // `InitErrorCause::ProviderInstantiationFailure` at
    // `InitState::Instantiating` so the state-machine's failure
    // taxonomy stays uniform (design §26).
    #[cfg(feature = "cm-selector")]
    let (cm_selection, cm_info) = maybe_select_cm(&resolved, &machine, None, &mut log)?;

    // HANDOFF
    log.info("boot", "state → HANDOFF");
    // Phase 9: when the `handoff` feature is on, invoke
    // `wasmos_handoff::perform_handoff` with a `StubOrchestrator`
    // default. Callers wanting a real orchestrator use the sibling
    // `run_bootstrap_with_orchestrator` entry point.
    #[cfg(feature = "handoff")]
    let handoff_report = {
        let mut default_orch = wasmos_handoff::StubOrchestrator::new(default_orchestrator_name(
            config.control_plane.as_deref(),
        ));
        run_handoff_slot(
            &mut default_orch,
            &machine,
            &providers,
            &resolved,
            #[cfg(feature = "cm-selector")]
            cm_info.as_ref(),
            &mut log,
        )?
    };

    // RUNNING
    log.info("boot", "state → RUNNING");
    log.info("boot", "system running");

    Ok(BootResult {
        state: InitState::Running,
        machine,
        providers,
        resolved,
        log,
        #[cfg(feature = "cm-selector")]
        cm_selection,
        #[cfg(feature = "cm-selector")]
        cm_info,
        #[cfg(feature = "handoff")]
        handoff_report: Some(handoff_report),
    })
}

/// Additive Phase-9 variant of [`run_bootstrap`] that accepts a caller-
/// supplied [`ControlPlaneOrchestrator`] instead of defaulting to
/// [`StubOrchestrator`]. Behavior is identical to `run_bootstrap` up to
/// and including the INSTANTIATING slot; at the HANDOFF slot the
/// caller's `orchestrator` receives the context.
///
/// # Errors
///
/// Same taxonomy as [`run_bootstrap`], plus: handoff failures land as
/// `phase = Handoff` / `cause = HandoffFailure` and carry the
/// [`HandoffError`] variant name in `subsystem` (e.g.
/// `control-plane.orchestrator` for `OrchestratorDeclined`). Success
/// populates [`BootResult::handoff_report`] with the orchestrator's
/// declared name and the CM provider summary (if any).
#[cfg(feature = "handoff")]
#[allow(clippy::needless_pass_by_value)]
pub fn run_bootstrap_with_orchestrator<S, O>(
    config: InitConfig,
    probe: &S,
    runtime_label: &str,
    providers: ProviderRegistry,
    orchestrator: &mut O,
) -> Result<BootResult, InitError>
where
    S: ProbeSource,
    O: wasmos_handoff::ControlPlaneOrchestrator,
{
    let mut log = BootstrapLog::new();
    log.info("boot", "WasmOS bootstrap entered");

    // PROBING
    log.info("boot", "state → PROBING");
    let machine = wasmos_machine::build_machine_graph(probe, runtime_label, None, &mut log)
        .map_err(|e| {
            InitError::new(
                InitState::Probing,
                InitErrorCause::ProbeFailure,
                init_msg!("FeatureCreature failed", "FeatureCreature failed: {e}"),
            )
            .with_subsystem("feature-creature")
        })?;

    // PLANNING
    log.info("boot", "state → PLANNING");
    let resolved = resolve_desired_system(&config, &machine, &providers, &mut log)?;

    // VALIDATING
    log.info("boot", "state → VALIDATING");

    // FOUNDATION
    log.info("boot", "state → FOUNDATION");

    // INSTANTIATING — same Phase-8 hook as `run_bootstrap`.
    log.info("boot", "state → INSTANTIATING");
    #[cfg(feature = "cm-selector")]
    let (cm_selection, cm_info) = maybe_select_cm(&resolved, &machine, None, &mut log)?;

    // HANDOFF — caller-supplied orchestrator.
    log.info("boot", "state → HANDOFF");
    let handoff_report = run_handoff_slot(
        orchestrator,
        &machine,
        &providers,
        &resolved,
        #[cfg(feature = "cm-selector")]
        cm_info.as_ref(),
        &mut log,
    )?;

    // RUNNING
    log.info("boot", "state → RUNNING");
    log.info("boot", "system running");

    Ok(BootResult {
        state: InitState::Running,
        machine,
        providers,
        resolved,
        log,
        #[cfg(feature = "cm-selector")]
        cm_selection,
        #[cfg(feature = "cm-selector")]
        cm_info,
        handoff_report: Some(handoff_report),
    })
}

// ---------------------------------------------------------------------
// Phase-9 handoff slot (feature-gated)
// ---------------------------------------------------------------------

/// Drive the Phase-9 handoff slot: build a [`HandoffContext`] from the
/// live boot state, invoke [`wasmos_handoff::perform_handoff`], and map
/// success onto [`HandoffReport`] / failure onto [`InitError`].
///
/// Error semantics: any [`HandoffError`] aborts the state machine with
/// `phase = InitState::Handoff` / `cause = InitErrorCause::HandoffFailure`.
/// The `subsystem` field carries the specific
/// [`HandoffError::subsystem_hint`] (e.g. `control-plane.requirements`)
/// so operator dashboards can distinguish declined delegations from
/// missing capabilities. This choice aligns with the ADR-0006 §26
/// "structured record stays in the bootstrap log" contract — the log
/// still carries the paired `handoff` start / failure events emitted
/// by `perform_handoff` itself.
#[cfg(feature = "handoff")]
fn run_handoff_slot<O>(
    orchestrator: &mut O,
    machine: &MachineGraph,
    providers: &ProviderRegistry,
    resolved: &ResolvedGraph,
    #[cfg(feature = "cm-selector")] cm_info: Option<&CmProviderInfo>,
    log: &mut BootstrapLog,
) -> Result<HandoffReport, InitError>
where
    O: wasmos_handoff::ControlPlaneOrchestrator,
{
    let orchestrator_name: String = orchestrator.name().into();

    // `HandoffContext` consumes its inputs. We can't move the caller's
    // `providers` / `log` (the caller still needs them for `BootResult`),
    // so hand the context clones — this matches Phase 9's design: the
    // orchestrator gets an owned snapshot of the boot floor's state,
    // and the caller retains authoritative copies to publish back on
    // `BootResult`. The clone is O(providers.len() + log.len()) and
    // runs once per boot.
    let ctx_machine = machine_to_bootstrap_capabilities(machine);
    let ctx_providers = providers.clone();
    let ctx_graphs = stub_graphs_from_resolved(resolved);
    let ctx_log = log.clone();

    let base_context = wasmos_handoff::HandoffContext::new(
        ctx_machine,
        ctx_providers,
        ctx_graphs,
        ctx_log,
    );

    #[cfg(feature = "cm-selector")]
    let cm_summary_for_report: Option<CmProviderSummary> =
        cm_info.map(cm_provider_summary_from_info);
    #[cfg(not(feature = "cm-selector"))]
    let cm_summary_for_report: Option<CmProviderSummary> = None;

    let context = match cm_summary_for_report.clone() {
        Some(summary) => base_context.with_cm_provider(summary),
        None => base_context,
    };

    // Emit our own "handoff → <name>" event into the *outer* log
    // before delegating. `perform_handoff` also emits a transition
    // event, but that one lands on the log clone that moves into the
    // orchestrator, so it is invisible to callers who read
    // `BootResult.log`. Mirroring the event here keeps the outer log
    // authoritative on "did we cross the HANDOFF slot" without needing
    // to reason about which log ended up where.
    log.emit(
        wasmos_bootstrap_log::EventBuilder::new(
            "handoff",
            alloc::format!("handoff → {orchestrator_name}"),
        )
        .with_subsystem("control-plane")
        .with_data("orchestrator", orchestrator_name.as_str())
        .build(),
    );

    match wasmos_handoff::perform_handoff(orchestrator, context) {
        Ok(()) => {
            log.info(
                "handoff",
                alloc::format!("handoff complete → {orchestrator_name}").as_str(),
            );
            Ok(HandoffReport {
                orchestrator_name,
                cm_provider: cm_summary_for_report,
            })
        }
        Err(err) => {
            log.error(
                "handoff",
                alloc::format!("handoff failed: {err}").as_str(),
            );
            Err(map_handoff_error(err))
        }
    }
}

/// Project the Phase-8 [`CmProviderInfo`] into the wasmos-handoff-owned
/// [`CmProviderSummary`] shape. Lives on wasmos-init because wasmos-handoff
/// stays wasm-cm-independent (design §21).
#[cfg(all(feature = "handoff", feature = "cm-selector"))]
fn cm_provider_summary_from_info(info: &CmProviderInfo) -> CmProviderSummary {
    CmProviderSummary {
        name: String::from(info.name),
        kind: match info.kind {
            wasmcm_runtime_api::ProviderKind::Native => wasmos_handoff::CmProviderKind::Native,
            wasmcm_runtime_api::ProviderKind::Portable => wasmos_handoff::CmProviderKind::Portable,
        },
        core_runtime: info.core_runtime.map(String::from),
        wit_version: info.wit_version,
    }
}

/// Lossy projection [`MachineGraph`] → [`wasmos_machine::BootstrapCapabilities`].
/// The `runtime_features` axis is not carried on `MachineGraph`; every
/// other field round-trips. The handoff context does not consume
/// `runtime_features`, so the loss is benign for Phase 9's purpose.
#[cfg(feature = "handoff")]
fn machine_to_bootstrap_capabilities(m: &MachineGraph) -> wasmos_machine::BootstrapCapabilities {
    let mut caps = wasmos_machine::BootstrapCapabilities::empty();
    caps.core_wasm_features.clone_from(&m.features_present);
    caps.host_features.clone_from(&m.host_features);
    caps.native_interfaces.clone_from(&m.native_interfaces);
    caps.constraints.clone_from(&m.constraints);
    caps
}

/// Build a [`wasmos_handoff::StubGraphs`] from a [`ResolvedGraph`] — the
/// minimum a [`wasmos_handoff::BootstrapGraphs`] impl needs. Downstream
/// callers that maintain a full Phase-6 [`wasmos_graph::GraphSet`] pass
/// a `GraphSetBridge` directly (see `wasmos-control-plane-ref`); the
/// stub-graphs projection is the "no orchestrator-owned graph" default
/// for callers that only have `run_bootstrap`'s output.
#[cfg(feature = "handoff")]
fn stub_graphs_from_resolved(resolved: &ResolvedGraph) -> wasmos_handoff::StubGraphs {
    let mut g = wasmos_handoff::StubGraphs::new();
    for node in &resolved.nodes {
        g.push(node.capability.clone(), node.provider.clone());
    }
    g
}

/// Map [`HandoffError`] → [`InitError`] preserving the specific
/// subsystem hint so operator dashboards distinguish variants.
#[cfg(feature = "handoff")]
fn map_handoff_error(err: wasmos_handoff::HandoffError) -> InitError {
    InitError::new(
        InitState::Handoff,
        InitErrorCause::HandoffFailure,
        err.explanation(),
    )
    .with_subsystem(err.subsystem_hint())
}

/// Default orchestrator name when the caller of [`run_bootstrap`] did
/// not thread a specific one in. Uses the `InitConfig.control_plane`
/// hint when set (so `boot-log` shows the operator-configured name even
/// when the concrete orchestrator is a stub) and falls back to
/// `"wasmos-stub-orchestrator"` otherwise.
#[cfg(feature = "handoff")]
fn default_orchestrator_name(hint: Option<&str>) -> String {
    match hint {
        Some(name) if !name.is_empty() => String::from(name),
        _ => String::from("wasmos-stub-orchestrator"),
    }
}

// ---------------------------------------------------------------------
// ADR-014 §10 Phase-8 selection bridge (feature-gated, host-only)
// ---------------------------------------------------------------------

/// Invoke [`wasmcm_selector::select`] when the resolver bound a
/// `component-model` capability. Returns `(None, None)` for the
/// no-CM-in-desired-system path (a clean no-op — the selector never
/// runs, so a build with no providers compiled in still boots
/// happily).
///
/// The mode override lets the deprecated
/// `wasmos_cm_selector::run_bootstrap_with_cm` compatibility shim keep
/// its explicit-mode semantics without a second selector round-trip;
/// `run_bootstrap` itself always passes `None` (default machine-derived
/// mode).
///
/// # Errors
///
/// Selector failures are mapped onto [`InitError`] at
/// `InitState::Instantiating` /
/// `InitErrorCause::ProviderInstantiationFailure` with
/// `subsystem = "component-model"`.
#[cfg(feature = "cm-selector")]
#[doc(hidden)]
pub fn maybe_select_cm(
    resolved: &ResolvedGraph,
    machine: &MachineGraph,
    mode_override: Option<SelectionMode>,
    log: &mut BootstrapLog,
) -> Result<(Option<SelectionResult>, Option<CmProviderInfo>), InitError> {
    let needs_cm = resolved
        .nodes
        .iter()
        .any(|n| n.capability.as_str() == "component-model");

    if !needs_cm {
        log.info(
            "component-model",
            "no component-model capability resolved; skipping selector",
        );
        return Ok((None, None));
    }

    let config = if let Some(explicit) = mode_override {
        SelectionConfig::new(explicit)
    } else {
        default_selection_config(machine)
    };

    match wasmcm_selector::select(config) {
        Ok(sel) => {
            let info = describe_selection(&sel);
            log.info(
                "component-model",
                render_selection_log_line(&info).as_str(),
            );
            Ok((Some(sel), Some(info)))
        }
        Err(err) => {
            log.error(
                "component-model",
                alloc::format!("selector failed: {err}").as_str(),
            );
            Err(map_selection_error(err))
        }
    }
}

/// Machine-derived default [`SelectionConfig`] — [`SelectionMode::Auto`]
/// when the machine advertises native Component-Model support,
/// [`SelectionMode::Portable`] otherwise. Mirrors
/// `wasmos_cm_selector::select_from_machine_default`.
#[cfg(feature = "cm-selector")]
fn default_selection_config(machine: &MachineGraph) -> SelectionConfig {
    if machine.component_model_native {
        SelectionConfig::new(SelectionMode::Auto)
    } else {
        SelectionConfig::new(SelectionMode::Portable)
    }
}

// `SelectionResult::describe` only exists when a provider Cargo
// feature is enabled (the enum has no variants otherwise, and inherent
// impls on an uninhabited enum are elided by wasmcm-selector to keep
// default-features builds warning-free). This shim mirrors that gating
// so the Phase-8 driver above type-checks in every combination.
#[cfg(all(feature = "cm-selector", any(feature = "wasmtime-core", feature = "wasmtime-native")))]
fn describe_selection(sel: &SelectionResult) -> CmProviderInfo {
    sel.describe()
}

#[cfg(all(
    feature = "cm-selector",
    not(any(feature = "wasmtime-core", feature = "wasmtime-native"))
))]
fn describe_selection(_sel: &SelectionResult) -> CmProviderInfo {
    // `SelectionResult` has no variants in this configuration, so a
    // valid `&SelectionResult` cannot exist at runtime; the `Ok(sel)`
    // arm above is statically dead (the selector short-circuits with
    // `NoProviderRegistered`). Emit a placeholder so the type check
    // succeeds without pulling `unreachable!` into a `no_std` build.
    CmProviderInfo {
        name: "<no-providers-compiled-in>",
        kind: wasmcm_runtime_api::ProviderKind::Portable,
        core_runtime: None,
        wit_version: wasmcm_runtime_api::COMPONENT_RUNTIME_WIT_VERSION,
    }
}

/// One-line rendering of the selected provider — matches the format
/// `wasmos-cm-selector` used to emit, so the operator sees the same
/// log line whether they call [`run_bootstrap`] directly or through
/// the deprecated wrapper.
#[cfg(feature = "cm-selector")]
fn render_selection_log_line(info: &CmProviderInfo) -> String {
    let mut out = alloc::format!("selected provider = {}", info.name);
    if let Some(core) = info.core_runtime {
        let _ = core::fmt::Write::write_fmt(&mut out, format_args!(" (core-runtime = {core})"));
    }
    out
}

/// Map [`SelectionError`] → [`InitError`] with the fixed Phase-8
/// state-machine slot filled in.
#[cfg(feature = "cm-selector")]
fn map_selection_error(err: SelectionError) -> InitError {
    InitError::new(
        InitState::Instantiating,
        InitErrorCause::ProviderInstantiationFailure,
        alloc::format!("component-model selection failed: {err}"),
    )
    .with_subsystem("component-model")
}

// ---------------------------------------------------------------------
// Resolver bridge (host-only)
// ---------------------------------------------------------------------

/// Invoke [`SystemResolver::resolve`] on host targets, returning the
/// resulting [`ResolvedGraph`] and appending diagnostic entries to the
/// bootstrap log for every warning + skip the resolver recorded. The
/// resolver's `ResolveInitError` is faithfully mapped onto [`InitError`]
/// so the wasmos-init state-machine phase / cause invariants hold.
#[cfg(not(target_arch = "wasm32"))]
fn resolve_desired_system(
    config: &InitConfig,
    machine: &MachineGraph,
    providers: &ProviderRegistry,
    log: &mut BootstrapLog,
) -> Result<ResolvedGraph, InitError> {
    let resolver = SystemResolver::new(machine, providers);
    let graph = resolver
        .resolve(&config.desired_system)
        .map_err(map_resolver_error)?;

    // Fold non-fatal resolver diagnostics into the bootstrap log so
    // operator UX sees them alongside phase transitions. The graph
    // itself still carries the structured records for tooling that
    // wants them typed.
    for w in &graph.warnings {
        log.warn(
            "plan",
            alloc::format!(
                "preferred `{}` unsatisfied: {}",
                w.capability, w.message
            ),
        );
    }
    for s in &graph.skipped {
        log.info(
            "plan",
            alloc::format!(
                "skipped `{}` ({:?}): {}",
                s.capability, s.class, s.reason
            ),
        );
    }
    for n in &graph.nodes {
        log.info(
            "plan",
            alloc::format!(
                "resolved `{}` → `{}` ({})",
                n.capability, n.provider.id, n.provenance
            ),
        );
    }
    Ok(graph)
}

/// On wasm32 the resolver crate is not linked (it pulls `std`). The
/// wasm32 `init` export runs with an empty [`ProviderRegistry`], so
/// there is nothing to resolve — an empty [`ResolvedGraph`] is returned
/// and any `Required` requirement is surfaced as a bootstrap-log
/// warning (matching the pre-Phase-5 behavior on this target).
#[cfg(target_arch = "wasm32")]
fn resolve_desired_system(
    config: &InitConfig,
    _machine: &MachineGraph,
    providers: &ProviderRegistry,
    log: &mut BootstrapLog,
) -> Result<ResolvedGraph, InitError> {
    // On wasm32 the bootstrap log is discarded at `init` return, so the
    // dynamic capability name is not observable to any caller — the size
    // win from dropping the format-write chain here is real, the fidelity
    // loss is not. See the `init_msg!` macro above for the same rationale
    // applied to `InitError::explanation`.
    for req in &config.desired_system {
        if req.class == wasmos_capability::RequirementClass::Required
            && !providers.has_provider_for(&req.capability)
        {
            log.warn(
                "plan",
                "required capability has no provider (resolver absent on wasm32)",
            );
        }
    }
    Ok(ResolvedGraph::new())
}

/// Map a resolver [`ResolveInitError`] onto the wasmos-init [`InitError`]
/// shape. The resolver's `ResolvePhase` / `ResolveInitErrorCause` are
/// promoted to the top-level `InitState` / `InitErrorCause` slots and
/// the `subsystem` / `requirement` / `provider` context is preserved.
#[cfg(not(target_arch = "wasm32"))]
fn map_resolver_error(err: ResolveInitError) -> InitError {
    let (phase, cause) = match err.cause {
        ResolveInitErrorCause::UnsatisfiedRequirement => {
            (InitState::Planning, InitErrorCause::UnsatisfiedRequirement)
        }
        ResolveInitErrorCause::PolicyForbidden => {
            (InitState::Validating, InitErrorCause::PolicyForbidden)
        }
    };
    let mut mapped = InitError::new(phase, cause, err.explanation);
    if let Some(s) = err.subsystem {
        mapped = mapped.with_subsystem(s);
    }
    if let Some(r) = err.requirement {
        mapped = mapped.with_requirement(r);
    }
    if let Some(p) = err.provider {
        mapped = mapped.with_provider(p);
    }
    mapped
}

// ---------------------------------------------------------------------
// wasm32 export surface
// ---------------------------------------------------------------------

// The core-Wasm `init` entry lives here. When the crate is built as
// `--target wasm32-unknown-unknown --release --features cdylib`, this
// symbol becomes the sole export of `wasmos-init.wasm`.
//
// The signature is the design §6.2 shape:
//   init(config_ptr: u32, config_len: u32) -> u32
//
// A `0` return means success. Any non-zero value is an
// `InitErrorCause::status_code()`. Structured diagnostics stay in the
// bootstrap log; a future ABI extension (Phase 10) exposes them via a
// second export.

/// Core-Wasm `init` entry. Only compiled on wasm32 targets so host
/// tests can use `run_bootstrap` without the export symbol.
///
/// # Wizer fast path
///
/// Before touching the bootstrap driver, `init` consults
/// [`post_boot::POST_BOOT`]. When the crate has been Wizered, the cell
/// holds `(canned_config_bytes, status)` from build-time; a runtime
/// call whose config bytes match returns that cached status without
/// running the state machine. See `docs/design/wasmos-delivery.md`
/// §12.4.2 for the design rationale.
///
/// A miss (either the cell is empty, or the config differs) falls
/// through to the full bootstrap and repopulates the cell on success
/// so subsequent identical calls hit even without Wizer. The equality
/// check is byte-for-byte on the raw config buffer — configs that
/// differ semantically but encode identically will collide; that is
/// intentional and matches the "identical configs" scope of option (a)
/// in the refactor plan.
#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn init(config_ptr: u32, config_len: u32) -> u32 {
    // Safety: the host promises `config_ptr..config_ptr+config_len` is
    // a valid readable region of guest linear memory. The bootstrap
    // floor requires the host to honor this before invoking `init`.
    let bytes = unsafe {
        core::slice::from_raw_parts(config_ptr as *const u8, config_len as usize)
    };

    // Wizer-frozen fast path.
    if let Some(status) = post_boot::POST_BOOT.lookup(bytes) {
        return status;
    }

    // Miss: run the state machine.
    let status = run_init_uncached(bytes);

    // Populate the cell so a second identical call hits (matters even
    // for non-Wizered builds — a caller that calls init() twice with
    // the same config bytes now pays for exactly one bootstrap).
    post_boot::POST_BOOT.store(bytes, status);
    status
}

/// The uncached bootstrap path shared by `init` (on cache miss) and
/// `wizer_initialize`. Extracted so both call sites go through
/// identical decode + probe + registry construction.
#[cfg(target_arch = "wasm32")]
fn run_init_uncached(bytes: &[u8]) -> u32 {
    let cfg = match decode_config(bytes) {
        Ok(c) => c,
        Err(e) => return e.status_code(),
    };

    // Phase 1 provides a stub probe on the guest side. Phase 2 wiring
    // (via feature-creature-host-* callbacks) lands when the bootstrap
    // ABI grows the corresponding capability import.
    let stub_snapshot = wasmos_machine::BootstrapCapabilities::empty();
    let probe = wasmos_machine::StaticProbeSource::new(stub_snapshot);

    // wasm32 has no registered providers — the resolver step is a
    // no-op on this target (see `resolve_desired_system`).
    let providers = ProviderRegistry::new();
    match run_bootstrap(cfg, &probe, "unknown", providers) {
        Ok(_) => 0,
        Err(e) => e.status_code(),
    }
}

// ---------------------------------------------------------------------
// Wizer pre-initialization entry (opt-in, feature-gated)
// ---------------------------------------------------------------------
//
// Bytecode Alliance's Wizer (https://github.com/bytecodealliance/wizer)
// pre-executes a nullary export named `wizer.initialize` (or a
// caller-supplied nullary export via `--init-func`) at build time and
// snapshots the resulting linear-memory image into the module's data
// segments. On a subsequent instantiation, the guest sees the frozen
// heap — no runtime work required for the phases Wizer already walked.
//
// `init(config_ptr, config_len)` is NOT nullary and NOT callable by
// Wizer directly (Wizer has no way to synthesise the guest-owned
// config buffer). The `wizer_initialize` shim below is the additive
// nullary entry: it constructs a Phase-1 no-op config in-guest,
// invokes `run_bootstrap` with the same StaticProbeSource used by the
// wasm32 `init` export, and discards the returned `BootResult`.
//
// The shim is intentionally NOT a replacement for `init` — every
// caller who wants a specific config still calls `init(ptr, len)` at
// runtime with their bytes. The Wizer pre-execution only walks the
// state machine to warm string interners / dead-code-eliminator paths
// / any lazy statics in the underlying crates. Per design §12.4 the
// win is expected to be modest; the recipe `just wasmos-init-wizered`
// measures the concrete size delta on the current tree.
//
// Failure inside `wizer_initialize` is a hard error at *build* time
// (Wizer surfaces the trap in its own logs). The canned config is
// deliberately trivial — the same one every default `init(0, 0)`
// call would decode from an empty TLV frame — so it cannot pull in a
// resolver requirement that lacks a provider on wasm32.
#[cfg(all(target_arch = "wasm32", feature = "wizer"))]
#[export_name = "wizer_initialize"]
pub extern "C" fn wizer_initialize() {
    // Trivial config: empty TLV frame — magic + version + zero fields.
    // This exercises `decode_config` on a well-formed input and drives
    // `run_bootstrap` through PROBING → PLANNING → VALIDATING →
    // FOUNDATION → INSTANTIATING → HANDOFF → RUNNING without
    // requiring any provider registration.
    let mut frame = [0u8; 12];
    frame[0..4].copy_from_slice(&CONFIG_MAGIC.to_le_bytes());
    frame[4..8].copy_from_slice(&CONFIG_VERSION.to_le_bytes());
    // frame[8..12] = 0 (field_count) — already zeroed.

    // Drive the state machine exactly as a runtime `init(&frame)` call
    // would — same decode, probe, registry, and error handling.
    let status = run_init_uncached(&frame);
    if status != 0 {
        // Non-success for the canned config indicates a build-time bug
        // in the state machine or its dependencies. Trap so Wizer
        // aborts loudly rather than snapshotting a poisoned cache.
        core::arch::wasm32::unreachable();
    }

    // Publish the (canned bytes, status) pair. A subsequent runtime
    // `init(canned_ptr, 12)` observes the frozen cell and returns
    // `status` without re-running bootstrap — the whole point of the
    // Wizer pass. See §12.4.2.
    post_boot::POST_BOOT.store(&frame, status);

    // The bootstrap driver allocated a few KiB on the bump heap during
    // the walk above; all of it is unreachable now (BootResult was
    // dropped inside `run_init_uncached`). Reset the allocator and
    // zero the region so Wizer's linear-memory snapshot compresses
    // cleanly — the post-wizer wasm-opt pass drops the resulting
    // all-zero data segments entirely, keeping the artifact close to
    // the non-Wizered baseline size. Safety: POST_BOOT lives in the
    // module's data section, not the bump heap, so no live references
    // point into the region being cleared.
    unsafe {
        wasm32_env::reset_bump_heap();
    }
}

/// Debug/observability hook for the Wizer runtime win described in
/// `docs/design/wasmos-delivery.md` §12.4.2. Returns the number of
/// `init()` calls that were served from `POST_BOOT` since the module
/// was instantiated. A Wizered module answers `1` after a single
/// `init(canned_ptr, 12)` — that is the "runtime win observable"
/// signal the refactor exists to prove. Gated on the `wizer` feature
/// because callers that never Wizer have no use for it; the export
/// name is prefixed with a double underscore so downstream host
/// tooling can filter it out from the public ABI surface.
#[cfg(all(target_arch = "wasm32", feature = "wizer"))]
#[export_name = "__wasmos_init_post_boot_hits"]
pub extern "C" fn wasmos_init_post_boot_hits() -> u32 {
    post_boot::HIT_COUNT.load(core::sync::atomic::Ordering::Relaxed)
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_capability::{
        Provider, ProviderId, ProviderProvenance, RequirementClass,
    };
    use wasmos_machine::{BootstrapCapabilities, StaticProbeSource, WasmFeature};

    fn cap(id: &str) -> CapabilityId {
        CapabilityId::new(id).unwrap()
    }

    fn pid(id: &str) -> ProviderId {
        ProviderId::new(id).unwrap()
    }

    fn encode_config(fields: &[(u32, &[u8])]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&CONFIG_MAGIC.to_le_bytes());
        buf.extend_from_slice(&CONFIG_VERSION.to_le_bytes());
        let field_count = u32::try_from(fields.len()).unwrap();
        buf.extend_from_slice(&field_count.to_le_bytes());
        for (id, payload) in fields {
            buf.extend_from_slice(&id.to_le_bytes());
            let payload_len = u32::try_from(payload.len()).unwrap();
            buf.extend_from_slice(&payload_len.to_le_bytes());
            buf.extend_from_slice(payload);
        }
        buf
    }

    #[test]
    fn decode_empty_config() {
        let bytes = encode_config(&[]);
        let cfg = decode_config(&bytes).unwrap();
        assert!(cfg.runtime.is_none());
        assert!(cfg.desired_system.is_empty());
    }

    #[test]
    fn decode_runtime_and_desired() {
        let bytes = encode_config(&[
            (0x0100, b"wasmtime"),
            (0x0101, b"simd,threads"),
            (0x0102, &[1]),
            (0x0200, b"component-model,wasi.filesystem"),
        ]);
        let cfg = decode_config(&bytes).unwrap();
        let rt = cfg.runtime.expect("runtime");
        assert_eq!(rt.provider.as_deref(), Some("wasmtime"));
        assert_eq!(rt.features_wanted, alloc::vec![String::from("simd"), String::from("threads")]);
        assert!(rt.allow_provisioning);
        assert_eq!(cfg.desired_system.len(), 2);
        assert_eq!(cfg.desired_system[0].capability.as_str(), "component-model");
        assert_eq!(cfg.desired_system[1].capability.as_str(), "wasi.filesystem");
    }

    #[test]
    fn decode_rejects_wrong_magic() {
        let mut bytes = encode_config(&[]);
        bytes[0] ^= 0xff;
        let err = decode_config(&bytes).unwrap_err();
        assert_eq!(err.cause, InitErrorCause::ConfigDecode);
    }

    #[test]
    fn decode_rejects_unsupported_version() {
        let mut bytes = encode_config(&[]);
        bytes[4] = 99;
        let err = decode_config(&bytes).unwrap_err();
        assert_eq!(err.cause, InitErrorCause::ConfigDecode);
    }

    #[test]
    fn decode_ignores_unknown_field() {
        let bytes = encode_config(&[(0xdead_beef, b"future")]);
        let cfg = decode_config(&bytes).unwrap();
        assert!(cfg.desired_system.is_empty());
    }

    // Gated: when the `cm-selector` feature is on without a provider
    // feature the Phase-8 selector fires and correctly fails on the
    // `component-model` capability the test requests. That new
    // behaviour is exercised by the ADR-014 §10 tests further down.
    #[cfg(not(all(
        feature = "cm-selector",
        not(any(feature = "wasmtime-core", feature = "wasmtime-native"))
    )))]
    #[test]
    fn run_bootstrap_reaches_running_when_resolver_binds_every_required() {
        // Post-Phase-5: passing an empty ProviderRegistry against a
        // Required requirement is now a resolver failure. Seed a
        // matching provider so this scenario continues to exercise the
        // "clean happy path" test invariant it originally checked.
        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        caps.core_wasm_features.push(WasmFeature::Simd);
        let probe = StaticProbeSource::new(caps);

        let cfg = decode_config(&encode_config(&[
            (0x0100, b"wasmtime"),
            (0x0200, b"component-model"),
        ]))
        .unwrap();

        let mut providers = ProviderRegistry::new();
        providers.register(Provider::new(
            pid("wasmtime-native-cm"),
            cap("component-model"),
            ProviderProvenance::RuntimeNative,
        ));

        let result = run_bootstrap(cfg, &probe, "wasmtime-test", providers).unwrap();
        assert_eq!(result.state, InitState::Running);
        assert!(result.machine.has_feature(&WasmFeature::Simd));
        // Resolver folded the required binding into the resolved graph
        // and logged it via the planning stanza.
        assert_eq!(result.resolved.nodes.len(), 1);
        assert_eq!(result.resolved.nodes[0].capability.as_str(), "component-model");
        assert_eq!(
            result.resolved.nodes[0].provider.id.as_str(),
            "wasmtime-native-cm"
        );
        assert!(result.resolved.warnings.is_empty());
        let messages: Vec<&str> = result.log.events().iter().map(|e| e.message.as_str()).collect();
        assert!(messages.contains(&"WasmOS bootstrap entered"));
        assert!(messages.contains(&"state → RUNNING"));
        assert!(messages.contains(&"system running"));
        assert!(messages
            .iter()
            .any(|m| m.contains("resolved `component-model`")));
    }

    #[test]
    fn run_bootstrap_maps_resolver_failure_to_unsatisfied_requirement() {
        // A Required capability with no registered provider is the
        // canonical resolver failure — the boot must land at
        // `InitState::Planning` with `InitErrorCause::UnsatisfiedRequirement`
        // rather than downgrading to Running.
        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        let probe = StaticProbeSource::new(caps);

        let cfg = decode_config(&encode_config(&[(0x0200, b"component-model")])).unwrap();

        let err = run_bootstrap(cfg, &probe, "wasmtime-test", ProviderRegistry::new())
            .expect_err("required cap with no provider must fail resolution");
        assert_eq!(err.phase, InitState::Planning);
        assert_eq!(err.cause, InitErrorCause::UnsatisfiedRequirement);
        assert_eq!(err.requirement.as_deref(), Some("component-model"));
        assert_eq!(err.subsystem.as_deref(), Some("component-model"));
        assert_eq!(err.status_code(), InitErrorCause::UnsatisfiedRequirement.status_code());
    }

    // Gated for the same reason as the sibling `..._resolver_binds_...`
    // test above: `component-model` is a Required requirement here, so
    // when the `cm-selector` feature is on without a compiled-in
    // provider the Phase-8 selector correctly fails the boot.
    #[cfg(not(all(
        feature = "cm-selector",
        not(any(feature = "wasmtime-core", feature = "wasmtime-native"))
    )))]
    #[test]
    fn run_bootstrap_threads_preferred_and_optional_diagnostics_through() {
        // Preferred + Optional never fail the boot — they land on the
        // returned graph as warnings / skips so operator UX can
        // surface them.
        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        let probe = StaticProbeSource::new(caps);

        // component-model: Required and satisfied.
        // telemetry:       Preferred, no provider → warning.
        // scratch-cache:   Optional, no provider → skipped.
        let cfg = decode_config(&encode_config(&[
            (0x0200, b"component-model"),
            (0x0201, b"telemetry"),
            (0x0202, b"scratch-cache"),
        ]))
        .unwrap();

        let mut providers = ProviderRegistry::new();
        providers.register(Provider::new(
            pid("wasmtime-native-cm"),
            cap("component-model"),
            ProviderProvenance::RuntimeNative,
        ));

        let result = run_bootstrap(cfg, &probe, "wasmtime-test", providers).unwrap();
        assert_eq!(result.state, InitState::Running);

        assert_eq!(result.resolved.nodes.len(), 1);
        assert_eq!(result.resolved.nodes[0].capability.as_str(), "component-model");

        // Preferred cap surfaces on `warnings`.
        assert_eq!(result.resolved.warnings.len(), 1);
        let w = &result.resolved.warnings[0];
        assert_eq!(w.capability.as_str(), "telemetry");
        assert_eq!(w.class, RequirementClass::Preferred);

        // Optional cap surfaces on `skipped`.
        assert_eq!(result.resolved.skipped.len(), 1);
        let s = &result.resolved.skipped[0];
        assert_eq!(s.capability.as_str(), "scratch-cache");
        assert_eq!(s.class, RequirementClass::Optional);

        // The bootstrap log echoes both non-fatal diagnostics.
        let messages: Vec<&str> = result.log.events().iter().map(|e| e.message.as_str()).collect();
        assert!(messages
            .iter()
            .any(|m| m.contains("preferred `telemetry`")));
        assert!(messages
            .iter()
            .any(|m| m.contains("skipped `scratch-cache`")));
    }

    #[test]
    fn init_error_status_codes_are_stable() {
        assert_eq!(InitErrorCause::ConfigDecode.status_code(), 1);
        assert_eq!(InitErrorCause::ProbeFailure.status_code(), 2);
        assert_eq!(InitErrorCause::UnsatisfiedRequirement.status_code(), 3);
        assert_eq!(InitErrorCause::PolicyForbidden.status_code(), 4);
        assert_eq!(InitErrorCause::ProviderInstantiationFailure.status_code(), 5);
        assert_eq!(InitErrorCause::HandoffFailure.status_code(), 6);
        assert_eq!(InitErrorCause::Other.status_code(), 255);
    }

    #[test]
    fn init_error_builders_chain() {
        let e = InitError::new(InitState::Foundation, InitErrorCause::Other, "boom")
            .with_subsystem("component-model")
            .with_requirement("reference-types")
            .with_provider("wasmcm");
        assert_eq!(e.subsystem.as_deref(), Some("component-model"));
        assert_eq!(e.requirement.as_deref(), Some("reference-types"));
        assert_eq!(e.provider.as_deref(), Some("wasmcm"));
        assert_eq!(e.status_code(), InitErrorCause::Other.status_code());
    }

    // -----------------------------------------------------------------
    // ADR-014 §10 Phase-8 promotion — the `cm-selector`-gated
    // BootResult.cm_selection / .cm_info fields.
    //
    // These tests exercise the field-populated / field-empty paths of
    // `run_bootstrap` itself; the mode-override + provider-specific
    // matrix stays in `wasmos-cm-selector/tests/e2e.rs` where the
    // provider Cargo features gate individual scenarios.
    // -----------------------------------------------------------------

    #[cfg(feature = "cm-selector")]
    #[test]
    fn run_bootstrap_leaves_cm_selection_none_when_no_cm_requested() {
        // The resolver does not bind `component-model` when the desired
        // system is empty — the Phase-8 hook must land as a clean no-op
        // and leave `cm_selection` / `cm_info` as `None`, regardless of
        // whether any provider is compiled in.
        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        let probe = StaticProbeSource::new(caps);

        let cfg = InitConfig::default();
        // Seed a single provider so the (Phase-9-gated) handoff-context
        // "empty registry + empty resolved graphs" reject doesn't fire
        // when this test runs under `--features cm-selector,handoff`.
        // Under `--features cm-selector` alone the seed is inert.
        let mut providers = ProviderRegistry::new();
        providers.register(Provider::new(
            pid("test-audit-log"),
            cap("audit-log"),
            ProviderProvenance::SoftwareFallback,
        ));

        let result = run_bootstrap(cfg, &probe, "wasmtime-test", providers)
            .expect("empty desired_system must reach RUNNING");
        assert_eq!(result.state, InitState::Running);
        assert!(result.cm_selection.is_none());
        assert!(result.cm_info.is_none());

        // The skip is logged so operator UX can surface it.
        let msgs: Vec<&str> = result.log.events().iter().map(|e| e.message.as_str()).collect();
        assert!(
            msgs.iter().any(|m| m.contains("skipping selector")),
            "expected selector-skipped log line; got {msgs:?}"
        );
    }

    // With `wasmtime-native` compiled in, the machine-derived default
    // is `Auto`, and Auto over a native-CM machine picks the Native
    // provider. The selection is promoted onto `BootResult` directly.
    #[cfg(feature = "wasmtime-native")]
    #[test]
    fn run_bootstrap_populates_cm_selection_when_provider_available() {
        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        caps.core_wasm_features.push(WasmFeature::NativeComponentModel);
        let probe = StaticProbeSource::new(caps);

        let cfg = decode_config(&encode_config(&[(0x0200, b"component-model")])).unwrap();

        let mut providers = ProviderRegistry::new();
        providers.register(Provider::new(
            pid("wasmtime-native-cm"),
            cap("component-model"),
            ProviderProvenance::RuntimeNative,
        ));

        let result = run_bootstrap(cfg, &probe, "wasmtime-test", providers)
            .expect("boot with wasmtime-native must succeed");
        assert_eq!(result.state, InitState::Running);
        assert!(result.cm_selection.is_some(), "cm_selection must be populated");
        let info = result.cm_info.expect("cm_info must mirror cm_selection");
        assert_eq!(info.name, "wasmtime-native");
        assert_eq!(info.kind, wasmcm_runtime_api::ProviderKind::Native);

        // The selection lands in the log so operator UX sees it.
        let msgs: Vec<&str> = result.log.events().iter().map(|e| e.message.as_str()).collect();
        assert!(
            msgs.iter().any(|m| m.contains("selected provider = wasmtime-native")),
            "expected selection log line; got {msgs:?}"
        );
    }

    // Fallback shape — Portable only, but boot still succeeds because
    // Auto degrades to Portable when Native is absent.
    #[cfg(all(feature = "wasmtime-core", not(feature = "wasmtime-native")))]
    #[test]
    fn run_bootstrap_populates_cm_selection_with_portable_when_only_core_feature_on() {
        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        let probe = StaticProbeSource::new(caps);

        let cfg = decode_config(&encode_config(&[(0x0200, b"component-model")])).unwrap();

        let mut providers = ProviderRegistry::new();
        providers.register(Provider::new(
            pid("wasmtime-native-cm"),
            cap("component-model"),
            ProviderProvenance::RuntimeNative,
        ));

        let result = run_bootstrap(cfg, &probe, "wasmtime-test", providers)
            .expect("Portable fallback must succeed");
        let info = result.cm_info.expect("cm_info populated");
        assert_eq!(info.name, "wasmtime-core");
        assert_eq!(info.kind, wasmcm_runtime_api::ProviderKind::Portable);
        assert_eq!(info.core_runtime, Some("wasmtime"));
    }

    // With CM requested but no CM providers compiled in, the selector
    // fails and the boot maps that onto `ProviderInstantiationFailure`
    // at `InitState::Instantiating` — the same slot the previous
    // `wasmos_cm_selector::run_bootstrap_with_cm` used.
    #[cfg(all(feature = "cm-selector", not(any(feature = "wasmtime-core", feature = "wasmtime-native"))))]
    #[test]
    fn run_bootstrap_errors_at_instantiating_when_cm_requested_but_no_provider_compiled_in() {
        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        let probe = StaticProbeSource::new(caps);

        let cfg = decode_config(&encode_config(&[(0x0200, b"component-model")])).unwrap();

        let mut providers = ProviderRegistry::new();
        providers.register(Provider::new(
            pid("wasmtime-native-cm"),
            cap("component-model"),
            ProviderProvenance::RuntimeNative,
        ));

        let err = run_bootstrap(cfg, &probe, "wasmtime-test", providers)
            .expect_err("no providers → selector must fail");
        assert_eq!(err.phase, InitState::Instantiating);
        assert_eq!(err.cause, InitErrorCause::ProviderInstantiationFailure);
        assert_eq!(err.subsystem.as_deref(), Some("component-model"));
    }

    // -----------------------------------------------------------------
    // Phase-9 handoff wiring — the `handoff`-gated
    // BootResult.handoff_report field + run_bootstrap_with_orchestrator.
    // -----------------------------------------------------------------

    /// The backwards-compat check: with the `handoff` feature OFF the
    /// state machine's HANDOFF slot preserves its TODO-comment-era
    /// behavior — reaching RUNNING without invoking any orchestrator.
    /// `BootResult::handoff_report` is compile-time absent, so this test
    /// only asserts the state-machine outcome and the absence of any
    /// handoff-related event in the bootstrap log. Gated OFF so it
    /// disappears when the feature is on and the paired test below
    /// takes over.
    #[cfg(not(feature = "handoff"))]
    #[cfg(not(all(
        feature = "cm-selector",
        not(any(feature = "wasmtime-core", feature = "wasmtime-native"))
    )))]
    #[test]
    fn run_bootstrap_skips_handoff_when_feature_disabled() {
        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        let probe = StaticProbeSource::new(caps);

        let cfg = InitConfig::default();
        let providers = ProviderRegistry::new();

        let result = run_bootstrap(cfg, &probe, "wasmtime-test", providers)
            .expect("empty desired_system must reach RUNNING");
        assert_eq!(result.state, InitState::Running);

        // With handoff off, no `perform_handoff` event lands in the log.
        let handoff_phase_events = result
            .log
            .events()
            .iter()
            .filter(|e| e.phase == "handoff")
            .count();
        assert_eq!(
            handoff_phase_events, 0,
            "handoff feature is off — no handoff phase events must land",
        );
    }

    /// A [`ProviderRegistry`] seeded with one provider — enough to
    /// satisfy [`HandoffContext::missing_required_field`]'s
    /// "registry + resolved graphs both empty" reject.
    #[cfg(feature = "handoff")]
    fn seed_provider_registry() -> ProviderRegistry {
        let mut reg = ProviderRegistry::new();
        reg.register(Provider::new(
            pid("test-audit-log"),
            cap("audit-log"),
            ProviderProvenance::SoftwareFallback,
        ));
        reg
    }

    #[cfg(feature = "handoff")]
    #[test]
    fn run_bootstrap_invokes_handoff_when_feature_enabled() {
        // With handoff on, `run_bootstrap` invokes `perform_handoff`
        // against a default `StubOrchestrator` — success populates
        // `BootResult.handoff_report` and the bootstrap log carries the
        // `handoff → <name>` transition event.
        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        let probe = StaticProbeSource::new(caps);

        let cfg = InitConfig::default();
        // The handoff driver rejects a context whose registry AND
        // graphs are both empty. A single provider row is enough to
        // keep the ContextIncomplete guard happy.
        let providers = seed_provider_registry();

        let result = run_bootstrap(cfg, &probe, "wasmtime-test", providers)
            .expect("empty desired_system must reach RUNNING");
        assert_eq!(result.state, InitState::Running);
        let report = result
            .handoff_report
            .as_ref()
            .expect("handoff_report populated when feature is on");
        assert_eq!(report.orchestrator_name, "wasmos-stub-orchestrator");
        assert!(
            report.cm_provider.is_none(),
            "no cm-selector: cm_provider must remain None",
        );

        // Bootstrap log carries the transition event `perform_handoff`
        // emits with `phase = "handoff"`.
        let handoff_msgs: Vec<&str> = result
            .log
            .events()
            .iter()
            .filter(|e| e.phase == "handoff")
            .map(|e| e.message.as_str())
            .collect();
        assert!(
            handoff_msgs
                .iter()
                .any(|m| m.starts_with("handoff → wasmos-stub-orchestrator")),
            "expected handoff transition event; got {handoff_msgs:?}",
        );
    }

    #[cfg(feature = "handoff")]
    #[test]
    fn stub_orchestrator_is_default_when_none_supplied() {
        // `InitConfig.control_plane` names an operator preference. When
        // set, the default stub orchestrator inherits that name so the
        // bootstrap log surfaces the caller-configured identity even
        // for the placeholder impl. This is the "config-carries-name"
        // path — a real orchestrator lands via
        // `run_bootstrap_with_orchestrator`.
        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        let probe = StaticProbeSource::new(caps);

        let cfg = decode_config(&encode_config(&[(0x0900, b"tenant-a-control-plane")])).unwrap();
        let providers = seed_provider_registry();
        let result = run_bootstrap(cfg, &probe, "wasmtime-test", providers).unwrap();

        let report = result.handoff_report.expect("handoff_report populated");
        assert_eq!(report.orchestrator_name, "tenant-a-control-plane");
    }

    #[cfg(feature = "handoff")]
    #[test]
    fn run_bootstrap_with_orchestrator_uses_caller_supplied_orchestrator() {
        use wasmos_handoff::{
            BootstrapGraphs, ControlPlaneOrchestrator, HandoffContext, HandoffError,
        };

        struct NamedOrchestrator {
            name: String,
            accepted: bool,
        }
        impl ControlPlaneOrchestrator for NamedOrchestrator {
            fn name(&self) -> &str {
                &self.name
            }
            fn required_capabilities(&self) -> &[CapabilityId] {
                &[]
            }
            fn accept_handoff<G: BootstrapGraphs>(
                &mut self,
                _ctx: HandoffContext<G>,
            ) -> Result<(), HandoffError> {
                self.accepted = true;
                Ok(())
            }
        }

        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        let probe = StaticProbeSource::new(caps);
        let cfg = InitConfig::default();
        let providers = seed_provider_registry();

        let mut orch = NamedOrchestrator {
            name: String::from("my-real-orchestrator"),
            accepted: false,
        };
        let result = run_bootstrap_with_orchestrator(
            cfg,
            &probe,
            "wasmtime-test",
            providers,
            &mut orch,
        )
        .expect("boot with real orchestrator must succeed");
        assert!(orch.accepted);
        assert_eq!(
            result.handoff_report.expect("report populated").orchestrator_name,
            "my-real-orchestrator",
        );
    }

    #[cfg(feature = "handoff")]
    #[test]
    fn handoff_error_aborts_state_machine_with_handoff_failure() {
        // Rejecting orchestrator returns `OrchestratorDeclined` — the
        // driver maps that onto `InitError { phase = Handoff, cause =
        // HandoffFailure, subsystem = "control-plane.orchestrator" }`.
        use wasmos_handoff::{
            BootstrapGraphs, ControlPlaneOrchestrator, HandoffContext, HandoffError,
        };

        struct RejectingOrchestrator;
        impl ControlPlaneOrchestrator for RejectingOrchestrator {
            fn name(&self) -> &str {
                "rejector"
            }
            fn required_capabilities(&self) -> &[CapabilityId] {
                &[]
            }
            fn accept_handoff<G: BootstrapGraphs>(
                &mut self,
                _ctx: HandoffContext<G>,
            ) -> Result<(), HandoffError> {
                Err(HandoffError::OrchestratorDeclined {
                    reason: String::from("policy denies"),
                })
            }
        }

        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        let probe = StaticProbeSource::new(caps);
        let cfg = InitConfig::default();
        let providers = seed_provider_registry();

        let mut orch = RejectingOrchestrator;
        let err = run_bootstrap_with_orchestrator(
            cfg,
            &probe,
            "wasmtime-test",
            providers,
            &mut orch,
        )
        .expect_err("rejecting orchestrator must abort");

        assert_eq!(err.phase, InitState::Handoff);
        assert_eq!(err.cause, InitErrorCause::HandoffFailure);
        assert_eq!(err.subsystem.as_deref(), Some("control-plane.orchestrator"));
        assert!(err.explanation.contains("policy denies"));
        assert_eq!(err.status_code(), InitErrorCause::HandoffFailure.status_code());
    }

    #[cfg(all(feature = "handoff", feature = "wasmtime-native"))]
    #[test]
    fn handoff_receives_cm_selection_when_both_features_on() {
        // With both `handoff` and `wasmtime-native` (which forces
        // `cm-selector` on), the Phase-8 CM selection lands on the
        // handoff context via `HandoffContext::cm_provider`. The
        // orchestrator observes it and the report echoes it back.
        use wasmos_handoff::{
            BootstrapGraphs, ControlPlaneOrchestrator, HandoffContext, HandoffError,
        };

        struct CmCapturing {
            captured_name: Option<String>,
            captured_kind: Option<wasmos_handoff::CmProviderKind>,
        }
        impl ControlPlaneOrchestrator for CmCapturing {
            fn name(&self) -> &str {
                "cm-capturing"
            }
            fn required_capabilities(&self) -> &[CapabilityId] {
                &[]
            }
            fn accept_handoff<G: BootstrapGraphs>(
                &mut self,
                ctx: HandoffContext<G>,
            ) -> Result<(), HandoffError> {
                if let Some(summary) = ctx.cm_provider {
                    self.captured_name = Some(summary.name);
                    self.captured_kind = Some(summary.kind);
                }
                Ok(())
            }
        }

        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        caps.core_wasm_features.push(WasmFeature::NativeComponentModel);
        let probe = StaticProbeSource::new(caps);

        let cfg = decode_config(&encode_config(&[(0x0200, b"component-model")])).unwrap();
        let mut providers = ProviderRegistry::new();
        providers.register(Provider::new(
            pid("wasmtime-native-cm"),
            cap("component-model"),
            ProviderProvenance::RuntimeNative,
        ));

        let mut orch = CmCapturing {
            captured_name: None,
            captured_kind: None,
        };
        let result = run_bootstrap_with_orchestrator(
            cfg,
            &probe,
            "wasmtime-test",
            providers,
            &mut orch,
        )
        .expect("both features + native provider must succeed");

        assert_eq!(orch.captured_name.as_deref(), Some("wasmtime-native"));
        assert_eq!(
            orch.captured_kind,
            Some(wasmos_handoff::CmProviderKind::Native),
        );
        // Report echoes the same summary back for operator UX.
        let report = result.handoff_report.expect("report populated");
        let summary = report.cm_provider.expect("cm_provider populated");
        assert_eq!(summary.name, "wasmtime-native");
        assert_eq!(summary.kind, wasmos_handoff::CmProviderKind::Native);
    }
}
