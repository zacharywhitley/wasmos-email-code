//! End-to-end OAuth/OIDC Authorization Code + PKCE login flow for
//! WasmOS CLIs.
//!
//! Campaign IX Slice 1 — see
//! `identity-wasm/wasmos-cli-login/DESIGN.md` for the sealed
//! design and the sharpened slice falsifier.
//!
//! ## Normal consumer surface
//!
//! ```no_run
//! use std::sync::Arc;
//! use std::time::Duration;
//! use wasmos_cli_login::{login, ensure_valid_token, LoginConfig};
//! use wasmos_oidc::Issuer;
//! use wasmos_tokens::MemoryStore;
//!
//! # async fn demo() -> Result<(), Box<dyn std::error::Error>> {
//! let cfg = LoginConfig {
//!     issuer: Issuer::parse("https://idp.example")?,
//!     client_id: "my-cli".to_string(),
//!     scopes: vec!["openid".into(), "profile".into()],
//!     audience: Some("https://api.example".into()),
//!     redirect_port: 0,
//!     timeout: Duration::from_secs(120),
//! };
//!
//! // Ephemeral store for the example — the real CLI uses the OS
//! // secret facility (see wasmos-credentials-keyring).
//! let store = Arc::new(MemoryStore::new());
//!
//! let outcome = login(cfg.clone(), store.clone()).await?;
//! // The id_token claims are UNVERIFIED — display only, never for auth.
//! println!("logged in as {}", outcome.unverified_id_token_claims["sub"]);
//!
//! // Later / on next invocation of the same CLI:
//! let token = ensure_valid_token(cfg, store).await?;
//! let _ = token;
//! # Ok(()) }
//! ```
//!
//! ## Test / dependency-injection surface
//!
//! Tests reach for [`LoginFlow`] to inject a mock [`HttpClient`],
//! [`BrowserLauncher`], or [`Clock`]. The two-argument `login` /
//! `ensure_valid_token` surface is what Cobalt and other normal
//! consumers see — testability does not leak into the product API.
//!
//! See the design doc for the sealed invariants (D1-D8, especially
//! D4 — no long-lived OAuth credential is persisted in plaintext
//! by the normal login path).
//!
//! [`HttpClient`]: wasmos_oidc::HttpClient
//! [`Clock`]: wasmos_tokens::Clock

#![deny(missing_docs)]
#![warn(unreachable_pub)]

mod browser;
mod config;
mod error;
mod flow;
mod loopback;
mod refresh;

pub use browser::{BrowserError, BrowserLauncher, SystemBrowserLauncher};
pub use config::{derive_store_key, LoginConfig, LoginOutcome};
pub use error::LoginError;
pub use flow::{login, LoginFlow};
pub use refresh::ensure_valid_token;

/// Test-only re-exports for the Campaign IX Slice 1 acceptance
/// test crate. The surface here is deliberately named `__for_tests`
/// so no production consumer accidentally reaches for it. These
/// helpers skip real OIDC discovery / inject a deterministic clock
/// — not safe or useful outside the crate's own test harness.
#[doc(hidden)]
pub mod __for_tests {
    #[allow(unreachable_pub)]
    pub use crate::refresh::{ensure_valid_token_with, ensure_valid_token_with_endpoint};
}
