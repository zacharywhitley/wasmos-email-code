//! Automated cert acquisition via ACME (RFC 8555) for `wasmos http
//! serve` and `wasmos http gateway`.
//!
//! ## Design decision — instant-acme + our own driver
//!
//! Round-fanout-3 shipped this module against `rustls-acme`. That
//! crate hides the state machine behind an opaque `Stream<Item = Event>`
//! and supports TLS-ALPN-01 only; adding DNS-01 required either
//! forking or driving the ACME protocol ourselves. We took the
//! second path — this module now:
//!
//! - owns the flag validation surface (unchanged public API:
//!   [`build_settings`] / [`build_settings_ext`]) and settings types,
//! - delegates the cold-start acquisition + renewal loop to
//!   [`crate::acme_driver`] (protocol-only `instant-acme` under the
//!   hood — we drive `Order` → `Authorization` → `Challenge` →
//!   `finalize` explicitly),
//! - shares the [`crate::acme_alpn::AcmeChallengeResolver`] with the
//!   listener via a `rustls::ServerConfig` whose `cert_resolver`
//!   swaps between the real leaf and a per-authorization challenge
//!   cert on each ClientHello.
//!
//! Challenge types supported (per `--acme-challenge`):
//!
//! - `alpn` (default, matches pre-DNS-01 behavior) — TLS-ALPN-01
//!   answered on this same listener. No companion port-80 required.
//! - `dns` — DNS-01 via a plug-in [`crate::acme_dns::Dns01Provider`]
//!   (Cloudflare, Manual). Wildcard names require this path.
//!
//! HTTP-01 is deliberately out of scope — would require a second
//! listener on port 80, doubling the flag surface for no observable
//! benefit over TLS-ALPN-01 in this deployment shape.
//!
//! ## Integration with the existing TLS plumbing
//!
//! The accept loops in [`crate::serve`] and [`crate::gateway`] hold an
//! `Arc<ArcSwap<ServerConfig>>` ([`tls::SharedServerConfig`]) that a
//! reload path can swap atomically without dropping in-flight sessions.
//! ACME plugs into that same cell: [`crate::acme_driver::setup`]
//! returns a shared cell containing ONE `ServerConfig` whose
//! `cert_resolver` is our [`crate::acme_alpn::AcmeChallengeResolver`].
//! Renewal is internal to the resolver — after each successful ACME
//! finalize, the driver calls `set_current_certificate(new)`, which
//! the ArcSwap never sees. There is nothing to swap; the resolver is
//! stable across renewals, so the SIGHUP-reload path used by the
//! on-disk PEM flow is deliberately NOT wired for the ACME flow
//! (there is nothing to swap).

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::acme_dns::{
    self, cloudflare::CloudflareProvider, manual::ManualProvider, Dns01Provider,
    Dns01ProviderKind,
};
use crate::tls;

/// The default `--acme-challenge` value — `alpn` matches the
/// pre-DNS-01 behavior so existing deployments upgrade cleanly.
pub const DEFAULT_ACME_CHALLENGE: &str = "alpn";

/// Environment variable consulted as a fallback for
/// `--acme-dns01-cloudflare-api-token`. This is the same variable
/// Cloudflare's own `flarectl` and `terraform-provider-cloudflare`
/// read, so operators already have muscle memory around it.
pub const CLOUDFLARE_API_TOKEN_ENV: &str = "CLOUDFLARE_API_TOKEN";

/// The Let's Encrypt production directory endpoint — the default when
/// `--acme-directory` is not passed. Operators pointing at staging or a
/// private CA override with the flag; the URL is not compiled into any
/// downstream check.
pub const LETS_ENCRYPT_PRODUCTION: &str =
    "https://acme-v02.api.letsencrypt.org/directory";

/// The Let's Encrypt staging directory endpoint. Not the default (we
/// don't want operators accidentally issuing untrusted certs); exposed
/// as a constant so integration tests / docs can reference the string
/// without hard-coding it in multiple places.
#[allow(dead_code)]
pub const LETS_ENCRYPT_STAGING: &str =
    "https://acme-staging-v02.api.letsencrypt.org/directory";

/// Default on-disk cache directory when `--acme-cache-dir` is not set.
/// The DirCache stores one file per (domains, directory_url) tuple for
/// the leaf cert, and one file per (contact, directory_url) tuple for
/// the account key. Both are read at startup so a restart doesn't
/// order a fresh cert (which would exhaust Let's Encrypt's rate limit
/// on a restart loop).
pub const DEFAULT_CACHE_DIR: &str = "./.wasmos/acme/";

/// Which ACME challenge type to use — `Alpn` (TLS-ALPN-01, the
/// default and only option for the pre-DNS-01 flow) or `Dns`
/// (DNS-01, required for wildcard certs and for hosts not reachable
/// on port 443).
///
/// The CA-side protocol is identical either way — the difference is
/// where the challenge response lives (in the ClientHello handshake
/// on this listener, vs. in a `_acme-challenge.<name>` TXT record on
/// an out-of-band nameserver). Selection happens once at startup and
/// applies to every renewal for the process's lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcmeChallenge {
    Alpn,
    Dns,
}

impl AcmeChallenge {
    /// Parse the `--acme-challenge` string. Case-sensitive — matches
    /// the lowercase-only convention across the rest of the flag
    /// surface.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "alpn" => Ok(Self::Alpn),
            "dns" => Ok(Self::Dns),
            other => Err(anyhow::anyhow!(
                "--acme-challenge {other:?}: expected one of [alpn, dns]"
            )),
        }
    }

    /// Human-readable name used in the startup log line
    /// (`challenge=alpn|dns`). Stable enough for log-grep pipelines.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Alpn => "alpn",
            Self::Dns => "dns",
        }
    }
}

/// The DNS-01-specific settings — provider selection plus provider-
/// specific credentials + interactive-mode opt-in. `None` on the
/// enclosing [`AcmeSettings`] means "use TLS-ALPN-01" (the default).
///
/// The concrete provider is materialized lazily by
/// [`AcmeDns01Settings::provider`] so we don't spin up a reqwest
/// client or prompt for credentials during the pure-validation
/// [`build_settings_ext`] path (which runs in unit tests without a
/// tokio runtime available).
pub struct AcmeDns01Settings {
    /// Which provider to use — chosen via `--acme-dns01-provider`.
    pub kind: Dns01ProviderKind,
    /// Cloudflare API token — required when `kind == Cloudflare`.
    /// Sourced from `--acme-dns01-cloudflare-api-token` (explicit
    /// flag) or `CLOUDFLARE_API_TOKEN` env (operations-friendly
    /// fallback). Elided from `Debug` — see the manual `Debug` impl.
    pub cloudflare_api_token: Option<String>,
    /// Whether the operator explicitly opted into the interactive
    /// manual provider via `--acme-dns01-manual`. Required for
    /// `kind == Manual`; refused for any other kind (the flag would
    /// be inert and its presence would confuse an operator diffing
    /// their command line against the docs).
    pub manual_opt_in: bool,
}

impl std::fmt::Debug for AcmeDns01Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Redact the Cloudflare token — mirrors the same discipline
        // applied to `CloudflareProvider`. `Some`/`None` is preserved
        // so a "token present but wrong" bug is visible, but the
        // token bytes never hit the log stream.
        f.debug_struct("AcmeDns01Settings")
            .field("kind", &self.kind)
            .field(
                "cloudflare_api_token",
                &self.cloudflare_api_token.as_ref().map(|_| "<redacted>"),
            )
            .field("manual_opt_in", &self.manual_opt_in)
            .finish()
    }
}

impl Clone for AcmeDns01Settings {
    fn clone(&self) -> Self {
        Self {
            kind: self.kind,
            cloudflare_api_token: self.cloudflare_api_token.clone(),
            manual_opt_in: self.manual_opt_in,
        }
    }
}

impl AcmeDns01Settings {
    /// Materialize the concrete provider from the validated settings.
    /// Called by the challenge driver at startup; separated from
    /// validation so unit tests can build settings without needing a
    /// tokio runtime for the reqwest client.
    ///
    /// Called by [`crate::acme_driver::run_one_acquisition`] on the
    /// DNS-01 path once per acquisition — the returned provider is
    /// used for one order's worth of `upsert_txt` + `delete_txt`
    /// calls, then dropped.
    pub fn provider(&self) -> Result<Box<dyn Dns01Provider>> {
        match self.kind {
            Dns01ProviderKind::Cloudflare => {
                let token = self.cloudflare_api_token.clone().ok_or_else(|| {
                    anyhow::anyhow!(
                        "AcmeDns01Settings::provider: cloudflare_api_token is None \
                         despite validation — this is a build_settings_ext bug"
                    )
                })?;
                Ok(Box::new(CloudflareProvider::new(token)?))
            }
            Dns01ProviderKind::Manual => Ok(Box::new(ManualProvider::new())),
        }
    }
}

/// Parsed and validated ACME configuration. Constructed by
/// [`build_settings`] (ALPN-only, backward-compatible) or by
/// [`build_settings_ext`] (extended with `--acme-challenge` +
/// `--acme-dns01-*`); consumed by [`setup`] inside the async runtime
/// to install the resolver and driver task.
#[derive(Debug, Clone)]
pub struct AcmeSettings {
    /// One or more DNS names the CA should issue for. Passed through
    /// verbatim to [`AcmeConfig::domains`]; wildcard names
    /// (`*.example.com`) require `challenge == Dns`.
    pub domains: Vec<String>,
    /// Contact email registered with the CA account. Rendered as
    /// `mailto:<email>` in the ACME account request; the CA uses this
    /// for expiration notices and abuse contact.
    pub email: String,
    /// ACME directory URL. Defaults to Let's Encrypt production; the
    /// operator overrides for staging (`LETS_ENCRYPT_STAGING`) or a
    /// private CA.
    pub directory: String,
    /// Filesystem path where the account key + issued certs are
    /// persisted (`DirCache`). Created if missing. Reuse across
    /// restarts is what keeps us under the CA's rate limits.
    pub cache_dir: PathBuf,
    /// Which challenge type the CA-side validator will use.
    /// `AcmeChallenge::Alpn` on the backward-compat path;
    /// `AcmeChallenge::Dns` requires `dns01` to be `Some(_)`.
    pub challenge: AcmeChallenge,
    /// Present iff `challenge == Dns`. Owns the provider selector +
    /// credentials.
    pub dns01: Option<AcmeDns01Settings>,
}

/// Turn the raw `--acme-*` flag values into a validated
/// [`AcmeSettings`], or `Ok(None)` if the operator didn't opt in.
///
/// Validation order (each failure is a startup error with an
/// operator-actionable message):
///
/// 1. **Mutual exclusion with `--tls-cert`/`--tls-key`**: ACME manages
///    its own cert; a hand-provided PEM pair would be silently ignored,
///    so we refuse the combination up front.
/// 2. **`--acme-domain` presence**: any of the other ACME flags without
///    at least one domain is meaningless.
/// 3. **`--acme-email` presence**: the ACME account registration
///    requires a contact address; the CA also uses it for expiration
///    notices.
/// 4. **`--acme-tos-agree` explicit opt-in**: refuses without it. Every
///    RFC 8555 CA publishes terms of service that the account must
///    accept — silently ticking the box would be a surprise to the
///    operator.
///
/// Returns `Ok(None)` if no ACME flag was passed AND the TLS pair was
/// unset — the caller treats that as "plain TCP", unchanged from the
/// pre-ACME behavior. Returns `Ok(None)` if no ACME flag was passed
/// AND `--tls-cert`/`--tls-key` were passed — the caller takes the
/// existing PEM-loader path.
///
/// `#[allow(dead_code)]`: the DNS-01-aware `build_settings_ext` is
/// the entry point every live caller now uses (see `serve::run` /
/// `gateway::run`). This shim is retained so tests + any future
/// external caller that only cares about the pre-DNS-01 surface can
/// still avoid passing the four DNS-01 knobs.
#[allow(dead_code)]
pub fn build_settings(
    domains: Vec<String>,
    email: Option<String>,
    directory: Option<String>,
    cache_dir: Option<PathBuf>,
    tos_agree: bool,
    tls_cert: Option<&Path>,
    tls_key: Option<&Path>,
) -> Result<Option<AcmeSettings>> {
    // Preserve the existing signature verbatim so callers in serve.rs /
    // gateway.rs (which are frozen for this round) keep compiling.
    // Under the hood: forward to `build_settings_ext` with the
    // challenge fixed to `alpn` and every DNS-01 knob at its default —
    // i.e. exactly the pre-DNS-01 behavior.
    build_settings_ext(
        domains,
        email,
        directory,
        cache_dir,
        tos_agree,
        tls_cert,
        tls_key,
        DEFAULT_ACME_CHALLENGE,
        None,
        None,
        false,
        // The env-token fallback should NOT apply on this path — the
        // legacy callers don't offer the Cloudflare flag, so an
        // environment variable in scope would be an invisible-but-
        // active state change if we consulted it. Explicit `false`
        // makes that intent legible.
        false,
    )
}

/// Extended entry point that layers DNS-01 challenge selection over
/// the historic `--acme-*` surface. The four new inputs mirror the
/// four new CLI flags:
///
/// - `challenge_raw`: the string form of `--acme-challenge`
///   (`"alpn"` or `"dns"`; default `"alpn"`).
/// - `dns01_provider_raw`: the string form of
///   `--acme-dns01-provider` (`"cloudflare"` or `"manual"`, or
///   `None` when the flag was not passed).
/// - `dns01_cloudflare_api_token`: the value of
///   `--acme-dns01-cloudflare-api-token`, or `None`.
/// - `dns01_manual_opt_in`: whether `--acme-dns01-manual` was
///   present.
/// - `env_token_fallback`: whether to consult
///   [`CLOUDFLARE_API_TOKEN_ENV`] when
///   `dns01_cloudflare_api_token.is_none()`. Off for the legacy
///   `build_settings` path (see above); on for the DNS-01-aware call
///   sites that expose `--acme-dns01-cloudflare-api-token` — the flag
///   docstring explicitly promises the env fallback.
///
/// Validation order for the extended surface (each failure is a
/// startup error with an operator-actionable message):
///
/// 6. **`--acme-dns01-manual` requires `--acme-dns01-provider
///    manual`** — the flag would be inert otherwise, and its silent-
///    ignore surprises the operator.
/// 7. **`--acme-challenge dns` requires `--acme-dns01-provider`** —
///    the challenge type without a provider has no adapter to run.
/// 8. **`--acme-dns01-provider cloudflare` requires an API token**
///    from the flag or the env fallback (when `env_token_fallback ==
///    true`) — a missing token would surface as an ACME order
///    failure minutes later, not a startup error.
/// 9. **`--acme-dns01-provider manual` requires
///    `--acme-dns01-manual`** — refuses without it, to avoid the
///    "silent stdin deadlock" failure mode in non-interactive
///    contexts.
/// 10. **Manual provider refuses when stdin is not a TTY** — even
///     with `--acme-dns01-manual`, running under systemd/k8s/CI
///     where stdin is `/dev/null` or a pipe would block the driver
///     forever on `read_line`.
/// 11. **Wildcard `--acme-domain` requires `--acme-challenge dns`**
///     — TLS-ALPN-01 cannot issue a wildcard cert, so refuse at
///     startup with a clear message rather than surfacing as an
///     order-side "invalid identifier" error later.
/// 12. **DNS-01 knobs without `--acme-challenge dns`** — passing
///     `--acme-dns01-provider` or its dependent flags with the
///     default `alpn` challenge is a config drift the operator wants
///     to see at boot, not silently discarded.
///
/// Rules 1–5 (the pre-DNS-01 validations) still apply and are
/// checked first.
#[allow(clippy::too_many_arguments)]
pub fn build_settings_ext(
    domains: Vec<String>,
    email: Option<String>,
    directory: Option<String>,
    cache_dir: Option<PathBuf>,
    tos_agree: bool,
    tls_cert: Option<&Path>,
    tls_key: Option<&Path>,
    challenge_raw: &str,
    dns01_provider_raw: Option<&str>,
    dns01_cloudflare_api_token: Option<String>,
    dns01_manual_opt_in: bool,
    env_token_fallback: bool,
) -> Result<Option<AcmeSettings>> {
    // Same "any ACME flag was passed" gate as the pre-DNS-01 shape,
    // extended to include the four new DNS-01 flags. Kept as a single
    // OR-chain so a future flag addition is one line rather than a
    // refactor.
    let non_default_challenge = challenge_raw != DEFAULT_ACME_CHALLENGE;
    let any_acme_flag_set = !domains.is_empty()
        || email.is_some()
        || directory.is_some()
        || cache_dir.is_some()
        || tos_agree
        || non_default_challenge
        || dns01_provider_raw.is_some()
        || dns01_cloudflare_api_token.is_some()
        || dns01_manual_opt_in;

    if !any_acme_flag_set {
        return Ok(None);
    }

    if tls_cert.is_some() || tls_key.is_some() {
        return Err(anyhow::anyhow!(
            "--acme-* flags are mutually exclusive with --tls-cert/--tls-key; \
             supply either the ACME set (automated cert acquisition) or the \
             on-disk cert/key pair, not both"
        ));
    }

    if domains.is_empty() {
        return Err(anyhow::anyhow!(
            "--acme-email / --acme-directory / --acme-cache-dir / --acme-tos-agree / \
             --acme-challenge / --acme-dns01-* \
             were set without --acme-domain; ACME cert acquisition requires at least \
             one --acme-domain <dns-name>"
        ));
    }

    let email = email.ok_or_else(|| {
        anyhow::anyhow!(
            "--acme-email is required when --acme-domain is set; the ACME account \
             registration needs a contact address (the CA uses it for expiration \
             notices and abuse contact)"
        )
    })?;

    if !tos_agree {
        return Err(anyhow::anyhow!(
            "--acme-tos-agree is required; every RFC 8555 CA publishes a Terms of \
             Service (`termsOfService` in the directory JSON) that the account must \
             accept. Pass --acme-tos-agree only after reviewing the CA's TOS at the \
             URL published at your --acme-directory endpoint"
        ));
    }

    // --- DNS-01 validation battery ---
    let challenge = AcmeChallenge::parse(challenge_raw)?;

    // Wildcard names REQUIRE DNS-01. Enforce before we look at the
    // dns01_* flags so the operator hitting the wildcard error sees a
    // targeted message rather than being asked to also configure a
    // provider.
    if challenge == AcmeChallenge::Alpn {
        if let Some(wild) = domains.iter().find(|d| d.starts_with("*.")) {
            return Err(anyhow::anyhow!(
                "--acme-domain {wild:?}: wildcard names require --acme-challenge dns \
                 (TLS-ALPN-01 cannot issue wildcard certs — the ACME spec restricts \
                 wildcards to DNS-01 identifier validation)"
            ));
        }
    }

    let dns01 = match challenge {
        AcmeChallenge::Alpn => {
            // Passing any DNS-01 flag with the default (alpn) challenge
            // is a config drift — the flag values would be silently
            // dropped. Refuse.
            if dns01_provider_raw.is_some()
                || dns01_cloudflare_api_token.is_some()
                || dns01_manual_opt_in
            {
                return Err(anyhow::anyhow!(
                    "--acme-dns01-* flags require --acme-challenge dns; \
                     the default --acme-challenge alpn uses TLS-ALPN-01 which \
                     ignores DNS-01 provider settings"
                ));
            }
            None
        }
        AcmeChallenge::Dns => {
            let provider_raw = dns01_provider_raw.ok_or_else(|| {
                anyhow::anyhow!(
                    "--acme-challenge dns requires --acme-dns01-provider; the DNS-01 \
                     flow needs an adapter (currently: cloudflare | manual) to \
                     publish the _acme-challenge TXT record"
                )
            })?;
            let kind = Dns01ProviderKind::parse(provider_raw)?;

            // --acme-dns01-manual is a manual-provider-only flag. Its
            // silent-ignore with any other provider would confuse an
            // operator who thought they'd changed something.
            if dns01_manual_opt_in && kind != Dns01ProviderKind::Manual {
                return Err(anyhow::anyhow!(
                    "--acme-dns01-manual is only valid with --acme-dns01-provider manual; \
                     with --acme-dns01-provider {} the flag would be inert",
                    kind.as_str()
                ));
            }

            // Cloudflare provider: token from flag OR env, if the env
            // fallback is enabled. Empty-string token from the env is
            // treated as unset — a common `unset` failure mode.
            let cloudflare_api_token = if kind == Dns01ProviderKind::Cloudflare {
                let flag_token = dns01_cloudflare_api_token
                    .as_ref()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let env_token = if env_token_fallback {
                    std::env::var(CLOUDFLARE_API_TOKEN_ENV)
                        .ok()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                } else {
                    None
                };
                let token = flag_token.or(env_token).ok_or_else(|| {
                    anyhow::anyhow!(
                        "--acme-dns01-provider cloudflare requires \
                         --acme-dns01-cloudflare-api-token (or the {} env variable). \
                         Create a scoped API token in the Cloudflare dashboard with \
                         `Zone.DNS:Edit` on exactly the zones you want to automate.",
                        CLOUDFLARE_API_TOKEN_ENV
                    )
                })?;
                Some(token)
            } else {
                // A token passed alongside `--acme-dns01-provider manual`
                // is inert — reject rather than silently drop. Same
                // rationale as the manual-opt-in check above.
                if dns01_cloudflare_api_token.is_some() {
                    return Err(anyhow::anyhow!(
                        "--acme-dns01-cloudflare-api-token is only valid with \
                         --acme-dns01-provider cloudflare"
                    ));
                }
                None
            };

            // Manual provider: explicit opt-in required, AND stdin
            // must be a TTY.
            if kind == Dns01ProviderKind::Manual {
                if !dns01_manual_opt_in {
                    return Err(anyhow::anyhow!(
                        "--acme-dns01-provider manual requires --acme-dns01-manual \
                         (the manual provider blocks the driver on stdin — the \
                         explicit opt-in avoids silent deadlocks in non-interactive \
                         deployments)"
                    ));
                }
                if !acme_dns::is_stdin_tty() {
                    return Err(anyhow::anyhow!(
                        "--acme-dns01-provider manual refuses to run: stdin is not \
                         a TTY. The manual provider blocks the driver on stdin \
                         until the operator confirms each TXT record — this cannot \
                         work under systemd, k8s, or CI where stdin is /dev/null. \
                         Use --acme-dns01-provider cloudflare, or run interactively."
                    ));
                }
            }

            Some(AcmeDns01Settings {
                kind,
                cloudflare_api_token,
                manual_opt_in: dns01_manual_opt_in,
            })
        }
    };

    let directory = directory.unwrap_or_else(|| LETS_ENCRYPT_PRODUCTION.to_string());
    let cache_dir = cache_dir.unwrap_or_else(|| PathBuf::from(DEFAULT_CACHE_DIR));

    Ok(Some(AcmeSettings {
        domains,
        email,
        directory,
        cache_dir,
        challenge,
        dns01,
    }))
}

/// Wire up an ACME-driven [`tls::SharedServerConfig`] and spawn the
/// state-machine driver task. Must be called inside a tokio runtime —
/// the driver's cold-start acquisition awaits the CA over HTTPS and
/// the renewal task is `tokio::spawn`ed.
///
/// This is a thin wrapper around [`crate::acme_driver::setup`], kept
/// on the [`crate::acme`] surface for backwards compatibility with the
/// two call sites in `serve.rs` / `gateway.rs`. Both branches (ALPN,
/// DNS-01) are wired via the same driver — the resolver returned by
/// the driver serves the challenge cert for ALPN validators and the
/// leaf cert for real clients on the same listener.
///
/// The returned `SharedServerConfig` is drop-in compatible with the
/// existing accept-loop code path: the accept loop calls
/// [`tls::current_acceptor`] per new TCP connection, gets a fresh
/// `TlsAcceptor` off the current `Arc<ServerConfig>`, and hands the
/// handshake to it.
///
/// The **cert resolver never changes across renewals** — the driver
/// calls `resolver.set_current_certificate(new)` internally,
/// mutating the shared resolver in place. That means the
/// `Arc<ArcSwap<ServerConfig>>` is only ever populated once here at
/// startup; the SIGHUP-reload path used by the on-disk PEM flow is
/// deliberately NOT wired for the ACME flow (there is nothing to
/// swap).
pub async fn setup(settings: &AcmeSettings) -> Result<tls::SharedServerConfig> {
    let runtime = crate::acme_driver::setup(settings).await?;
    Ok(runtime.shared)
}

// ---------------------------------------------------------------------
// Tests — flag-shape validation only. We deliberately do NOT exercise a
// real ACME order (Let's Encrypt rate-limits, we don't own a real
// domain, and the CA-side check is entirely a network exercise).
// Anything that would exercise the driver task or the resolver's cert
// selection belongs in an integration test with a mock CA — future
// work.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// No ACME flags AND no TLS PEM pair → `Ok(None)`. Preserves the
    /// existing plain-TCP behavior for operators who don't opt into
    /// either TLS path.
    #[test]
    fn no_flags_returns_none() {
        let out = build_settings(vec![], None, None, None, false, None, None).unwrap();
        assert!(out.is_none());
    }

    /// No ACME flags but TLS PEM pair set → `Ok(None)`. The caller
    /// then takes the existing `tls::load_server_config` path; ACME
    /// stays inactive.
    #[test]
    fn tls_pem_pair_without_acme_returns_none() {
        let out = build_settings(
            vec![],
            None,
            None,
            None,
            false,
            Some(Path::new("/some/cert.pem")),
            Some(Path::new("/some/key.pem")),
        )
        .unwrap();
        assert!(out.is_none());
    }

    /// `--acme-domain` + `--tls-cert` mutual exclusion — must error
    /// with a message naming both flag groups so the operator knows
    /// which one to drop.
    #[test]
    fn acme_domain_with_tls_cert_rejected() {
        let err = build_settings(
            vec!["example.com".into()],
            Some("a@b.com".into()),
            None,
            None,
            true,
            Some(Path::new("/some/cert.pem")),
            None,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("mutually exclusive"),
            "expected mutual-exclusion message, got: {msg}"
        );
        assert!(
            msg.contains("--acme-*") && msg.contains("--tls-cert"),
            "expected message to name both flag groups, got: {msg}"
        );
    }

    /// `--acme-domain` + `--tls-key` (without --tls-cert) is still
    /// mutually exclusive — half-set PEM pair is a separate error, but
    /// ACME + any TLS flag still refuses.
    #[test]
    fn acme_domain_with_tls_key_alone_rejected() {
        let err = build_settings(
            vec!["example.com".into()],
            Some("a@b.com".into()),
            None,
            None,
            true,
            None,
            Some(Path::new("/some/key.pem")),
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("mutually exclusive"), "got: {msg}");
    }

    /// `--acme-email` was set but no `--acme-domain` → error naming
    /// `--acme-domain` as the missing piece. This case also catches
    /// `--acme-directory` / `--acme-cache-dir` / `--acme-tos-agree`
    /// alone — any ACME-only flag without a domain is nonsensical.
    #[test]
    fn acme_email_without_domain_rejected() {
        let err = build_settings(
            vec![],
            Some("a@b.com".into()),
            None,
            None,
            false,
            None,
            None,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("--acme-domain"), "got: {msg}");
    }

    /// `--acme-directory` alone (no `--acme-domain`) also errors — the
    /// same "no domain" path, but pinning this case separately guards
    /// against a future refactor accidentally routing directory-only
    /// through a different error message.
    #[test]
    fn acme_directory_without_domain_rejected() {
        let err = build_settings(
            vec![],
            None,
            Some("https://acme-staging-v02.api.letsencrypt.org/directory".into()),
            None,
            false,
            None,
            None,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("--acme-domain"), "got: {msg}");
    }

    /// `--acme-domain` set but no `--acme-email` → error naming
    /// `--acme-email`. The CA rejects account creation without a
    /// contact, so catch it at startup rather than surfacing a
    /// mid-order failure minutes later.
    #[test]
    fn acme_domain_without_email_rejected() {
        let err = build_settings(
            vec!["example.com".into()],
            None,
            None,
            None,
            true,
            None,
            None,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("--acme-email"), "got: {msg}");
    }

    /// `--acme-domain` + `--acme-email` set but `--acme-tos-agree`
    /// omitted → error naming the flag. We refuse to silently accept
    /// the CA's TOS on the operator's behalf.
    #[test]
    fn acme_missing_tos_agree_rejected() {
        let err = build_settings(
            vec!["example.com".into()],
            Some("a@b.com".into()),
            None,
            None,
            false,
            None,
            None,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("--acme-tos-agree"), "got: {msg}");
        // The message should also reference the CA / TOS so a puzzled
        // operator knows why we're gating on it.
        assert!(
            msg.contains("Terms of Service") || msg.contains("TOS") || msg.contains("terms"),
            "expected TOS explanation, got: {msg}"
        );
    }

    /// Happy path — all three required flags plus TOS agreement →
    /// settings with defaults filled in. Pins the default directory
    /// (Let's Encrypt production) and the default cache dir.
    #[test]
    fn happy_path_fills_defaults() {
        let s = build_settings(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
        )
        .unwrap()
        .expect("settings");
        assert_eq!(s.domains, vec!["example.com".to_string()]);
        assert_eq!(s.email, "admin@example.com");
        assert_eq!(s.directory, LETS_ENCRYPT_PRODUCTION);
        assert_eq!(s.cache_dir, PathBuf::from(DEFAULT_CACHE_DIR));
    }

    /// Explicit `--acme-directory` overrides the default — most common
    /// use is staging, which shares the flag surface but hits a
    /// different endpoint (untrusted certs, higher rate limits).
    #[test]
    fn explicit_directory_overrides_default() {
        let s = build_settings(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            Some(LETS_ENCRYPT_STAGING.into()),
            None,
            true,
            None,
            None,
        )
        .unwrap()
        .expect("settings");
        assert_eq!(s.directory, LETS_ENCRYPT_STAGING);
    }

    /// Explicit `--acme-cache-dir` overrides the default. The cache is
    /// what keeps a restart loop from exhausting rate limits, so an
    /// operator who mounts a persistent volume elsewhere needs this
    /// override to work.
    #[test]
    fn explicit_cache_dir_overrides_default() {
        let custom = PathBuf::from("/var/lib/wasmos/acme");
        let s = build_settings(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            Some(custom.clone()),
            true,
            None,
            None,
        )
        .unwrap()
        .expect("settings");
        assert_eq!(s.cache_dir, custom);
    }

    /// Multiple `--acme-domain` flags preserve order — the CA issues
    /// one cert covering all listed DNS names (subject alt names), and
    /// the leaf's SAN order matches what we pass. Pinning this lets a
    /// future operator diff the startup log line against the command
    /// line without confusion.
    #[test]
    fn multiple_domains_preserved_in_order() {
        let s = build_settings(
            vec!["a.example.com".into(), "b.example.com".into(), "c.example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
        )
        .unwrap()
        .expect("settings");
        assert_eq!(
            s.domains,
            vec![
                "a.example.com".to_string(),
                "b.example.com".to_string(),
                "c.example.com".to_string(),
            ]
        );
    }

    // NOTE: rustls-acme's `DirCache` round-trip tests that lived here
    // were removed as part of the instant-acme migration — we no
    // longer route persistence through `rustls_acme::caches::DirCache`.
    // The equivalent guarantees for the new on-disk shape (cert.pem +
    // key.pem + account.json under `--acme-cache-dir`) are covered by
    // the driver-side tests in `crate::acme_driver::tests`:
    //   * `cache_load_returns_none_on_empty_dir`
    //   * `cache_load_errors_on_bad_cert_bytes`
    //   * `write_atomic_roundtrip`
    //   * `expiry_check_fresh_cert_is_healthy`

    // -----------------------------------------------------------------
    // DNS-01 challenge validation — new in this round.
    //
    // Shared helper for calling `build_settings_ext` with the full
    // (currently 12) argument surface. Every test below passes the same
    // baseline (one --acme-domain, one --acme-email, --acme-tos-agree)
    // and varies only the DNS-01 knobs it exercises, so the test names
    // read cleanly.
    // -----------------------------------------------------------------

    /// Baseline valid extended-args call — one domain, email, TOS,
    /// default challenge, no DNS-01 knobs. Used both directly (as a
    /// happy-path pin) and as the shape every negative test perturbs.
    fn baseline_ext_ok(challenge: &str) -> Result<Option<AcmeSettings>> {
        build_settings_ext(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
            challenge,
            None,
            None,
            false,
            false,
        )
    }

    /// Extended path with default challenge = `alpn` and no DNS-01
    /// flags matches the historic `build_settings` output exactly —
    /// pins the backward-compat guarantee.
    #[test]
    fn build_ext_default_challenge_matches_legacy() {
        let s = baseline_ext_ok("alpn").unwrap().expect("settings");
        assert_eq!(s.challenge, AcmeChallenge::Alpn);
        assert!(s.dns01.is_none());
    }

    /// The legacy `build_settings` produces `challenge=Alpn, dns01=None`
    /// — pinned so a future refactor that quietly promotes the default
    /// to DNS fails at test time rather than at first release.
    #[test]
    fn legacy_build_settings_leaves_dns01_none() {
        let s = build_settings(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
        )
        .unwrap()
        .expect("settings");
        assert_eq!(s.challenge, AcmeChallenge::Alpn);
        assert!(s.dns01.is_none());
    }

    /// Validation error 5 (in the doc order): `--acme-challenge dns`
    /// without `--acme-dns01-provider` → error naming the missing flag.
    #[test]
    fn dns_challenge_without_provider_rejected() {
        let err = build_settings_ext(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
            "dns",
            None,
            None,
            false,
            false,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("--acme-dns01-provider"), "got: {msg}");
        assert!(msg.contains("--acme-challenge dns"), "got: {msg}");
    }

    /// Validation error 11 (wildcard with ALPN): a wildcard `--acme-
    /// domain *.example.com` with the default `alpn` challenge is
    /// rejected with a message that names both the domain and the
    /// required `--acme-challenge dns`.
    #[test]
    fn wildcard_domain_with_alpn_rejected() {
        let err = build_settings_ext(
            vec!["*.example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
            "alpn",
            None,
            None,
            false,
            false,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("*.example.com"), "got: {msg}");
        assert!(msg.contains("--acme-challenge dns"), "got: {msg}");
    }

    /// Wildcard with an explicit `--acme-challenge dns` (and a fully
    /// configured Cloudflare provider) → OK. The wildcard check must
    /// gate ONLY the ALPN path.
    #[test]
    fn wildcard_domain_with_dns_ok() {
        let s = build_settings_ext(
            vec!["*.example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
            "dns",
            Some("cloudflare"),
            Some("secret-token".into()),
            false,
            false,
        )
        .unwrap()
        .expect("settings");
        assert_eq!(s.challenge, AcmeChallenge::Dns);
        let dns01 = s.dns01.expect("dns01");
        assert_eq!(dns01.kind, Dns01ProviderKind::Cloudflare);
        assert_eq!(dns01.cloudflare_api_token.as_deref(), Some("secret-token"));
    }

    /// Validation error 8: `--acme-dns01-provider cloudflare` without
    /// a token (neither flag nor env, since env_token_fallback=false)
    /// → error naming the flag AND the env variable.
    #[test]
    fn cloudflare_provider_without_token_rejected() {
        let err = build_settings_ext(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
            "dns",
            Some("cloudflare"),
            None,
            false,
            false,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("--acme-dns01-cloudflare-api-token"), "got: {msg}");
        assert!(msg.contains(CLOUDFLARE_API_TOKEN_ENV), "got: {msg}");
    }

    /// Process-global lock serializing every test that touches
    /// `CLOUDFLARE_API_TOKEN`. Rust's default test harness runs tests
    /// on a thread pool, and `std::env::set_var` in one thread races
    /// with a `std::env::var` in another (UB in Rust 1.80+ under
    /// edition 2024). One mutex here guarantees the set/read/remove
    /// window is single-threaded per test. Scope is limited to this
    /// crate — no other file reads `CLOUDFLARE_API_TOKEN`.
    fn env_token_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        // .unwrap_or_else on poison: a prior panic inside the lock
        // holder leaves the mutex poisoned but the wrapped state (a
        // unit) is not actually corrupted, so we recover the guard
        // rather than propagating the poison to unrelated tests.
        LOCK.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Cloudflare token from the env fallback (when `env_token_fallback
    /// == true`) resolves the "no token" error. Serialized against
    /// other env-touching tests via [`env_token_lock`].
    #[test]
    fn cloudflare_provider_env_token_fallback_ok() {
        let _lock = env_token_lock();
        // SAFETY: `set_var` / `remove_var` are unsafe in edition 2024.
        // We hold `env_token_lock` for the duration of this test, so
        // no other test in this file can observe a partial write.
        unsafe {
            std::env::set_var(CLOUDFLARE_API_TOKEN_ENV, "env-supplied-token");
        }
        let result = build_settings_ext(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
            "dns",
            Some("cloudflare"),
            None,
            false,
            true, // <-- env_token_fallback
        );
        // Clean up BEFORE unwrapping so a panic still restores the env.
        unsafe {
            std::env::remove_var(CLOUDFLARE_API_TOKEN_ENV);
        }
        let s = result.unwrap().expect("settings");
        let dns01 = s.dns01.expect("dns01");
        assert_eq!(
            dns01.cloudflare_api_token.as_deref(),
            Some("env-supplied-token")
        );
    }

    /// Empty-string / whitespace-only env value is treated as unset
    /// — a common `unset CLOUDFLARE_API_TOKEN` mistake where the
    /// shell leaves the variable defined but empty. Locking this
    /// behavior in prevents an operator from thinking they've
    /// disabled the env fallback when they've just cleared it.
    #[test]
    fn cloudflare_provider_empty_env_token_ignored() {
        let _lock = env_token_lock();
        unsafe {
            std::env::set_var(CLOUDFLARE_API_TOKEN_ENV, "   ");
        }
        let result = build_settings_ext(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
            "dns",
            Some("cloudflare"),
            None,
            false,
            true,
        );
        unsafe {
            std::env::remove_var(CLOUDFLARE_API_TOKEN_ENV);
        }
        let err = result.unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("--acme-dns01-cloudflare-api-token"), "got: {msg}");
    }

    /// Validation error 9: `--acme-dns01-provider manual` without
    /// `--acme-dns01-manual` → error. This guards against the silent
    /// stdin-deadlock failure mode in non-interactive contexts even
    /// before the TTY check runs.
    #[test]
    fn manual_provider_without_opt_in_rejected() {
        let err = build_settings_ext(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
            "dns",
            Some("manual"),
            None,
            false, // <-- manual_opt_in=false
            false,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("--acme-dns01-manual"), "got: {msg}");
    }

    /// Validation error 6: `--acme-dns01-manual` with a non-manual
    /// provider → error. The flag would be inert; silent-ignore is
    /// the opposite of what an operator expects.
    #[test]
    fn manual_opt_in_with_cloudflare_provider_rejected() {
        let err = build_settings_ext(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
            "dns",
            Some("cloudflare"),
            Some("token".into()),
            true, // <-- manual_opt_in with cloudflare provider
            false,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("--acme-dns01-manual"), "got: {msg}");
        assert!(msg.contains("cloudflare"), "got: {msg}");
    }

    /// Validation error 10: `--acme-dns01-provider manual` +
    /// `--acme-dns01-manual` under a non-TTY stdin → error. Cargo test
    /// runs redirect stdin to a pipe (never a TTY), so this test
    /// exercises the failure path deterministically in CI. If the
    /// developer runs `cargo test` from a plain terminal, stdin is
    /// still a pipe from cargo — `is_stdin_tty()` returns false.
    #[test]
    fn manual_provider_without_tty_rejected() {
        // Skip on the (rare) case where stdin IS a TTY — the test
        // becomes meaningless there and we don't want a false failure.
        if crate::acme_dns::is_stdin_tty() {
            eprintln!("skipping manual_provider_without_tty_rejected: stdin IS a TTY");
            return;
        }
        let err = build_settings_ext(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
            "dns",
            Some("manual"),
            None,
            true,
            false,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("stdin"), "got: {msg}");
        assert!(msg.contains("TTY") || msg.contains("tty"), "got: {msg}");
    }

    /// Validation error 12: DNS-01 knobs passed with the default
    /// (alpn) challenge → error. Passing `--acme-dns01-provider` alone
    /// without `--acme-challenge dns` is a config drift the operator
    /// wants to see at startup.
    #[test]
    fn dns01_knobs_with_default_challenge_rejected() {
        let err = build_settings_ext(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
            "alpn", // <-- default challenge
            Some("cloudflare"),
            Some("token".into()),
            false,
            false,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("--acme-dns01-"), "got: {msg}");
        assert!(msg.contains("--acme-challenge dns"), "got: {msg}");
    }

    /// A Cloudflare token passed alongside `--acme-dns01-provider
    /// manual` is inert — reject rather than silently drop. Symmetric
    /// with the `manual_opt_in_with_cloudflare_provider_rejected`
    /// check above; the two together pin the "no silently-ignored
    /// dependent flags" contract.
    ///
    /// Passing `manual_opt_in=false` here means the manual-opt-in
    /// gate would ALSO fire — the validation order in
    /// `build_settings_ext` runs the token-with-wrong-provider check
    /// first, and this test locks that ordering in. If a future
    /// refactor swaps the order, the message check below fails and
    /// the developer is forced to consciously decide whether to
    /// update the ordering doc.
    #[test]
    fn cloudflare_token_with_manual_provider_rejected() {
        let err = build_settings_ext(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
            "dns",
            Some("manual"),
            Some("token".into()),
            false,
            false,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("--acme-dns01-cloudflare-api-token"),
            "expected cloudflare-token-with-manual-provider error, got: {msg}"
        );
        assert!(
            msg.contains("--acme-dns01-provider cloudflare"),
            "message should name the required provider, got: {msg}"
        );
    }

    /// Unknown challenge string → error naming the accepted set.
    #[test]
    fn unknown_challenge_kind_rejected() {
        let err = build_settings_ext(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
            "http01", // <-- not supported this round
            None,
            None,
            false,
            false,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("--acme-challenge"), "got: {msg}");
        assert!(msg.contains("alpn") && msg.contains("dns"), "got: {msg}");
    }

    /// Unknown DNS-01 provider kind → error naming the accepted set.
    /// Delegates to `Dns01ProviderKind::parse`; the check here is
    /// that the message bubbles up through `build_settings_ext`.
    #[test]
    fn unknown_dns01_provider_rejected() {
        let err = build_settings_ext(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
            "dns",
            Some("route53"), // <-- not supported this round
            None,
            false,
            false,
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("--acme-dns01-provider"), "got: {msg}");
        assert!(msg.contains("cloudflare") && msg.contains("manual"), "got: {msg}");
    }

    /// DNS-01 setup no longer refuses at the top of `setup`. The
    /// previous version of this test pinned an error message on the
    /// "not yet wired" refusal path; that guard is gone now that
    /// [`crate::acme_driver`] drives DNS-01 for real.
    ///
    /// We can't reach the CA from a unit test, so we settle for
    /// asserting that `build_settings_ext` produces the settings the
    /// driver expects (`challenge == Dns`, `dns01.is_some()`,
    /// provider = Cloudflare) — an end-to-end acquisition is the
    /// domain of the integration test / staging manual run, and is
    /// deliberately not attempted here.
    #[test]
    fn dns_challenge_settings_pass_through_to_driver_shape() {
        let settings = build_settings_ext(
            vec!["example.com".into()],
            Some("admin@example.com".into()),
            None,
            None,
            true,
            None,
            None,
            "dns",
            Some("cloudflare"),
            Some("token".into()),
            false,
            false,
        )
        .unwrap()
        .expect("settings");
        assert_eq!(settings.challenge, AcmeChallenge::Dns);
        let dns01 = settings.dns01.as_ref().expect("dns01 populated on the dns path");
        assert_eq!(dns01.kind, Dns01ProviderKind::Cloudflare);
        assert_eq!(dns01.cloudflare_api_token.as_deref(), Some("token"));
        // The provider factory materializes the concrete adapter the
        // driver will call `upsert_txt` on — smoke-test that it
        // builds without panicking / hitting the network.
        let _boxed: Box<dyn Dns01Provider> = dns01.provider().expect("provider builds");
    }

    /// `AcmeChallenge::parse` accepts exactly the two supported
    /// strings; rejects everything else.
    #[test]
    fn acme_challenge_parse() {
        assert_eq!(AcmeChallenge::parse("alpn").unwrap(), AcmeChallenge::Alpn);
        assert_eq!(AcmeChallenge::parse("dns").unwrap(), AcmeChallenge::Dns);
        assert!(AcmeChallenge::parse("Alpn").is_err());
        assert!(AcmeChallenge::parse("http01").is_err());
        assert!(AcmeChallenge::parse("").is_err());
    }

    /// `AcmeChallenge::as_str` returns the exact strings the parser
    /// accepts — round-trips for the log line + config-diff use case.
    #[test]
    fn acme_challenge_as_str_roundtrips() {
        for c in [AcmeChallenge::Alpn, AcmeChallenge::Dns] {
            assert_eq!(AcmeChallenge::parse(c.as_str()).unwrap(), c);
        }
    }

    /// `AcmeDns01Settings::Debug` elides the Cloudflare token but
    /// retains the "some token was set" bit. A leaked token in a
    /// panic backtrace is exactly the accident this test guards.
    #[test]
    fn dns01_settings_debug_elides_token() {
        let s = AcmeDns01Settings {
            kind: Dns01ProviderKind::Cloudflare,
            cloudflare_api_token: Some("super-secret-token".into()),
            manual_opt_in: false,
        };
        let dbg = format!("{s:?}");
        assert!(!dbg.contains("super-secret-token"), "leaked: {dbg}");
        assert!(dbg.contains("<redacted>"), "expected redaction marker: {dbg}");
        assert!(dbg.contains("Cloudflare"), "kind should be visible: {dbg}");
    }

    /// `AcmeDns01Settings::provider` builds the concrete provider from
    /// validated settings. Test on the Manual path (Cloudflare needs
    /// a reqwest client which requires the tokio runtime for some
    /// backends — Manual is a zero-cost stub).
    #[test]
    fn dns01_settings_provider_manual() {
        let s = AcmeDns01Settings {
            kind: Dns01ProviderKind::Manual,
            cloudflare_api_token: None,
            manual_opt_in: true,
        };
        let _boxed: Box<dyn Dns01Provider> = s.provider().expect("provider");
    }

    /// Same on the Cloudflare path. `reqwest::Client::builder` works
    /// outside a tokio runtime (no I/O happens at construction), so
    /// this is safe as a non-tokio test.
    #[test]
    fn dns01_settings_provider_cloudflare() {
        let s = AcmeDns01Settings {
            kind: Dns01ProviderKind::Cloudflare,
            cloudflare_api_token: Some("token".into()),
            manual_opt_in: false,
        };
        let _boxed: Box<dyn Dns01Provider> = s.provider().expect("provider");
    }
}
