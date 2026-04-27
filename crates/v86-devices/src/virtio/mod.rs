//! Virtio device model — H0.2 device model modernization.
//!
//! Implements the virtio 1.x transport and virtqueue ring buffer
//! mechanics for use by concrete virtio devices (console, net,
//! block).
//!
//! ## Architecture
//!
//! Virtio devices use a split virtqueue model:
//!
//! ```text
//! Guest driver                    Device (host)
//!   │                                │
//!   ├─ writes descriptors ──────────►│
//!   ├─ updates avail ring index ────►│
//!   ├─ writes to notify register ───►│ (kicks device)
//!   │                                ├─ processes descriptors
//!   │                                ├─ writes used ring entries
//!   │◄─ raises IRQ ─────────────────┤
//!   ├─ reads used ring ─────────────►│
//!   └─ recycles descriptors          │
//! ```
//!
//! This replaces the per-byte PIO model where NE2000 requires
//! one IN/OUT instruction per byte with a ring-based model where
//! one notification triggers processing of many descriptors.

pub mod bridge;
pub mod config_io;
pub mod console;
pub mod fs;
pub mod net;
pub mod queue;
pub mod state;
pub mod types;

pub use bridge::*;
pub use console::VirtioConsole;
pub use fs::VirtioFs;
pub use net::VirtioNet;
pub use queue::Virtqueue;
pub use types::*;
