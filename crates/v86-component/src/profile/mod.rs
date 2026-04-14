//! Machine Profile Component — declarative, versioned contracts for
//! the shape of a v86 guest machine.
//!
//! A [`MachineProfileDescriptor`] answers the question "what machine
//! exists?" independently of "what boots on it?" ([`crate::boot`]
//! owns the latter).  Profiles enumerate required and optional
//! abstract [`DeviceClass`]es, allowed boot providers, firmware
//! placement expectations, and minimum RAM; the
//! [`validator::validate`] function produces a structured
//! [`ProfileValidationResult`] that the control plane can use to
//! decide whether a candidate assembled machine satisfies the
//! selected profile.
//!
//! ## Why this exists
//!
//! Before this module the project carried an implicit machine
//! contract inside `boot::types::MachineProfile`: a flat struct of
//! boolean feature flags (`supports_pci`, `supports_ide`,
//! `supports_serial`, …).  Providers read those flags directly,
//! which worked for four built-in profiles but didn't compose:
//!
//!   * A new device class couldn't be declared without touching
//!     every provider that cared about feature gating.
//!   * There was no single place to ask "does this machine
//!     satisfy this profile?" — each provider re-derived its
//!     own answer.
//!   * Chained boot (netboot → linux-direct) had no story for
//!     re-validating the target profile against the same machine
//!     declaration.
//!   * Diagnostics were scattered across provider `eprintln!`
//!     lines instead of a structured result.
//!
//! This module replaces the boolean flags with:
//!
//!   1. An abstract [`DeviceClass`] taxonomy
//!      ([`types::DeviceClass`]) — 12 stable classes covering
//!      cpu/memory/interrupt/timer, block/network, console/display
//!      /input, firmware-vars/pci-root/rtc.
//!   2. A [`MachineProfileDescriptor`] per profile listing
//!      required/optional classes, supported boot providers,
//!      symbolic firmware placement, and resource constraints.
//!   3. A [`validator::validate`] function that takes a
//!      [`ProfileValidationRequest`] (machine declaration + boot
//!      provider + chain context) and returns a
//!      [`ProfileValidationResult`] with fatal / warning messages.
//!
//! ## Status
//!
//! This module is currently additive — no existing code reads it
//! yet.  The legacy `boot::types::MachineProfile` stays in place
//! until provider migration (Phase 4 of the design doc) swaps
//! providers one at a time over to reading `DeviceClass`-based
//! validation results.

// Phase 1-3: the profile component is additive — no existing
// provider reads from it yet.  The `allow(unused_imports)` and
// `allow(dead_code)` attributes keep the build clean until
// Phase 4 migrates providers to call [`validator::validate`].
#![allow(dead_code, unused_imports)]

pub mod descriptors;
pub mod legacy_bridge;
pub mod registry;
pub mod types;
pub mod validator;

pub use types::{
    DegradedModeRule, DeviceClass, DeviceDecl, FirmwarePlacement,
    MachineProfileDescriptor, ProfileValidationRequest,
    ProfileValidationResult, ResourceConstraints, ValidationMessage,
};
