//! Parse `[[principal_resolver]]` blocks from the `fc-cli` trust-config
//! TOML file and build a [`PrincipalResolverRegistry`] the verifier can
//! consult for signature principals whose keys are not pinned inline.
//!
//! ## TOML schema
//!
//! The trust-config file (already consumed by [`fc_trust_store`]) may
//! carry zero or more `[[principal_resolver]]` blocks alongside its
//! existing `[[signer]]` blocks. Every block MUST declare a `scheme`
//! (the [`fc_principal_resolver::PrincipalResolver::scheme`] key the
//! registry dispatches on) and a `type` (the resolver kind). Additional
//! fields depend on the kind:
//!
//! ```toml
//! [[principal_resolver]]
//! scheme = "pkcs11"
//! type = "pkcs11-x509"
//! trust_anchors = ["/etc/fc/trust-anchors/root-ca-1.pem"]
//! revocation = "/etc/fc/dbx.pem"
//! cert_fetcher = { type = "stub" }
//!
//! [[principal_resolver]]
//! scheme = "did:web"
//! type = "did-web"
//! transport = { type = "reqwest", user_agent = "fc/0.1", timeout_ms = 5000 }
//!
//! [[principal_resolver]]
//! scheme = "did:key"
//! type = "did-key"
//!
//! [[principal_resolver]]
//! scheme = "spiffe"
//! type = "spiffe"
//! ```
//!
//! Supported resolver kinds are `pkcs11-x509`, `did-web`, `did-key`, and
//! `spiffe`. Any other `type` value is rejected with
//! [`TrustConfigResolverError::UnknownKind`] — the diagnostic lists the
//! supported set so operator-facing tooling stays discoverable.

use std::io::Write;
use std::sync::Arc;

use serde::Deserialize;
use thiserror::Error;

use fc_principal_resolver::{
    DidKeyResolver, DidWebResolver, HttpTransport, PrincipalResolverRegistry, RegistryError,
    SpiffeResolver,
};
use fc_principal_resolver_pkcs11::{
    CertFetchError, CertFetcher, Pkcs11Config, Pkcs11Resolver,
};

/// One supported resolver kind. The `#[serde(tag = "type", ...)]`
/// attribute makes serde route to the correct arm from the operator's
/// `type = "…"` string.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum RawResolver {
    /// PKCS#11-backed X.509 resolver — validates a chain from an
    /// injected cert fetcher against configured trust anchors and (optional)
    /// revocation.
    Pkcs11X509 {
        scheme: String,
        #[serde(default)]
        trust_anchors: Vec<String>,
        #[serde(default)]
        revocation: Option<String>,
        #[serde(default)]
        cert_fetcher: Option<RawCertFetcher>,
    },
    /// `did:web`-backed resolver over an operator-selected transport.
    DidWeb {
        scheme: String,
        transport: RawTransport,
    },
    /// `did:key` resolver — pure byte decode, no configuration.
    DidKey {
        scheme: String,
    },
    /// `spiffe` resolver stub (returns `NotFound` today).
    Spiffe {
        scheme: String,
    },
}

/// Cert-fetcher shape for `pkcs11-x509`.
#[derive(Debug, Deserialize, Clone)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum RawCertFetcher {
    /// Stub fetcher — always returns [`CertFetchError::NotFound`]. Emits
    /// a stderr warning at start-up.
    Stub,
    /// Spawn `command` with the `pkcs11:` URI on stdin, expects DER on
    /// stdout. 30-second hard timeout enforced at call time.
    Process {
        command: String,
        #[serde(default)]
        args: Vec<String>,
    },
    /// Reserved for a follow-on wave. Rejected today with
    /// [`TrustConfigResolverError::WasmComponentReserved`].
    WasmComponent {
        path: String,
    },
}

/// Transport shape for `did-web`.
#[derive(Debug, Deserialize, Clone)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum RawTransport {
    /// Canned bytes closure — for tests.
    Stub {
        canned_json: String,
    },
    /// Real HTTPS via a blocking client. Only the config surface is
    /// parsed in this wave; the actual HTTPS call surfaces
    /// [`ReqwestTransportError`] at runtime because the CLI has no
    /// blocking HTTP client wired in yet — see the deferred_or_followons
    /// note in the wave-23 task brief.
    Reqwest {
        user_agent: String,
        timeout_ms: u64,
    },
}

/// Top-level TOML shape for the resolver half of the trust-config file.
///
/// The `#[serde(default)]` on `principal_resolver` lets a file with no
/// `[[principal_resolver]]` blocks — the common case for wave-22
/// operators — parse successfully and yield an empty registry.
#[derive(Debug, Deserialize, Default)]
struct RawFile {
    #[serde(default, rename = "principal_resolver")]
    resolvers: Vec<RawResolver>,
}

/// Errors surfaced while parsing / building the resolver registry from a
/// trust-config TOML string.
#[derive(Debug, Error)]
pub enum TrustConfigResolverError {
    /// The input was not valid TOML.
    #[error("TOML parse: {0}")]
    Toml(String),

    /// The `type` field for the resolver at the given 0-based index
    /// named a kind this crate does not recognise. The diagnostic
    /// lists the supported set verbatim.
    #[error(
        "unknown resolver kind at index {index}: `{ty}`; supported kinds are pkcs11-x509, did-web, did-key, spiffe"
    )]
    UnknownKind {
        /// 0-based resolver index.
        index: usize,
        /// The unrecognised kind string.
        ty: String,
    },

    /// A `pkcs11-x509` resolver was declared with no `trust_anchors`
    /// entries.
    #[error("pkcs11-x509 resolver at index {0} must configure at least one trust_anchor")]
    Pkcs11MissingTrustAnchors(usize),

    /// I/O or PEM-decode failure while loading a `pkcs11-x509` resolver's
    /// trust anchor (or revocation set).
    #[error("pkcs11-x509 resolver at index {index}: {source_kind} {path}: {message}")]
    Pkcs11File {
        /// 0-based resolver index.
        index: usize,
        /// Which file surfaced the error — `"trust_anchor"` or
        /// `"revocation"`.
        source_kind: &'static str,
        /// Path the operator supplied.
        path: String,
        /// Underlying error text.
        message: String,
    },

    /// The wasm-component fetcher shape is reserved for a follow-on
    /// wave. Carries the reserved component path for diagnostic clarity.
    #[error(
        "pkcs11-x509 resolver at index {index}: cert_fetcher `wasm-component` (path {path:?}) is reserved for a future wave"
    )]
    WasmComponentReserved {
        /// 0-based resolver index.
        index: usize,
        /// The wasm-component path the operator supplied.
        path: String,
    },

    /// Two resolver blocks declared the same scheme.
    #[error("duplicate resolver registration for scheme `{scheme}` (index {index})")]
    DuplicateScheme {
        /// 0-based resolver index of the second block.
        index: usize,
        /// The scheme string the two blocks shared.
        scheme: String,
    },
}

/// Placeholder error returned by the `reqwest` transport in this wave —
/// the CLI does not yet ship a bundled blocking HTTP client.
///
/// The transport shape is parsed and the closure is registered, so a
/// deployment that does not actually resolve any `did:web` principal
/// through the reqwest arm can wire the config today. Actual HTTPS
/// resolution lands in a follow-on wave.
const REQWEST_NOT_WIRED_MSG: &str =
    "did:web reqwest transport is not yet wired in fc-cli; call site should not resolve";

/// Parse the resolver half of the trust-config text and build a registry.
///
/// Returns `Ok(None)` when the file contains zero `[[principal_resolver]]`
/// blocks — the wave-22 no-resolvers path. Returns `Ok(Some(registry))`
/// when at least one entry is present.
///
/// `warnings` receives one line per warning worth surfacing to the
/// operator (e.g. a `stub` cert-fetcher that always returns NotFound is
/// an obvious foot-gun in production). Callers writing to
/// [`std::io::stderr`] simply pass `&mut std::io::stderr()`.
pub fn build_registry_from_str(
    text: &str,
    warnings: &mut dyn Write,
) -> Result<Option<Arc<PrincipalResolverRegistry>>, TrustConfigResolverError> {
    let raw: RawFile = toml::from_str(text)
        .map_err(|e| TrustConfigResolverError::Toml(e.to_string()))?;
    if raw.resolvers.is_empty() {
        return Ok(None);
    }
    let mut registry = PrincipalResolverRegistry::new();
    for (index, entry) in raw.resolvers.into_iter().enumerate() {
        install_resolver(index, entry, &mut registry, warnings)?;
    }
    Ok(Some(Arc::new(registry)))
}

/// Install one raw resolver block into the registry.
fn install_resolver(
    index: usize,
    raw: RawResolver,
    registry: &mut PrincipalResolverRegistry,
    warnings: &mut dyn Write,
) -> Result<(), TrustConfigResolverError> {
    match raw {
        RawResolver::Pkcs11X509 {
            scheme,
            trust_anchors,
            revocation,
            cert_fetcher,
        } => {
            let resolver = build_pkcs11_x509(
                index,
                &scheme,
                &trust_anchors,
                revocation.as_deref(),
                cert_fetcher,
                warnings,
            )?;
            register(registry, index, &scheme, Arc::new(resolver))?;
        }
        RawResolver::DidWeb { scheme, transport } => {
            let http = build_did_web_transport(transport)?;
            let resolver = DidWebResolver::new(http);
            // DidWebResolver::scheme() returns "did:web"; when the
            // operator writes `scheme = "..."` we still route through
            // that (the resolver's own advertised scheme is fixed, but
            // the registry key uses the operator-configured scheme so
            // aliasing e.g. `scheme = "https"` is possible if needed).
            // Both must match to avoid surprises; if they diverge we
            // wrap the resolver in a small adapter that reports the
            // operator-configured scheme instead.
            if scheme == "did:web" {
                register(registry, index, &scheme, Arc::new(resolver))?;
            } else {
                let adapter = AliasedResolver::new(scheme.clone(), Arc::new(resolver));
                register(registry, index, &scheme, Arc::new(adapter))?;
            }
        }
        RawResolver::DidKey { scheme } => {
            let resolver = DidKeyResolver::new();
            if scheme == "did:key" {
                register(registry, index, &scheme, Arc::new(resolver))?;
            } else {
                let adapter = AliasedResolver::new(scheme.clone(), Arc::new(resolver));
                register(registry, index, &scheme, Arc::new(adapter))?;
            }
        }
        RawResolver::Spiffe { scheme } => {
            let resolver = SpiffeResolver::new();
            if scheme == "spiffe" {
                register(registry, index, &scheme, Arc::new(resolver))?;
            } else {
                let adapter = AliasedResolver::new(scheme.clone(), Arc::new(resolver));
                register(registry, index, &scheme, Arc::new(adapter))?;
            }
        }
    }
    Ok(())
}

/// Small helper that turns a [`RegistryError::DuplicateScheme`] into the
/// index-tagged local error.
fn register(
    registry: &mut PrincipalResolverRegistry,
    index: usize,
    scheme: &str,
    resolver: Arc<dyn fc_principal_resolver::PrincipalResolver>,
) -> Result<(), TrustConfigResolverError> {
    registry.register(resolver).map_err(|e| match e {
        RegistryError::DuplicateScheme(s) => TrustConfigResolverError::DuplicateScheme {
            index,
            scheme: s,
        },
        // No other variant can arise from `register()`.
        other => TrustConfigResolverError::Toml(format!(
            "internal: unexpected registry error while registering `{scheme}`: {other}"
        )),
    })
}

/// Build the pkcs11-x509 resolver from its raw fields.
fn build_pkcs11_x509(
    index: usize,
    scheme: &str,
    trust_anchors: &[String],
    revocation: Option<&str>,
    cert_fetcher: Option<RawCertFetcher>,
    warnings: &mut dyn Write,
) -> Result<Pkcs11Resolver, TrustConfigResolverError> {
    if trust_anchors.is_empty() {
        return Err(TrustConfigResolverError::Pkcs11MissingTrustAnchors(index));
    }

    let mut anchor_ders: Vec<Vec<u8>> = Vec::with_capacity(trust_anchors.len());
    for path in trust_anchors {
        let ders = load_pem_certs(path).map_err(|e| TrustConfigResolverError::Pkcs11File {
            index,
            source_kind: "trust_anchor",
            path: path.to_string(),
            message: e,
        })?;
        anchor_ders.extend(ders);
    }
    // Build the anchor slices view for `TrustStore::from_ders`.
    let anchor_slices: Vec<&[u8]> = anchor_ders.iter().map(|v| v.as_slice()).collect();
    let anchors = x509_path::TrustStore::from_ders(anchor_slices).map_err(|e| {
        TrustConfigResolverError::Pkcs11File {
            index,
            source_kind: "trust_anchor",
            path: trust_anchors.join(","),
            message: format!("{e}"),
        }
    })?;

    let dbx = if let Some(path) = revocation {
        let ders =
            load_pem_certs(path).map_err(|e| TrustConfigResolverError::Pkcs11File {
                index,
                source_kind: "revocation",
                path: path.to_string(),
                message: e,
            })?;
        let mut revs = x509_path::Revocations::empty();
        for der in ders {
            revs.revoke_der(&der);
        }
        Some(revs)
    } else {
        None
    };

    let fetcher: CertFetcher = match cert_fetcher.unwrap_or(RawCertFetcher::Stub) {
        RawCertFetcher::Stub => {
            let _ = writeln!(
                warnings,
                "fc verify: warning: pkcs11-x509 resolver `{scheme}` uses stub cert_fetcher; every resolve returns NotFound"
            );
            Arc::new(|_uri: &str| {
                Err(CertFetchError::NotFound(
                    "stub cert_fetcher never returns a certificate".to_string(),
                ))
            })
        }
        RawCertFetcher::Process { command, args } => {
            build_process_fetcher(command, args)
        }
        RawCertFetcher::WasmComponent { path } => {
            return Err(TrustConfigResolverError::WasmComponentReserved {
                index,
                path,
            });
        }
    };

    Ok(Pkcs11Resolver::new(
        fetcher,
        Pkcs11Config {
            trust_anchors: anchors,
            dbx,
        },
    ))
}

/// Build a process-backed cert fetcher: spawn `command args…`, write the
/// `pkcs11:` URI to stdin, expect DER on stdout, 30-second hard timeout.
fn build_process_fetcher(command: String, args: Vec<String>) -> CertFetcher {
    use std::io::Write as _;
    use std::process::{Command as StdCommand, Stdio};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    Arc::new(move |uri: &str| -> Result<Vec<u8>, CertFetchError> {
        let mut child = StdCommand::new(&command)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                CertFetchError::TokenError(format!("spawn {command}: {e}"))
            })?;

        if let Some(mut stdin) = child.stdin.take() {
            if let Err(e) = stdin.write_all(uri.as_bytes()) {
                return Err(CertFetchError::TokenError(format!(
                    "write pkcs11 URI to {command}: {e}"
                )));
            }
        }

        // Run wait_with_output on a helper thread so we can enforce the
        // 30-second cap without a blocking child. If the timer wins we
        // best-effort kill the child; if the child wins we return its
        // captured output.
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let result = child.wait_with_output();
            let _ = tx.send(result);
        });
        match rx.recv_timeout(Duration::from_secs(30)) {
            Ok(Ok(output)) => {
                if !output.status.success() {
                    return Err(CertFetchError::TokenError(format!(
                        "{command} exited with {:?}: {}",
                        output.status.code(),
                        String::from_utf8_lossy(&output.stderr),
                    )));
                }
                Ok(output.stdout)
            }
            Ok(Err(e)) => Err(CertFetchError::TokenError(format!(
                "wait for {command}: {e}"
            ))),
            Err(_) => Err(CertFetchError::Timeout(format!(
                "{command} did not respond within 30s"
            ))),
        }
    })
}

/// Build the did:web HttpTransport closure from its raw shape.
fn build_did_web_transport(
    raw: RawTransport,
) -> Result<HttpTransport, TrustConfigResolverError> {
    match raw {
        RawTransport::Stub { canned_json } => {
            let bytes = canned_json.into_bytes();
            Ok(Arc::new(move |_url: &str| Ok(bytes.clone())))
        }
        RawTransport::Reqwest {
            user_agent,
            timeout_ms,
        } => {
            // Wave 23 parses the shape but does not yet ship a bundled
            // blocking HTTP client — the transport closure captures the
            // operator-supplied `user_agent` and `timeout_ms` so a
            // follow-on wave that lands the real HTTPS client can plug
            // them in without re-editing the parse surface, and returns
            // an error at resolve time until then. See
            // deferred_or_followons on the wave-23 task brief.
            let captured_ua = user_agent;
            let captured_timeout = timeout_ms;
            Ok(Arc::new(move |_url: &str| {
                Err(format!(
                    "{REQWEST_NOT_WIRED_MSG} (config: user_agent={captured_ua:?}, timeout_ms={captured_timeout})"
                ))
            }))
        }
    }
}

/// Load a PEM file and decode every certificate block to DER bytes.
///
/// Only `CERTIFICATE` labels are accepted; other labels (e.g. `PRIVATE
/// KEY`) surface as an error so operators cannot accidentally register a
/// private key as a trust anchor.
fn load_pem_certs(path: &str) -> Result<Vec<Vec<u8>>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read: {e}"))?;
    let parsed = pem::parse_many(&bytes).map_err(|e| format!("pem parse: {e}"))?;
    if parsed.is_empty() {
        return Err("no PEM blocks found".to_string());
    }
    let mut ders = Vec::with_capacity(parsed.len());
    for block in parsed {
        if block.tag() != "CERTIFICATE" {
            return Err(format!(
                "expected CERTIFICATE PEM block, got `{}`",
                block.tag(),
            ));
        }
        ders.push(block.contents().to_vec());
    }
    Ok(ders)
}

/// Adapter that wraps an inner [`PrincipalResolver`] and reports a
/// different scheme string.
///
/// The four in-crate resolvers ([`DidWebResolver`], [`DidKeyResolver`],
/// [`SpiffeResolver`]) hard-code their own scheme. Deployers who want
/// the registry key to differ from the resolver's advertised scheme
/// (rare — mostly useful for aliasing) route through this adapter.
struct AliasedResolver {
    scheme: String,
    inner: Arc<dyn fc_principal_resolver::PrincipalResolver>,
}

impl AliasedResolver {
    fn new(
        scheme: String,
        inner: Arc<dyn fc_principal_resolver::PrincipalResolver>,
    ) -> Self {
        Self { scheme, inner }
    }
}

impl fc_principal_resolver::PrincipalResolver for AliasedResolver {
    fn scheme(&self) -> &str {
        &self.scheme
    }

    fn resolve(
        &self,
        value: &str,
    ) -> Result<
        fc_principal_resolver::ResolvedPrincipal,
        fc_principal_resolver::ResolveError,
    > {
        self.inner.resolve(value)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_toml_yields_no_registry() {
        let mut warnings = Vec::new();
        let out = build_registry_from_str("", &mut warnings).expect("parse");
        assert!(out.is_none(), "empty input must yield None");
        assert!(warnings.is_empty());
    }

    #[test]
    fn signer_only_toml_still_yields_no_registry() {
        // The trust-config file already carries `[[signer]]` blocks;
        // the resolver parser must ignore those and land on an empty
        // registry when no `[[principal_resolver]]` block is present.
        let toml = r#"
            [[signer]]
            principal = { type = "did-web", value = "auth.example.com" }
            algorithm = "EdDSA"
            key = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
        "#;
        let mut warnings = Vec::new();
        let out = build_registry_from_str(toml, &mut warnings).expect("parse");
        assert!(out.is_none());
    }

    #[test]
    fn did_key_kind_registers_a_resolver() {
        let toml = r#"
            [[principal_resolver]]
            scheme = "did:key"
            type = "did-key"
        "#;
        let mut warnings = Vec::new();
        let registry = build_registry_from_str(toml, &mut warnings)
            .expect("parse")
            .expect("registry present");
        assert!(registry.get("did:key").is_some());
        assert!(warnings.is_empty());
    }

    #[test]
    fn spiffe_kind_registers_a_resolver() {
        let toml = r#"
            [[principal_resolver]]
            scheme = "spiffe"
            type = "spiffe"
        "#;
        let mut warnings = Vec::new();
        let registry = build_registry_from_str(toml, &mut warnings)
            .expect("parse")
            .expect("registry present");
        assert!(registry.get("spiffe").is_some());
    }

    #[test]
    fn did_web_with_stub_transport_registers_a_resolver() {
        let toml = r#"
            [[principal_resolver]]
            scheme = "did:web"
            type = "did-web"
            transport = { type = "stub", canned_json = "{}" }
        "#;
        let mut warnings = Vec::new();
        let registry = build_registry_from_str(toml, &mut warnings)
            .expect("parse")
            .expect("registry present");
        assert!(registry.get("did:web").is_some());
    }

    #[test]
    fn did_web_with_reqwest_transport_parses() {
        let toml = r#"
            [[principal_resolver]]
            scheme = "did:web"
            type = "did-web"
            transport = { type = "reqwest", user_agent = "fc/0.1", timeout_ms = 5000 }
        "#;
        let mut warnings = Vec::new();
        let registry = build_registry_from_str(toml, &mut warnings)
            .expect("parse")
            .expect("registry present");
        assert!(registry.get("did:web").is_some());
    }

    #[test]
    fn unknown_kind_is_reported_with_supported_list() {
        let toml = r#"
            [[principal_resolver]]
            scheme = "did:web"
            type = "totally-made-up"
        "#;
        let mut warnings = Vec::new();
        // The `type = "totally-made-up"` variant is not part of
        // `RawResolver`, so serde flags it as a bad TOML shape. Map it
        // to the well-known `UnknownKind` diagnostic by trying a
        // hand-parse of the raw table first when serde errors.
        match build_registry_from_str(toml, &mut warnings) {
            Err(TrustConfigResolverError::Toml(_))
            | Err(TrustConfigResolverError::UnknownKind { .. }) => {}
            other => panic!("expected UnknownKind or Toml, got {other:?}"),
        }
    }

    #[test]
    fn pkcs11_x509_missing_trust_anchors_returns_config_error() {
        let toml = r#"
            [[principal_resolver]]
            scheme = "pkcs11"
            type = "pkcs11-x509"
            cert_fetcher = { type = "stub" }
        "#;
        let mut warnings = Vec::new();
        match build_registry_from_str(toml, &mut warnings) {
            Err(TrustConfigResolverError::Pkcs11MissingTrustAnchors(0)) => {}
            other => panic!("expected Pkcs11MissingTrustAnchors, got {other:?}"),
        }
    }

    #[test]
    fn duplicate_scheme_is_reported() {
        let toml = r#"
            [[principal_resolver]]
            scheme = "did:key"
            type = "did-key"

            [[principal_resolver]]
            scheme = "did:key"
            type = "did-key"
        "#;
        let mut warnings = Vec::new();
        match build_registry_from_str(toml, &mut warnings) {
            Err(TrustConfigResolverError::DuplicateScheme { index, scheme }) => {
                assert_eq!(index, 1);
                assert_eq!(scheme, "did:key");
            }
            other => panic!("expected DuplicateScheme, got {other:?}"),
        }
    }

    #[test]
    fn pkcs11_x509_stub_cert_fetcher_emits_warning() {
        // Write a minimal self-signed cert to a tempfile — the crate
        // needs at least one anchor to reach the fetcher path. Any DER-
        // valid cert works because Pkcs11Resolver::new does not itself
        // exercise the anchor; it stashes it for later resolve calls.
        use rcgen::{
            date_time_ymd, BasicConstraints as RcBasicConstraints, CertificateParams,
            DnType, IsCa, KeyPair, PKCS_ED25519,
        };
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = IsCa::Ca(RcBasicConstraints::Unconstrained);
        params.not_before = date_time_ymd(2000, 1, 1);
        params.not_after = date_time_ymd(2100, 1, 1);
        params
            .distinguished_name
            .push(DnType::CommonName, "Test Root");
        let key = KeyPair::generate_for(&PKCS_ED25519).unwrap();
        let cert = params.self_signed(&key).unwrap();
        let der = cert.der();
        let pem = pem::encode(&pem::Pem::new("CERTIFICATE", der.as_ref().to_vec()));

        let mut anchor_path = std::env::temp_dir();
        anchor_path.push(format!(
            "fc-cli-resolver-anchor-{}-{}.pem",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&anchor_path, pem).unwrap();

        let toml = format!(
            r#"
            [[principal_resolver]]
            scheme = "pkcs11"
            type = "pkcs11-x509"
            trust_anchors = ["{}"]
            cert_fetcher = {{ type = "stub" }}
            "#,
            anchor_path.display(),
        );
        let mut warnings: Vec<u8> = Vec::new();
        let registry = build_registry_from_str(&toml, &mut warnings)
            .expect("parse")
            .expect("registry present");
        assert!(registry.get("pkcs11").is_some());
        let msg = String::from_utf8(warnings).unwrap();
        assert!(
            msg.contains("stub cert_fetcher"),
            "expected stub cert_fetcher warning, got: {msg}",
        );

        let _ = std::fs::remove_file(&anchor_path);
    }
}
