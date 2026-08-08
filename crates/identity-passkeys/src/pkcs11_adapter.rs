//! `pkcs11_adapter` — opt-in wiring for the sibling
//! [`pkcs11-webauthn-adapter`](../../../pkcs11-webauthn-adapter/README.md)
//! wasm component.
//!
//! Gated on the `pkcs11-webauthn` Cargo feature. OFF by default —
//! `cargo build -p identity-passkeys` (no features) does not require
//! the sibling checkout and does not compile this module. Only
//! consumers that need PKCS#11-shaped WebAuthn access from a wasm
//! guest opt in.
//!
//! # What this module is (and is not)
//!
//! The sibling `pkcs11-webauthn-adapter` is a Rust wasm component
//! (`cdylib`, target `wasm32-wasip2`). It exports a subset of the
//! `pkcs11:host` WIT surface and imports `tegmentum:webauthn-bridge/bridge`
//! — the bridge is satisfied at jco-instantiate time by the
//! `@tegmentum/wasi-polyfill` `webauthn-bridge` plugin, which calls
//! `navigator.credentials.{create, get}` in the browser.
//!
//! **The sibling is not a host-side Rust library.** Its guest-side
//! bindings (`wit_bindgen::generate!` in `pkcs11-webauthn-adapter/src/lib.rs`)
//! are meaningful only when compiled for the wasm component target;
//! adding it as a native `[dependencies]` entry on this host-side
//! crate would either fail to compile or produce dead code.
//!
//! This module instead:
//!
//! * hard-fails at compile time if the sibling checkout is missing —
//!   [`SIBLING_WIT_WORLD`] is `include_str!`'d from the sibling's
//!   `wit/world.wit` (the toolchain surfaces the sibling path in the
//!   "no such file" error);
//! * documents the browser-tier composition path so a consumer can
//!   wire the pieces without reading two READMEs;
//! * exposes small typed records (see [`Pkcs11ModeConfig`],
//!   [`Pkcs11WiringPlan`]) that make the wiring a data structure a
//!   deployment can serialize / diff / test.
//!
//! # The two identity-passkeys modes side by side
//!
//! | | Default (passkey-server) | PKCS#11-mode (opt-in) |
//! |---|---|---|
//! | Where the ceremony runs | Server (axum, `webauthn-rs`) | Browser (wasm component, `navigator.credentials.*`) |
//! | Consumer shape | Any browser talking HTTP to the server | Wasm component consuming the `pkcs11:host` interface |
//! | Session store | `wasmos_auth::SessionStore` via `SessionBridgeStore` | N/A — assertion is per-op, no server session |
//! | Cargo feature | (always available) | `--features pkcs11-webauthn` |
//! | Sibling checkout required | `passkey-server` | `passkey-server` + `pkcs11-webauthn-adapter` |
//! | Provider adapter | [`crate::PasskeyAdapter`] | this module + browser polyfill |
//!
//! The two modes are SIBLING options, not alternatives. A deployment
//! that ships both (a browser UI signing in via `passkey-server` AND
//! a wasm workload signing per-op via the PKCS#11 adapter) wires
//! both — they share the same authenticator (YubiKey / Touch ID / …)
//! and produce compatible signatures over the same public key.
//!
//! # Composition path
//!
//! The browser-tier `wac` composition (borrowed from the sibling's
//! README, `WITH_PKCS11_WEBAUTHN=1` recipe):
//!
//! ```text
//!   pkcs11-bridge / pkcs11-store-adapter   (Layer 2-3, unchanged)
//!     ↓ pkcs11:host
//!   pkcs11-webauthn-adapter                (Layer 4, sibling wasm component)
//!     ↓ tegmentum:webauthn-bridge
//!   @tegmentum/wasi-polyfill webauthn-bridge plugin
//!     ↓
//!   navigator.credentials.{create, get}
//!     ↓
//!   YubiKey / Touch ID / Windows Hello / Android Biometric / …
//! ```
//!
//! [`Pkcs11WiringPlan::for_config`] returns a plan a deployment
//! serializes into its build pipeline. A production deployment
//! typically feeds `plan.wac_command` into a `justfile` step.

/// The sibling adapter's `wit/world.wit`, embedded at compile time.
///
/// This constant serves two purposes:
///
/// 1. **Compile-time sibling-checkout probe.** `include_str!` fails
///    with a clear "no such file" error naming the sibling path if
///    the checkout is missing; that's the "informative error at
///    feature-on build time" the D-015 landing brief calls for.
/// 2. **Runtime self-documentation.** The WIT world declares the
///    exported `pkcs11:host` subset and the imported
///    `tegmentum:webauthn-bridge/bridge`; a deployment tool can
///    parse it to auto-generate a composition manifest without
///    reading the sibling repo separately.
///
/// The path traversal from this file (`crates/identity-passkeys/src/`)
/// is four ups (`../` × 4) to reach the workspace-adjacent sibling
/// dir — mirrors the `passkey-server` sibling-checkout convention
/// on `crates/identity-passkeys/Cargo.toml`'s path dep (three ups
/// there, one more here because `include_str!` is relative to the
/// source file, not the manifest).
pub const SIBLING_WIT_WORLD: &str =
    include_str!("../../../../pkcs11-webauthn-adapter/wit/world.wit");

/// Configuration a consumer supplies to build a [`Pkcs11WiringPlan`].
///
/// Deliberately narrow — the PKCS#11-mode composition is a one-shot
/// at deploy time, not a hot-swappable runtime option, so this
/// carries only the fields the plan actually depends on. A caller
/// wiring both a passkey-server flow AND PKCS#11-mode passes the
/// SAME `rp_id` on both sides so the two agree on which relying
/// party a credential belongs to.
#[derive(Debug, Clone)]
pub struct Pkcs11ModeConfig {
    /// The relying-party id. Matches the `rp_id` on the passkey-server
    /// side ([`crate::PasskeyAdapter::rp_id`]) so both modes share
    /// one credential space.
    pub rp_id: String,
    /// The consumer wasm component that imports `pkcs11:host`. Passed
    /// through to the `wac` command as the "downstream" side of the
    /// composition edge.
    pub consumer_component: String,
    /// Absolute path to the sibling adapter's pre-built wasm artefact
    /// (typically `../../../pkcs11-webauthn-adapter/target/wasm32-wasip2/release/pkcs11_webauthn_adapter.wasm`).
    /// Callers that build in-repo pass a `justfile`-provided path;
    /// tests pass a fixture path.
    pub adapter_wasm_path: String,
    /// Whether the `generate-key-pair` PKCS#11 path is enabled. When
    /// `true`, `C_GenerateKeyPair(CKM_ECDSA_KEY_PAIR_GEN)` triggers a
    /// WebAuthn registration prompt (see sibling README §"Registration
    /// UX"). Default is `false` — the recommended out-of-band
    /// registration flow.
    pub allow_register_via_generate_key_pair: bool,
}

impl Pkcs11ModeConfig {
    /// A minimal config suitable for smoke tests.
    ///
    /// Uses `localhost` as the RP id (matches the sibling adapter's
    /// `DEFAULT_RP_ID`) and dummy paths for the two artefacts. Not
    /// suitable for production — a real deployment sources the paths
    /// from its build system.
    #[must_use]
    pub fn smoke() -> Self {
        Self {
            rp_id: "localhost".to_owned(),
            consumer_component: "consumer.wasm".to_owned(),
            adapter_wasm_path: "pkcs11_webauthn_adapter.wasm".to_owned(),
            allow_register_via_generate_key_pair: false,
        }
    }
}

/// A serializable description of the composition edges a deployment
/// wires to enable PKCS#11-mode.
///
/// A deployment produces one with [`Pkcs11WiringPlan::for_config`],
/// then either:
///
/// * runs [`Self::wac_command`] shell-first from a `justfile`; or
/// * feeds the plan into a higher-level composer that reads it as
///   data (`serde` derives are intentionally NOT included here — the
///   plan is a small strongly-typed record, a downstream that wants
///   JSON serialization ships its own newtype).
#[derive(Debug, Clone)]
pub struct Pkcs11WiringPlan {
    /// Fully-qualified WIT world the sibling adapter exports —
    /// hard-coded from [`SIBLING_WIT_WORLD`]'s package declaration.
    pub adapter_world: &'static str,
    /// The `pkcs11:host` interface the plan wires from the adapter
    /// to the consumer component.
    pub pkcs11_host_interface: &'static str,
    /// The `tegmentum:webauthn-bridge/bridge` interface the adapter
    /// imports; satisfied by the polyfill plugin at jco-instantiate
    /// time.
    pub webauthn_bridge_interface: &'static str,
    /// The RP id both sides agree on. Copied from the config.
    pub rp_id: String,
    /// Whether the plan enables the WebAuthn-register-on-generate-key-pair
    /// path. Copied from the config.
    pub register_via_generate_key_pair: bool,
    /// A shell command that a `justfile` step runs to produce the
    /// composed wasm artefact. Contains no shell interpolation — the
    /// caller is responsible for quoting the paths if they contain
    /// spaces.
    pub wac_command: String,
    /// A one-line human-readable summary of the plan, safe to log at
    /// deploy time.
    pub summary: String,
}

impl Pkcs11WiringPlan {
    /// Build a plan from a config. Pure — does not touch the
    /// filesystem, does not shell out. The returned plan is
    /// suitable for both a real `wac` invocation and a dry-run
    /// diff step in a CI job.
    #[must_use]
    pub fn for_config(cfg: &Pkcs11ModeConfig) -> Self {
        let wac_command = format!(
            "wac plug --plug {} --socket pkcs11:host -o composed.wasm {}",
            cfg.adapter_wasm_path, cfg.consumer_component,
        );
        let summary = format!(
            "pkcs11-webauthn-adapter opt-in for rp_id={}, register_via_generate_key_pair={}",
            cfg.rp_id, cfg.allow_register_via_generate_key_pair,
        );
        Self {
            adapter_world: "tegmentum:pkcs11-webauthn-adapter/adapter@0.1.0",
            pkcs11_host_interface: "pkcs11:host",
            webauthn_bridge_interface: "tegmentum:webauthn-bridge/bridge@0.1.0",
            rp_id: cfg.rp_id.clone(),
            register_via_generate_key_pair: cfg.allow_register_via_generate_key_pair,
            wac_command,
            summary,
        }
    }
}

/// Errors surfaced when preparing a PKCS#11-mode wiring.
///
/// Every variant carries enough context to diagnose without needing
/// to re-read the sibling README.
#[derive(Debug, thiserror::Error)]
pub enum Pkcs11WiringError {
    /// The sibling `wit/world.wit` was found but does not name the
    /// expected package — the checkout is at the wrong revision or
    /// has been renamed. The included string is the first line of
    /// the found WIT (for diagnostic purposes).
    #[error(
        "sibling pkcs11-webauthn-adapter WIT does not declare the expected \
         `tegmentum:pkcs11-webauthn-adapter@0.1.0` package; \
         first line found: {0:?}"
    )]
    UnexpectedSiblingPackage(String),
}

/// Validate the sibling checkout's `wit/world.wit` matches the
/// version this crate was built against.
///
/// Cheap — no filesystem I/O, `SIBLING_WIT_WORLD` was baked at
/// compile time. A deployment calls this in its startup path to
/// fail loudly if the sibling and this crate drift out of sync.
pub fn validate_sibling_wit() -> Result<(), Pkcs11WiringError> {
    let first = SIBLING_WIT_WORLD.lines().next().unwrap_or("");
    if first.contains("tegmentum:pkcs11-webauthn-adapter@0.1.0") {
        Ok(())
    } else {
        Err(Pkcs11WiringError::UnexpectedSiblingPackage(first.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sibling_wit_world_embeds_the_adapter_package_declaration() {
        // The include_str! is the compile-time sibling-checkout
        // probe; this test asserts the runtime consequence.
        assert!(
            SIBLING_WIT_WORLD.contains("tegmentum:pkcs11-webauthn-adapter@0.1.0"),
            "expected embedded WIT to name the adapter package"
        );
    }

    #[test]
    fn sibling_wit_world_declares_the_expected_exports() {
        // Cheap regression barrier against sibling drift — if the
        // sibling stops exporting slot-manager the composition
        // recipe in the module docstring is stale.
        assert!(SIBLING_WIT_WORLD.contains("export slot-manager"));
        assert!(SIBLING_WIT_WORLD.contains("export session"));
        assert!(SIBLING_WIT_WORLD.contains("export object"));
        assert!(SIBLING_WIT_WORLD.contains("import bridge"));
    }

    #[test]
    fn smoke_config_carries_sane_defaults() {
        let cfg = Pkcs11ModeConfig::smoke();
        assert_eq!(cfg.rp_id, "localhost");
        assert!(!cfg.allow_register_via_generate_key_pair);
    }

    #[test]
    fn wiring_plan_names_the_stable_interface_edges() {
        let plan = Pkcs11WiringPlan::for_config(&Pkcs11ModeConfig::smoke());
        assert_eq!(plan.pkcs11_host_interface, "pkcs11:host");
        assert_eq!(
            plan.webauthn_bridge_interface,
            "tegmentum:webauthn-bridge/bridge@0.1.0"
        );
        assert_eq!(
            plan.adapter_world,
            "tegmentum:pkcs11-webauthn-adapter/adapter@0.1.0"
        );
    }

    #[test]
    fn wiring_plan_copies_the_register_flag_from_the_config() {
        let mut cfg = Pkcs11ModeConfig::smoke();
        cfg.allow_register_via_generate_key_pair = true;
        let plan = Pkcs11WiringPlan::for_config(&cfg);
        assert!(plan.register_via_generate_key_pair);
    }

    #[test]
    fn wiring_plan_shell_command_names_both_artefacts() {
        let cfg = Pkcs11ModeConfig {
            rp_id: "example.com".to_owned(),
            consumer_component: "my_workload.wasm".to_owned(),
            adapter_wasm_path: "adapter.wasm".to_owned(),
            allow_register_via_generate_key_pair: false,
        };
        let plan = Pkcs11WiringPlan::for_config(&cfg);
        assert!(
            plan.wac_command.contains("adapter.wasm"),
            "wac command must name the adapter wasm"
        );
        assert!(
            plan.wac_command.contains("my_workload.wasm"),
            "wac command must name the consumer component"
        );
        assert!(plan.wac_command.contains("pkcs11:host"));
    }

    #[test]
    fn summary_is_a_single_line() {
        let plan = Pkcs11WiringPlan::for_config(&Pkcs11ModeConfig::smoke());
        assert!(!plan.summary.contains('\n'));
        assert!(plan.summary.contains("localhost"));
    }

    #[test]
    fn validate_sibling_wit_accepts_the_shipping_version() {
        // Trivially green whenever the sibling is at v0.1.0; when the
        // sibling bumps to 0.2.0 this test fails and the developer
        // updates `validate_sibling_wit` in lockstep with reviewing
        // the composition contract.
        validate_sibling_wit().expect("sibling wit should validate");
    }

    #[test]
    fn plan_for_two_configs_differing_only_in_register_flag_differ() {
        let mut cfg_a = Pkcs11ModeConfig::smoke();
        cfg_a.allow_register_via_generate_key_pair = false;
        let mut cfg_b = Pkcs11ModeConfig::smoke();
        cfg_b.allow_register_via_generate_key_pair = true;

        let plan_a = Pkcs11WiringPlan::for_config(&cfg_a);
        let plan_b = Pkcs11WiringPlan::for_config(&cfg_b);
        assert_ne!(
            plan_a.register_via_generate_key_pair,
            plan_b.register_via_generate_key_pair
        );
        assert_ne!(plan_a.summary, plan_b.summary);
    }
}
