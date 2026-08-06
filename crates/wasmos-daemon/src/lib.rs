//! Library surface for `wasmos-daemon`.
//!
//! Stage G1 (this crate as it stands) exposes:
//!
//!   - [`paths`] — XDG resolution for the socket / secret / revocation
//!     files, preserved verbatim from the pre-refactor daemon so users
//!     of the historical binary see the same defaults.
//!   - [`server`] — the boot sequence (`wasmos_runtime::bootstrap::init`
//!     followed by an axum HTTP server bound to a Unix socket) and the
//!     handlers backing the health endpoint plus the G1 not-yet-
//!     implemented 404 stub.
//!
//! Later stages fold in:
//!
//!   - G2 — a real procedure surface delegated to
//!     `wasmos-component-manager`.
//!   - G3 — capability-authority-backed token authentication (replacing
//!     the historical HMAC-bearer path).
//!   - G4 — audit-event emission via `wasmos-audit` + secure-log
//!     (replacing the historical custom chain).

pub mod audit;
pub mod auth;
pub mod cli;
pub mod paths;
pub mod procedures;
pub mod server;
