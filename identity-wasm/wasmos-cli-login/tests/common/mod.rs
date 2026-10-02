//! Test harness — mock OIDC AS + mock browser.
//!
//! The whole mock implements enough OAuth to falsify the
//! production login flow:
//!
//!   discovery · authorization redirect · state propagation ·
//!   authorization code · PKCE challenge/verifier · token
//!   exchange · refresh · rotation · OAuth error responses.
//!
//! It does NOT implement: a user database, consent UI, a
//! miniature IdP, JWKS, signing infrastructure. Those would
//! merely accrete surface without strengthening the slice
//! falsifier.
//!
//! The mock AS independently recomputes the PKCE challenge
//! using raw `sha2` so it NEVER shares helper code with the
//! production path — otherwise the same bug could prove itself
//! correct on both sides of an assertion.

pub mod mock_as;
pub mod mock_browser;

pub use mock_as::MockAs;
pub use mock_browser::{Behavior, MockBrowser};
