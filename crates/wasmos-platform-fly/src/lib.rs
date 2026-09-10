//! `wasmos-platform-fly` — platform crate exposing the two Fly.io
//! Machines-native runtime facilities we care about — persistent
//! volumes (as identity-tagged mount points) and the Machines API (for
//! spawning, listing, and stopping peer machines) — as ordinary
//! [`wasmos_capability::Provider`] rows in the
//! [`wasmos_security`]-shaped catalogue.
//!
//! Sibling to [`wasmos_platform_cloudflare`](../wasmos_platform_cloudflare) —
//! the Cloudflare-side R2 / KV / DO wrapper — and to
//! [`wasmos_platform_nanos`](../wasmos_platform_nanos) — the Nanos TPM
//! syscall wrapper. All three follow the same
//! "surface a platform-native facility as a Provider row" shape and
//! the same narrow dep graph (no wasmtime, no serde-of-provider-rows,
//! no heavy transport crates beyond one HTTP client).
//!
//! ## Shape vs the sibling CF crate
//!
//! Cloudflare Containers do NOT give the daemon direct access to
//! platform bindings — every operation goes through an HTTP proxy in
//! the sibling Worker. Fly Machines are different:
//!
//! * **Volumes** — Fly's `[mounts]` gives the Firecracker microVM a
//!   real Linux mount point. Reading and writing bytes is already
//!   covered by `wasi:filesystem`. This crate's [`volume`] module does
//!   NOT re-wrap file I/O; it only carries the identity metadata
//!   `wasi:filesystem` cannot express — which mount point corresponds
//!   to which Fly-volume name and region.
//! * **Machines API** — spawn / list / stop peer machines. This is
//!   HTTP-only, reachable over Fly's internal `_api.internal:4280`
//!   DNS name from any running machine. [`machines`] wraps it.
//!
//! ```text
//! wasm guest
//!     |
//!     v  (imports storage.local-volume / runtime.peer-machine
//!         from wasmos-security's registered rows)
//! wasmos-security Provider row (one of the two ids in this crate)
//!     |
//!     v
//! wasmos-platform-fly::{FlyVolumeCatalog, FlyMachinesClient}
//!     |
//!     |   (volume)   in-process metadata read (no I/O)
//!     |   (machines) HTTP over reqwest against `http://_api.internal:4280`
//!     v
//! deploy/container/fly/fly.toml [mounts] volumes
//! Fly.io Machines API (peer machines in the same app)
//! ```
//!
//! ## Env-var resolution
//!
//! [`resolve_env`] walks the shared discovery convention:
//!
//! | Variable                | Default                        | Notes                                                                                       |
//! |-------------------------|--------------------------------|---------------------------------------------------------------------------------------------|
//! | `WASMOS_FLY_API_BASE`   | `http://_api.internal:4280`    | Machines API base URL. Overridable so tests can point at a local mock server.               |
//! | `WASMOS_FLY_API_TOKEN`  | (falls back to `FLY_API_TOKEN`) | Fly-provided machine-scoped token. Required for [`machines::FlyMachinesClient`].            |
//! | `WASMOS_FLY_APP_NAME`   | (falls back to `FLY_APP_NAME`)  | The Fly app the machine belongs to — every Machines API route embeds it.                    |
//! | `WASMOS_FLY_VOLUMES`    | (none)                         | Optional volume manifest, format `name1:/mount1,name2:/mount2`. Overrides /proc/mounts.     |
//!
//! Every row is emitted only when its required env vars are present.
//! An operator running a machine-API-only deployment (no volumes) sees
//! only the `platform-fly-machines` row. Parallels the CF crate's
//! "R2 present, KV missing" story.
//!
//! ## Provider rows
//!
//! [`security::discover_providers`] emits up to two rows — one per
//! capability the crate covers. Each row carries a distinct
//! [`ProviderId`](wasmos_capability::ProviderId) so the resolver (Phase
//! 5) can pick between them independently:
//!
//! * `platform-fly-volume`   — `storage.local-volume`
//! * `platform-fly-machines` — `runtime.peer-machine`
//!
//! ## Trust
//!
//! Both rows are `HostInterface` provenance — Fly's runtime satisfies
//! the capability contract, and wasmos doesn't (and cannot) introspect
//! the underlying implementation.
//!
//! * `platform-fly-volume` — `Persistent` (Fly volumes survive across
//!   machine restarts by design; `[mounts]` re-attaches on cold-start).
//! * `platform-fly-machines` — `Ephemeral` (the API surface is a
//!   request/response transport, not a trust root; individual peer
//!   machines may themselves be persistent, but that persistence
//!   flows through THEIR own capability rows, not this one).
//!
//! ## Testability
//!
//! Every wire operation lives behind an async fn that takes the
//! `api_base` explicitly, so tests inject a local hyper server bound
//! to `127.0.0.1:0` (see [`testutil`](testutil)) and assert on the
//! exact bytes the client sends (method + path + body) and the shape
//! of the response the client parses.
//!
//! The volume side is even simpler — [`volume::FlyVolumeCatalog::from_manifest`]
//! takes an already-parsed manifest string, and
//! [`volume::FlyVolumeCatalog::from_proc_mounts`] takes an already-read
//! `/proc/mounts` string. The env-driven entry point
//! [`volume::FlyVolumeCatalog::from_env`] is a thin orchestrator.
//!
//! ## Cross-references
//!
//! * Companion adapter: `deploy/container/fly/` — Dockerfile,
//!   entrypoint, `fly.toml` with `[mounts]`.
//! * Sibling platform crate: [`wasmos_platform_cloudflare`] — same
//!   "platform facility as a Provider row" shape.
//! * Catalogue this crate extends: [`wasmos_security`].

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

pub mod caps;
pub mod machines;
pub mod security;
pub mod transport;
pub mod volume;

#[cfg(test)]
pub(crate) mod testutil;

use std::env;

pub use machines::{FlyMachine, FlyMachineConfig, FlyMachinesClient};
pub use security::{
    discover_providers, MACHINES_PROVIDER_ID, PROVIDER_VERSION, VOLUME_PROVIDER_ID,
};
pub use transport::{PlatformError, PlatformResult};
pub use volume::{FlyVolumeCatalog, FlyVolumeInfo};

use wasmos_capability::Provider;

// ---------------------------------------------------------------------
// Env vars
// ---------------------------------------------------------------------

/// Env var: base URL of the Fly Machines API. Overridable so a test can
/// inject `http://127.0.0.1:<port>`; production defaults to the
/// internal DNS name Fly provides on every machine.
pub const API_BASE_ENV: &str = "WASMOS_FLY_API_BASE";

/// Default base URL of the Fly Machines API on the machine-internal
/// network. See <https://fly.io/docs/machines/api/>.
pub const DEFAULT_API_BASE: &str = "http://_api.internal:4280";

/// Env var: Fly API token. Falls back to [`FLY_API_TOKEN_ENV`]
/// (the standard Fly-provided variable) so an operator who has already
/// set `FLY_API_TOKEN` in `[env]` gets the crate working without
/// duplicating the value.
pub const API_TOKEN_ENV: &str = "WASMOS_FLY_API_TOKEN";

/// Fly's canonical machine-scoped API token variable. Set by the
/// Machines runtime when the daemon boots inside a Fly Machine.
pub const FLY_API_TOKEN_ENV: &str = "FLY_API_TOKEN";

/// Env var: Fly app name the daemon belongs to. Falls back to
/// [`FLY_APP_NAME_ENV`] (the standard Fly-provided variable). The app
/// name embeds into every Machines API route (`/v1/apps/<app>/...`).
pub const APP_NAME_ENV: &str = "WASMOS_FLY_APP_NAME";

/// Fly's canonical app-name variable. Set by the Machines runtime.
pub const FLY_APP_NAME_ENV: &str = "FLY_APP_NAME";

/// Env var: optional volume manifest, format
/// `<name1>:/mount1,<name2>:/mount2`. When set, this fully overrides
/// the `/proc/mounts` auto-detection path in
/// [`volume::FlyVolumeCatalog::from_env`].
pub const VOLUMES_ENV: &str = "WASMOS_FLY_VOLUMES";

/// Env var: current Fly region (for the volume-metadata `region`
/// stamp). Set by the Machines runtime.
pub const FLY_REGION_ENV: &str = "FLY_REGION";

// ---------------------------------------------------------------------
// Env resolution
// ---------------------------------------------------------------------

/// Snapshot of the Fly-adjacent env this crate cares about, resolved
/// once at startup. Fields are `Option` so operator UX and
/// [`security::discover_providers`] can distinguish "the operator did
/// not enable this surface" from "the operator misconfigured this
/// surface" — the former emits no row, the latter would emit a row
/// that the caller might want to fail-fast on.
#[derive(Debug, Clone, Default)]
pub struct FlyEnv {
    /// The Machines API base URL — always resolved (defaulted to
    /// [`DEFAULT_API_BASE`] when unset). Kept non-optional because
    /// there is no "not configured" state — the crate always knows
    /// where to reach the API, or defaults to Fly's convention.
    pub api_base: String,
    /// The Machines API token, if resolved. `None` when neither
    /// [`API_TOKEN_ENV`] nor [`FLY_API_TOKEN_ENV`] is set.
    pub api_token: Option<String>,
    /// The Fly app name, if resolved. `None` when neither
    /// [`APP_NAME_ENV`] nor [`FLY_APP_NAME_ENV`] is set.
    pub app_name: Option<String>,
    /// The volume manifest string, if the operator provided one via
    /// [`VOLUMES_ENV`]. `None` triggers `/proc/mounts` auto-detection
    /// in [`volume::FlyVolumeCatalog::from_env`].
    pub volumes: Option<String>,
    /// The current Fly region, if the Machines runtime supplied one.
    /// Stamped verbatim into every volume row's configuration bag so
    /// operator UX can render it.
    pub region: Option<String>,
}

/// Read every Fly-adjacent env var this crate cares about into a
/// single [`FlyEnv`] snapshot. Empty / whitespace values are treated
/// as unset.
#[must_use]
pub fn resolve_env() -> FlyEnv {
    FlyEnv {
        api_base: env::var(API_BASE_ENV)
            .ok()
            .and_then(non_empty)
            .map(|s| s.trim_end_matches('/').to_string())
            .unwrap_or_else(|| DEFAULT_API_BASE.to_string()),
        api_token: env::var(API_TOKEN_ENV)
            .ok()
            .and_then(non_empty)
            .or_else(|| env::var(FLY_API_TOKEN_ENV).ok().and_then(non_empty)),
        app_name: env::var(APP_NAME_ENV)
            .ok()
            .and_then(non_empty)
            .or_else(|| env::var(FLY_APP_NAME_ENV).ok().and_then(non_empty)),
        volumes: env::var(VOLUMES_ENV).ok().and_then(non_empty),
        region: env::var(FLY_REGION_ENV).ok().and_then(non_empty),
    }
}

fn non_empty(s: String) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

// ---------------------------------------------------------------------
// Top-level env-driven discovery entry point.
// ---------------------------------------------------------------------

/// Top-level env-driven discovery — the wasmos-daemon boot flow calls
/// this once after `bootstrap::init` to pick up the Fly platform rows
/// this crate contributes.
///
/// Rule of emission (same shape as
/// [`security::discover_providers`], which this wraps):
///
/// * A `platform-fly-machines` row is emitted iff BOTH the Fly API
///   token AND the Fly app name resolved from the env. Either one alone
///   is treated as "operator did not enable the Machines API on this
///   node" — no fake success. See [`FlyEnv`] for the fallback env-var
///   walk.
/// * A `platform-fly-volume` row is emitted for every entry the
///   [`FlyVolumeCatalog::from_env`] resolver returned. That resolver
///   uses [`VOLUMES_ENV`] first, then falls back to `/proc/mounts`
///   on Linux (never emits rows on macOS/Windows because the file
///   does not exist).
/// * With no Fly-adjacent env set at all, returns an empty vec.
///
/// Idempotent — depends only on the current env snapshot, so a daemon
/// that re-enters the boot path in dev iteration will not accumulate
/// duplicate rows.
#[must_use]
pub fn discover_providers_from_env() -> Vec<Provider> {
    let env = resolve_env();
    let catalog = volume::FlyVolumeCatalog::from_env(&env);
    security::discover_providers(&env, &catalog)
}

#[cfg(test)]
mod env_tests {
    use super::*;

    #[test]
    fn default_api_base_matches_documented_convention() {
        // Fly's internal Machines API lives on `_api.internal:4280` —
        // pinned here so a copy-paste mistake in the constant surfaces
        // as a test failure rather than a runtime 502.
        assert_eq!(DEFAULT_API_BASE, "http://_api.internal:4280");
    }

    #[test]
    fn env_var_names_stay_in_sync_with_the_readme() {
        // These constants show up verbatim in operator docs; a rename
        // in one place without the other silently breaks the doc.
        assert_eq!(API_BASE_ENV, "WASMOS_FLY_API_BASE");
        assert_eq!(API_TOKEN_ENV, "WASMOS_FLY_API_TOKEN");
        assert_eq!(APP_NAME_ENV, "WASMOS_FLY_APP_NAME");
        assert_eq!(VOLUMES_ENV, "WASMOS_FLY_VOLUMES");
        assert_eq!(FLY_API_TOKEN_ENV, "FLY_API_TOKEN");
        assert_eq!(FLY_APP_NAME_ENV, "FLY_APP_NAME");
        assert_eq!(FLY_REGION_ENV, "FLY_REGION");
    }

    #[test]
    fn non_empty_trims_whitespace_and_rejects_blank() {
        assert_eq!(
            non_empty("  hello  ".to_string()),
            Some("hello".to_string())
        );
        assert_eq!(non_empty(String::new()), None);
        assert_eq!(non_empty("   ".to_string()), None);
    }
}
