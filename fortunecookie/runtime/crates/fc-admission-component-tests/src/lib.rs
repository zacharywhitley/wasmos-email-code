//! Host-native test harness for `fc-admission-component`.
//!
//! Exposes a small API — [`Harness`], [`HostState`], and the
//! [`build_signed_cookie`] fixture helper — that integration tests in
//! `tests/` compose to drive real signed FC cookies through the
//! actual wasm component.
//!
//! Pattern:
//! 1. Test builds a signed cookie via [`build_signed_cookie`], picking
//!    the signer's public key + the `static_grants` shape.
//! 2. Test constructs a [`HostState`] that returns that signer as a
//!    trusted anchor and that cookie's bytes on a specific digest.
//! 3. Test constructs a [`Harness`], calls [`Harness::admit`] with a
//!    `WorkloadRequest`, asserts against the returned `Decision`.
//!
//! The pre-built wasm lives at
//! `../fc-admission-component/target/wasm32-unknown-unknown/release/fc_admission_component.wasm`.
//! [`Harness::from_default_path`] resolves it relative to
//! `CARGO_MANIFEST_DIR`; if missing it panics with instructions.

use std::collections::HashMap;
use std::path::PathBuf;

use fc_artifact::Envelope;
use fc_issuer::issue;
use fc_manifest::{InterfaceId, Manifest, Principal, StaticGrant, MANIFEST_VERSION};
use fc_signer_software::Ed25519Signer;

use wasmtime::component::{Component, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};

// Bindgen for the fc-admission world. Wrapped in a submodule so the
// generated symbols namespace cleanly and don't collide with items
// this crate defines.
mod bindings {
    wasmtime::component::bindgen!({
        world: "fc-admission",
        path: "../fc-admission-component/wit",
        imports: { default: trappable },
    });
}

pub use bindings::exports::wasmos::admission::control::Decision;
pub use bindings::exports::wasmos::admission::control::WorkloadRequest;
pub use bindings::fortunecookie::admission_config::config::{
    Error as CfgError, ErrorCategory as CfgErrorCategory, TrustConfig, TrustedSigner,
};
pub use bindings::tegmentum::common::errors::{
    Error as CommonError, ErrorCategory as CommonErrorCategory,
};
pub use bindings::wasmos::runtime::types::Capability;
pub use bindings::FcAdmission;

/// Default relative path from this crate's manifest dir to the
/// pre-built fc-admission-component wasm. Callers who build to a
/// non-standard location construct a [`Harness`] via
/// [`Harness::from_path`] instead.
const DEFAULT_WASM_PATH: &str =
    "../fc-admission-component/target/wasm32-unknown-unknown/release/fc_admission_component.wasm";

/// Host state the test harness threads through the wasmtime store.
/// Carries a canned trust config + a digest-keyed artifact cache;
/// each import implementation reads from here.
#[derive(Debug, Default)]
pub struct HostState {
    pub trust_config: Option<TrustConfig>,
    pub artifacts: HashMap<String, Vec<u8>>,
    #[allow(dead_code)]
    resource_table: ResourceTable,
}

impl HostState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_trust_config(mut self, cfg: TrustConfig) -> Self {
        self.trust_config = Some(cfg);
        self
    }

    pub fn with_artifact(mut self, digest: impl Into<String>, bytes: Vec<u8>) -> Self {
        self.artifacts.insert(digest.into(), bytes);
        self
    }
}

// ─── Host import implementations ────────────────────────────────────────────

impl bindings::fortunecookie::admission_config::config::Host for HostState {
    fn get_trust_config(&mut self) -> wasmtime::Result<Result<TrustConfig, CfgError>> {
        match &self.trust_config {
            Some(c) => Ok(Ok(c.clone())),
            None => Ok(Err(CfgError {
                category: CfgErrorCategory::NotFound,
                message: "test harness: no trust config configured".into(),
            })),
        }
    }
}

impl bindings::host::artifact_fetch::fetch::Host for HostState {
    fn fetch(
        &mut self,
        digest: wasmtime::component::__internal::String,
    ) -> wasmtime::Result<Result<Vec<u8>, CommonError>> {
        match self.artifacts.get(digest.as_str()) {
            Some(b) => Ok(Ok(b.clone())),
            None => Ok(Err(CommonError {
                category: CommonErrorCategory::NotFound,
                message: format!("test harness: no artifact for digest `{}`", digest),
            })),
        }
    }
}

impl bindings::tegmentum::common::errors::Host for HostState {}

// Marker impls for the imported types packages. Both are pure-type
// interfaces (no host functions) but wasmtime's bindgen still
// generates a `Host` trait the linker needs implemented.
impl bindings::wasmos::runtime::types::Host for HostState {}
impl bindings::wasmos::admission::types::Host for HostState {}

// ─── The harness ────────────────────────────────────────────────────────────

/// End-to-end wasm harness. Load once, admit many times.
pub struct Harness {
    engine: Engine,
    component: Component,
    linker: Linker<HostState>,
}

impl Harness {
    /// Resolve the wasm from `CARGO_MANIFEST_DIR/DEFAULT_WASM_PATH`.
    /// Panics with instructions if the file does not exist.
    pub fn from_default_path() -> Self {
        let manifest_dir = env!("CARGO_MANIFEST_DIR");
        let path = PathBuf::from(manifest_dir).join(DEFAULT_WASM_PATH);
        if !path.exists() {
            panic!(
                "fc-admission-component wasm not found at `{}`. \
                 Build it first:\n  \
                 cd {}/../fc-admission-component && cargo component build --release\n\
                 or set an alternate path via Harness::from_path.",
                path.display(),
                manifest_dir,
            );
        }
        Self::from_path(&path)
    }

    /// Load the wasm from an explicit path.
    pub fn from_path(path: &std::path::Path) -> Self {
        let mut config = Config::new();
        config.wasm_component_model(true);
        let engine = Engine::new(&config).expect("wasmtime engine");
        let component = Component::from_file(&engine, path)
            .unwrap_or_else(|e| panic!("load component from {}: {}", path.display(), e));

        let mut linker: Linker<HostState> = Linker::new(&engine);
        // HasSelf<_> tells the linker that the store's state IS the
        // host data — the closure's return type is `&mut HostState`
        // (a reborrow of the store state). Same pattern used by
        // fc-runtime-wasmtime-v48 for its Verifier world.
        bindings::FcAdmission::add_to_linker::<_, wasmtime::component::HasSelf<_>>(
            &mut linker,
            |s: &mut HostState| s,
        )
        .expect("wire host imports into linker");

        Self {
            engine,
            component,
            linker,
        }
    }

    /// Instantiate + invoke `admit` with the given host state and
    /// request. Returns the guest's `Decision`.
    pub fn admit(&self, host: HostState, request: WorkloadRequest) -> Decision {
        let mut store = Store::new(&self.engine, host);
        let inst = bindings::FcAdmission::instantiate(&mut store, &self.component, &self.linker)
            .expect("instantiate fc-admission world");
        inst.wasmos_admission_control()
            .call_admit(&mut store, &request)
            .expect("admit call")
    }
}

// ─── Fixture builder: signed FC cookies with FC-0025 static_grants ─────────

/// Deterministic Ed25519 seed for the fixture signer. Kept as a
/// constant so cookie bytes across tests are reproducible.
pub const DEFAULT_SIGNER_SEED: [u8; 32] = [0x11; 32];

/// The Principal the fixture signer identifies as. Matches the shape
/// operators use in production: `did:web:test.example`.
pub fn default_signer_principal() -> Principal {
    Principal::did_web("test.example")
}

/// A prebuilt signer + trust-config triple for use across tests.
pub struct FixtureSigner {
    pub signer: Ed25519Signer,
    pub principal: Principal,
    pub public_key: [u8; 32],
}

impl FixtureSigner {
    pub fn deterministic() -> Self {
        let principal = default_signer_principal();
        let signer = Ed25519Signer::from_seed(DEFAULT_SIGNER_SEED, principal.clone());
        let public_key = signer.public_key_bytes();
        Self {
            signer,
            principal,
            public_key,
        }
    }

    /// Render this signer as a [`TrustedSigner`] fc-admission accepts.
    pub fn as_trusted_signer(&self) -> TrustedSigner {
        TrustedSigner {
            principal: format!("{}:{}", self.principal.scheme, self.principal.value),
            algorithm: "ed25519".into(),
            key: self.public_key.to_vec(),
        }
    }
}

/// Build a signed root cookie whose manifest carries the supplied
/// `static_grants` map. Returns the encoded envelope bytes.
pub fn build_signed_cookie(
    signer: &FixtureSigner,
    issued: i64,
    expires: Option<i64>,
    static_grants: std::collections::BTreeMap<InterfaceId, StaticGrant>,
) -> Vec<u8> {
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: signer.principal.clone(),
        issued,
        not_before: None,
        expires,
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata: Default::default(),
        delegation_constraints: Default::default(),
        static_grants: Some(static_grants),
        security_model_id: None,
    };
    issue(&manifest, &Default::default(), &signer.signer).expect("sign envelope")
}

/// Convenience: compute the SHA-256 hex of an envelope's canonical
/// payload — the same hex the fc-admission-component's `digest_matches`
/// helper expects to see prefixed with `sha256:`.
pub fn envelope_cookie_id_hex(envelope_bytes: &[u8]) -> String {
    let env = Envelope::parse(envelope_bytes).expect("parse envelope");
    let table = fc_signature::SignatureTable::parse(&env.cose_sign_bytes).expect("parse table");
    use sha2::{Digest, Sha256};
    let hash: [u8; 32] = Sha256::digest(&table.payload).into();
    hex32(&hash)
}

fn hex32(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

/// Build a [`WorkloadRequest`] with the given digest, requested caps,
/// and a canonical `admission-time` metadata entry.
pub fn workload_request(
    digest: impl Into<String>,
    requested_caps: Vec<Capability>,
    admission_time: i64,
) -> WorkloadRequest {
    WorkloadRequest {
        digest: digest.into(),
        requested_caps,
        metadata: vec![("admission-time".into(), admission_time.to_string())],
    }
}
