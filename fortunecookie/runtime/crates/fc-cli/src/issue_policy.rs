//! Implementation of `fc issue policy`.
//!
//! `fc issue policy` is an operator-facing shortcut that produces a
//! wasmos-shaped policy cookie (see wasmos ADR-0002 §What wasmos
//! publishes to FC) without the operator having to hand-write the full
//! FC-0002 manifest JSON that `fc issue --manifest ...` consumes.
//!
//! The command takes:
//!
//! * `--menu <path>` — a compact JSON menu spec listing the
//!   interfaces + operations + optional per-interface constraints the
//!   policy grants.
//! * `--anchor-key <hex-or-path>` — the wasmos anchor signing key,
//!   interpreted per `--algorithm` in exactly the same three shapes
//!   `fc issue --signer` accepts.
//! * `--issuer-principal <colon-form>` — the FC-issuer principal
//!   downstream admission runtimes should honour when they see this
//!   cookie chain. Recorded on the manifest's metadata for now (see
//!   the open question below) until a real static-delegate component
//!   lands.
//! * `--expires <posix-ts>` — the cookie's expiry.
//! * `--out <path>` — where the signed envelope bytes land.
//!
//! Under the hood the subcommand:
//!
//! 1. Loads and validates the menu JSON.
//! 2. Loads the anchor key from `--anchor-key` per `--algorithm`.
//! 3. Builds an in-memory [`fc_manifest::Manifest`] with:
//!    * `issuer` taken from the menu's `issuer` field (colon-form).
//!    * `issued` from `--issued-at` (or wall-clock if omitted).
//!    * `expires` from `--expires`.
//!    * `delegation_constraints` populated one entry per grant. The
//!      grant's `operations` list becomes a
//!      `Constraint::ListStringValue("operations", …)` sub-key, and
//!      each `constraints[]` entry maps to the corresponding
//!      [`fc_manifest::Constraint`] variant.
//!    * A metadata entry `wasmos.issuer-principal` carrying the
//!      colon-form of `--issuer-principal`.
//! 4. Signs the manifest via [`fc_issuer::issue`].
//! 5. Writes the envelope bytes to `--out`.
//!
//! ## Open question — static delegate component
//!
//! wasmos ADR-0002 describes the target policy cookie as also
//! embedding a `delegate` component whose output authorises the
//! `--issuer-principal`. Compiling a wasm delegate component from
//! scratch is out of scope for this shortcut, so this revision carries
//! the FC-issuer principal via the manifest's `metadata` bag under the
//! well-known key `wasmos.issuer-principal`. A future revision should
//! replace metadata carriage with a real static delegate declaration
//! (see [FC-0009] narrowing constraints and the
//! [`fc-broker`](fc_broker) authorisation model) once a compiled
//! delegate component is available.
//!
//! ## Exit codes
//!
//! - [`ExitCode::Allow`] (0) on success.
//! - [`ExitCode::Config`] (65) when the anchor key material cannot be
//!   loaded or a `--menu` / `--expires` sanity gate fails.
//! - [`ExitCode::Framing`] (64) when the menu JSON is malformed or the
//!   issuer refuses to sign.
//! - [`ExitCode::IssueOutput`] (71) when writing the envelope bytes to
//!   `--out` fails.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use fc_manifest::{Constraint, InterfaceId, Manifest, MetadataValue, Principal, MANIFEST_VERSION};
use serde::Deserialize;

use crate::issue::IssueError;
use crate::signing_common::{load_signer, read_manifest_bytes, resolve_manifest_cap};
use crate::{ExitCode, IssuePolicyArgs};

/// Metadata key under which the FC-issuer principal is carried on the
/// emitted policy cookie until a real static delegate component
/// replaces the metadata-carriage stopgap (see module docs).
pub const WASMOS_ISSUER_PRINCIPAL_KEY: &str = "wasmos.issuer-principal";

/// Well-known constraint key used to carry the operations list a
/// grant exposes. Pins the "operations" convention so downstream
/// broker code can grep for it without a string dance.
pub const OPERATIONS_CONSTRAINT_KEY: &str = "operations";

/// Run `fc issue policy`. Returns the exit code.
///
/// See the module docstring for the six-step outline.
pub fn run(args: &IssuePolicyArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
    // 0. Resolve the effective menu-file cap. Menus are read from disk
    //    (not stdin) so the cap only affects an accidental `--menu -`
    //    invocation; still, resolving it here keeps the diagnostic
    //    close to any future `--menu-cap` flag we want to add.
    let cap = match resolve_manifest_cap(None) {
        Ok(cap) => cap,
        Err(e) => {
            let _ = writeln!(stderr, "fc issue policy: {e}");
            return ExitCode::Config;
        }
    };

    // 1. Load and parse the menu JSON.
    let menu = match load_menu(&args.menu, cap) {
        Ok(m) => m,
        Err(PolicyError::Framing(msg)) => {
            let _ = writeln!(stderr, "fc issue policy: {msg}");
            return ExitCode::Framing;
        }
        Err(PolicyError::Config(msg)) => {
            let _ = writeln!(stderr, "fc issue policy: {msg}");
            return ExitCode::Config;
        }
    };

    // 2. Parse the menu's `issuer` (colon-form) and the flag's
    //    `--issuer-principal` (also colon-form) into Principal values.
    let issuer = match parse_principal_colon(&menu.issuer) {
        Ok(p) => p,
        Err(msg) => {
            let _ = writeln!(
                stderr,
                "fc issue policy: menu.issuer `{}`: {msg}",
                menu.issuer,
            );
            return ExitCode::Framing;
        }
    };
    let fc_issuer_principal = match parse_principal_colon(&args.issuer_principal) {
        Ok(p) => p,
        Err(msg) => {
            let _ = writeln!(
                stderr,
                "fc issue policy: --issuer-principal `{}`: {msg}",
                args.issuer_principal,
            );
            return ExitCode::Framing;
        }
    };

    // 3. Translate the menu grants into the manifest's
    //    delegation_constraints shape.
    let delegation_constraints = match build_menu_grants(&menu.grants) {
        Ok(m) => m,
        Err(PolicyError::Framing(msg)) => {
            let _ = writeln!(stderr, "fc issue policy: {msg}");
            return ExitCode::Framing;
        }
        Err(PolicyError::Config(msg)) => {
            let _ = writeln!(stderr, "fc issue policy: {msg}");
            return ExitCode::Config;
        }
    };

    // 4. Wall-clock issued fallback. `--issued-at` overrides.
    let issued = args.issued_at.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    });

    // 5. Metadata: carry the FC-issuer principal so a downstream
    //    admission runtime can authorise it without a compiled
    //    delegate component. See the module docstring's open question.
    let mut metadata: BTreeMap<String, MetadataValue> = BTreeMap::new();
    metadata.insert(
        WASMOS_ISSUER_PRINCIPAL_KEY.to_string(),
        MetadataValue::Text(principal_to_colon(&fc_issuer_principal)),
    );

    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer,
        issued,
        not_before: None,
        expires: Some(args.expires),
        nonce: None,
        components: vec![],
        graph: None,
        delegation: None,
        metadata,
        delegation_constraints,
        // FC-0025 — `fc issue policy` translates the menu into
        // `delegation_constraints` (see `build_menu_grants`); a
        // future revision may also populate `static_grants` for
        // admission-optimised deployments per FC-0025 §Verifier
        // semantics.
        static_grants: None,
        security_model_id: None,
    };

    // 6. Load the anchor key. Same three-shape interpretation
    //    `fc issue --signer` uses; keeps the operator's mental model
    //    aligned across the two producer subcommands.
    let signer = match load_signer(args.algorithm, &args.anchor_key, manifest.issuer.clone()) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "fc issue policy: anchor key: {e}");
            return ExitCode::Config;
        }
    };

    // 7. Assemble the envelope through fc_issuer. Same error shape
    //    `fc issue` uses so operator-facing diagnostics stay
    //    consistent.
    let bytes = match fc_issuer::issue(&manifest, &BTreeMap::new(), signer.as_ref()) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(stderr, "fc issue policy: assemble: {e}");
            return ExitCode::Framing;
        }
    };

    // 8. Write the bytes out. Reuses `ExitCode::IssueOutput` (71) so a
    //    shell wrapper can wire disk-full / permission errors to the
    //    same retry path `fc issue` uses.
    if let Err(e) = std::fs::write(&args.out, &bytes) {
        let _ = writeln!(
            stderr,
            "fc issue policy: writing output {}: {e}",
            args.out.display(),
        );
        return ExitCode::IssueOutput;
    }

    let _ = writeln!(
        stdout,
        "fc issue policy: wrote {} bytes to {}",
        bytes.len(),
        args.out.display(),
    );
    ExitCode::Allow
}

/// Internal error surface for the load-menu / build-grants path.
///
/// Every variant maps onto exactly one [`ExitCode`] by the top-level
/// `run` dispatcher: `Framing` → [`ExitCode::Framing`], `Config` →
/// [`ExitCode::Config`]. Kept minimal because the shipping path only
/// distinguishes those two categories on the input side; downstream
/// signer-loading and envelope-write failures surface directly.
#[derive(Debug)]
pub(crate) enum PolicyError {
    /// Malformed JSON, unknown interface, duplicate constraint key —
    /// anything on the schema surface. Routes to [`ExitCode::Framing`].
    Framing(String),
    /// Menu file could not be read / anchor key missing / other
    /// configuration-level failure. Routes to [`ExitCode::Config`].
    Config(String),
}

/// Read and parse the JSON menu spec at `path`. `cap` bounds the
/// stdin path (unused today because `--menu` is filesystem-only) but
/// keeps the same reader helper `fc issue` / `fc delegate` use so a
/// future `--menu -` extension is a mechanical change.
fn load_menu(path: &Path, cap: usize) -> Result<JsonPolicyMenu, PolicyError> {
    let bytes = read_manifest_bytes(path, cap).map_err(|e| PolicyError::Config(e.to_string()))?;
    serde_json::from_slice::<JsonPolicyMenu>(&bytes)
        .map_err(|e| PolicyError::Framing(format!("parsing menu JSON: {e}")))
}

/// Parse a colon-form principal string (`did:web:foo`,
/// `did:key:z6Mk…`, `spiffe://…`, `opaque:legacy`) into a
/// [`Principal`]. Every other scheme is rejected with a diagnostic so
/// an operator typo surfaces at the CLI boundary rather than as a
/// silently-mis-classified issuer identity.
fn parse_principal_colon(text: &str) -> Result<Principal, String> {
    if let Some(rest) = text.strip_prefix("did:web:") {
        if rest.is_empty() {
            return Err("did:web value is empty".to_string());
        }
        return Ok(Principal::did_web(rest));
    }
    if let Some(rest) = text.strip_prefix("did:key:") {
        if rest.is_empty() {
            return Err("did:key value is empty".to_string());
        }
        return Ok(Principal::did_key(rest));
    }
    if let Some(rest) = text.strip_prefix("spiffe:") {
        if rest.is_empty() {
            return Err("spiffe value is empty".to_string());
        }
        return Ok(Principal::spiffe(rest));
    }
    if let Some(rest) = text.strip_prefix("opaque:") {
        if rest.is_empty() {
            return Err("opaque value is empty".to_string());
        }
        return Ok(Principal::opaque(rest));
    }
    Err(format!(
        "unknown principal scheme (expected one of `did:web:`, `did:key:`, `spiffe:`, or `opaque:`; got `{text}`)"
    ))
}

/// Render a [`Principal`] in colon-form for the metadata carriage.
/// Kept as a small helper so the exact rendering stays one call site
/// away from the metadata write.
fn principal_to_colon(p: &Principal) -> String {
    format!("{}:{}", p.scheme, p.value)
}

/// Translate the menu grants into the manifest's
/// [`Manifest::delegation_constraints`] shape.
///
/// Each grant becomes one entry in the outer map keyed by the parsed
/// interface id, whose value is the list of constraints:
///
/// * If `operations[]` is non-empty, one
///   `Constraint::ListStringValue("operations", ops)` entry.
/// * Every entry in `constraints[]` translated per its `kind` tag.
///
/// Duplicate interfaces across grants and duplicate keys within a
/// grant's `constraints[]` are both Framing-class rejections so
/// operator typos surface at the CLI boundary.
pub(crate) fn build_menu_grants(
    grants: &[JsonPolicyGrant],
) -> Result<BTreeMap<InterfaceId, Vec<Constraint>>, PolicyError> {
    let mut out: BTreeMap<InterfaceId, Vec<Constraint>> = BTreeMap::new();
    for grant in grants {
        let iface = InterfaceId::parse(&grant.interface).map_err(|e| {
            PolicyError::Framing(format!("grants[].interface `{}`: {e}", grant.interface,))
        })?;
        let mut constraints: Vec<Constraint> =
            Vec::with_capacity(grant.constraints.len() + usize::from(!grant.operations.is_empty()));
        let mut seen_keys: BTreeMap<String, ()> = BTreeMap::new();
        if !grant.operations.is_empty() {
            seen_keys.insert(OPERATIONS_CONSTRAINT_KEY.to_string(), ());
            constraints.push(Constraint::ListStringValue(
                OPERATIONS_CONSTRAINT_KEY.to_string(),
                grant.operations.clone(),
            ));
        }
        for entry in &grant.constraints {
            let key = entry.key().to_string();
            if seen_keys.insert(key.clone(), ()).is_some() {
                return Err(PolicyError::Framing(format!(
                    "grants[interface=`{}`] has duplicate constraint key `{}`",
                    grant.interface, key,
                )));
            }
            constraints.push(entry.clone().into_constraint()?);
        }
        if out.insert(iface, constraints).is_some() {
            return Err(PolicyError::Framing(format!(
                "grants[] has duplicate interface `{}`",
                grant.interface,
            )));
        }
    }
    Ok(out)
}

// ─── JSON schema ────────────────────────────────────────────────────

/// Top-level menu spec consumed by `fc issue policy`. The shape is
/// deliberately compact: one principal, one list of per-interface
/// grants. `#[serde(deny_unknown_fields)]` keeps operator typos loud.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JsonPolicyMenu {
    /// The manifest issuer. Colon-form (`did:web:foo`,
    /// `did:key:z6Mk…`, `spiffe://…`, `opaque:…`).
    pub issuer: String,
    /// One entry per interface the policy grants access to.
    #[serde(default)]
    pub grants: Vec<JsonPolicyGrant>,
}

/// A single grant entry inside a [`JsonPolicyMenu`]. Names the
/// interface, the operations exposed on it, and any additional
/// constraints (per-key narrowing) the interface is bound by.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JsonPolicyGrant {
    /// Canonical WIT interface identity
    /// (`namespace:package/interface@version`).
    pub interface: String,
    /// Operations the grant exposes on the interface (e.g. `read`,
    /// `stat`, `send`). Recorded as a
    /// `Constraint::ListStringValue("operations", …)`.
    #[serde(default)]
    pub operations: Vec<String>,
    /// Additional per-key narrowing on top of `operations`. Each
    /// entry names a constraint kind (`string`, `bytes-hex`,
    /// `integer`, `boolean`, `list-string`), a key, and a typed
    /// value.
    #[serde(default)]
    pub constraints: Vec<JsonGrantConstraint>,
}

/// One typed constraint under a [`JsonPolicyGrant`]. Uses the flat
/// `{kind, key, value}` shape from wasmos ADR-0002's menu example —
/// kept distinct from [`crate::json_constraints::JsonInterfaceConstraint`]'s
/// nested shape so a downstream operator has one flat shape to
/// remember for the shortcut.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum JsonGrantConstraint {
    /// A `(key, string)` constraint, e.g. `("root", "/allowed")`.
    String {
        /// Constraint key.
        key: String,
        /// Constraint value.
        value: String,
    },
    /// A `(key, integer)` constraint.
    Integer {
        /// Constraint key.
        key: String,
        /// Constraint value.
        value: i64,
    },
    /// A `(key, boolean)` constraint.
    Boolean {
        /// Constraint key.
        key: String,
        /// Constraint value.
        value: bool,
    },
    /// A `(key, bytes)` constraint carried on the wire as hex.
    BytesHex {
        /// Constraint key.
        key: String,
        /// Hex-encoded bytes.
        value: String,
    },
    /// A `(key, list<string>)` constraint.
    ListString {
        /// Constraint key.
        key: String,
        /// Constraint value.
        value: Vec<String>,
    },
}

impl JsonGrantConstraint {
    /// Return the constraint's key regardless of variant. Mirrors
    /// [`fc_manifest::Constraint::key`] so the two shapes stay aligned.
    fn key(&self) -> &str {
        match self {
            JsonGrantConstraint::String { key, .. }
            | JsonGrantConstraint::Integer { key, .. }
            | JsonGrantConstraint::Boolean { key, .. }
            | JsonGrantConstraint::BytesHex { key, .. }
            | JsonGrantConstraint::ListString { key, .. } => key,
        }
    }

    fn into_constraint(self) -> Result<Constraint, PolicyError> {
        Ok(match self {
            JsonGrantConstraint::String { key, value } => Constraint::StringValue(key, value),
            JsonGrantConstraint::Integer { key, value } => Constraint::IntegerValue(key, value),
            JsonGrantConstraint::Boolean { key, value } => Constraint::BooleanValue(key, value),
            JsonGrantConstraint::BytesHex { key, value } => {
                let bytes = hex::decode(&value).map_err(|e| {
                    PolicyError::Framing(format!(
                        "grants[].constraints[].value bytes-hex decode ({key}): {e}",
                    ))
                })?;
                Constraint::BytesValue(key, bytes)
            }
            JsonGrantConstraint::ListString { key, value } => {
                Constraint::ListStringValue(key, value)
            }
        })
    }
}

// Compatibility with `IssueError`: not directly used, but the
// existing signing-common loader surfaces its own error type; the
// bridge here is intentionally empty so a future refactor that shares
// `PolicyError` with `IssueError` has an obvious landing spot.
impl From<IssueError> for PolicyError {
    fn from(e: IssueError) -> Self {
        // Every variant of IssueError projects onto the same category
        // in PolicyError's simpler surface. This keeps the file self-
        // contained while still letting a `?` on an IssueError bubble
        // out through the same run() error paths.
        match e {
            IssueError::Framing(msg) => PolicyError::Framing(msg),
            IssueError::Config(msg) => PolicyError::Config(msg),
            IssueError::IssueOutput(msg) => PolicyError::Config(msg),
        }
    }
}

// Suppress unused-import warnings when `PolicyError::from(IssueError)`
// stays untriggered; keeping it available for future refactors.
#[cfg(test)]
#[allow(dead_code)]
fn _assert_from_issue_error(e: IssueError) -> PolicyError {
    e.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_artifact::Envelope;
    use fc_signature::SignatureTable;
    use fc_signer_software::Ed25519Signer;

    fn sample_menu_json() -> &'static str {
        r#"{
            "issuer": "did:web:wasmos-a.example",
            "grants": [
                {
                    "interface": "wasmos:storage/read@0.1.0",
                    "operations": ["read", "stat"],
                    "constraints": [
                        { "kind": "string", "key": "root", "value": "/allowed" }
                    ]
                },
                {
                    "interface": "wasmos:network/connect@0.1.0",
                    "operations": ["send"]
                }
            ]
        }"#
    }

    fn tempdir(name: &str) -> std::path::PathBuf {
        let mut base = std::env::temp_dir();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        base.push(format!("{name}-{}-{now}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn parse_principal_covers_four_schemes() {
        assert_eq!(
            parse_principal_colon("did:web:issuer.example").unwrap(),
            Principal::did_web("issuer.example"),
        );
        assert_eq!(
            parse_principal_colon("did:key:z6MkExample").unwrap(),
            Principal::did_key("z6MkExample"),
        );
        assert_eq!(
            parse_principal_colon("spiffe://example.com/svc").unwrap(),
            Principal::spiffe("//example.com/svc"),
        );
        assert_eq!(
            parse_principal_colon("opaque:legacy").unwrap(),
            Principal::opaque("legacy"),
        );
    }

    #[test]
    fn parse_principal_rejects_unknown_scheme() {
        let err = parse_principal_colon("kerberos:foo@BAR").unwrap_err();
        assert!(err.contains("unknown principal scheme"), "got: {err}");
    }

    #[test]
    fn build_menu_grants_projects_operations_and_constraints() {
        let menu: JsonPolicyMenu = serde_json::from_str(sample_menu_json()).unwrap();
        let map = build_menu_grants(&menu.grants).unwrap();

        let read_iface = InterfaceId::parse("wasmos:storage/read@0.1.0").unwrap();
        let read_list = map.get(&read_iface).expect("read interface projected");
        assert!(
            read_list.iter().any(|c| matches!(
                c,
                Constraint::ListStringValue(k, v) if k == "operations" && v == &["read".to_string(), "stat".to_string()],
            )),
            "operations projected: {read_list:?}",
        );
        assert!(
            read_list.iter().any(|c| matches!(
                c,
                Constraint::StringValue(k, v) if k == "root" && v == "/allowed",
            )),
            "root constraint projected: {read_list:?}",
        );

        let net_iface = InterfaceId::parse("wasmos:network/connect@0.1.0").unwrap();
        let net_list = map.get(&net_iface).expect("network interface projected");
        assert!(
            net_list.iter().any(|c| matches!(
                c,
                Constraint::ListStringValue(k, v) if k == "operations" && v == &["send".to_string()],
            )),
            "operations projected: {net_list:?}",
        );
    }

    #[test]
    fn build_menu_grants_rejects_duplicate_interface() {
        let grants = vec![
            JsonPolicyGrant {
                interface: "wasmos:storage/read@0.1.0".into(),
                operations: vec!["read".into()],
                constraints: vec![],
            },
            JsonPolicyGrant {
                interface: "wasmos:storage/read@0.1.0".into(),
                operations: vec!["stat".into()],
                constraints: vec![],
            },
        ];
        let err = build_menu_grants(&grants).unwrap_err();
        match err {
            PolicyError::Framing(msg) => assert!(msg.contains("duplicate interface"), "got: {msg}"),
            other => panic!("expected Framing, got {other:?}"),
        }
    }

    #[test]
    fn build_menu_grants_rejects_duplicate_key_within_grant() {
        let grants = vec![JsonPolicyGrant {
            interface: "wasmos:storage/read@0.1.0".into(),
            operations: vec![],
            constraints: vec![
                JsonGrantConstraint::String {
                    key: "root".into(),
                    value: "/a".into(),
                },
                JsonGrantConstraint::String {
                    key: "root".into(),
                    value: "/b".into(),
                },
            ],
        }];
        let err = build_menu_grants(&grants).unwrap_err();
        match err {
            PolicyError::Framing(msg) => {
                assert!(msg.contains("duplicate constraint key"), "got: {msg}")
            }
            other => panic!("expected Framing, got {other:?}"),
        }
    }

    #[test]
    fn build_menu_grants_rejects_malformed_interface_id() {
        let grants = vec![JsonPolicyGrant {
            interface: "not-canonical".into(),
            operations: vec!["read".into()],
            constraints: vec![],
        }];
        let err = build_menu_grants(&grants).unwrap_err();
        match err {
            PolicyError::Framing(msg) => assert!(msg.contains("interface"), "got: {msg}"),
            other => panic!("expected Framing, got {other:?}"),
        }
    }

    /// End-to-end unit test for `run`: feed a valid menu, an inline
    /// anchor key, a matching FC-issuer principal, and confirm the
    /// resulting envelope round-trips through the parser and verifies
    /// against the anchor signer's public key.
    #[test]
    fn run_writes_envelope_that_parses_and_verifies() {
        let dir = tempdir("fc-issue-policy-run-roundtrip");
        let menu_path = dir.join("menu.json");
        let out_path = dir.join("policy.fc");
        std::fs::write(&menu_path, sample_menu_json()).unwrap();

        let seed = [0x7au8; 32];
        let seed_hex = hex::encode(seed);

        let args = IssuePolicyArgs {
            menu: menu_path.clone(),
            anchor_key: seed_hex,
            issuer_principal: "did:key:z6MkExampleIssuer".to_string(),
            expires: 2_000_000_000,
            out: out_path.clone(),
            algorithm: crate::SignerAlgorithm::Eddsa,
            issued_at: Some(1_700_000_000),
        };

        let mut stdout: Vec<u8> = Vec::new();
        let mut stderr: Vec<u8> = Vec::new();
        let code = run(&args, &mut stdout, &mut stderr);
        assert_eq!(
            code,
            ExitCode::Allow,
            "run failed; stderr={}",
            String::from_utf8_lossy(&stderr),
        );

        // Envelope parses back into a manifest that carries the
        // menu-declared grants + the FC-issuer principal metadata.
        let bytes = std::fs::read(&out_path).unwrap();
        let envelope = Envelope::parse(&bytes).expect("envelope parses");
        let table =
            SignatureTable::parse(&envelope.cose_sign_bytes).expect("signature table parses");
        let manifest = Manifest::parse_canonical(&table.payload).expect("manifest canonical");
        assert_eq!(manifest.issuer, Principal::did_web("wasmos-a.example"));
        assert_eq!(manifest.expires, Some(2_000_000_000));
        assert_eq!(manifest.issued, 1_700_000_000);
        assert!(manifest.delegation.is_none(), "policy cookie is root");
        assert_eq!(manifest.delegation_constraints.len(), 2);

        let issuer_meta = manifest
            .metadata
            .get(WASMOS_ISSUER_PRINCIPAL_KEY)
            .expect("issuer-principal recorded on metadata");
        assert_eq!(
            issuer_meta,
            &MetadataValue::Text("did:key:z6MkExampleIssuer".to_string()),
        );

        // Signature verifies against the anchor Ed25519 public key.
        let anchor_signer = Ed25519Signer::from_seed(seed, Principal::did_web("wasmos-a.example"));
        let pubkey = fc_signature::PublicKey::Ed25519(anchor_signer.public_key_bytes());
        table
            .verify(
                &table.entries[0],
                &fc_artifact::external_aad(fc_artifact::ENVELOPE_VERSION_1),
                &pubkey,
            )
            .expect("signature verifies");

        let _ = std::fs::remove_file(&menu_path);
        let _ = std::fs::remove_file(&out_path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn run_returns_framing_on_malformed_menu_json() {
        let dir = tempdir("fc-issue-policy-run-malformed");
        let menu_path = dir.join("menu.json");
        let out_path = dir.join("policy.fc");
        // Wrong JSON — `grants` is a string, not an array. The
        // schema-deny_unknown_fields path surfaces this as a
        // Framing-class error before signing.
        std::fs::write(
            &menu_path,
            r#"{ "issuer": "did:web:x", "grants": "not-an-array" }"#,
        )
        .unwrap();

        let seed = [0x7bu8; 32];
        let args = IssuePolicyArgs {
            menu: menu_path.clone(),
            anchor_key: hex::encode(seed),
            issuer_principal: "did:key:z6MkExampleIssuer".to_string(),
            expires: 2_000_000_000,
            out: out_path.clone(),
            algorithm: crate::SignerAlgorithm::Eddsa,
            issued_at: Some(0),
        };

        let mut stdout: Vec<u8> = Vec::new();
        let mut stderr: Vec<u8> = Vec::new();
        let code = run(&args, &mut stdout, &mut stderr);
        assert_eq!(code, ExitCode::Framing);
        let msg = String::from_utf8_lossy(&stderr);
        assert!(
            msg.contains("menu"),
            "expected menu-related diagnostic, got: {msg}"
        );
        assert!(!out_path.exists(), "no output on malformed menu");

        let _ = std::fs::remove_file(&menu_path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn run_returns_config_when_menu_file_missing() {
        // Filesystem I/O errors surface as Config (65) — same policy
        // the shared read_manifest_bytes helper applies for anchor-key
        // I/O.
        let dir = tempdir("fc-issue-policy-run-missing");
        let menu_path = dir.join("menu-does-not-exist.json");
        let out_path = dir.join("policy.fc");

        let seed = [0x7cu8; 32];
        let args = IssuePolicyArgs {
            menu: menu_path.clone(),
            anchor_key: hex::encode(seed),
            issuer_principal: "did:key:z6MkExampleIssuer".to_string(),
            expires: 2_000_000_000,
            out: out_path.clone(),
            algorithm: crate::SignerAlgorithm::Eddsa,
            issued_at: Some(0),
        };
        let mut stdout: Vec<u8> = Vec::new();
        let mut stderr: Vec<u8> = Vec::new();
        let code = run(&args, &mut stdout, &mut stderr);
        assert_eq!(code, ExitCode::Config);
        assert!(!out_path.exists(), "no output on missing menu");

        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn run_returns_framing_on_unknown_issuer_scheme() {
        // A menu whose `issuer` string uses an unregistered scheme
        // surfaces as Framing rather than silently defaulting to
        // `opaque`.
        let dir = tempdir("fc-issue-policy-run-bad-issuer");
        let menu_path = dir.join("menu.json");
        let out_path = dir.join("policy.fc");
        std::fs::write(
            &menu_path,
            r#"{ "issuer": "kerberos:foo@BAR", "grants": [] }"#,
        )
        .unwrap();

        let seed = [0x7du8; 32];
        let args = IssuePolicyArgs {
            menu: menu_path.clone(),
            anchor_key: hex::encode(seed),
            issuer_principal: "did:key:z6MkExampleIssuer".to_string(),
            expires: 2_000_000_000,
            out: out_path.clone(),
            algorithm: crate::SignerAlgorithm::Eddsa,
            issued_at: Some(0),
        };
        let mut stdout: Vec<u8> = Vec::new();
        let mut stderr: Vec<u8> = Vec::new();
        let code = run(&args, &mut stdout, &mut stderr);
        assert_eq!(code, ExitCode::Framing);

        let _ = std::fs::remove_file(&menu_path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn json_grant_constraint_key_accessor_matches_variant() {
        let cases: Vec<(JsonGrantConstraint, &str)> = vec![
            (
                JsonGrantConstraint::String {
                    key: "s".into(),
                    value: "v".into(),
                },
                "s",
            ),
            (
                JsonGrantConstraint::Integer {
                    key: "i".into(),
                    value: 1,
                },
                "i",
            ),
            (
                JsonGrantConstraint::Boolean {
                    key: "b".into(),
                    value: true,
                },
                "b",
            ),
            (
                JsonGrantConstraint::BytesHex {
                    key: "h".into(),
                    value: "aa".into(),
                },
                "h",
            ),
            (
                JsonGrantConstraint::ListString {
                    key: "l".into(),
                    value: vec!["a".into()],
                },
                "l",
            ),
        ];
        for (c, expected) in cases {
            assert_eq!(c.key(), expected);
        }
    }
}
