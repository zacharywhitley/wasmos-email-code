//! ADR-0029 wasmos-native host bindings for the FortuneCookie
//! sibling packages the FC-0004 verifier world imports.
//!
//! Successor arc to the `wasmtime::component::bindgen!` invocation
//! in `fc-runtime-wasmtime-v48`. Each host trait defined here compiles
//! against nothing but wasmos-runtime-api primitives + the sibling
//! `fc-*` value crates — no `wasmtime::Store`, no bindgen-generated
//! resource wrappers, no `wasmtime::Result` in the signatures. A
//! caller wires the collection onto any wasmos runtime by chaining
//! each host's [`install_on`](GrantsHost::install_on) call.
//!
//! # Interfaces covered by this slice
//!
//! - [`fortunecookie:authorization/grants@0.1.0`](GrantsHost) —
//!   `list` and `grant-for`. Read-only view of the effective grants
//!   held by the caller's component instance (FC-0009).
//! - [`fortunecookie:broker/registry@0.1.0`](RegistryHost) —
//!   `list-interfaces` and `has`. Read-only reflection over the
//!   runtime's [`BrokerRegistry`](fc_broker_registry::BrokerRegistry)
//!   (FC-0015 § Migration path step 4).
//!
//! Subsequent slices in the arc will add
//! `fortunecookie:evidence/signatures`,
//! `fortunecookie:types/context` (the `ctx` resource with FC-0004's
//! self-name / cookie-id / delegation-chain / now / get / all /
//! config / log methods), and the marker `Host` impls for the
//! `fortunecookie:core/types` + `fortunecookie:types/types` shared
//! vocabulary packages.
//!
//! # Wire form
//!
//! The FC-0009 constraint variant uses `tuple<string, X>` payloads.
//! Following the [`fc-broker-attenuation-host`] precedent, each case
//! is represented here as a named-field record so the
//! `WitVariant` derive can classify it via the single-tuple case
//! shape. A future FC-0009 revision may align the WIT wire form to
//! records directly; until then, guests hitting these interfaces
//! through the wasmos path see the record shape.
//!
//! [`fc-broker-attenuation-host`]: https://docs.rs/fc-broker-attenuation-host

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::sync::Arc;

use std::collections::HashSet;

use fc_broker::{
    Constraint as BrokerConstraint, EffectiveGrant as BrokerEffectiveGrant,
    GrantProvenance as BrokerProvenance, InterfaceId as BrokerInterfaceId,
    SignerRef as BrokerSignerRef,
};
use fc_broker_registry::BrokerRegistry;
use fc_signature::{Algorithm, Principal as BrokerPrincipal, SignatureTable};
use sha2::{Digest, Sha256, Sha384, Sha512};
use sha3::{Sha3_256, Sha3_384, Sha3_512};
use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, RuntimeError, RuntimeResult, WitRecord, WitVariant,
};

// ═══════════════════════════════════════════════════════════════════════════
// Shared WIT records
// ═══════════════════════════════════════════════════════════════════════════

/// Canonical WIT identity of an interface. Mirrors the FC-0009
/// `interface-id` record.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct InterfaceId {
    /// WIT namespace, e.g. `wasi`.
    pub namespace: String,
    /// WIT package, e.g. `filesystem`.
    pub package: String,
    /// WIT interface, e.g. `types`.
    pub interface: String,
    /// Semver-compatible version, e.g. `0.2.6`.
    pub version: String,
}

impl InterfaceId {
    fn from_broker(b: &BrokerInterfaceId) -> Self {
        Self {
            namespace: b.namespace.clone(),
            package: b.package.clone(),
            interface: b.interface.clone(),
            version: b.version.clone(),
        }
    }

    fn to_broker(&self) -> BrokerInterfaceId {
        BrokerInterfaceId::new(
            &self.namespace,
            &self.package,
            &self.interface,
            &self.version,
        )
    }
}

/// Reference to a principal that signed the cookie underlying a
/// grant. Mirrors the FC-0009 `signer-ref` record.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct SignerRef {
    /// Signer scheme, e.g. `did:web`.
    pub kind: String,
    /// Scheme-specific identifier.
    pub value: String,
}

impl SignerRef {
    fn from_broker(b: &BrokerSignerRef) -> Self {
        Self {
            kind: b.kind.clone(),
            value: b.value.clone(),
        }
    }
}

/// Unforgeable provenance record attached to every effective grant.
/// Mirrors the FC-0009 `grant-provenance` record.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct GrantProvenance {
    /// SHA-256 of the canonical manifest that produced this grant.
    /// Wire form is a byte string.
    pub cookie_id: Vec<u8>,
    /// Signers that endorsed the cookie carrying this grant.
    pub signers: Vec<SignerRef>,
    /// SHA-256 over the concatenated ancestor cookie ids. `None`
    /// when the cookie is not a delegate.
    pub delegation_chain: Option<Vec<u8>>,
    /// POSIX time (seconds since UNIX epoch) at which the grant
    /// was issued.
    pub issued_at: i64,
}

impl GrantProvenance {
    fn from_broker(b: &BrokerProvenance) -> Self {
        Self {
            cookie_id: b.cookie_id.to_vec(),
            signers: b.signers.iter().map(SignerRef::from_broker).collect(),
            delegation_chain: b.delegation_chain.map(|c| c.to_vec()),
            issued_at: b.issued_at,
        }
    }
}

/// Named-field payload for the `string-value` constraint case.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct StringConstraint {
    /// Constraint key.
    pub key: String,
    /// String value.
    pub value: String,
}

/// Named-field payload for `bytes-value`.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct BytesConstraint {
    /// Constraint key.
    pub key: String,
    /// Opaque bytes.
    pub value: Vec<u8>,
}

/// Named-field payload for `integer-value`.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct IntegerConstraint {
    /// Constraint key.
    pub key: String,
    /// Signed 64-bit value.
    pub value: i64,
}

/// Named-field payload for `boolean-value`.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct BooleanConstraint {
    /// Constraint key.
    pub key: String,
    /// Boolean value.
    pub value: bool,
}

/// Named-field payload for `list-string-value`.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct ListStringConstraint {
    /// Constraint key.
    pub key: String,
    /// Ordered list of string values.
    pub value: Vec<String>,
}

/// Typed constraint payload — mirrors the FC-0009 constraint variant.
/// Each case wraps a named-field payload record so the wasmos
/// classifier can handle it via the `WitVariant` single-tuple shape.
#[derive(Debug, Clone, PartialEq, Eq, WitVariant)]
pub enum Constraint {
    /// `key: string`, `value: string`.
    StringValue(StringConstraint),
    /// `key: string`, `value: list<u8>`.
    BytesValue(BytesConstraint),
    /// `key: string`, `value: s64`.
    IntegerValue(IntegerConstraint),
    /// `key: string`, `value: bool`.
    BooleanValue(BooleanConstraint),
    /// `key: string`, `value: list<string>`.
    ListStringValue(ListStringConstraint),
}

impl Constraint {
    fn from_broker(b: &BrokerConstraint) -> Self {
        match b {
            BrokerConstraint::StringValue(k, v) => Constraint::StringValue(StringConstraint {
                key: k.clone(),
                value: v.clone(),
            }),
            BrokerConstraint::BytesValue(k, v) => Constraint::BytesValue(BytesConstraint {
                key: k.clone(),
                value: v.clone(),
            }),
            BrokerConstraint::IntegerValue(k, v) => Constraint::IntegerValue(IntegerConstraint {
                key: k.clone(),
                value: *v,
            }),
            BrokerConstraint::BooleanValue(k, v) => Constraint::BooleanValue(BooleanConstraint {
                key: k.clone(),
                value: *v,
            }),
            BrokerConstraint::ListStringValue(k, v) => {
                Constraint::ListStringValue(ListStringConstraint {
                    key: k.clone(),
                    value: v.clone(),
                })
            }
        }
    }
}

/// A grant description as materialised by the broker after host-side
/// attenuation. Mirrors the FC-0009 `effective-grant` record.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct EffectiveGrant {
    /// The WIT interface the grant covers.
    pub interface: InterfaceId,
    /// Optional resource class within the interface.
    pub resource: Option<String>,
    /// The operations authorised by this grant.
    pub operations: Vec<String>,
    /// The constraints narrowing the grant.
    pub constraints: Vec<Constraint>,
    /// Optional POSIX-time expiry.
    pub expires_at: Option<i64>,
    /// Unforgeable provenance attached by the runtime.
    pub provenance: GrantProvenance,
}

impl EffectiveGrant {
    fn from_broker(b: &BrokerEffectiveGrant) -> Self {
        Self {
            interface: InterfaceId::from_broker(&b.interface),
            resource: b.resource.clone(),
            operations: b.operations.clone(),
            constraints: b.constraints.iter().map(Constraint::from_broker).collect(),
            expires_at: b.expires_at,
            provenance: GrantProvenance::from_broker(&b.provenance),
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// fortunecookie:authorization/grants@0.1.0
// ═══════════════════════════════════════════════════════════════════════════

/// Canonical wasmos interface identity — matches the WIT path.
pub const GRANTS_INTERFACE_NAME: &str = "fortunecookie:authorization/grants@0.1.0";

/// Host-side state for the `grants` interface.
///
/// Wraps the per-verification effective grant set the executor's
/// [`fc_runtime::GrantProvider`] returned for the current cookie id.
/// The set is immutable for the lifetime of the host — a fresh
/// [`GrantsHost`] is constructed for each verification.
#[derive(Debug, Clone)]
pub struct GrantsHost {
    grants: Arc<Vec<BrokerEffectiveGrant>>,
}

impl GrantsHost {
    /// Wrap `grants` in a fresh host.
    #[must_use]
    pub fn new(grants: Vec<BrokerEffectiveGrant>) -> Self {
        Self {
            grants: Arc::new(grants),
        }
    }

    /// Wrap an empty grant set. Convenient default when no
    /// [`fc_runtime::GrantProvider`] is configured.
    #[must_use]
    pub fn empty() -> Self {
        Self::new(Vec::new())
    }

    /// Access the underlying broker-typed grants (host code path).
    #[must_use]
    pub fn grants(&self) -> &[BrokerEffectiveGrant] {
        &self.grants
    }

    /// Register `self` on `imports` under [`GRANTS_INTERFACE_NAME`].
    /// Returns the updated `HostImports` for chained-registration
    /// style (see [`wasmos_runtime_api::HostImports::register_sync`]).
    #[must_use]
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(GRANTS_INTERFACE_NAME, self)
    }
}

#[host_iface(sync)]
impl GrantsHost {
    /// `list() -> list<effective-grant>`.
    #[method("list")]
    fn list(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Vec<EffectiveGrant>> {
        Ok(self.grants.iter().map(EffectiveGrant::from_broker).collect())
    }

    /// `grant-for(iface: interface-id) -> option<effective-grant>`.
    #[method("grant-for")]
    fn grant_for(
        &self,
        _ctx: &mut HostCallContext<'_>,
        iface: InterfaceId,
    ) -> RuntimeResult<Option<EffectiveGrant>> {
        let needle = iface.to_broker();
        let hit = self
            .grants
            .iter()
            .find(|g| g.interface == needle)
            .map(EffectiveGrant::from_broker);
        Ok(hit)
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// fortunecookie:broker/registry@0.1.0
// ═══════════════════════════════════════════════════════════════════════════

/// Canonical wasmos interface identity for the FC-0015 registry
/// reflection interface.
pub const REGISTRY_INTERFACE_NAME: &str = "fortunecookie:broker/registry@0.1.0";

/// Host-side state for the `registry` interface.
///
/// Wraps an [`Arc<BrokerRegistry>`] — the shared, immutable-after-
/// startup index the runtime uses to route capability materialisation.
/// `list-interfaces` and `has` are cheap lookups against the same
/// underlying map [`BrokerRegistry`] itself exposes.
#[derive(Clone)]
pub struct RegistryHost {
    registry: Arc<BrokerRegistry>,
}

impl std::fmt::Debug for RegistryHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegistryHost")
            .field("interfaces", &self.registry.known_interfaces().len())
            .finish()
    }
}

impl RegistryHost {
    /// Wrap `registry` in a fresh host.
    #[must_use]
    pub fn new(registry: Arc<BrokerRegistry>) -> Self {
        Self { registry }
    }

    /// Register `self` on `imports` under
    /// [`REGISTRY_INTERFACE_NAME`].
    #[must_use]
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(REGISTRY_INTERFACE_NAME, self)
    }
}

#[host_iface(sync)]
impl RegistryHost {
    /// `list-interfaces() -> list<interface-id>`.
    #[method("list-interfaces")]
    fn list_interfaces(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Vec<InterfaceId>> {
        Ok(self
            .registry
            .known_interfaces()
            .iter()
            .map(InterfaceId::from_broker)
            .collect())
    }

    /// `has(iface: interface-id) -> bool`.
    #[method("has")]
    fn has(
        &self,
        _ctx: &mut HostCallContext<'_>,
        iface: InterfaceId,
    ) -> RuntimeResult<bool> {
        let needle = iface.to_broker();
        Ok(self.registry.get(&needle).is_some())
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// fortunecookie:evidence/signatures@0.1.0
// ═══════════════════════════════════════════════════════════════════════════

/// Canonical wasmos interface identity — matches the FC-0006 WIT
/// interface path with the version tag.
pub const SIGNATURES_INTERFACE_NAME: &str = "fortunecookie:evidence/signatures@0.1.0";

/// Custom evidence `kind` marker set by the host to indicate an entry
/// that verified cryptographically at admission time. The `data` byte
/// is `0x01` for verified, `0x00` for structural-only trust.
const EVIDENCE_KIND_VERIFIED: &str = "fc.verified";

/// Human-readable enumeration of the IANA hash names
/// [`SignaturesHost::get_signed_digest`] recognises. Used verbatim
/// in the error message so guests receiving `Err` can enumerate the
/// supported set without a separate discovery call.
const SUPPORTED_HASH_NAMES: &str =
    "sha-256, sha-384, sha-512, sha3-256, sha3-384, sha3-512";

/// Opaque handle to a signature entry, keyed by wire order.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct SignatureId {
    /// Zero-based index into the signature table.
    pub index: u32,
}

/// Short descriptor of a single signature entry.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct SignatureInfo {
    /// FC-0003 principal, rendered as text (`did:web:host`,
    /// `did:key:…`, `spiffe://…`, `opaque:…`).
    pub signer: String,
    /// COSE algorithm identifier, e.g. `EdDSA` / `ES256`.
    pub algorithm: String,
    /// The `kid` protected-header value, if present.
    pub kid: Option<Vec<u8>>,
    /// Signer-supplied POSIX time, if present.
    pub issued_at: Option<i64>,
}

/// One entry in a signature's evidence list.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct EvidenceEntry {
    /// Slug identifying the evidence class, e.g. `cert-chain`,
    /// `rekor-inclusion`, `tpm-attestation`, `fc.verified`, or
    /// `cose-header-<N>` for unrecognised numeric labels.
    pub kind: String,
    /// CBOR-encoded evidence payload (or `[0x01]` / `[0x00]` for the
    /// `fc.verified` marker).
    pub data: Vec<u8>,
}

/// Host-side state for the `signatures` interface. Wraps the
/// [`SignatureTable`] parsed by `fc-verify`, together with the
/// verifier-side trust decision (which entries verified against a
/// configured key vs. matched structurally only) and the external
/// AAD used during verification.
#[derive(Debug, Clone)]
pub struct SignaturesHost {
    table: SignatureTable,
    verified: HashSet<usize>,
    trusted: HashSet<usize>,
    external_aad: Vec<u8>,
}

impl SignaturesHost {
    /// Wrap the freshly-verified table + verifier trust decision +
    /// external AAD in a fresh host.
    #[must_use]
    pub fn new(
        table: SignatureTable,
        verified: HashSet<usize>,
        trusted: HashSet<usize>,
        external_aad: Vec<u8>,
    ) -> Self {
        Self {
            table,
            verified,
            trusted,
            external_aad,
        }
    }

    /// Register `self` on `imports` under
    /// [`SIGNATURES_INTERFACE_NAME`].
    #[must_use]
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(SIGNATURES_INTERFACE_NAME, self)
    }

    fn entry(&self, id: &SignatureId) -> Result<&fc_signature::SignatureEntry, RuntimeError> {
        self.table
            .entries
            .get(id.index as usize)
            .ok_or_else(|| out_of_range_signature(id.index))
    }
}

fn out_of_range_signature(index: u32) -> RuntimeError {
    RuntimeError::msg(format!(
        "fortunecookie:evidence/signatures: signature-id.index {index} is out of range for \
         the current signature table"
    ))
}

fn algorithm_name(alg: Algorithm) -> &'static str {
    match alg {
        Algorithm::EdDSA => "EdDSA",
        Algorithm::ES256 => "ES256",
        Algorithm::ES384 => "ES384",
        Algorithm::PS256 => "PS256",
    }
}

fn render_principal(p: &BrokerPrincipal) -> String {
    match p {
        BrokerPrincipal::DidWeb(s) => format!("did:web:{s}"),
        BrokerPrincipal::DidKey(s) => format!("did:key:{s}"),
        BrokerPrincipal::Spiffe(s) => format!("spiffe:{s}"),
        BrokerPrincipal::Opaque(s) => format!("opaque:{s}"),
    }
}

#[host_iface(sync)]
impl SignaturesHost {
    /// `list() -> list<signature-id>`.
    #[method("list")]
    fn list(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Vec<SignatureId>> {
        Ok(self
            .table
            .entries
            .iter()
            .enumerate()
            .map(|(i, _)| SignatureId { index: i as u32 })
            .collect())
    }

    /// `info(id: signature-id) -> signature-info`.
    #[method("info")]
    fn info(
        &self,
        _ctx: &mut HostCallContext<'_>,
        id: SignatureId,
    ) -> RuntimeResult<SignatureInfo> {
        let entry = self.entry(&id)?;
        Ok(SignatureInfo {
            signer: render_principal(&entry.signer),
            algorithm: algorithm_name(entry.algorithm).to_string(),
            kid: entry.kid.clone(),
            issued_at: entry.issued_at,
        })
    }

    /// `get-signature(id: signature-id) -> list<u8>`.
    #[method("get-signature")]
    fn get_signature(
        &self,
        _ctx: &mut HostCallContext<'_>,
        id: SignatureId,
    ) -> RuntimeResult<Vec<u8>> {
        Ok(self.entry(&id)?.signature.clone())
    }

    /// `get-protected-header(id: signature-id) -> list<u8>`.
    #[method("get-protected-header")]
    fn get_protected_header(
        &self,
        _ctx: &mut HostCallContext<'_>,
        id: SignatureId,
    ) -> RuntimeResult<Vec<u8>> {
        Ok(self.entry(&id)?.protected_header_bytes.clone())
    }

    /// `get-signed-payload() -> list<u8>`.
    #[method("get-signed-payload")]
    fn get_signed_payload(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Vec<u8>> {
        Ok(self.table.payload.clone())
    }

    /// `get-signed-digest(algorithm: string) -> list<u8>`.
    #[method("get-signed-digest")]
    fn get_signed_digest(
        &self,
        _ctx: &mut HostCallContext<'_>,
        algorithm: String,
    ) -> RuntimeResult<Vec<u8>> {
        // IANA hash-name comparison is case-insensitive per the IANA
        // registry; normalising to lower-case gives us that. The
        // dashed form (`sha-256`, `sha-384`, `sha-512`) is the
        // canonical IANA registry key (RFC 6920 §5); the un-dashed
        // alias (`sha256`, `sha384`, `sha512`) is accepted for
        // signers that follow the OpenSSL / JOSE convention. SHA-3
        // names are already dashed on the wire (`sha3-256`, …) so
        // there is no alias to accept.
        let normalised = algorithm.to_ascii_lowercase();
        let payload = &self.table.payload;
        match normalised.as_str() {
            "sha-256" | "sha256" => {
                let mut hasher = Sha256::new();
                hasher.update(payload);
                Ok(hasher.finalize().to_vec())
            }
            "sha-384" | "sha384" => {
                let mut hasher = Sha384::new();
                hasher.update(payload);
                Ok(hasher.finalize().to_vec())
            }
            "sha-512" | "sha512" => {
                let mut hasher = Sha512::new();
                hasher.update(payload);
                Ok(hasher.finalize().to_vec())
            }
            "sha3-256" => {
                let mut hasher = Sha3_256::new();
                hasher.update(payload);
                Ok(hasher.finalize().to_vec())
            }
            "sha3-384" => {
                let mut hasher = Sha3_384::new();
                hasher.update(payload);
                Ok(hasher.finalize().to_vec())
            }
            "sha3-512" => {
                let mut hasher = Sha3_512::new();
                hasher.update(payload);
                Ok(hasher.finalize().to_vec())
            }
            other => Err(RuntimeError::msg(format!(
                "fortunecookie:evidence/signatures.get-signed-digest: unsupported hash \
                 name {other:?} (supported: {SUPPORTED_HASH_NAMES})"
            ))),
        }
    }

    /// `get-evidence(id: signature-id) -> list<evidence-entry>`.
    ///
    /// Two-part surface, emitted in this exact order (FC-0006 §
    /// Registered evidence labels):
    ///
    /// 1. A host-generated `fc.verified` tag — always first —
    ///    recording whether this entry verified cryptographically at
    ///    admission. The `data` byte is `0x01` for verified, `0x00`
    ///    for structural-only trust.
    /// 2. Every [`fc_signature::EvidenceEntry`] parsed off this
    ///    `COSE_Signature` protected header, in the exact wire order
    ///    fc-signature preserved.
    #[method("get-evidence")]
    fn get_evidence(
        &self,
        _ctx: &mut HostCallContext<'_>,
        id: SignatureId,
    ) -> RuntimeResult<Vec<EvidenceEntry>> {
        let entry = self.entry(&id)?;
        let idx = id.index as usize;
        let verified = self.verified.contains(&idx);
        let mut out: Vec<EvidenceEntry> = Vec::with_capacity(1 + entry.evidence.len());
        out.push(EvidenceEntry {
            kind: EVIDENCE_KIND_VERIFIED.to_string(),
            data: vec![u8::from(verified)],
        });
        for extra in &entry.evidence {
            out.push(EvidenceEntry {
                kind: extra.kind.clone(),
                data: extra.data.clone(),
            });
        }
        Ok(out)
    }

    /// `get-external-aad() -> list<u8>`.
    #[method("get-external-aad")]
    fn get_external_aad(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Vec<u8>> {
        Ok(self.external_aad.clone())
    }

    /// `is-trusted(id: signature-id) -> bool`.
    #[method("is-trusted")]
    fn is_trusted(
        &self,
        _ctx: &mut HostCallContext<'_>,
        id: SignatureId,
    ) -> RuntimeResult<bool> {
        let idx = id.index as usize;
        if idx >= self.table.entries.len() {
            return Err(out_of_range_signature(id.index));
        }
        Ok(self.trusted.contains(&idx))
    }

    /// `is-verified(id: signature-id) -> bool`.
    #[method("is-verified")]
    fn is_verified(
        &self,
        _ctx: &mut HostCallContext<'_>,
        id: SignatureId,
    ) -> RuntimeResult<bool> {
        let idx = id.index as usize;
        if idx >= self.table.entries.len() {
            return Err(out_of_range_signature(id.index));
        }
        Ok(self.verified.contains(&idx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_interface_name_pins_the_fc_0009_version() {
        assert_eq!(
            GRANTS_INTERFACE_NAME,
            "fortunecookie:authorization/grants@0.1.0"
        );
    }

    #[test]
    fn registry_interface_name_pins_the_fc_0015_version() {
        assert_eq!(REGISTRY_INTERFACE_NAME, "fortunecookie:broker/registry@0.1.0");
    }

    #[test]
    fn grants_host_starts_empty() {
        let host = GrantsHost::empty();
        assert!(host.grants().is_empty());
    }

    #[test]
    fn constraint_round_trips_through_broker_shape() {
        // String
        let s = BrokerConstraint::StringValue("k".into(), "v".into());
        let wit = Constraint::from_broker(&s);
        match wit {
            Constraint::StringValue(p) => {
                assert_eq!(p.key, "k");
                assert_eq!(p.value, "v");
            }
            other => panic!("expected StringValue, got {other:?}"),
        }
        // Integer
        let i = BrokerConstraint::IntegerValue("n".into(), 42);
        match Constraint::from_broker(&i) {
            Constraint::IntegerValue(p) => {
                assert_eq!(p.key, "n");
                assert_eq!(p.value, 42);
            }
            other => panic!("expected IntegerValue, got {other:?}"),
        }
    }

    #[test]
    fn interface_id_round_trips() {
        let broker = BrokerInterfaceId::new("wasi", "filesystem", "types", "0.2.6");
        let wit = InterfaceId::from_broker(&broker);
        assert_eq!(wit.namespace, "wasi");
        assert_eq!(wit.package, "filesystem");
        let back = wit.to_broker();
        assert_eq!(back.canonical(), "wasi:filesystem/types@0.2.6");
    }

    #[test]
    fn signatures_interface_name_pins_the_fc_0006_version() {
        assert_eq!(
            SIGNATURES_INTERFACE_NAME,
            "fortunecookie:evidence/signatures@0.1.0"
        );
    }

    #[test]
    fn signatures_host_reads_an_empty_table() {
        let host = SignaturesHost::new(
            SignatureTable {
                entries: Vec::new(),
                payload: Vec::new(),
                body_protected_bytes: Vec::new(),
            },
            HashSet::new(),
            HashSet::new(),
            Vec::new(),
        );
        // Table with no entries — list() returns empty, payload
        // + external AAD are trivially empty.
        assert!(host.table.entries.is_empty());
        assert!(host.table.payload.is_empty());
        assert!(host.external_aad.is_empty());
    }

    #[test]
    fn algorithm_name_renders_the_four_fc_0006_algorithms() {
        assert_eq!(algorithm_name(Algorithm::EdDSA), "EdDSA");
        assert_eq!(algorithm_name(Algorithm::ES256), "ES256");
        assert_eq!(algorithm_name(Algorithm::ES384), "ES384");
        assert_eq!(algorithm_name(Algorithm::PS256), "PS256");
    }

    #[test]
    fn render_principal_covers_the_four_fc_0003_schemes() {
        assert_eq!(
            render_principal(&BrokerPrincipal::DidWeb("host.example".into())),
            "did:web:host.example"
        );
        assert_eq!(
            render_principal(&BrokerPrincipal::DidKey("z6M...".into())),
            "did:key:z6M..."
        );
        assert_eq!(
            render_principal(&BrokerPrincipal::Spiffe("//svc/id".into())),
            "spiffe://svc/id"
        );
        assert_eq!(
            render_principal(&BrokerPrincipal::Opaque("literal".into())),
            "opaque:literal"
        );
    }
}
