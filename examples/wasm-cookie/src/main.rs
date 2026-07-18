//! End-to-end demo: build a REAL WebAssembly Component from WAT, ship
//! it through the FortuneCookie sign/verify pipeline, then execute it
//! under `fc-runtime-wasmtime`.
//!
//! Unlike `hello-cookie` / `delegated-cookie` / `audit-cookie` — which
//! all drive `fc-runtime`'s native (closure) executor in Phase 6 —
//! this example bridges to the wasmtime-backed executor. Every guest
//! runs inside a real `wasmtime::Store`, targets the FC-0004 `verifier`
//! world, and returns a `Decision` value the executor lifts back out.
//!
//! # The three guests
//!
//! 1. **`allow-guest`** — writes discriminant `0` (Decision::Allow)
//!    into the canonical-ABI return area.
//! 2. **`deny-guest`** — writes discriminant `1` (Decision::Deny) with
//!    empty `code` / `message` strings.
//! 3. **`trap-guest`** — executes `unreachable`, which surfaces as
//!    `WasmtimeExecutorError::Trap` from the executor.
//!
//! Each guest is authored in WebAssembly Text ("WAT") for the core
//! module, then wrapped into a Component-Model component via
//! `wit-component`'s embed + encode pipeline. No `build.rs`, no
//! pre-built `.wasm` fixtures — every byte in the demo is assembled
//! from `str` literals at run time.
//!
//! # Determinism
//!
//! Given a fixed `wit-component` version (`0.251`), a fixed `wat`
//! version (`1.x`), and the fixed inputs in this source file, the
//! component bytes — and therefore the manifest cookie ids, envelope
//! bytes, and Ed25519 signatures — are byte-stable across runs.

use std::collections::BTreeMap;

use fc_artifact::component_id;
use fc_context::{Decision, DenyReason};
use fc_manifest::{ComponentRole, Principal};
use fc_runtime_wasmtime::{WasmtimeExecutor, WasmtimeExecutorError};
use fc_signer_software::Ed25519Signer;
use fc_testing::ManifestBuilder;
use fc_verify::Verifier;

// -------------------------------------------------------------------------
// Constants — every wall-clock, every seed, every principal fixed so the
// transcript is byte-deterministic.
// -------------------------------------------------------------------------

/// Fixed Ed25519 seed. Any 32-byte value is a valid RFC 8032 seed; the
/// point is that it is a *constant* so signatures are stable across
/// runs.
const ED25519_SEED: [u8; 32] = [13; 32];

/// Fixed wall-clock time used everywhere in the demo. Chosen so that
/// `issued <= now < expires`.
const NOW: i64 = 1_800_000_000;

/// The manifest's `issued` timestamp. `0` is fine — the `NOW` above is
/// well above it, and the executor pins `ctx.now()` via
/// [`WasmtimeExecutor::with_now`] independently.
const ISSUED: i64 = 0;

/// Jan 1 2100 00:00:00 UTC — the far-future expiry used throughout the
/// demo.
const YEAR_2100: i64 = 4_102_444_800;

/// Issuer principal. Same shape as `hello-cookie`.
fn issuer_principal() -> Principal {
    Principal::DidWeb("wasm.example.com".to_string())
}

/// Signer principal. Same shape as `hello-cookie`'s step 5b.
fn signer_principal() -> Principal {
    Principal::DidWeb("signer.wasm.example.com".to_string())
}

// -------------------------------------------------------------------------
// WIT embedded into every guest. Deliberately narrower than the WIT that
// `fc-runtime-wasmtime` itself bindgens against — the guests here do not
// use `wasi:random` and the FC-0004 world in this crate's own `wit/`
// directory does not import it either. Keeping this in sync with the
// runtime's local WIT ensures the encoder's world-selection matches the
// linker's world-selection.
// -------------------------------------------------------------------------

/// The FC-0004 verifier world, trimmed to the interface the demo guests
/// actually use.
const EMBED_WIT: &str = r#"
package fortunecookie:core@0.1.0;

interface types {
    type name = string;
    type attribute-key = string;
    type component-id = list<u8>;
    type posix-time = s64;

    variant attribute-value {
        boolean(bool),
        integer(s64),
        %string(string),
        bytes(list<u8>),
        list-string(list<string>),
    }
    record attribute { key: attribute-key, value: attribute-value }
    record attributes { entries: list<attribute> }
    variant decision {
        allow,
        deny(deny-reason),
        abstain,
        challenge(challenge-request),
    }
    record deny-reason { code: string, message: string }
    record challenge-request {
        code: string,
        message: string,
        params: list<attribute>,
    }
    enum severity { info, warning, error }
}

interface context {
    use types.{name, attribute-key, attribute-value, attributes, posix-time, component-id, severity};
    resource ctx {
        self-name: func() -> name;
        cookie-id: func() -> component-id;
        now: func() -> posix-time;
        get: func(key: attribute-key) -> option<attribute-value>;
        all: func() -> attributes;
        config: func(key: string) -> option<attribute-value>;
        log: func(severity: severity, message: string);
    }
}

interface verify {
    use types.{decision};
    use context.{ctx};
    verify: func(c: borrow<ctx>) -> decision;
}

world verifier {
    import types;
    import context;
    export verify;
}
"#;

/// Wrap a core-module WAT string into a WebAssembly Component targeting
/// the FC-0004 `verifier` world. This mirrors `fc-runtime-wasmtime`'s
/// own test scaffolding (see `runtime/crates/fc-runtime-wasmtime/src/tests.rs`)
/// so the produced bytes are byte-identical to what the runtime tests
/// themselves consume.
fn wrap_verify_module(core_wat: &str) -> Vec<u8> {
    let mut core_bytes = wat::parse_str(core_wat)
        .unwrap_or_else(|e| panic!("core WAT parse failed:\n{core_wat}\n{e}"));

    let mut resolve = wit_parser::Resolve::default();
    let pkg = resolve
        .push_str("verifier.wit", EMBED_WIT)
        .expect("push wit");
    let world = resolve
        .select_world(&[pkg], Some("verifier"))
        .expect("select world");

    wit_component::embed_component_metadata(
        &mut core_bytes,
        &resolve,
        world,
        wit_component::StringEncoding::UTF8,
    )
    .expect("embed metadata");

    let mut encoder = wit_component::ComponentEncoder::default()
        .validate(true)
        .module(&core_bytes)
        .expect("encoder module");
    encoder.encode().expect("encode component")
}

// -------------------------------------------------------------------------
// Guest core modules. Each one exports the FC-0004 `verify` function
// signature — `func(i32) -> i32`, where the returned `i32` is a pointer
// into linear memory holding a lowered `decision` value.
// -------------------------------------------------------------------------

/// Core module that writes discriminant `0` (Allow) at offset 64 and
/// returns the pointer. The canonical ABI reads the discriminant byte
/// and — for `allow` — needs no further payload.
const ALLOW_MODULE_WAT: &str = r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 128)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    (i32.store8 (i32.const 64) (i32.const 0))
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#;

/// Core module that writes discriminant `1` (Deny) at offset 64 and
/// returns the pointer. The `deny-reason` payload — two strings — sits
/// at offsets 4..24 as four (ptr, len) i32 pairs. Because linear memory
/// is zero-initialised, leaving those slots at their default `0` writes
/// two empty strings (ptr=0, len=0), which is what the executor sees
/// as `DenyReason { code: "", message: "" }`.
const DENY_MODULE_WAT: &str = r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 128)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    (i32.store8 (i32.const 64) (i32.const 1))
    i32.const 64)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#;

/// Core module whose `verify` export traps immediately via `unreachable`.
/// Wasmtime lifts a core trap into a `wasmtime::Trap`, which the executor
/// surfaces as [`WasmtimeExecutorError::Trap`].
const TRAP_MODULE_WAT: &str = r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 128)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    unreachable)
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#;

// -------------------------------------------------------------------------
// Pipeline: build → sign → verify → execute
// -------------------------------------------------------------------------

/// Bundle of inputs for one round through the pipeline.
struct Step<'a> {
    /// Component-decl name written into the manifest and surfaced to
    /// the guest via `ctx.self-name()`.
    name: &'a str,
    /// WAT source for the core module.
    core_wat: &'a str,
}

/// Result the executor produced (or the error variant name if it
/// erred). Only the pieces the demo asserts against are surfaced.
struct StepOutcome {
    /// SHA-256 of the built component bytes, printed as hex.
    component_id_hex: String,
    /// Total component bytes (`wit-component`'s encoder output).
    component_bytes_len: usize,
    /// First eight bytes of the component, printed as hex.
    component_prefix_hex: String,
    /// Manifest cookie id, printed as hex.
    cookie_id_hex: String,
    /// Signed envelope byte length.
    envelope_bytes_len: usize,
    /// Number of trusted signatures the verifier accepted structurally.
    trusted_count: usize,
    /// Number of signatures that verified cryptographically.
    verified_count: usize,
    /// Number of resolved component entries in the `Verification`.
    resolved_components: usize,
    /// Either the executed result or the executor error variant name.
    execute: ExecuteOutcome,
}

/// The Phase 6 outcome the demo cares about.
enum ExecuteOutcome {
    /// The executor returned a `RuntimeResult`.
    Ok {
        decision: Decision,
        grants: usize,
        attributes: usize,
    },
    /// The executor returned an error — printed as its variant name and
    /// its `Display` rendering.
    Err {
        variant: &'static str,
        display: String,
    },
}

/// Run one full pipeline: build a component, embed it in a manifest,
/// sign with a real Ed25519 key, verify with real crypto, then execute
/// under `fc-runtime-wasmtime`.
fn run_step(step: &Step<'_>) -> StepOutcome {
    // 1. Build the component bytes.
    let bytes = wrap_verify_module(step.core_wat);
    let id = component_id(&bytes);

    // 2. Assemble a manifest with the component embedded, in `Verify`
    //    role, referenced by name in the graph's `verify` order.
    let manifest = ManifestBuilder::new(issuer_principal())
        .issued(ISSUED)
        .expires(YEAR_2100)
        .embed(step.name, ComponentRole::Verify, bytes.clone())
        .verify_order(vec![step.name.to_string()])
        .build();
    let cookie_id = manifest.cookie_id();

    // 3. Sign the envelope with real Ed25519.
    let signer =
        Ed25519Signer::from_seed(ED25519_SEED, signer_principal()).with_kid(b"wasm-cookie".to_vec());
    let mut embedded: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    embedded.insert(id, bytes.clone());
    let envelope_bytes = fc_issuer::issue(&manifest, &embedded, &signer)
        .expect("issuer accepts a real Ed25519 signer");

    // 4. Verify with real crypto (keyed trust list).
    let verifier = Verifier::builder()
        .now(NOW)
        .trusted_signer_key(signer_principal(), signer.public_key())
        .build()
        .expect("builder inputs are complete");
    let verification = verifier
        .verify(&envelope_bytes)
        .expect("keyed trust path must accept the real Ed25519 signature");

    // 5. Execute Phase 6 through wasmtime. `with_now(NOW)` seeds
    //    `ctx.now()` for any guest that reads the wall clock.
    let executor = WasmtimeExecutor::new()
        .expect("wasmtime engine builds under the default config")
        .with_now(NOW);

    let execute = match executor.execute(&verification) {
        Ok(result) => {
            // `RuntimeResult.attributes` is `#[deprecated]` as of wave
            // 15 (FC-0018 § Aggregation semantics); the read is
            // preserved as backward-compatible observability output
            // and the allow is scoped to the one binding so any *new*
            // read still warns.
            #[allow(deprecated)]
            let attributes_count = result.attributes.entries.len();
            ExecuteOutcome::Ok {
                decision: result.decision,
                grants: result.grants.len(),
                attributes: attributes_count,
            }
        }
        Err(err) => ExecuteOutcome::Err {
            variant: variant_name(&err),
            display: err.to_string(),
        },
    };

    StepOutcome {
        component_id_hex: hex::encode(id),
        component_bytes_len: bytes.len(),
        component_prefix_hex: hex::encode(&bytes[..bytes.len().min(8)]),
        cookie_id_hex: hex::encode(cookie_id),
        envelope_bytes_len: envelope_bytes.len(),
        trusted_count: verification.trusted_signers.len(),
        verified_count: verification.verified_signatures.len(),
        resolved_components: verification.components.len(),
        execute,
    }
}

/// Map a [`WasmtimeExecutorError`] to a stable variant name we can print
/// alongside the `Display` rendering. Kept alongside the outcome type so
/// the transcript can name the failure class cleanly.
fn variant_name(err: &WasmtimeExecutorError) -> &'static str {
    match err {
        WasmtimeExecutorError::Wasmtime(_) => "Wasmtime",
        WasmtimeExecutorError::ComponentParse(_) => "ComponentParse",
        WasmtimeExecutorError::UnsupportedRole(_) => "UnsupportedRole",
        WasmtimeExecutorError::Trap(_) => "Trap",
        WasmtimeExecutorError::MissingComponentBytes(_) => "MissingComponentBytes",
        WasmtimeExecutorError::GuestExplanation(_) => "GuestExplanation",
        WasmtimeExecutorError::ComponentIdMismatch { .. } => "ComponentIdMismatch",
    }
}

fn print_outcome(step: &Step<'_>, outcome: &StepOutcome) {
    println!("  name                 = {}", step.name);
    println!("  component bytes      = {}", outcome.component_bytes_len);
    println!(
        "  component prefix     = 0x{} ...",
        outcome.component_prefix_hex
    );
    println!("  component id         = {}", outcome.component_id_hex);
    println!("  cookie id            = {}", outcome.cookie_id_hex);
    println!("  envelope bytes       = {}", outcome.envelope_bytes_len);
    println!(
        "  trusted signatures   = {}",
        outcome.trusted_count
    );
    println!(
        "  verified signatures  = {}",
        outcome.verified_count
    );
    println!(
        "  resolved components  = {}",
        outcome.resolved_components
    );
    match &outcome.execute {
        ExecuteOutcome::Ok {
            decision,
            grants,
            attributes,
        } => {
            println!("  execute              = Ok");
            println!("  decision             = {:?}", decision);
            println!("  grants               = {}", grants);
            println!("  attributes           = {}", attributes);
        }
        ExecuteOutcome::Err { variant, display } => {
            println!("  execute              = Err::{}", variant);
            println!("  display              = {}", display);
        }
    }
}

fn main() {
    println!("wasm-cookie — FortuneCookie end-to-end demo (wasmtime executor)");
    println!("================================================================");
    println!();

    // ── 1. Allow ─────────────────────────────────────────────────────
    println!("## 1. Allow guest");
    let allow_step = Step {
        name: "allow-guest",
        core_wat: ALLOW_MODULE_WAT,
    };
    let allow_outcome = run_step(&allow_step);
    print_outcome(&allow_step, &allow_outcome);
    println!();
    match &allow_outcome.execute {
        ExecuteOutcome::Ok { decision, .. } => assert_eq!(
            *decision,
            Decision::Allow,
            "allow-guest must return Decision::Allow",
        ),
        ExecuteOutcome::Err { variant, display } => {
            panic!("allow-guest unexpectedly errored: {variant}: {display}")
        }
    }

    // ── 2. Deny ──────────────────────────────────────────────────────
    println!("## 2. Deny guest");
    let deny_step = Step {
        name: "deny-guest",
        core_wat: DENY_MODULE_WAT,
    };
    let deny_outcome = run_step(&deny_step);
    print_outcome(&deny_step, &deny_outcome);
    println!();
    match &deny_outcome.execute {
        ExecuteOutcome::Ok { decision, .. } => match decision {
            Decision::Deny(reason) => {
                // The WAT deliberately leaves the two string slots at
                // zero (linear memory is zero-initialised), which
                // canonically lifts to `code=""` and `message=""`. A
                // richer WAT would allocate a string via `cabi_realloc`
                // and stash pointer/length in the return area; that
                // extra machinery is orthogonal to the FC-0004 shape
                // this demo is exercising.
                assert_eq!(
                    reason,
                    &DenyReason {
                        code: String::new(),
                        message: String::new()
                    },
                    "deny-guest returned unexpected reason: {reason:?}",
                );
                println!(
                    "  note: deny.reason.code and deny.reason.message are empty strings;"
                );
                println!(
                    "        the WAT does not allocate a payload — see README for why."
                );
            }
            other => panic!("deny-guest returned {other:?}, expected Deny"),
        },
        ExecuteOutcome::Err { variant, display } => {
            panic!("deny-guest unexpectedly errored: {variant}: {display}")
        }
    }
    println!();

    // ── 3. Trap ──────────────────────────────────────────────────────
    println!("## 3. Trap guest");
    let trap_step = Step {
        name: "trap-guest",
        core_wat: TRAP_MODULE_WAT,
    };
    let trap_outcome = run_step(&trap_step);
    print_outcome(&trap_step, &trap_outcome);
    println!();
    match &trap_outcome.execute {
        ExecuteOutcome::Err { variant, .. } => {
            assert_eq!(
                *variant, "Trap",
                "trap-guest must surface as WasmtimeExecutorError::Trap",
            );
            println!("  trap-guest surfaced cleanly as WasmtimeExecutorError::Trap.");
        }
        ExecuteOutcome::Ok { decision, .. } => {
            panic!("trap-guest unexpectedly executed to {decision:?}")
        }
    }
    println!();

    println!("All three guests executed as expected — wasm-cookie demo done.");
}
