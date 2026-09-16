//! Machine Profile Component — declarative, versioned contracts for
//! the shape of a v86 guest machine.
//!
//! A [`types::MachineProfileDescriptor`] answers the question
//! "what machine exists?" independently of "what boots on it?"
//! ([`crate::boot`] owns the latter).  Profiles enumerate required
//! and optional abstract [`DeviceClass`]es, allowed boot providers,
//! firmware placement expectations, and minimum RAM; the
//! [`validator::validate`] function produces a structured
//! [`types::ProfileValidationResult`] that the control plane can
//! use to decide whether a candidate assembled machine satisfies
//! the selected profile.
//!
//! ## Shape
//!
//!   1. An abstract `DeviceClass` taxonomy ([`types::DeviceClass`])
//!      — 12 stable classes covering cpu/memory/interrupt/timer,
//!      block/network, console/display/input,
//!      firmware-vars/pci-root/rtc.
//!   2. A [`MachineProfileDescriptor`] per profile listing
//!      required/optional classes, supported boot providers,
//!      symbolic firmware placement, and resource constraints.
//!   3. A [`validator::validate`] function that takes a
//!      [`types::ProfileValidationRequest`] (machine declaration +
//!      boot provider + chain context) and returns a
//!      [`types::ProfileValidationResult`] with fatal / warning
//!      messages.
//!
//! `BootRequest` carries `profile_id`/`profile_version`/
//! `guest_memory_bytes` directly, and the boot manager validates
//! each request's `devices` list against the descriptor looked up
//! from [`registry`].

pub mod descriptors;
pub mod registry;
pub mod types;
pub mod validator;

pub use types::{DeviceClass, DeviceDecl, MachineProfileDescriptor};
