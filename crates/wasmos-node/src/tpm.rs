//! Phase N3 exit-criterion glue — probe the Nanos-CRB TPM at boot and
//! produce a compact summary the JSON boot line can carry, plus the
//! raw provider rows a future consumer could register into a
//! runtime-side `ProviderRegistry`.
//!
//! The full row-emitting logic lives in
//! [`wasmos_platform_nanos::NanosSecurityProbe`]; this module condenses
//! its `Vec<Provider>` output into a single [`TpmSummary`] struct so an
//! operator watching the Nanos serial console can tell, at a glance,
//! whether the CRB device was found — and if so, which interface,
//! which manufacturer, and how many capability rows it emitted.
//!
//! Task #21 exposed a sibling entry point,
//! [`probe_tpm_rows_and_summary`], that returns BOTH the rendered
//! summary AND the raw `Vec<wasmos_capability::Provider>` rows the
//! probe emitted. The rows are the shape
//! [`wasmos_runtime::bootstrap::System::register_providers`] expects
//! on the daemon side, and — as of the Task-#21-sibling closure — the
//! same rows on the Nanos side land in a local
//! `Arc<Mutex<wasmos_capability::ProviderRegistry>>` (see
//! [`crate::providers`]) which `render_json` then serializes into the
//! boot summary's `providers` field. That gives an operator watching
//! the Nanos serial console the same "what did discovery find?"
//! answer the daemon exposes via
//! `SELECT * FROM "wasmos.providers.discovered"` — same information,
//! different transport (JSON-on-serial-console vs SQL projection),
//! because wasmos-node's boot pipeline is delivery-layer only (see
//! [`crate::run::boot_node`]) and does not compose a
//! `wasmos_runtime::bootstrap::System`.
//!
//! `render_json` calls [`probe_tpm_rows_and_summary`] directly (single
//! probe → both `tpm` field + optional `providers` field); [`probe_tpm`]
//! is kept as a summary-only entry point for backwards-compat callers
//! that don't need the row-side.
//!
//! ## Feature gating
//!
//! Behind the `nanos-tpm` crate feature. When the feature is off (the
//! scaffold `cargo check` path) [`probe_tpm`] returns `None`,
//! [`probe_tpm_rows_and_summary`] returns `None`, and the JSON summary
//! omits the `tpm` field entirely. When the feature is on,
//! [`probe_tpm`] returns `Some(TpmSummary { present: false, .. })`
//! on any non-Nanos host (`wasmos-platform-nanos`'s syscall wrappers
//! short-circuit to [`TpmSyscallError::NotSupported`] there); on a
//! Nanos host with a live CRB device backed by swtpm or hardware, the
//! summary carries the details of the emitted rows.
//!
//! [`TpmSyscallError::NotSupported`]: wasmos_platform_nanos::TpmSyscallError::NotSupported
//!
//! ## Shape of the summary
//!
//! The struct is deliberately flat (no nested objects, no vecs) so
//! `render_json`'s single-line JSON output stays scanable. The values
//! come from the first provider row's `configuration` bag — every row
//! in a given probe emission carries the same interface / manufacturer
//! / abi-version stamp (see
//! [`wasmos_platform_nanos::security::build_row`]).

#[cfg(feature = "nanos-tpm")]
use wasmos_platform_nanos::{
    security::{config_keys, NanosSecurityProbe, PROVIDER_ID},
};

/// Boot-summary condensed view of the TPM probe result.
///
/// Constructed only when the `nanos-tpm` feature is enabled — otherwise
/// [`probe_tpm`] returns `None` and this type is unreachable at
/// runtime. Kept publicly visible so downstream tooling (the eventual
/// Phase N5 e2e recipe, an attestation-graph consumer) can pull it in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TpmSummary {
    /// `true` iff the SecurityProbe emitted at least one provider row.
    /// Follows the row-emission rule in
    /// [`wasmos_platform_nanos::security::probe_from_status`]: the
    /// probe emits rows only when the kernel reports state=Ready and
    /// the ABI version matches, so `present == true` means the guest
    /// can actually reach a working TPM.
    pub present: bool,

    /// Number of provider rows the probe emitted. One row per primary
    /// capability the Nanos-CRB backend claims (crypto.attestation /
    /// sign / random / seal / unseal — five today).
    pub provider_count: usize,

    /// Provider id the rows carry — always `citadel-tpm2-nanos-crb`
    /// when present. Absent when `present == false`. Stamped here so
    /// operators reading the JSON see the exact row identifier the
    /// resolver will match against.
    pub provider_id: Option<String>,

    /// Transport interface — `crb` / `tis` / `unknown` per the
    /// [`wasmos_platform_nanos::syscall::InterfaceType`] decode.
    /// Absent when `present == false`.
    pub interface: Option<String>,

    /// Manufacturer tag from the kernel status snapshot. Absent when
    /// `present == false`. Swtpm-backed dev environments stamp
    /// `"SWTPM"` / `"IBM SWTPM"`; real hardware stamps a vendor tag
    /// (`STMicro`, `Infineon`, `Nuvoton`, …).
    pub manufacturer: Option<String>,

    /// Health snapshot summary. `"ready"` iff rows were emitted (the
    /// probe conditions emission on state==Ready); `"absent"` if the
    /// syscall returned any error class or the kernel reported a
    /// non-Ready state. Absent from the struct when `present ==
    /// false` and no diagnostic is available.
    pub health: Option<String>,
}

impl TpmSummary {
    /// The `"absent"` shape emitted when the probe returns no rows
    /// (syscall unavailable, non-Nanos host, kernel not ready, ABI
    /// mismatch). Kept here so both the runtime path and tests share
    /// the same constant shape.
    #[must_use]
    pub fn absent() -> Self {
        Self {
            present: false,
            provider_count: 0,
            provider_id: None,
            interface: None,
            manufacturer: None,
            health: Some("absent".to_string()),
        }
    }
}

/// Probe the Nanos-CRB TPM and produce a condensed summary.
///
/// Returns:
///
/// * `None` — when the crate is built without the `nanos-tpm` feature.
///   The JSON summary omits the `tpm` field entirely in this case;
///   downstream tooling can distinguish "feature off" from "feature
///   on but TPM absent" (the latter yields `Some(TpmSummary { present:
///   false, .. })`).
/// * `Some(TpmSummary)` — when the feature is on. `present` is `true`
///   iff [`NanosSecurityProbe::probe`] emitted at least one row, which
///   in turn requires:
///     - a Nanos host (non-Nanos targets short-circuit to
///       [`TpmSyscallError::NotSupported`]),
///     - a kernel driver reporting state=Ready,
///     - a matching ABI version.
///
/// Callers that also need the raw `Vec<wasmos_capability::Provider>`
/// rows the probe emitted (e.g. to feed them into a runtime-side
/// [`wasmos_runtime::bootstrap::System::register_providers`] seam)
/// should call [`probe_tpm_rows_and_summary`] instead — it runs the
/// same probe once and returns both halves. That entry point is
/// itself gated on `nanos-tpm` (its return type references
/// `wasmos_capability::Provider`, which the scaffold `cargo check`
/// path deliberately keeps out of the dep graph).
///
/// [`NanosSecurityProbe::probe`]: wasmos_platform_nanos::NanosSecurityProbe::probe
/// [`TpmSyscallError::NotSupported`]: wasmos_platform_nanos::TpmSyscallError::NotSupported
#[must_use]
pub fn probe_tpm() -> Option<TpmSummary> {
    #[cfg(feature = "nanos-tpm")]
    {
        probe_tpm_rows_and_summary().map(|(_, summary)| summary)
    }
    #[cfg(not(feature = "nanos-tpm"))]
    {
        None
    }
}

/// Task #21 sibling of [`probe_tpm`]. Runs the probe once and hands
/// back both the raw provider rows AND the condensed summary in a
/// single tuple, so a caller composing a runtime-owned
/// `ProviderRegistry` alongside the boot-JSON summary path does not
/// have to double-probe (each probe hits the Nanos-CRB syscall
/// wrappers; not free on a real device).
///
/// Available only under the `nanos-tpm` feature — the crate does not
/// pull `wasmos-capability` into the scaffold `cargo check` dep
/// graph, so this fn's `Vec<wasmos_capability::Provider>` return type
/// is unreachable without the feature. Callers guarding on the
/// feature flag get either `Some((rows, summary))` (with `rows`
/// possibly empty on non-Nanos hosts + `summary ==
/// TpmSummary::absent()` in that case) or `None` when
/// [`NanosSecurityProbe::probe`] itself returns empty at the syscall
/// short-circuit.
///
/// On a Nanos host with a live CRB device `rows` contains the
/// provider set [`NanosSecurityProbe::probe`] emitted (one row per
/// primary capability the Nanos-CRB backend claims: `crypto.sign`,
/// `crypto.attestation`, `crypto.random`, `crypto.seal`,
/// `crypto.unseal` — five today).
///
/// wasmos-node itself does NOT construct a
/// [`wasmos_runtime::bootstrap::System`] (its boot pipeline is
/// delivery-layer only — see [`crate::run::boot_node`]), so the
/// runtime-owned `Arc<Mutex<ProviderRegistry>>` daemon-side path
/// is not available here. As of the Task-#21 sibling closure the
/// rows returned by this helper are registered into a LOCAL
/// `Arc<Mutex<wasmos_capability::ProviderRegistry>>` inside
/// [`crate::run::render_json`] (see [`crate::providers`]) and
/// serialized into the boot summary's `providers` field — that
/// JSON subtree is the Nanos-side equivalent of the daemon's
/// `SELECT * FROM "wasmos.providers.discovered"`, appropriate to a
/// serial-console UX. A future consumer that DOES compose a
/// `wasmos_runtime::bootstrap::System` in the same process should
/// forward the rows to `system.register_providers(rows)` instead of
/// (or in addition to) the local registry.
///
/// [`NanosSecurityProbe::probe`]: wasmos_platform_nanos::NanosSecurityProbe::probe
#[cfg(feature = "nanos-tpm")]
#[must_use]
pub fn probe_tpm_rows_and_summary(
) -> Option<(Vec<wasmos_capability::Provider>, TpmSummary)> {
    let rows = NanosSecurityProbe::new().probe();
    if rows.is_empty() {
        return Some((rows, TpmSummary::absent()));
    }
    // Every row from a single probe carries the same interface /
    // manufacturer / abi-version stamp (see security::build_row) —
    // reading them off the first row is sufficient.
    let first = &rows[0];
    let cfg = &first.configuration;
    let summary = TpmSummary {
        present: true,
        provider_count: rows.len(),
        provider_id: Some(PROVIDER_ID.to_string()),
        interface: cfg.get(config_keys::INTERFACE).cloned(),
        manufacturer: cfg.get(config_keys::MANUFACTURER).cloned(),
        health: Some("ready".to_string()),
    };
    Some((rows, summary))
}

/// Fold the summary into a `serde_json::Value` suitable for embedding
/// in [`crate::run::render_json`]. Kept separate from `render_json`
/// itself so the summary struct stays the single source of truth for
/// the JSON shape; tests can build a Value from a synthesised
/// [`TpmSummary`] and assert against the expected keys without going
/// through the whole `render_json` path.
#[must_use]
pub fn summary_to_json(summary: &TpmSummary) -> serde_json::Value {
    serde_json::json!({
        "present": summary.present,
        "provider_count": summary.provider_count,
        "provider_id": summary.provider_id,
        "interface": summary.interface,
        "manufacturer": summary.manufacturer,
        "health": summary.health,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(feature = "nanos-tpm"))]
    fn probe_returns_none_when_feature_off() {
        // The scaffold cargo-check path should NOT pull
        // `wasmos-platform-nanos` — the fn returns None and the JSON
        // summary omits `tpm` entirely.
        assert!(probe_tpm().is_none());
    }

    #[test]
    #[cfg(feature = "nanos-tpm")]
    fn probe_returns_absent_summary_on_non_nanos_hosts() {
        // Every current dev host / CI runner is not Nanos, so the
        // syscall wrappers short-circuit to `NotSupported` and the
        // probe emits an empty row set. The summary shape must still
        // populate — `present: false`, no interface / manufacturer,
        // `health: "absent"`. This is the shape downstream tooling
        // uses to distinguish "TPM unavailable" from "feature off".
        let summary = probe_tpm().expect("feature on must return Some");
        assert!(!summary.present);
        assert_eq!(summary.provider_count, 0);
        assert_eq!(summary.provider_id, None);
        assert_eq!(summary.interface, None);
        assert_eq!(summary.manufacturer, None);
        assert_eq!(summary.health.as_deref(), Some("absent"));
    }

    #[test]
    fn absent_constructor_produces_stable_shape() {
        // Guards against churn on the absent shape — the shape the
        // "TPM unavailable" branch emits is part of the operator UX
        // contract.
        let s = TpmSummary::absent();
        assert!(!s.present);
        assert_eq!(s.provider_count, 0);
        assert!(s.provider_id.is_none());
        assert!(s.interface.is_none());
        assert!(s.manufacturer.is_none());
        assert_eq!(s.health.as_deref(), Some("absent"));
    }

    #[test]
    fn summary_to_json_shape_is_flat() {
        // The JSON shape is what an operator sees on the Nanos serial
        // console — pin the field set so a rename shows up as a test
        // break rather than silent drift.
        let s = TpmSummary::absent();
        let v = summary_to_json(&s);
        let obj = v.as_object().expect("summary must be a JSON object");
        let keys: std::collections::BTreeSet<&str> =
            obj.keys().map(String::as_str).collect();
        let expected: std::collections::BTreeSet<&str> = [
            "present",
            "provider_count",
            "provider_id",
            "interface",
            "manufacturer",
            "health",
        ]
        .into_iter()
        .collect();
        assert_eq!(keys, expected);
        assert_eq!(v["present"], false);
        assert_eq!(v["provider_count"], 0);
    }

    #[test]
    fn summary_to_json_populates_present_fields() {
        // The present-shape fields all land in the JSON as strings —
        // no nested objects, no null-vs-missing surprises.
        let s = TpmSummary {
            present: true,
            provider_count: 5,
            provider_id: Some("citadel-tpm2-nanos-crb".into()),
            interface: Some("crb".into()),
            manufacturer: Some("SWTPM".into()),
            health: Some("ready".into()),
        };
        let v = summary_to_json(&s);
        assert_eq!(v["present"], true);
        assert_eq!(v["provider_count"], 5);
        assert_eq!(v["provider_id"], "citadel-tpm2-nanos-crb");
        assert_eq!(v["interface"], "crb");
        assert_eq!(v["manufacturer"], "SWTPM");
        assert_eq!(v["health"], "ready");
    }
}
