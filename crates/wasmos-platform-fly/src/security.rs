//! `SecurityProbe`-shaped emission of the two
//! [`wasmos_capability::Provider`] rows this crate contributes to the
//! `wasmos-security` catalogue.
//!
//! Same pattern as [`wasmos_platform_cloudflare::security`]:
//!
//! * A stable [`ProviderId`] per row — two ids here, one per
//!   capability, because a Fly deployment can enable either surface
//!   independently. An operator running "just volumes, no Machines
//!   API" (e.g. because they haven't wired a `FLY_API_TOKEN`) sees
//!   only the volume row; an operator with the API but no volumes
//!   sees only the machines row. Operator UX + the audit log want to
//!   distinguish "volumes present but the Machines API is not" from
//!   "the whole platform-fly block is missing", which a single
//!   unified row cannot express.
//! * [`ProviderProvenance::HostInterface`] — Fly's runtime satisfies
//!   the contract; wasmos does not (and cannot) inspect the
//!   implementation.
//! * A trust set matching the persistence semantics: volumes are
//!   `Persistent` (that's the entire point of a Fly volume); the
//!   Machines API is `Ephemeral` because the surface is a
//!   request/response transport, not a trust root.
//! * A `configuration` bag carrying enough operator-facing metadata
//!   to route + debug: for volumes the name / mount point / region;
//!   for the Machines API the app name / api base.
//!
//! The [`discover_providers`] entry point takes a resolved
//! [`crate::FlyEnv`] and a [`crate::volume::FlyVolumeCatalog`]. Rows
//! are emitted only when the relevant env vars are set — parallels the
//! sibling CF crate's "row per configured binding" pattern. An
//! operator misconfiguration (e.g. no `FLY_API_TOKEN`) suppresses the
//! affected row entirely, matching "the resolver never sees fake
//! success" discipline the sibling `wasmos-platform-nanos` observes.

use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust, TrustProperty,
};

use crate::caps;
use crate::volume::{FlyVolumeCatalog, FlyVolumeInfo};
use crate::FlyEnv;

/// Stable provider id for the volume-metadata row.
pub const VOLUME_PROVIDER_ID: &str = "platform-fly-volume";

/// Stable provider id for the Machines API row.
pub const MACHINES_PROVIDER_ID: &str = "platform-fly-machines";

/// Stable version tag stamped on every emitted row so operator UX and
/// the audit log can identify which wire-transport / manifest-schema
/// ABI a row was built against. Bumped in lockstep with any
/// incompatible change to the [`crate::machines`] wire shape or the
/// [`crate::volume`] manifest grammar.
pub const PROVIDER_VERSION: &str = "fly-platform-v1";

/// Configuration keys the probe stamps onto every emitted row. Kept
/// distinct from `wasmos-security::config_keys` so a rename shows up
/// on the platform-fly side alone.
pub mod config_keys {
    // ---- Shared -----------------------------------------------------

    /// `local-volume` / `peer-machine` — the tier tag, symmetric with
    /// the analogous key on `wasmos-platform-cloudflare` /
    /// `wasmos-platform-nanos` rows so operator UX can render every
    /// catalogue slice uniformly.
    pub const TIER: &str = "tier";

    /// The Fly app name the row is scoped to. Stamped on every
    /// emitted row (both volume + machines) — operators debugging a
    /// multi-app deployment want to know at a glance which app a
    /// given row belongs to.
    pub const APP_NAME: &str = "app-name";

    /// The current Fly region tag, if the machine runtime stamped
    /// `FLY_REGION`. Present on both rows when known.
    pub const REGION: &str = "region";

    // ---- Volume-only ------------------------------------------------

    /// Fly-volume name — the identifier `fly volumes create` took.
    pub const VOLUME_NAME: &str = "volume-name";

    /// Absolute mount-point path inside the Firecracker microVM.
    pub const MOUNT_POINT: &str = "mount-point";

    /// The detection source that produced this row: `env-manifest` or
    /// `proc-mounts`. Feeds an operator's debugging flow when a
    /// mount-point value looks wrong.
    pub const DETECTION_SOURCE: &str = "detection-source";

    // ---- Machines-only ----------------------------------------------

    /// The Machines API base URL this row will hit.
    pub const API_BASE: &str = "api-base";
}

// ---------------------------------------------------------------------
// Top-level discovery
// ---------------------------------------------------------------------

/// Emit the Provider rows the current [`FlyEnv`] + volume catalogue
/// enable.
///
/// Order — every volume row first (in catalogue order), then the
/// Machines API row (if enabled) — is deterministic so downstream
/// tests and audit rendering can rely on it.
///
/// Row-emission rules:
///
/// * Every entry in `volumes` produces one `platform-fly-volume` row.
/// * The Machines API row (`platform-fly-machines`) is emitted iff
///   both [`FlyEnv::api_token`] AND [`FlyEnv::app_name`] resolved.
///
/// An entirely absent Fly deployment (no env, no volumes) produces an
/// empty vec — no rows for absent surfaces.
///
/// # Panics
///
/// Only if the compile-time [`caps`] / [`VOLUME_PROVIDER_ID`] /
/// [`MACHINES_PROVIDER_ID`] constants fail their grammar checks —
/// those are guarded by the tests below and by
/// `every_capability_id_is_grammar_valid` in [`crate::caps`].
#[must_use]
pub fn discover_providers(env: &FlyEnv, volumes: &FlyVolumeCatalog) -> Vec<Provider> {
    let mut out = Vec::new();
    for v in volumes.list_volumes() {
        out.push(build_volume_provider(env, v));
    }
    if env.api_token.is_some() && env.app_name.is_some() {
        out.push(build_machines_provider(env));
    }
    out
}

// ---------------------------------------------------------------------
// Row builders
// ---------------------------------------------------------------------

fn cap(id: &str) -> CapabilityId {
    CapabilityId::new(id)
        .expect("wasmos-platform-fly: capability id must satisfy CapabilityId::new grammar")
}

fn pid(id: &str) -> ProviderId {
    ProviderId::new(id)
        .expect("wasmos-platform-fly: provider id must satisfy ProviderId::new grammar")
}

/// Build the volume [`Provider`] row for `volume`. Kept public so
/// downstream tests can synthesise a row directly rather than going
/// through [`discover_providers`].
///
/// Shape:
///
/// * `id` = [`VOLUME_PROVIDER_ID`]
/// * `capability` = [`caps::LOCAL_VOLUME`]
/// * `provenance` = [`ProviderProvenance::HostInterface`]
/// * `trust` = `Persistent`
/// * `configuration` = `tier=local-volume`, `volume-name=<name>`,
///   `mount-point=<path>`, `region=<region?>`, `app-name=<app?>`,
///   `detection-source=env-manifest|proc-mounts`.
///
/// The `detection-source` value is currently always `env-manifest`
/// when [`FlyEnv::volumes`] is set (the manifest wins in
/// [`FlyVolumeCatalog::from_env`]), otherwise `proc-mounts`. Kept as
/// operator-debug metadata — the row's semantics do not change with
/// the source.
#[must_use]
pub fn build_volume_provider(env: &FlyEnv, volume: &FlyVolumeInfo) -> Provider {
    let detection = if env.volumes.is_some() {
        "env-manifest"
    } else {
        "proc-mounts"
    };
    let mut p = Provider::new(
        pid(VOLUME_PROVIDER_ID),
        cap(caps::LOCAL_VOLUME),
        ProviderProvenance::HostInterface,
    )
    .with_trust(ProviderTrust::only(TrustProperty::Persistent))
    .with_version(PROVIDER_VERSION)
    .with_configuration(config_keys::TIER, "local-volume")
    .with_configuration(config_keys::VOLUME_NAME, &volume.name)
    .with_configuration(
        config_keys::MOUNT_POINT,
        volume.mount_point.to_string_lossy().as_ref(),
    )
    .with_configuration(config_keys::DETECTION_SOURCE, detection);
    if let Some(app) = env.app_name.as_deref() {
        p = p.with_configuration(config_keys::APP_NAME, app);
    }
    if let Some(region) = volume.region.as_deref().or(env.region.as_deref()) {
        p = p.with_configuration(config_keys::REGION, region);
    }
    p
}

/// Build the Machines API [`Provider`] row. Trust is `Ephemeral`
/// because this capability's surface is a request/response transport
/// — individual peer machines have their own persistence semantics,
/// but those flow through THEIR rows, not this one.
///
/// # Panics
///
/// Only if the caller passes a [`FlyEnv`] whose `app_name` is `None`
/// — this function is private-in-spirit (only [`discover_providers`]
/// calls it, and it gates on `app_name.is_some()`). Callers that
/// build a row directly are expected to set the field.
#[must_use]
pub fn build_machines_provider(env: &FlyEnv) -> Provider {
    let mut p = Provider::new(
        pid(MACHINES_PROVIDER_ID),
        cap(caps::PEER_MACHINE),
        ProviderProvenance::HostInterface,
    )
    .with_trust(ProviderTrust::only(TrustProperty::Ephemeral))
    .with_version(PROVIDER_VERSION)
    .with_configuration(config_keys::TIER, "peer-machine")
    .with_configuration(config_keys::API_BASE, &env.api_base);
    if let Some(app) = env.app_name.as_deref() {
        p = p.with_configuration(config_keys::APP_NAME, app);
    }
    if let Some(region) = env.region.as_deref() {
        p = p.with_configuration(config_keys::REGION, region);
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DEFAULT_API_BASE;
    use std::path::PathBuf;
    use wasmos_capability::ProviderRegistry;

    fn machines_env() -> FlyEnv {
        FlyEnv {
            api_base: DEFAULT_API_BASE.to_string(),
            api_token: Some("tok".to_string()),
            app_name: Some("wasmos-daemon".to_string()),
            volumes: None,
            region: Some("iad".to_string()),
        }
    }

    fn volume_env() -> FlyEnv {
        FlyEnv {
            api_base: DEFAULT_API_BASE.to_string(),
            api_token: None,
            app_name: Some("wasmos-daemon".to_string()),
            volumes: Some("wasmos_state:/var/lib/wasmos".to_string()),
            region: Some("iad".to_string()),
        }
    }

    // -----------------------------------------------------------------
    // Row shape
    // -----------------------------------------------------------------

    #[test]
    fn platform_fly_machines_row_shape() {
        let env = machines_env();
        let row = build_machines_provider(&env);
        assert_eq!(row.id.as_str(), MACHINES_PROVIDER_ID);
        assert_eq!(row.capability.as_str(), caps::PEER_MACHINE);
        assert_eq!(row.provenance, ProviderProvenance::HostInterface);
        // Ephemeral for the transport surface — peer machines have
        // their own persistence but that flows through their rows.
        assert!(row.trust.contains(TrustProperty::Ephemeral));
        assert!(!row.trust.contains(TrustProperty::Persistent));
        assert_eq!(row.version.as_deref(), Some(PROVIDER_VERSION));
        assert_eq!(
            row.configuration.get(config_keys::TIER).map(String::as_str),
            Some("peer-machine"),
        );
        assert_eq!(
            row.configuration
                .get(config_keys::API_BASE)
                .map(String::as_str),
            Some(DEFAULT_API_BASE),
        );
        assert_eq!(
            row.configuration
                .get(config_keys::APP_NAME)
                .map(String::as_str),
            Some("wasmos-daemon"),
        );
        assert_eq!(
            row.configuration
                .get(config_keys::REGION)
                .map(String::as_str),
            Some("iad"),
        );
    }

    #[test]
    fn platform_fly_volume_row_shape() {
        let env = volume_env();
        let volume =
            FlyVolumeInfo::new("wasmos_state", PathBuf::from("/var/lib/wasmos")).with_region("iad");
        let row = build_volume_provider(&env, &volume);
        assert_eq!(row.id.as_str(), VOLUME_PROVIDER_ID);
        assert_eq!(row.capability.as_str(), caps::LOCAL_VOLUME);
        assert_eq!(row.provenance, ProviderProvenance::HostInterface);
        // Persistent for volumes — the whole point of a Fly volume.
        assert!(row.trust.contains(TrustProperty::Persistent));
        assert!(!row.trust.contains(TrustProperty::Ephemeral));
        assert_eq!(row.version.as_deref(), Some(PROVIDER_VERSION));
        assert_eq!(
            row.configuration.get(config_keys::TIER).map(String::as_str),
            Some("local-volume"),
        );
        assert_eq!(
            row.configuration
                .get(config_keys::VOLUME_NAME)
                .map(String::as_str),
            Some("wasmos_state"),
        );
        assert_eq!(
            row.configuration
                .get(config_keys::MOUNT_POINT)
                .map(String::as_str),
            Some("/var/lib/wasmos"),
        );
        assert_eq!(
            row.configuration
                .get(config_keys::DETECTION_SOURCE)
                .map(String::as_str),
            Some("env-manifest"),
        );
        assert_eq!(
            row.configuration
                .get(config_keys::APP_NAME)
                .map(String::as_str),
            Some("wasmos-daemon"),
        );
        assert_eq!(
            row.configuration
                .get(config_keys::REGION)
                .map(String::as_str),
            Some("iad"),
        );
    }

    #[test]
    fn volume_row_marks_detection_source_as_proc_mounts_when_env_absent() {
        // When the env manifest is unset, from_env falls back to
        // /proc/mounts. discover_providers stamps that on the row.
        let env = FlyEnv {
            api_base: DEFAULT_API_BASE.to_string(),
            api_token: None,
            app_name: Some("app".to_string()),
            volumes: None,
            region: None,
        };
        let volume = FlyVolumeInfo::new("wasmos", PathBuf::from("/var/lib/wasmos"));
        let row = build_volume_provider(&env, &volume);
        assert_eq!(
            row.configuration
                .get(config_keys::DETECTION_SOURCE)
                .map(String::as_str),
            Some("proc-mounts"),
        );
    }

    // -----------------------------------------------------------------
    // discover_providers gating
    // -----------------------------------------------------------------

    #[test]
    fn no_rows_emitted_when_no_env_configured() {
        // Empty env, empty volume catalogue — no rows at all.
        let env = FlyEnv::default();
        let cat = FlyVolumeCatalog::empty();
        assert!(discover_providers(&env, &cat).is_empty());
    }

    #[test]
    fn machines_row_emitted_only_when_both_token_and_app_present() {
        let cat = FlyVolumeCatalog::empty();

        // Token but no app -> no machines row.
        let env = FlyEnv {
            api_base: DEFAULT_API_BASE.to_string(),
            api_token: Some("tok".to_string()),
            app_name: None,
            volumes: None,
            region: None,
        };
        assert!(discover_providers(&env, &cat).is_empty());

        // App but no token -> no machines row.
        let env = FlyEnv {
            api_base: DEFAULT_API_BASE.to_string(),
            api_token: None,
            app_name: Some("app".to_string()),
            volumes: None,
            region: None,
        };
        assert!(discover_providers(&env, &cat).is_empty());

        // Both present -> exactly one row.
        let env = machines_env();
        let rows = discover_providers(&env, &cat);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id.as_str(), MACHINES_PROVIDER_ID);
    }

    #[test]
    fn volume_and_machines_rows_land_in_stable_order() {
        // Two volumes + a machines-eligible env -> three rows, in the
        // documented order: volume(0), volume(1), machines.
        let env = FlyEnv {
            api_base: DEFAULT_API_BASE.to_string(),
            api_token: Some("tok".to_string()),
            app_name: Some("wasmos-daemon".to_string()),
            volumes: Some("a:/mnt/a,b:/mnt/b".to_string()),
            region: Some("iad".to_string()),
        };
        let cat = FlyVolumeCatalog::from_env(&env);
        assert_eq!(cat.len(), 2);
        let rows = discover_providers(&env, &cat);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].id.as_str(), VOLUME_PROVIDER_ID);
        assert_eq!(rows[0].capability.as_str(), caps::LOCAL_VOLUME);
        assert_eq!(rows[1].id.as_str(), VOLUME_PROVIDER_ID);
        assert_eq!(rows[2].id.as_str(), MACHINES_PROVIDER_ID);
        assert_eq!(rows[2].capability.as_str(), caps::PEER_MACHINE);
    }

    #[test]
    fn every_provider_id_is_grammar_valid() {
        for id in [VOLUME_PROVIDER_ID, MACHINES_PROVIDER_ID] {
            ProviderId::new(id)
                .unwrap_or_else(|e| panic!("provider id {id:?} failed grammar check: {e:?}"));
        }
    }

    #[test]
    fn discovered_rows_can_be_registered_without_panic() {
        let env = FlyEnv {
            api_base: DEFAULT_API_BASE.to_string(),
            api_token: Some("tok".to_string()),
            app_name: Some("app".to_string()),
            volumes: Some("v:/mnt/v".to_string()),
            region: None,
        };
        let cat = FlyVolumeCatalog::from_env(&env);
        let mut reg = ProviderRegistry::new();
        for row in discover_providers(&env, &cat) {
            reg.register(row);
        }
        // Two capabilities, each with at least one row.
        let by_cap = reg.capabilities();
        assert_eq!(by_cap.len(), 2);
    }
}
