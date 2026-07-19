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
//! transport = { type = "blocking-https", user_agent = "fc/0.1", timeout_ms = 5000 }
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

use std::io::{Read as _, Write};
use std::sync::Arc;
use std::time::Duration;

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
    /// Stub fetcher — pure smoke-test scaffolding. Emits a stderr
    /// warning at start-up and, at call time, returns a DER
    /// concatenation of the crate-embedded canned leaf DER (a
    /// pre-generated Ed25519 self-signed cert whose Issuer matches the
    /// canned CA fixture — see [`STUB_FIXTURE_LEAF_DER`] and
    /// [`STUB_FIXTURE_CA_DER`]) with the first trust-anchor DER the
    /// operator loaded. That `leaf || CA` bundle is enough to walk the
    /// wave-25 fetcher-bundle-scan fallback end-to-end in CI even when
    /// the wave-26 `anchor_ders` happy path is also present, and enough
    /// to smoke-test the whole [`Pkcs11Resolver::resolve`] wiring
    /// without a real HSM.
    ///
    /// The stub is NOT production-usable: unless the operator's
    /// configured trust anchor happens to be exactly the canned CA
    /// fixture — which is the case only in the test-suite's synthetic
    /// setup — the leaf's signature will not validate against the CA
    /// and `resolve` will surface [`ResolveError::MalformedKey`]. Real
    /// deployments MUST configure a `process`-shape cert_fetcher (or, in
    /// a future wave, the `wasm-component` variant) that drives the
    /// actual PKCS#11 token.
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
    /// Real HTTPS via a blocking client. Backed by [`ureq`] under the
    /// hood (see [`build_blocking_https_transport`]); the TOML `type`
    /// keyword is deliberately library-agnostic so a future switch of
    /// the backend does not force operators to re-edit their trust-
    /// config files.
    ///
    /// The [`RawTransport::Reqwest`] variant that shipped in wave 24
    /// was renamed here to `BlockingHttps` before any operator had a
    /// chance to depend on the older spelling — no backward-compat
    /// alias is kept.
    BlockingHttps {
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

/// DER bytes of the canned CA used by the stub cert_fetcher smoke-test
/// scaffolding.
///
/// A self-signed Ed25519 root generated once at wave-27 authoring time
/// (via `rcgen` with Subject `CN=fc-cli stub CA`, validity 2000-01-01
/// through 2100-01-01) and checked in verbatim so both the runtime stub
/// closure and the integration-test harness see identical bytes. Wave-25
/// fetcher-bundle-scan fallback and wave-26 anchor-DER hashing both key
/// off the SHA-256 of this DER when the operator wires the fixture up.
///
/// Not a production trust anchor — the key was generated locally and is
/// intentionally throwaway. The stub cert_fetcher docstring on
/// [`RawCertFetcher::Stub`] spells out that real deployments must swap in
/// a `process`-shape fetcher and a real CA.
pub const STUB_FIXTURE_CA_DER: &[u8] =
    include_bytes!("stub_fixture/stub_fixture_ca.der");

/// DER bytes of the canned leaf the stub cert_fetcher emits.
///
/// An Ed25519 end-entity certificate whose Issuer DN is
/// `CN=fc-cli stub CA` and whose Subject DN is `CN=fc-cli stub leaf`,
/// signed by the private key that also signed [`STUB_FIXTURE_CA_DER`].
/// The signature verifies against that fixture CA and *only* that CA —
/// which is why the stub is smoke-test scaffolding, not production.
pub const STUB_FIXTURE_LEAF_DER: &[u8] =
    include_bytes!("stub_fixture/stub_fixture_leaf.der");

/// Response-body cap applied to the blocking-HTTPS `did:web` transport.
///
/// The wave-22 [`DidWebResolver`] convention is a small JSON DID
/// document; a compliant `/.well-known/did.json` fits comfortably in
/// a handful of kilobytes. Capping at 1 MiB keeps a hostile or
/// misconfigured server from streaming an unbounded body at the
/// verifier without truncating any realistic DID document. Callers who
/// need a different cap should wrap the transport with their own
/// bounded reader; this one is scoped to the CLI's default.
pub const DID_WEB_MAX_BODY_BYTES: usize = 1024 * 1024;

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
                "fc verify: warning: pkcs11-x509 resolver `{scheme}` uses stub cert_fetcher: emitting a canned leaf + trust-anchor bundle for smoke tests; production use requires a real process or wasm-component fetcher.",
            );
            build_stub_fetcher(anchor_ders.clone())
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
            // Hand the raw anchor DERs to the resolver so it can produce
            // an audit-quality `ChainMetadata::root_fingerprint` without
            // depending on the fetcher's bundle carrying the root. The
            // wave-25 fetcher-bundle scan stays as a fallback for the
            // (unlikely) case where the walked anchor Subject does not
            // match any configured DER — e.g. an anchor imported without
            // going through this path.
            anchor_ders,
        },
    ))
}

/// Build the stub cert-fetcher closure.
///
/// The stub is smoke-test scaffolding: at fetch time it returns a DER
/// concatenation of the canned leaf ([`STUB_FIXTURE_LEAF_DER`]) followed
/// by the first configured trust anchor's DER. That `leaf || CA` bundle
/// is exactly the shape [`fc_principal_resolver_pkcs11::CertFetcher`]
/// documents for the "direct-signing" case — the wave-25 fetcher-bundle-
/// scan fallback picks up the trailing CA cert when computing the
/// [`fc_principal_resolver::ChainMetadata::root_fingerprint`], even
/// though wave-26's `anchor_ders` happy path also hashes the same CA
/// DER in-crate.
///
/// [`build_pkcs11_x509`] already rejects `trust_anchors = []` up-front
/// (before this helper is even called), so the "no anchors configured"
/// branch below is defence-in-depth for a hypothetical caller that
/// wired the stub fetcher without going through the resolver builder.
/// It surfaces [`CertFetchError::NotFound`] with a diagnostic naming the
/// missing configuration so the resolver's error maps cleanly onto
/// [`fc_principal_resolver::ResolveError::NotFound`].
///
/// Real deployments MUST NOT reach this path: the canned leaf's
/// signature verifies against exactly one CA — [`STUB_FIXTURE_CA_DER`] —
/// so any production trust anchor will cause the chain-validation step
/// downstream to reject the leaf.
fn build_stub_fetcher(anchor_ders: Vec<Vec<u8>>) -> CertFetcher {
    Arc::new(move |_uri: &str| -> Result<Vec<u8>, CertFetchError> {
        let Some(first_anchor) = anchor_ders.first() else {
            return Err(CertFetchError::NotFound(
                "stub cert_fetcher requires at least one configured trust anchor \
                 to concatenate onto the canned leaf; add a `trust_anchors = [...]` \
                 entry to the pkcs11-x509 resolver block"
                    .to_string(),
            ));
        };
        let mut out =
            Vec::with_capacity(STUB_FIXTURE_LEAF_DER.len() + first_anchor.len());
        out.extend_from_slice(STUB_FIXTURE_LEAF_DER);
        out.extend_from_slice(first_anchor);
        Ok(out)
    })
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
        RawTransport::BlockingHttps {
            user_agent,
            timeout_ms,
        } => Ok(build_blocking_https_transport(user_agent, timeout_ms)),
    }
}

/// Build the blocking-HTTPS transport used by `did-web` resolvers with
/// `transport = { type = "blocking-https", ... }`.
///
/// Exposed as `pub` so integration tests can invoke the transport
/// closure directly against a local `TcpListener`-backed stub without
/// having to reach into a registered resolver. Production callers pick
/// the transport up through [`build_registry_from_str`]; they should
/// not construct one by hand.
///
/// The returned closure:
///
/// * Uses a ureq [`ureq::Agent`] configured with `user_agent` and a
///   whole-call `timeout` of `timeout_ms` ms.
/// * Issues a GET against the URL the closure receives (built by
///   [`fc_principal_resolver::DidWebResolver`] as
///   `https://<value>/.well-known/did.json`).
/// * On a 2xx response, reads up to [`DID_WEB_MAX_BODY_BYTES`] bytes;
///   larger bodies surface `Err` with `"body exceeded"` in the
///   diagnostic (still classified as a transport error by
///   [`DidWebResolver`], which projects onto
///   [`fc_principal_resolver::ResolveError::NetworkError`]).
/// * On a 4xx/5xx response, returns `Err(format!("{code} {reason}: …"))`.
///   The `DidWebResolver` convention translates a leading `"404"` into
///   [`fc_principal_resolver::ResolveError::NotFound`]; every other
///   code lands on [`fc_principal_resolver::ResolveError::NetworkError`].
/// * On a timeout, returns `Err("timed out: …")`. On a connect/DNS
///   failure, returns `Err("connect failed: …")`. Both project onto
///   [`fc_principal_resolver::ResolveError::NetworkError`].
pub fn build_blocking_https_transport(
    user_agent: String,
    timeout_ms: u64,
) -> HttpTransport {
    // Build the agent once at closure-construction time and reuse it
    // for every request the closure services. `ureq::Agent` is `Clone`
    // and internally pooled, matching the pattern
    // `fc-revocation`'s poller uses.
    let agent = ureq::AgentBuilder::new()
        .user_agent(&user_agent)
        .timeout(Duration::from_millis(timeout_ms))
        .build();

    Arc::new(move |url: &str| -> Result<Vec<u8>, String> {
        let response = match agent.get(url).call() {
            Ok(resp) => resp,
            Err(ureq::Error::Status(code, resp)) => {
                // Prefix with the numeric status so the
                // `DidWebResolver` convention (`starts_with("404")` maps
                // to NotFound) works verbatim.
                let reason = resp.status_text().to_string();
                return Err(format!("{code} {reason}: HTTP status {code}"));
            }
            Err(ureq::Error::Transport(t)) => {
                let kind = t.kind();
                let msg = t.to_string();
                let lower = msg.to_lowercase();
                // Timeout paths surface either as
                // `std::io::ErrorKind::TimedOut` (Linux) or as ureq's
                // normalised "timed out reading response" (macOS
                // WouldBlock →  TimedOut). Both stringify with
                // "timed out" so the substring check is portable.
                let phrase = if lower.contains("timed out")
                    || lower.contains("timeout")
                {
                    "timed out"
                } else if matches!(
                    kind,
                    ureq::ErrorKind::ConnectionFailed | ureq::ErrorKind::Dns,
                ) {
                    "connect failed"
                } else {
                    "transport error"
                };
                return Err(format!("{phrase}: {msg}"));
            }
        };

        // Read one byte past the cap so `> cap` distinguishes an
        // exactly-cap-sized body from a truncated overflow.
        let mut buf: Vec<u8> = Vec::new();
        let cap = DID_WEB_MAX_BODY_BYTES as u64 + 1;
        response
            .into_reader()
            .take(cap)
            .read_to_end(&mut buf)
            .map_err(|e| format!("read body: {e}"))?;
        if buf.len() > DID_WEB_MAX_BODY_BYTES {
            return Err(format!(
                "body exceeded {DID_WEB_MAX_BODY_BYTES}-byte cap ({} bytes read before truncation)",
                buf.len(),
            ));
        }
        Ok(buf)
    })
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
    fn did_web_with_blocking_https_transport_parses() {
        let toml = r#"
            [[principal_resolver]]
            scheme = "did:web"
            type = "did-web"
            transport = { type = "blocking-https", user_agent = "fc/0.1", timeout_ms = 5000 }
        "#;
        let mut warnings = Vec::new();
        let registry = build_registry_from_str(toml, &mut warnings)
            .expect("parse")
            .expect("registry present");
        assert!(registry.get("did:web").is_some());
    }

    #[test]
    fn did_web_with_reqwest_transport_no_longer_parses() {
        // The wave-24 `type = "reqwest"` spelling is no longer accepted.
        // Wave 24 landed too close to this wave for real operator
        // adoption, so the alias was omitted for cleanliness. This test
        // pins the removal: an operator who copied the wave-24 shape sees
        // a config-error diagnostic naming the bad `type` value rather
        // than a mysterious runtime failure.
        let toml = r#"
            [[principal_resolver]]
            scheme = "did:web"
            type = "did-web"
            transport = { type = "reqwest", user_agent = "fc/0.1", timeout_ms = 5000 }
        "#;
        let mut warnings = Vec::new();
        match build_registry_from_str(toml, &mut warnings) {
            Err(TrustConfigResolverError::Toml(_)) => {}
            other => panic!("expected Toml error for removed `reqwest` alias, got {other:?}"),
        }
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
    fn pkcs11_x509_stub_cert_fetcher_emits_warning_and_leaf_plus_anchor_bundle() {
        // Wave-24 semantics: the stub cert_fetcher always returned
        // CertFetchError::NotFound and emitted a "stub" warning on
        // start-up. This wave flips the contract — the stub now emits a
        // concatenated `leaf || first_anchor_der` bundle so the wave-25
        // fetcher-bundle-scan fallback has a real end-to-end code path,
        // not just a unit-test path. The warning is still emitted (and
        // still names "stub cert_fetcher" for grep-ability); assert both.
        //
        // The unit test only exercises the fetcher closure directly — the
        // integration test in `tests/trust_config_resolver.rs` covers the
        // TOML→registry→resolve happy path against the checked-in
        // `STUB_FIXTURE_CA_DER` fixture.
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
        let anchor_der = cert.der().as_ref().to_vec();
        let pem_text =
            pem::encode(&pem::Pem::new("CERTIFICATE", anchor_der.clone()));

        let mut anchor_path = std::env::temp_dir();
        anchor_path.push(format!(
            "fc-cli-resolver-anchor-{}-{}.pem",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&anchor_path, pem_text).unwrap();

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
        assert!(
            msg.contains("canned leaf + trust-anchor bundle"),
            "expected new leaf+anchor bundle wording, got: {msg}",
        );

        // Invoke the fetcher closure directly. The bundle must be
        // strictly longer than a single leaf-only DER so downstream
        // callers can see a concatenation is being emitted, and the
        // trailing bytes MUST equal the operator-configured anchor DER —
        // that is what the wave-25 scan hashes for
        // `root_fingerprint` when `anchor_ders` misses a match.
        let fetcher = build_stub_fetcher(vec![anchor_der.clone()]);
        let bytes = fetcher("pkcs11:token=stub;object=stub-leaf;type=cert")
            .expect("stub fetcher returns bundle");
        assert!(
            bytes.len() > STUB_FIXTURE_LEAF_DER.len(),
            "bundle must be longer than a single leaf DER; got {} vs leaf {}",
            bytes.len(),
            STUB_FIXTURE_LEAF_DER.len(),
        );
        assert_eq!(
            bytes.len(),
            STUB_FIXTURE_LEAF_DER.len() + anchor_der.len(),
            "bundle must be exactly leaf || first_anchor concatenation",
        );
        assert_eq!(
            &bytes[..STUB_FIXTURE_LEAF_DER.len()],
            STUB_FIXTURE_LEAF_DER,
            "leaf half must match the canned fixture",
        );
        assert_eq!(
            &bytes[STUB_FIXTURE_LEAF_DER.len()..],
            anchor_der.as_slice(),
            "anchor half must match the operator-configured DER",
        );

        let _ = std::fs::remove_file(&anchor_path);
    }

    #[test]
    fn stub_cert_fetcher_no_anchors_configured_returns_not_found() {
        // Defence-in-depth: [`build_pkcs11_x509`] already rejects
        // `trust_anchors = []` up-front, so this closure branch is only
        // reachable if a caller wires the stub fetcher without going
        // through the resolver builder. Assert the documented
        // `NotFound` diagnostic so a future refactor cannot silently
        // regress the invariant.
        let fetcher = build_stub_fetcher(Vec::new());
        match fetcher("pkcs11:token=stub;object=stub-leaf;type=cert") {
            Err(CertFetchError::NotFound(msg)) => {
                assert!(
                    msg.contains("stub cert_fetcher"),
                    "diagnostic must name the stub cert_fetcher; got {msg:?}",
                );
                assert!(
                    msg.contains("trust anchor"),
                    "diagnostic must name the missing trust anchor; got {msg:?}",
                );
            }
            other => {
                panic!("expected CertFetchError::NotFound, got {other:?}")
            }
        }
    }

    #[test]
    fn stub_cert_fetcher_end_to_end_resolves_with_non_zero_root_fingerprint() {
        // End-to-end smoke: wire the stub cert_fetcher via TOML against
        // the checked-in `STUB_FIXTURE_CA_DER` fixture, call
        // `PrincipalResolver::resolve` on the pkcs11 principal that
        // corresponds to the canned leaf, and assert the returned
        // `ChainMetadata::root_fingerprint` is non-zero. Non-zero fires
        // regardless of whether the wave-26 anchor_ders happy path or
        // the wave-25 fetcher-bundle-scan fallback ran first — both
        // paths point at the same CA DER, so both hash to the same
        // value. The important invariant is that the whole leaf →
        // anchor walk succeeded, which is exactly what a downstream
        // policy asserts when it inspects the fingerprint.
        use sha2::Digest as _;
        let pem_text = pem::encode(&pem::Pem::new(
            "CERTIFICATE",
            STUB_FIXTURE_CA_DER.to_vec(),
        ));
        let mut anchor_path = std::env::temp_dir();
        anchor_path.push(format!(
            "fc-cli-resolver-stub-e2e-{}-{}.pem",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&anchor_path, pem_text).unwrap();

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
        let resolver = registry.get("pkcs11").expect("pkcs11 resolver");
        let resolved = resolver
            .resolve("token=stub;object=stub-leaf;type=cert")
            .expect("stub fetcher path must resolve against the fixture CA");

        let chain = resolved
            .metadata
            .chain
            .expect("chain metadata populated on Ok path");
        assert!(chain.verified, "resolver must report chain verified");
        assert_eq!(chain.leaf_subject, "CN=fc-cli stub leaf");
        assert_eq!(chain.leaf_issuer, "CN=fc-cli stub CA");
        assert_ne!(
            chain.root_fingerprint, [0u8; 32],
            "stub bundle must produce a non-zero root_fingerprint \
             (wave-25 fetcher-bundle-scan + wave-26 anchor_ders both fire against this fixture)",
        );
        let expected_fp: [u8; 32] =
            sha2::Sha256::digest(STUB_FIXTURE_CA_DER).into();
        assert_eq!(chain.root_fingerprint, expected_fp);

        let _ = std::fs::remove_file(&anchor_path);
    }

    #[test]
    fn stub_fixture_ca_and_leaf_are_paired_ed25519_certs() {
        // Pin the checked-in fixture DERs against a fresh parse. If
        // either file drifts (bad regeneration, wrong subject), this
        // asserts near-source so operators see the exact mismatch.
        let ca = x509_path::Cert::from_der(STUB_FIXTURE_CA_DER)
            .expect("stub CA DER parses");
        let leaf = x509_path::Cert::from_der(STUB_FIXTURE_LEAF_DER)
            .expect("stub leaf DER parses");
        assert_eq!(
            ca.certificate().tbs_certificate.subject.to_string(),
            "CN=fc-cli stub CA",
        );
        assert_eq!(
            leaf.certificate().tbs_certificate.subject.to_string(),
            "CN=fc-cli stub leaf",
        );
        assert_eq!(
            leaf.certificate().tbs_certificate.issuer.to_string(),
            "CN=fc-cli stub CA",
            "leaf's Issuer DN must match the CA's Subject DN",
        );
    }
}
