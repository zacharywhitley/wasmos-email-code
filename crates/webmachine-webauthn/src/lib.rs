//! webmachine-webauthn — host-side WebAuthn broker.
//!
//! The wasm-facing `WebauthnBroker` trait in
//! `v86-component::host_service::wit_boundary` is a spec-side mirror of the
//! WIT interface. Actual host implementations live here, on the native side,
//! and are async (the `UserConsent` path awaits a browser round trip via
//! controld's WebSocket consent proxy).
//!
//! Two modes, selected per-attachment by the `WebauthnGrant.mode`:
//!
//! - **DeviceKey**: host holds an ed25519 credential per (machine, RP). The
//!   [`DeviceKeyBroker`] produces a real WebAuthn-format assertion without
//!   human interaction. Suitable for headless / autonomous cells.
//! - **UserConsent**: the broker asks controld to push a challenge to the
//!   admitting user's live browser session; user approves; assertion flows
//!   back. Human-in-the-loop.
//!
//! [`MachineWebauthnBroker`] is the top-level dispatcher used by execd — it
//! reads the machine's `CapabilityManifest.webauthn` grants and routes each
//! call to the right mode.
//!
//! # Phase 3 Stage 3 clippy gate
//!
//! `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]`
//! on production paths — see phase3-isolation-design "panic_containment".
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod broker;
pub mod device_key;
pub mod user_consent;

pub use broker::{HostWebauthnBroker, MachineWebauthnBroker};
pub use device_key::{DeviceAssertion, DeviceBrokerError, DeviceKeyBroker};
pub use user_consent::{UserConsentClient, UserConsentError};
