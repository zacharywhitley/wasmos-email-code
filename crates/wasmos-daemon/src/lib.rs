//! Library surface for `wasmos-daemon`.
//!
//! Modules:
//!
//!   - [`paths`] — XDG resolution for the socket / bootstrap token
//!     paths, preserved verbatim from the pre-refactor daemon so
//!     users of the historical binary see the same defaults.
//!   - [`server`] — the boot sequence (`wasmos_runtime::bootstrap::init`
//!     followed by an axum HTTP server bound to a Unix socket).
//!   - [`procedures`] — POST /procedures/&lt;name&gt; → SqlService dispatch
//!     (G2).
//!   - [`auth`] — capability-authority-backed bearer-token auth (G3),
//!     replacing the historical HMAC-bearer path.
//!   - [`audit`] — audit-event emission via `wasmos-audit` +
//!     secure-log (G4), replacing the historical custom chain.
//!   - [`cli`] — `issue-token` / `revoke-token` subcommand transport
//!     (G3), a handwritten HTTP client over `tokio::net::UnixStream`.
//!
//! ## What's DELIBERATELY absent
//!
//! **Named sessions + session TTL sweep** (G5, closed as no-op). The
//! historical daemon grouped resources under long-lived named
//! sessions and reaped idle sessions every 60s. The current
//! architecture has no session concept — every HTTP request is
//! authenticated per-grant and dispatches statelessly through
//! SqlService. What the historical session-TTL protected against
//! maps to two concerns handled elsewhere in the stack:
//!
//!   - **Grant TTL** — capability-authority sweeps expired grants.
//!     Wired end-to-end with an audit sink via G4a; every
//!     grant/revoke/sweep-expired mutation lands on the audit chain.
//!   - **Instance idle reap** — component-manager tracks
//!     `InstanceRecord::started_at_ns` but has no `last_used_ns`
//!     and no idle-reap policy today. Loaded-then-forgotten
//!     instances live until explicit `wasmos.components.stop`.
//!     Real long-run leak concern, tracked as a component-manager
//!     feature (not a daemon feature). See ADR-0010 §Rollout.

// libc::getuid in src/paths.rs; std::env access in src/audit.rs.
// See workspace Cargo.toml [workspace.lints.rust] block.
#![allow(unsafe_code)]

pub mod audit;
pub mod auth;
pub mod cli;
pub mod paths;
pub mod platform;
pub mod procedures;
pub mod server;
