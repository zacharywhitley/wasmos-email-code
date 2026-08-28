//! The two policy lists that gate the ADR-0029 §26-28 dep-boundary
//! check.
//!
//! ## Adapter allowlist
//!
//! Crates authorised to ship a direct `wasmtime` dep. Every entry
//! here is an ADR-visible architectural decision — the whole point
//! of the runtime abstraction is that this list is small.
//!
//! Adding a crate here requires:
//! - The crate is a runtime *adapter* (translates
//!   `wasmos-runtime-api` to a specific wasm runtime), OR
//! - The crate is the ADR §17 native escape hatch
//!   (`wasmos-runtime-wasmtime-native`, when it lands).
//!
//! Adding for any other reason is an architectural regression the
//! CI check EXISTS to catch.
//!
//! ## Migration exceptions
//!
//! Crates that CURRENTLY depend on wasmtime and haven't been
//! migrated to `wasmos-runtime-api` yet. Populated from the Phase 0
//! inventory + the initial `cargo metadata` scan. As Phase 4
//! progresses, each migrated crate is removed from this list. When
//! the list is empty, the abstraction is complete.
//!
//! **Do not add to this list to "silence" the check** — every
//! addition here represents a specific consumer that Phase 4 will
//! eventually migrate. If a genuinely-new wasmtime consumer needs
//! to land, that's a signal the runtime API is missing a capability
//! (grow the API instead).

/// Crates authorised to ship a direct `wasmtime` dep. See module
/// docs.
pub const ADAPTER_ALLOWLIST: &[&str] = &[
    // Phase 2 (2026-08-26): the LTS wasmtime 48.x adapter — the one
    // place wasmos code translates the runtime-independent API into
    // wasmtime operations. Every wasmtime API call in the workspace
    // eventually funnels through this crate.
    "wasmos-runtime-wasmtime-v48",
    // Phase 6 (2026-08-27): edge adapter — tracks the latest
    // validated wasmtime major. Today (2026-08-27) points at the
    // same wasmtime 48.0.x as the LTS crate; will bump first when
    // wasmtime 49+ ships. Same architectural role as v48 — the ONE
    // place code translates the runtime-independent API into
    // wasmtime operations, just against a different wasmtime pin.
    "wasmos-runtime-wasmtime-edge",
    // Phase 6.5 selector/facade (2026-08-26): feature-gated
    // re-export of ONE adapter at build time. When wasmtime-lts is
    // the active feature, this crate transitively pulls wasmtime
    // through the v48 adapter. When wasm-cm / WAMR / browser
    // features land, it may transitively pull those runtimes
    // instead — either way, this crate is part of the abstraction
    // infrastructure, not migration debt. Permanent allowlist entry.
    "wasmos-runtime-select",
    // Phase 6 differential-testing harness (2026-08-27): runs the
    // conformance suite against two adapter instances and diffs their
    // results check-by-check (ADR §30). Pulls both LTS and edge as
    // dev-deps to exercise them; permanent allowlist entry —
    // architectural infrastructure, not migration debt.
    "wasmos-runtime-differential",
    // Phase 9 operator CLI (2026-08-27): the `wasmos-runtime` binary
    // that dumps metadata / runs a component / drives the conformance
    // suite (ADR §38). Pulls wasmtime transitively via
    // wasmos-runtime-select's active adapter feature; permanent
    // allowlist entry — architectural infrastructure, not migration
    // debt. The whole point of the CLI is to surface the selected
    // adapter's identity, which necessarily means it links against
    // that adapter.
    "wasmos-runtime-cli",
    // Future entries:
    // - "wasmos-runtime-wasmtime-edge"    at Phase 6
    // - "wasmos-runtime-wasmtime-native"  when ADR §17 escape hatch lands
];

/// Crates that CURRENTLY depend on wasmtime (directly or
/// transitively via `wasmos-runtime`) and are NOT yet on the
/// abstraction. Populated from the initial `cargo metadata` scan.
///
/// **Trending direction: this list drains toward zero.** Each Phase 4
/// migration removes one entry. When empty, ADR-0029 is complete.
///
/// Entries here are consumer crates, not the underlying wasmtime
/// crates themselves — `cargo_metadata` reports wasmtime consumers,
/// not wasmtime.
pub const MIGRATION_EXCEPTIONS: &[&str] = &[
    // Populated 2026-08-26 from `cargo run --bin scan` against the
    // workspace resolved graph. Kept sorted for review clarity. Each
    // entry represents a Phase 4 migration target — the corresponding
    // crate consumes wasmtime today and will migrate to
    // wasmos-runtime-api. Suggested migration order (ADR §46):
    // simple leaf crates first, complex hosts later.
    //
    // Direct wasmtime consumers (`wasmtime` in their own Cargo.toml):
    "adapter-endive",
    "adapter-js",
    "adapter-wamr",
    "host-wamr",
    "wasmos-artifact-service-host",
    "wasmos-component-manager",
    "wasmos-runtime", // the root crate (`.`); Phase 4 top-of-list
    //
    // Transitive consumers (reach wasmtime through wasmos-runtime or
    // girder-runtime). These auto-drain when their upstream migrates:
    "wasmos-capability-authority",
    "wasmos-chronos",
    "wasmos-chronos-e2e",
    "wasmos-daemon",
    "wasmos-girder-continuity",
    "wasmos-scheduler",
    "wasmos-scheduler-compat",
];
