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

#![cfg_attr(target_arch = "wasm32", no_std)]
#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use wasmos_bootstrap_log::BootstrapLog;
use wasmos_capability::{CapabilityId, ProviderRegistry, Requirement};
use wasmos_machine::{MachineGraph, ProbeSource};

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
                    config_decode_err(alloc::format!("invalid capability id '{part}': {e:?}"))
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
        return Err(config_decode_err(alloc::format!("short read at {what}")));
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
        .map_err(|_| config_decode_err(alloc::format!("invalid utf-8 in {what}")))
}

fn config_decode_err(msg: impl Into<String>) -> InitError {
    InitError::new(InitState::Uninitialized, InitErrorCause::ConfigDecode, msg)
}

// ---------------------------------------------------------------------
// Bootstrap driver — the state machine walker
// ---------------------------------------------------------------------

/// Outcome of a successful `run_bootstrap`. Phase 5+ will add graphs
/// and additional artifacts; Phase 1 just returns the machine snapshot
/// and the bootstrap log.
#[derive(Debug)]
pub struct BootResult {
    /// Final state (should be `Running` on success).
    pub state: InitState,
    /// Machine snapshot from `FeatureCreature`.
    pub machine: MachineGraph,
    /// Provider registry (Phase 4 shape; Phase 5+ populates it).
    pub providers: ProviderRegistry,
    /// Bootstrap event log — hand to the normal logger post-boot.
    pub log: BootstrapLog,
}

/// Drive the bootstrap state machine end-to-end for a given config and
/// probe source. This is the host-facing entry point wrapped by the
/// core-Wasm `init` export below.
///
/// Phase 1 exercises every state transition but only performs
/// meaningful work in `Probing`. Phases 5-9 fill in the rest.
///
/// # Errors
///
/// Returns [`InitError`] on the first failed transition. On success
/// the returned [`BootResult`] has `state = Running`.
#[allow(clippy::needless_pass_by_value)]
pub fn run_bootstrap<S: ProbeSource>(
    config: InitConfig,
    probe: &S,
    runtime_label: &str,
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
                alloc::format!("FeatureCreature failed: {e}"),
            )
            .with_subsystem("feature-creature")
        })?;

    // PLANNING (Phase 5 will populate)
    log.info("boot", "state → PLANNING");
    let providers = ProviderRegistry::new();
    // Sanity check: at least one `Required` requirement without a
    // matching capability means we would fail resolution. Phase 1 has
    // no providers registered so this is a diagnostic-only check.
    for req in &config.desired_system {
        if req.class == wasmos_capability::RequirementClass::Required
            && !providers.has_provider_for(&req.capability)
        {
            log.warn(
                "plan",
                alloc::format!(
                    "required capability {} has no provider (Phase 5 will resolve)",
                    req.capability
                ),
            );
        }
    }

    // VALIDATING
    log.info("boot", "state → VALIDATING");
    // Phase 5 will run the resolver here.

    // FOUNDATION
    log.info("boot", "state → FOUNDATION");
    // Phase 7 will bring up TPM / PKCS#11 / audit here.

    // INSTANTIATING
    log.info("boot", "state → INSTANTIATING");
    // Phase 8 will instantiate the component-model provider here.

    // HANDOFF
    log.info("boot", "state → HANDOFF");
    // Phase 9 will hand off to the control-plane component here.

    // RUNNING
    log.info("boot", "state → RUNNING");
    log.info("boot", "system running");

    Ok(BootResult {
        state: InitState::Running,
        machine,
        providers,
        log,
    })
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
#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn init(config_ptr: u32, config_len: u32) -> u32 {
    // Phase 1 provides a stub probe on the guest side. Phase 2 wiring
    // (via feature-creature-host-* callbacks) lands when the bootstrap
    // ABI grows the corresponding capability import.
    let stub_snapshot = wasmos_machine::BootstrapCapabilities::empty();
    let probe = wasmos_machine::StaticProbeSource::new(stub_snapshot);

    // Safety: the host promises `config_ptr..config_ptr+config_len` is
    // a valid readable region of guest linear memory. The bootstrap
    // floor requires the host to honor this before invoking `init`.
    let bytes = unsafe {
        core::slice::from_raw_parts(config_ptr as *const u8, config_len as usize)
    };

    let cfg = match decode_config(bytes) {
        Ok(c) => c,
        Err(e) => return e.status_code(),
    };

    match run_bootstrap(cfg, &probe, "unknown") {
        Ok(_) => 0,
        Err(e) => e.status_code(),
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_machine::{BootstrapCapabilities, StaticProbeSource, WasmFeature};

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

    #[test]
    fn run_bootstrap_reaches_running() {
        let mut caps = BootstrapCapabilities::empty();
        caps.core_wasm_features.push(WasmFeature::CoreWasm);
        caps.core_wasm_features.push(WasmFeature::Simd);
        let probe = StaticProbeSource::new(caps);

        let cfg = decode_config(&encode_config(&[
            (0x0100, b"wasmtime"),
            (0x0200, b"component-model"),
        ]))
        .unwrap();

        let result = run_bootstrap(cfg, &probe, "wasmtime-test").unwrap();
        assert_eq!(result.state, InitState::Running);
        assert!(result.machine.has_feature(&WasmFeature::Simd));
        // Phase 1 has no providers registered, so the required
        // component-model capability produces a warning (not an
        // error) — Phase 5's resolver upgrades this to a failure.
        let messages: Vec<&str> = result.log.events().iter().map(|e| e.message.as_str()).collect();
        assert!(messages.contains(&"WasmOS bootstrap entered"));
        assert!(messages.contains(&"state → RUNNING"));
        assert!(messages.contains(&"system running"));
        assert!(messages.iter().any(|m| m.contains("required capability")));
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
}
