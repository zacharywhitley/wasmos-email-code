//! Manual DNS-01 provider — prints the challenge record to stderr and
//! blocks on stdin for the operator to confirm the record is live.
//!
//! Escape hatch for the "I want DNS-01 but my provider doesn't have a
//! built-in adapter" case. Deliberately gated behind an explicit
//! `--acme-dns01-manual` flag: without it, an operator running the
//! CLI in a non-interactive context (systemd, k8s, CI) that
//! accidentally picks `--acme-dns01-provider manual` would silently
//! block forever on `read_line`, which would look like a deadlock in
//! the driver task.
//!
//! ## Interaction protocol
//!
//! `upsert_txt` prints:
//!
//! ```text
//! [wasmos acme] DNS-01 challenge — please create this TXT record:
//! [wasmos acme]   name:  _acme-challenge.www.example.com
//! [wasmos acme]   value: <base64url>
//! [wasmos acme] Press ENTER once the record is live and globally propagated.
//! ```
//!
//! and reads one line from stdin. `delete_txt` prints an "OK to remove
//! this record now" note and does NOT block — a manual operator can
//! clean up asynchronously since the CA has already validated. Blocking
//! delete would defeat the "unattended after issuance" story.
//!
//! Propagation delay overrides to `0` because the operator has already
//! confirmed propagation by pressing ENTER; sleeping again would just
//! push the CA validation out unnecessarily.

use std::time::Duration;

use anyhow::Result;
use tokio::io::{AsyncBufReadExt, BufReader};

use super::Dns01Provider;

/// Manual DNS-01 provider. Zero-sized — the state is entirely in
/// stdin/stderr, which are process-global.
#[derive(Debug, Default, Clone)]
pub struct ManualProvider;

impl ManualProvider {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait::async_trait]
impl Dns01Provider for ManualProvider {
    async fn upsert_txt(&self, fqdn: &str, value: &str) -> Result<()> {
        // eprintln! rather than tracing::info!: this is a direct
        // dialogue with the operator, not a structured log line. A
        // tracing subscriber configured for JSON would render the
        // structured version as a single blob, hard to read at the
        // moment the operator needs to act on it.
        eprintln!("[wasmos acme] DNS-01 challenge — please create this TXT record:");
        eprintln!("[wasmos acme]   name:  {fqdn}");
        eprintln!("[wasmos acme]   value: {value}");
        eprintln!(
            "[wasmos acme] Press ENTER once the record is live and globally propagated."
        );
        // tokio::io::stdin is the runtime-friendly variant — a blocking
        // std::io::stdin().read_line would tie up the tokio worker
        // thread the driver task lives on. `BufReader::read_line`
        // yields a `Future` that suspends until the underlying stdin
        // fd has data.
        let mut buf = String::new();
        BufReader::new(tokio::io::stdin())
            .read_line(&mut buf)
            .await
            .map_err(|e| anyhow::anyhow!("reading stdin for manual DNS-01 confirmation: {e}"))?;
        Ok(())
    }

    async fn delete_txt(&self, fqdn: &str, value: &str) -> Result<()> {
        // Non-blocking notice. Cleanup is the operator's responsibility
        // but we hand them the exact record shape so they don't have to
        // remember what they typed 60 seconds ago.
        eprintln!("[wasmos acme] DNS-01 validation complete; you may remove this TXT record:");
        eprintln!("[wasmos acme]   name:  {fqdn}");
        eprintln!("[wasmos acme]   value: {value}");
        Ok(())
    }

    fn propagation_delay(&self) -> Duration {
        // The operator's ENTER-press IS the propagation acknowledgement
        // — sleeping the default 20s on top would double-count the
        // wait. Zero.
        Duration::from_secs(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Propagation delay is zero — the operator has already confirmed
    /// propagation by pressing ENTER, so an additional sleep would
    /// stall the order for no reason.
    #[test]
    fn manual_propagation_delay_is_zero() {
        assert_eq!(ManualProvider::new().propagation_delay(), Duration::from_secs(0));
    }

    /// The provider is Send + Sync — required by the trait bound on
    /// `Dns01Provider` and confirmed here so a future field addition
    /// that breaks it fails at test time rather than at the first
    /// `Box<dyn Dns01Provider>` construction.
    #[test]
    fn manual_provider_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ManualProvider>();
    }

    /// Provider is object-safe via `async-trait` — the trait bound is
    /// what the state-machine driver relies on. If a future refactor
    /// breaks object safety, this fails at compile.
    #[test]
    fn manual_provider_is_object_safe() {
        let _boxed: Box<dyn Dns01Provider> = Box::new(ManualProvider::new());
    }
}
