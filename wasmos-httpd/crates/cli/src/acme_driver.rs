//! ACME state-machine driver — the tokio task that talks to the CA.
//!
//! Where [`crate::acme`] owns the parsed settings + validation and
//! [`crate::acme_alpn`] owns the rustls resolver that swaps between
//! the challenge cert and the real leaf, this module owns the actual
//! back-and-forth with the ACME server: create/load an account, place
//! an order, walk each authorization, satisfy the challenges, poll for
//! finalization, persist the results to the cache dir, and repeat
//! every ~12h to catch renewals.
//!
//! ## State-machine shape
//!
//! Every acquisition (cold-start OR renewal) runs the same seven-step
//! progression against `instant-acme`:
//!
//! ```text
//!   1. LoadAccount     → deserialize account.json OR create fresh
//!   2. NewOrder        → Account::new_order(domains)
//!   3. WalkAuthorizations → for each authz:
//!        a. install the challenge for --acme-challenge kind
//!        b. set_ready()
//!   4. PollReady       → order.poll_ready() until Ready or Invalid
//!   5. Finalize        → generate keypair + CSR, order.finalize_csr(csr)
//!   6. PollCertificate → order.poll_certificate() → PEM chain string
//!   7. PersistAndInstall → write cert.pem + key.pem, install into
//!                          the shared resolver via
//!                          set_current_certificate.
//! ```
//!
//! Transition triggers are `Result::Ok` on each `.await` — a step that
//! errors bubbles all the way out; the caller (`renewal_loop` below)
//! logs the failure, waits the retry delay, and starts over from step
//! 2. Step 1 only runs once, and its output (the `Account`) is cached
//! in memory for the process lifetime.
//!
//! ## Cleanup
//!
//! For DNS-01, step 3 upserts a TXT record BEFORE `set_ready` and step
//! 4's post-poll finally-block deletes it — regardless of whether the
//! validation succeeded, failed, or the driver was cancelled. The
//! delete step is best-effort (logged on failure) since a leftover TXT
//! record only pollutes the zone rather than affecting correctness.
//!
//! For TLS-ALPN-01, the same shape applies: step 3 registers a
//! challenge with the resolver, step 4's finally-block removes it.
//!
//! ## Instant-acme surprises worth calling out
//!
//! - `Account::builder().create(...)` returns `(Account, AccountCredentials)`.
//!   The `AccountCredentials` is what serializes cleanly (via serde);
//!   the `Account` is a runtime object with its own HTTP client. Re-
//!   creating an `Account` from stored credentials uses
//!   `Account::builder()?.from_credentials(creds).await`.
//! - `ChallengeHandle::key_authorization()` returns an owned
//!   `KeyAuthorization` (a wrapper around `String`), NOT a borrow, so
//!   we can call `.digest()` / `.dns_value()` and outlive the handle.
//! - `Order::finalize_csr(&[u8])` is the CSR-taking finalize (the
//!   older `Order::finalize()` regenerates the keypair internally).
//!   We use `finalize_csr` because we want to control the leaf key
//!   (so we can persist it in a format rustls accepts).
//! - `Order::poll_certificate(&RetryPolicy)` returns the PEM cert
//!   chain as a `String` (multiple concatenated CERTIFICATE blocks) —
//!   already the format `rustls_pemfile::certs` wants.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, ChallengeType, Identifier,
    NewAccount, NewOrder, OrderStatus, RetryPolicy,
};
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair};
use rustls::ServerConfig;
use tokio::sync::Mutex;
use tracing::{error, info, warn};
use x509_parser::prelude::*;

use crate::acme::{AcmeChallenge, AcmeSettings};
use crate::acme_alpn::{
    certified_key_from_pem, AcmeChallengeResolver, ACME_TLS_ALPN_NAME,
};
use crate::acme_dns::Dns01Provider;
use crate::tls;

/// How often the renewal task wakes up to check the cached cert's
/// expiry. 12h is aggressive enough to catch a 30-day-window renewal
/// well before the deadline; the wake-up is a stat + parse of one PEM
/// file so the ambient cost is negligible.
const RENEWAL_CHECK_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);

/// Renew when the cert has this much time or less remaining. Let's
/// Encrypt certs are 90 days; renewing at 30-days-remaining leaves 60
/// days of runway to survive an extended CA outage or a mistaken
/// human touch of the cache directory.
const RENEWAL_LEAD_TIME: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Filename inside `--acme-cache-dir` for the serialized account
/// credentials. `AccountCredentials` implements `Serialize` / `Deserialize`;
/// we write pretty-printed JSON so an operator dumping the file for
/// debug can read it — and rely on `serde_json`'s canonical form for
/// round-trip byte stability.
const ACCOUNT_FILE: &str = "account.json";

/// Filename for the currently-installed leaf cert (or full chain).
/// Emitted by the CA as a concatenated PEM stream — multiple
/// `CERTIFICATE` blocks per RFC 8555. We write it verbatim.
const CERT_FILE: &str = "cert.pem";

/// Filename for the private key of the currently-installed leaf.
/// Written as PKCS8 PEM by `rcgen::KeyPair::serialize_pem()`; rustls
/// accepts that via `rustls_pemfile::private_key`.
const KEY_FILE: &str = "key.pem";

/// The runtime handle produced by [`setup`]. Owns everything the
/// accept loop needs plus the driver's own state; dropped when the
/// process exits — the renewal task is a `tokio::spawn` and lives
/// under the same runtime.
pub struct AcmeRuntime {
    /// The shared `ServerConfig` the accept loop consults per
    /// ClientHello. Same type as the on-disk PEM path uses (an
    /// `Arc<ArcSwap<ServerConfig>>`), so the accept loop code is
    /// identical either way.
    pub shared: tls::SharedServerConfig,
}

/// Build the ACME state-machine driver, run the cold-start
/// acquisition (or hydrate from cache), then spawn the renewal loop.
///
/// Called by both `serve::run` and `gateway::run` — same shape.
///
/// Blocks until the *first* cert is either loaded from cache or newly
/// acquired. That's deliberate: a listener that comes up before the
/// ACME dance completes would either refuse every TLS handshake
/// (unfriendly to load balancers) or serve a stale cache silently
/// (unfriendly to operators re-reading the docs). Blocking until a
/// cert is live gives the operator a legible failure mode if the CA
/// is unreachable at startup.
pub async fn setup(settings: &AcmeSettings) -> Result<AcmeRuntime> {
    tls::ensure_default_crypto_provider_installed();
    std::fs::create_dir_all(&settings.cache_dir).with_context(|| {
        format!(
            "creating --acme-cache-dir {}",
            settings.cache_dir.display()
        )
    })?;

    let resolver = AcmeChallengeResolver::shared();

    // Try to hydrate the cached cert before we talk to the CA. A
    // valid cached cert (present, parseable, not within renewal
    // window) means we can serve traffic immediately and defer the
    // ACME dance to the background renewal loop.
    let mut needs_acquisition = true;
    if let Some(ck) = try_load_cached_cert(&settings.cache_dir)? {
        resolver.set_current_certificate(ck.clone());
        match cert_expiry_ok(&ck) {
            Ok(true) => {
                info!(
                    cache = %settings.cache_dir.display(),
                    "acme cached cert loaded; skipping cold-start acquisition"
                );
                needs_acquisition = false;
            }
            Ok(false) => {
                info!(
                    cache = %settings.cache_dir.display(),
                    "acme cached cert loaded but within renewal window; acquiring anyway"
                );
            }
            Err(e) => {
                warn!(
                    cache = %settings.cache_dir.display(),
                    error = %format!("{e:#}"),
                    "acme cached cert loaded but expiry-check failed; acquiring fresh"
                );
            }
        }
    }

    // Build the ServerConfig around the resolver. ALPN: acme-tls/1
    // for the challenge path plus http/1.1 for real traffic. h2 is
    // NOT added here — the ACME setup wants a stable ALPN advert
    // regardless of the operator's `--http2` choice (the resolver is
    // the same one the h2/h1 dispatch path in serve.rs sees). If we
    // ever want ACME + h2 the shape is to consult `Http2Mode` here.
    let mut server_config = ServerConfig::builder()
        .with_no_client_auth()
        .with_cert_resolver(resolver.clone());
    server_config.alpn_protocols = vec![
        ACME_TLS_ALPN_NAME.to_vec(),
        b"h2".to_vec(),
        b"http/1.1".to_vec(),
    ];
    let shared = tls::make_shared(Arc::new(server_config));

    // Load or create the account once, up front. Errors here (e.g.
    // CA unreachable, disk full for account.json write) fail startup
    // — no point starting a renewal loop that can't get past step 1.
    let account_mutex = Arc::new(Mutex::new(
        load_or_create_account(settings)
            .await
            .context("loading or creating ACME account")?,
    ));

    if needs_acquisition {
        run_one_acquisition(settings, &account_mutex, &resolver).await?;
    }

    // Spawn the renewal loop. Owns clones of settings, account
    // mutex, and resolver. On each tick: check expiry, renew if
    // within lead time, log the outcome. Any error is logged and
    // the loop continues — a transient CA outage doesn't tear down
    // the process.
    let settings_bg = settings.clone();
    let account_bg = account_mutex.clone();
    let resolver_bg = resolver.clone();
    tokio::spawn(async move {
        renewal_loop(settings_bg, account_bg, resolver_bg).await;
    });

    match &settings.dns01 {
        Some(dns01) => info!(
            tls = "acme",
            challenge = %settings.challenge.as_str(),
            domains = ?settings.domains,
            provider = %dns01.kind.as_str(),
            directory = %settings.directory,
            cache = %settings.cache_dir.display(),
            "acme automated cert acquisition enabled"
        ),
        None => info!(
            tls = "acme",
            challenge = %settings.challenge.as_str(),
            domains = ?settings.domains,
            directory = %settings.directory,
            cache = %settings.cache_dir.display(),
            "acme automated cert acquisition enabled"
        ),
    }
    Ok(AcmeRuntime { shared })
}

/// Try to load `cert.pem` + `key.pem` from the cache dir into a
/// rustls `CertifiedKey`. Returns `Ok(None)` if either file is
/// missing (fresh cache, nothing to load); `Err(_)` if the files are
/// present but unusable (corrupted PEM, mismatched key).
fn try_load_cached_cert(cache_dir: &Path) -> Result<Option<Arc<rustls::sign::CertifiedKey>>> {
    let cert_path = cache_dir.join(CERT_FILE);
    let key_path = cache_dir.join(KEY_FILE);
    if !cert_path.exists() || !key_path.exists() {
        return Ok(None);
    }
    let cert_pem = std::fs::read(&cert_path)
        .with_context(|| format!("reading cached cert {}", cert_path.display()))?;
    let key_pem = std::fs::read(&key_path)
        .with_context(|| format!("reading cached key {}", key_path.display()))?;
    let ck = certified_key_from_pem(&cert_pem, &key_pem)?;
    Ok(Some(ck))
}

/// Parse the leaf cert's NotAfter and decide whether it's still
/// outside the renewal window. Returns `Ok(true)` iff the cert has
/// more than [`RENEWAL_LEAD_TIME`] left.
fn cert_expiry_ok(ck: &Arc<rustls::sign::CertifiedKey>) -> Result<bool> {
    let leaf = ck
        .cert
        .first()
        .ok_or_else(|| anyhow::anyhow!("cert chain is empty"))?;
    let (_, parsed) = X509Certificate::from_der(leaf.as_ref())
        .map_err(|e| anyhow::anyhow!("parsing leaf X.509 for expiry check: {e}"))?;
    // `timestamp()` returns a unix i64. We stay in std types
    // (`SystemTime` / `Duration`) rather than pulling `time` in as a
    // direct dep — the whole computation is a subtract-and-compare.
    let not_after_ts = parsed.validity().not_after.timestamp();
    if not_after_ts < 0 {
        return Err(anyhow::anyhow!(
            "cert NotAfter {} is before UNIX epoch — unusable",
            not_after_ts
        ));
    }
    let not_after = std::time::UNIX_EPOCH + Duration::from_secs(not_after_ts as u64);
    let now = std::time::SystemTime::now();
    match not_after.duration_since(now) {
        Ok(remaining) => Ok(remaining > RENEWAL_LEAD_TIME),
        // `duration_since` returns Err when `now > not_after` — the
        // cert has already expired, so it's definitely time to renew.
        Err(_) => Ok(false),
    }
}

/// Load the account credentials from disk or, if none exist,
/// register a fresh account with the CA and persist the returned
/// credentials.
async fn load_or_create_account(settings: &AcmeSettings) -> Result<Account> {
    let account_path = settings.cache_dir.join(ACCOUNT_FILE);
    if account_path.exists() {
        let bytes = std::fs::read(&account_path).with_context(|| {
            format!("reading cached account credentials {}", account_path.display())
        })?;
        let creds: AccountCredentials = serde_json::from_slice(&bytes).with_context(|| {
            format!(
                "parsing cached account credentials {}",
                account_path.display()
            )
        })?;
        let account = Account::builder()
            .context("building instant-acme Account builder")?
            .from_credentials(creds)
            .await
            .context("restoring ACME account from cached credentials")?;
        info!(
            path = %account_path.display(),
            "acme account restored from cache"
        );
        return Ok(account);
    }

    let contact = format!("mailto:{}", settings.email);
    let new_account = NewAccount {
        contact: &[contact.as_str()],
        terms_of_service_agreed: true,
        only_return_existing: false,
    };
    let (account, creds) = Account::builder()
        .context("building instant-acme Account builder")?
        .create(&new_account, settings.directory.clone(), None)
        .await
        .with_context(|| {
            format!(
                "registering ACME account with directory {}",
                settings.directory
            )
        })?;
    let json = serde_json::to_vec_pretty(&creds)
        .context("serializing ACME account credentials")?;
    write_atomic(&account_path, &json).with_context(|| {
        format!("persisting ACME account credentials to {}", account_path.display())
    })?;
    info!(
        path = %account_path.display(),
        directory = %settings.directory,
        "acme account registered and cached"
    );
    Ok(account)
}

/// Drive one full order → validate → finalize cycle. Called at
/// startup for the cold-start acquisition and again on each renewal
/// tick. On success, the resolver is updated with the new cert AND
/// the cache files are refreshed.
async fn run_one_acquisition(
    settings: &AcmeSettings,
    account_mutex: &Arc<Mutex<Account>>,
    resolver: &Arc<AcmeChallengeResolver>,
) -> Result<()> {
    let identifiers: Vec<Identifier> = settings
        .domains
        .iter()
        .map(|d| {
            // Wildcards are surfaced to the CA as the DNS name
            // starting with `*.`; the ACME server treats the wildcard
            // as part of the identifier value. `instant-acme` does
            // not require any special-case wrapping — the string form
            // is passed through.
            Identifier::Dns(d.clone())
        })
        .collect();

    let account = account_mutex.lock().await;
    let mut order = account
        .new_order(&NewOrder::new(&identifiers))
        .await
        .context("placing new ACME order")?;
    drop(account); // release the mutex for the (long) authorization walk

    // Walk each authorization, install its challenge, and mark it
    // ready. Track (fqdn, value) pairs for DNS-01 so we can clean
    // them up regardless of outcome; track SNI-only for ALPN-01
    // (the resolver removes by SNI).
    let mut dns_cleanup: Vec<(String, String)> = Vec::new();
    let mut alpn_cleanup: Vec<String> = Vec::new();
    let dns01_provider: Option<Box<dyn Dns01Provider>> = match &settings.dns01 {
        Some(cfg) => Some(cfg.provider()?),
        None => None,
    };

    let (target_type, challenge_str) = match settings.challenge {
        AcmeChallenge::Alpn => (ChallengeType::TlsAlpn01, "tls-alpn-01"),
        AcmeChallenge::Dns => (ChallengeType::Dns01, "dns-01"),
    };

    // A closure-like block that runs the acquisition and always runs
    // cleanup. We can't use a real closure because it holds `order`
    // by-value across .awaits; instead the logic is inlined and the
    // cleanup block sits at the end regardless of `?` short-circuits.
    let outcome = async {
        {
            let mut authzs = order.authorizations();
            while let Some(next) = authzs.next().await {
                let mut authz = next.context("walking authorizations")?;
                let mut ch = authz.challenge(target_type.clone()).ok_or_else(|| {
                    anyhow::anyhow!(
                        "authorization does not offer {challenge_str}; \
                         either the CA does not support it or the domain \
                         does not permit it"
                    )
                })?;
                let identifier_str = ch.identifier().to_string();
                let ka = ch.key_authorization();
                match settings.challenge {
                    AcmeChallenge::Alpn => {
                        let hash = ka.digest();
                        resolver.insert_challenge(&identifier_str, hash.as_ref())
                            .with_context(|| {
                                format!(
                                    "installing TLS-ALPN-01 challenge for {identifier_str:?}"
                                )
                            })?;
                        alpn_cleanup.push(identifier_str);
                    }
                    AcmeChallenge::Dns => {
                        let fqdn = format!("_acme-challenge.{identifier_str}");
                        let value = ka.dns_value();
                        let provider = dns01_provider.as_ref().expect(
                            "AcmeChallenge::Dns implies AcmeSettings.dns01.is_some()",
                        );
                        provider.upsert_txt(&fqdn, &value).await.with_context(|| {
                            format!(
                                "provider.upsert_txt for {fqdn:?}"
                            )
                        })?;
                        dns_cleanup.push((fqdn, value));
                    }
                }
                ch.set_ready().await.context("challenge set_ready")?;
            }
        }

        // For DNS-01 we sleep to let TXT records propagate before
        // asking the CA to validate. For ALPN-01 the record is live
        // the instant we installed it, so we skip the sleep.
        if settings.challenge == AcmeChallenge::Dns {
            if let Some(provider) = dns01_provider.as_ref() {
                let delay = provider.propagation_delay();
                if delay > Duration::ZERO {
                    info!(
                        ?delay,
                        "waiting for DNS-01 TXT propagation before asking CA to validate"
                    );
                    tokio::time::sleep(delay).await;
                }
            }
        }

        // Poll until Ready or Invalid. `poll_ready` handles the
        // exponential-backoff internally; we widen the timeout from
        // the 30s default because DNS-01 validators can take a while
        // to make it around their multi-vantage-point rig.
        let poll = RetryPolicy::default().timeout(Duration::from_secs(120));
        let status = order.poll_ready(&poll).await.context("polling order for Ready")?;
        if status != OrderStatus::Ready {
            return Err(anyhow::anyhow!(
                "ACME order status is {status:?} (expected Ready) after polling — validation failed"
            ));
        }

        // Refresh so we can inspect per-authorization outcomes if
        // something went wrong. On Ready this is informational —
        // we crash the acquisition (which becomes a retry on the
        // next tick) if any authz ended Invalid. `Authorization` in
        // instant-acme 0.8 exposes `url` + `state: Option<...>`;
        // the identifier lives inside the private field of
        // `AuthorizationState`, so we surface the URL for operator
        // debugging.
        let state = order.refresh().await.context("refreshing order state")?;
        for authz in &state.authorizations {
            if let Some(inner) = &authz.state {
                if inner.status == AuthorizationStatus::Invalid {
                    return Err(anyhow::anyhow!(
                        "authorization {} came back Invalid",
                        authz.url
                    ));
                }
            }
        }

        // Generate a fresh leaf keypair and CSR. Fresh keypair per
        // acquisition means a compromised previous key doesn't
        // extend into the new cert.
        let key_pair = KeyPair::generate().context("generating leaf key pair")?;
        let mut csr_params = CertificateParams::new(settings.domains.clone())
            .context("building CSR params")?;
        let mut dn = DistinguishedName::new();
        dn.push(
            DnType::CommonName,
            settings.domains.first().cloned().unwrap_or_default(),
        );
        csr_params.distinguished_name = dn;
        let csr = csr_params
            .serialize_request(&key_pair)
            .context("serializing CSR")?;
        order
            .finalize_csr(csr.der())
            .await
            .context("submitting CSR to ACME finalize")?;
        let cert_pem = order
            .poll_certificate(&RetryPolicy::default().timeout(Duration::from_secs(60)))
            .await
            .context("polling certificate")?;
        let key_pem = key_pair.serialize_pem();

        // Persist BEFORE swapping in — if the write fails, we keep
        // serving the previous cert rather than losing state.
        write_atomic(
            &settings.cache_dir.join(CERT_FILE),
            cert_pem.as_bytes(),
        )
        .with_context(|| {
            format!(
                "persisting cert to {}",
                settings.cache_dir.join(CERT_FILE).display()
            )
        })?;
        write_atomic(
            &settings.cache_dir.join(KEY_FILE),
            key_pem.as_bytes(),
        )
        .with_context(|| {
            format!(
                "persisting key to {}",
                settings.cache_dir.join(KEY_FILE).display()
            )
        })?;

        let ck = certified_key_from_pem(cert_pem.as_bytes(), key_pem.as_bytes())?;
        resolver.set_current_certificate(ck);
        Ok::<_, anyhow::Error>(())
    }
    .await;

    // ALWAYS run cleanup — the CA validated (or didn't); either way
    // we don't want stale records in the zone / stale challenge
    // certs in the resolver.
    for sni in alpn_cleanup {
        resolver.remove_challenge(&sni);
    }
    if let Some(provider) = dns01_provider.as_ref() {
        for (fqdn, value) in dns_cleanup {
            if let Err(e) = provider.delete_txt(&fqdn, &value).await {
                warn!(
                    fqdn = %fqdn,
                    error = %format!("{e:#}"),
                    "DNS-01 TXT cleanup failed; record may need manual deletion"
                );
            }
        }
    }

    outcome.map(|_| {
        info!("acme certificate acquired");
    })
}

/// Background loop that ticks every [`RENEWAL_CHECK_INTERVAL`] and
/// runs a fresh acquisition when the cached cert enters the renewal
/// window. Errors are logged and swallowed — the loop never exits
/// early on error, so a transient CA outage that happens to coincide
/// with a renewal check will be retried on the next tick.
async fn renewal_loop(
    settings: AcmeSettings,
    account_mutex: Arc<Mutex<Account>>,
    resolver: Arc<AcmeChallengeResolver>,
) {
    let mut ticker = tokio::time::interval(RENEWAL_CHECK_INTERVAL);
    // First tick fires immediately after `interval` construction; we
    // want to wait a full interval before the first check because
    // `setup` already ran the cold-start acquisition.
    ticker.tick().await;
    loop {
        ticker.tick().await;
        let ck = match try_load_cached_cert(&settings.cache_dir) {
            Ok(Some(ck)) => ck,
            Ok(None) => {
                warn!(
                    cache = %settings.cache_dir.display(),
                    "renewal tick: cached cert missing; acquiring"
                );
                if let Err(e) = run_one_acquisition(&settings, &account_mutex, &resolver).await {
                    error!(error = %format!("{e:#}"), "renewal acquisition failed");
                }
                continue;
            }
            Err(e) => {
                error!(error = %format!("{e:#}"), "renewal tick: failed to read cached cert");
                continue;
            }
        };
        match cert_expiry_ok(&ck) {
            Ok(true) => { /* still healthy, nothing to do */ }
            Ok(false) => {
                info!("renewal window entered; re-acquiring certificate");
                if let Err(e) = run_one_acquisition(&settings, &account_mutex, &resolver).await {
                    error!(error = %format!("{e:#}"), "renewal acquisition failed");
                }
            }
            Err(e) => {
                error!(error = %format!("{e:#}"), "renewal tick: cert expiry check failed");
            }
        }
    }
}

/// Write `bytes` to `path` atomically: write to `path.tmp` then
/// rename over `path`. Rename on POSIX is atomic within a filesystem;
/// on Windows we accept the slightly weaker best-effort guarantee.
///
/// The atomicity matters for the cert / key / account files —
/// concurrent restart-plus-renewal (rare but possible under an
/// orchestrator like k8s) must never observe a half-written PEM.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The renewal check window is ≥30 days so operators renewing
    /// aggressively on a 90-day cert have a 60-day safety net.
    #[test]
    fn renewal_lead_time_is_30_days() {
        assert_eq!(RENEWAL_LEAD_TIME, Duration::from_secs(30 * 24 * 60 * 60));
    }

    /// The renewal check runs at 12h intervals — often enough that a
    /// missed check within the window still gives us weeks to catch
    /// up before the cert actually expires.
    #[test]
    fn renewal_check_interval_is_12h() {
        assert_eq!(RENEWAL_CHECK_INTERVAL, Duration::from_secs(12 * 60 * 60));
    }

    /// write_atomic round-trips a byte slice and leaves no `.tmp`
    /// file behind on success.
    #[test]
    fn write_atomic_roundtrip() {
        let tmp = tempfile::tempdir().expect("tmpdir");
        let p = tmp.path().join("f.txt");
        write_atomic(&p, b"hello").expect("write");
        assert_eq!(std::fs::read(&p).unwrap(), b"hello");
        let tmpfile = p.with_extension("tmp");
        assert!(!tmpfile.exists(), "temp file should be renamed away");
    }

    /// Cache-load returns `None` when the cache dir is empty — a
    /// fresh install's first-startup path.
    #[test]
    fn cache_load_returns_none_on_empty_dir() {
        let tmp = tempfile::tempdir().expect("tmpdir");
        let out = try_load_cached_cert(tmp.path()).expect("load");
        assert!(out.is_none());
    }

    /// Cache-load surfaces a parse error when the cert file is
    /// present but corrupted — operator debugging story: they see
    /// exactly which file to fix.
    #[test]
    fn cache_load_errors_on_bad_cert_bytes() {
        crate::tls::ensure_default_crypto_provider_installed();
        let tmp = tempfile::tempdir().expect("tmpdir");
        std::fs::write(tmp.path().join(CERT_FILE), b"not a cert").expect("write cert");
        std::fs::write(tmp.path().join(KEY_FILE), b"not a key").expect("write key");
        let err = try_load_cached_cert(tmp.path()).expect_err("must error");
        let msg = format!("{err:#}");
        assert!(msg.contains("cert") || msg.contains("key") || msg.contains("PEM"), "got: {msg}");
    }

    /// Cert-expiry check on a freshly-generated self-signed cert
    /// (default 1-year validity from rcgen) is Ok(true) — plenty of
    /// runway left. Locks in the "fresh cert = don't renew" branch.
    #[test]
    fn expiry_check_fresh_cert_is_healthy() {
        crate::tls::ensure_default_crypto_provider_installed();
        let cert_key = rcgen::generate_simple_self_signed(vec!["example.com".to_string()])
            .expect("gen");
        let cert_pem = cert_key.cert.pem();
        let key_pem = cert_key.key_pair.serialize_pem();
        let ck = certified_key_from_pem(cert_pem.as_bytes(), key_pem.as_bytes())
            .expect("load");
        assert!(cert_expiry_ok(&ck).expect("check"));
    }
}
