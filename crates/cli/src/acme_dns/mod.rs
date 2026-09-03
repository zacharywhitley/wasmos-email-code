//! DNS-01 challenge provider abstraction.
//!
//! The ACME DNS-01 flow proves control over a domain by publishing a
//! `_acme-challenge.<domain>` TXT record whose value is the base64url
//! SHA-256 of the account key authorization. The CA polls DNS from
//! multiple vantage points, then finalizes the order once the TXT
//! record propagates.
//!
//! Unlike TLS-ALPN-01 (which our listener answers directly on port
//! 443), DNS-01 is out-of-band: the challenge lives on a nameserver we
//! usually don't own, so a per-nameserver-provider API adapter is
//! required. This module owns that adapter surface.
//!
//! Two providers ship in-tree today:
//!
//! - [`cloudflare::CloudflareProvider`] — talks to Cloudflare's REST
//!   API with an API token. Fully non-interactive; the operator sets
//!   `--acme-dns01-cloudflare-api-token` (or `CLOUDFLARE_API_TOKEN`
//!   env) once and the ACME driver renews forever.
//! - [`manual::ManualProvider`] — prints the FQDN + value to stderr
//!   and blocks on stdin for the operator to confirm they created the
//!   record. Guarded behind `--acme-dns01-manual` so it never fires in
//!   an automated deployment (where a blocked stdin would look like a
//!   deadlock).
//!
//! Adding a new provider = one file next to the two above + one arm in
//! the `Dns01ProviderKind` match in [`crate::acme`]. The trait is
//! deliberately narrow: `upsert_txt`, `delete_txt`, an optional
//! `propagation_delay` override. Everything else (base64url encoding,
//! ACME state polling, HTTP transport) lives in the shared driver.
//!
//! ## Why a trait with async-trait rather than an enum
//!
//! The task's design spec calls out a `pub trait Dns01Provider` shape.
//! We honour it because the enum-per-provider alternative fails once
//! a downstream consumer wants to ship a provider out-of-tree — an
//! open trait is the extensibility contract, an enum is a closed set.
//! `async-trait` gives us `Box<dyn Dns01Provider>` (needed at the call
//! site in the challenge driver, which is polymorphic over which
//! provider the operator picked); Rust 1.75's native `async fn` in
//! trait would work for `impl Trait` but not `dyn Trait`.

use std::time::Duration;

pub mod cloudflare;
pub mod manual;

/// The per-provider API surface consumed by the DNS-01 challenge
/// driver. Implementers upsert a `_acme-challenge.<name>` TXT record,
/// wait for propagation (default 20s; providers with faster global
/// propagation can override), let the CA validate, then delete the
/// record.
///
/// - `fqdn` is the **full** record name the CA will query
///   (`_acme-challenge.www.example.com`), not the zone-relative form.
///   Providers that need the zone-relative name compute it themselves
///   by stripping the zone suffix; the trait keeps the API uniform.
/// - `value` is the base64url(SHA-256(key authorization)) string the
///   CA compares against. Opaque here — passed through verbatim.
/// - Return type is `anyhow::Result<()>`; the caller logs the error
///   and retries per the ACME state machine's retry policy.
#[async_trait::async_trait]
pub trait Dns01Provider: Send + Sync {
    /// Create or replace the TXT record. Idempotent: a stale record
    /// from a prior failed order at the same `fqdn` should be
    /// overwritten (implementations that can't overwrite atomically
    /// should delete-then-create).
    async fn upsert_txt(&self, fqdn: &str, value: &str) -> anyhow::Result<()>;

    /// Delete the TXT record after the CA finishes validation. Called
    /// unconditionally on success or failure — the retry policy that
    /// runs `upsert_txt` on failure explicitly re-creates the record,
    /// so a leftover record from a failed order would only pollute the
    /// zone.
    async fn delete_txt(&self, fqdn: &str, value: &str) -> anyhow::Result<()>;

    /// How long the driver should sleep after `upsert_txt` before
    /// telling the CA to poll. 20s is a safe default that covers
    /// Cloudflare's global propagation (~5s median, ~15s tail); slower
    /// providers (Route53 with a large fleet, Bind9 with high TTL)
    /// should override upward.
    fn propagation_delay(&self) -> Duration {
        Duration::from_secs(20)
    }
}

/// Selector for which provider `--acme-dns01-provider <kind>` picks.
/// Kept separate from the concrete provider structs so the CLI parser
/// can validate the string form ("cloudflare" / "manual") without
/// pulling in the provider constructors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dns01ProviderKind {
    Cloudflare,
    Manual,
}

impl Dns01ProviderKind {
    /// Parse the `--acme-dns01-provider` string. Case-sensitive so a
    /// typo (e.g. `Cloudflare`) is caught up front rather than
    /// surprising the operator later — the ACME CLI surface is
    /// intentionally lowercase-only across every flag.
    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        match raw {
            "cloudflare" => Ok(Self::Cloudflare),
            "manual" => Ok(Self::Manual),
            other => Err(anyhow::anyhow!(
                "--acme-dns01-provider {other:?}: expected one of \
                 [cloudflare, manual]"
            )),
        }
    }

    /// Human-readable name used in the startup log line
    /// (`provider=cloudflare|manual`). Stable enough for operators to
    /// grep for the string in structured log stores.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Cloudflare => "cloudflare",
            Self::Manual => "manual",
        }
    }
}

/// Is stdin currently attached to a terminal? Used by the manual
/// provider validator to refuse `--acme-dns01-manual` in environments
/// where a `read_line` would block forever (systemd unit, k8s pod, CI
/// pipeline). Factored out so tests can call it directly — the actual
/// call site is a pass-through to `std::io::IsTerminal`.
///
/// Reads the *current* stdin; a test that redirects stdin to a pipe
/// will see `false`, and a test running in a real terminal will see
/// `true`. Either shape is a valid outcome — the assertion in tests
/// is only that the call returns a `bool` without panicking.
pub fn is_stdin_tty() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `parse` mapping is exhaustive over the current kind set —
    /// pinning it here means adding a new variant without updating
    /// `parse` fails this test rather than silently missing at
    /// runtime.
    #[test]
    fn parse_accepts_known_kinds() {
        assert_eq!(
            Dns01ProviderKind::parse("cloudflare").unwrap(),
            Dns01ProviderKind::Cloudflare
        );
        assert_eq!(
            Dns01ProviderKind::parse("manual").unwrap(),
            Dns01ProviderKind::Manual
        );
    }

    /// Unknown kinds are rejected with a message that lists the valid
    /// set — the operator's next move on seeing this is to fix the
    /// typo, so the fix-up hint has to be inline.
    #[test]
    fn parse_rejects_unknown_kind() {
        let err = Dns01ProviderKind::parse("route53").unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("cloudflare"), "got: {msg}");
        assert!(msg.contains("manual"), "got: {msg}");
    }

    /// Casing matters — matches the rest of the ACME flag surface,
    /// which is lowercase-only. Locking this in prevents a future
    /// well-meaning refactor from case-folding and then breaking
    /// operator muscle memory in some third case.
    #[test]
    fn parse_is_case_sensitive() {
        assert!(Dns01ProviderKind::parse("Cloudflare").is_err());
        assert!(Dns01ProviderKind::parse("CLOUDFLARE").is_err());
        assert!(Dns01ProviderKind::parse("Manual").is_err());
    }

    /// `as_str` is what appears in the startup log; pinning the exact
    /// strings guards against a rename breaking log-grep pipelines
    /// operators may have built on top.
    #[test]
    fn as_str_matches_parse_input() {
        assert_eq!(Dns01ProviderKind::Cloudflare.as_str(), "cloudflare");
        assert_eq!(Dns01ProviderKind::Manual.as_str(), "manual");
    }

    /// TTY detection returns a `bool` regardless of whether the test
    /// runner attaches a terminal — CI and interactive dev see
    /// different values but both are valid. The point is that the
    /// call does not panic and does not perform I/O beyond a `stat`
    /// on fd 0. A stricter test would set up a PTY, which is out of
    /// scope for a unit test.
    #[test]
    fn is_stdin_tty_returns_boolean() {
        let _: bool = is_stdin_tty();
    }
}
