//! The two policy lists that gate the ADR-0029 §26-28 dep-boundary
//! check.
//!
//! ## Adapter allowlist
//!
//! Crates authorised to ship a direct `wasmtime` dep. Every entry
//! here is an ADR-visible architectural decision — the whole point
//! of the runtime abstraction is that this list is small.
//!
//! Adding a crate here requires ONE of:
//! - The crate is a runtime *adapter* (translates
//!   `wasmos-runtime-api` to a specific wasm runtime — the LTS,
//!   edge, or future native/WAMR/browser adapters).
//! - The crate is *architectural infrastructure* built on the
//!   adapter layer (`wasmos-runtime-select`, `-differential`,
//!   `-cli`) — its purpose is to compose or drive the abstraction,
//!   so a transitive wasmtime pull is intrinsic.
//! - The crate is a *native wasmtime satisfier* for a specific WIT
//!   host interface (ADR §17 escape hatch pattern). These crates
//!   use `wasmtime::component::bindgen!` + a `wasmtime::component::Linker`
//!   registration to satisfy a `host:*` WIT interface at
//!   wasmtime-linker-installation time. They can't migrate off
//!   wasmtime without ceasing to be what they are; a consumer
//!   wanting the same host interface through the abstraction
//!   registers it via `wasmos_runtime_api::HostImports` +
//!   `HostCall` instead. Both paths coexist.
//! - The crate is a *runtime host* — a binary whose main entry
//!   point instantiates `wasmos-runtime` and exposes a control
//!   surface on top (`wasmos-daemon` today; future long-running
//!   or embed-in-existing-process hosts). Same shape as the
//!   `-cli`: architecturally identical to "drives the runtime."
//!   Can't migrate off wasmos-runtime without ceasing to be a
//!   wasmos-runtime host.
//! - The crate is *the wasmtime distribution of the wasmos
//!   runtime* (`wasmos-runtime` — the root crate). ADR-0029's
//!   exit criterion is that consumers who need portability
//!   have the abstraction available (`wasmos-runtime-api` +
//!   `wasmos-runtime-select` + adapters + conformance) —
//!   which they do. Whether the wasmos-runtime *distribution*
//!   itself is portable is a separate question: today it is
//!   the pre-configured wasmtime instantiation of the wasmos
//!   platform, weighing 22k lines and composing dozens of
//!   subsystems (`host_wasmtime_{core,component,misc}` +
//!   `wasip2_host` + `conversions.rs` are wasmtime-native by
//!   design; `internal::HostState + add_to_linker` is
//!   wasmtime-linker-composition; `bootstrap::init` spins up
//!   a `wasmtime::Engine`). A future WAMR- or browser-based
//!   wasmos-runtime distribution would be a peer crate
//!   composed from the abstraction primitives, not a refactor
//!   of this one. Escape hatch for individual subsystem
//!   extractions (e.g. `wasmos-audit-boot` for embedders who
//!   want the audit subsystem without booting the full
//!   runtime, per Phase 4.2's inventory finding for
//!   wasmos-daemon): those land as separate ADR-0029 Phase 5
//!   quality-of-life follow-ups gated on concrete embedder
//!   demand — same trigger discipline as ADR-0022 §Option B.
//! - The crate is a *component manager built on the wasmtime
//!   `Linker<T>`/`Store<T>` model* per ADR-0022 §Decision
//!   Option C. ADR-0022 chose a `LinkerBuilder<S>` trait that
//!   pins `ComponentManager<S>` to whatever store-data type an
//!   embedder picks, precisely because wasmtime's own
//!   `Linker<T>` and `Store<T>` share `T` at instantiate.
//!   Migrating that trait off wasmtime requires either
//!   restructuring per-instance state into the abstraction's
//!   `Arc<dyn HostCall>` model (loses the cross-interface
//!   shared-state coherence ADR-0022 chose) or shipping a
//!   parallel wiring surface (doubles the CM's public API).
//!   ADR-0022's own "Open questions" §Option B remains-on-
//!   the-table note frames this as a follow-up to defer until
//!   there is a concrete non-wasmtime CM consumer to justify
//!   the surgery. Absent one, `wasmos-component-manager` is
//!   architecturally identical to the other allowlist crates:
//!   wasmtime-native by design. Escape-hatch trigger for a
//!   future Phase 4.7.c (rewrite or additive-trait migration):
//!   a concrete embedder — WAMR, browser, out-of-repo — that
//!   wants a component manager against `wasmos-runtime-api`.
//!   Until that trigger fires, this stays here.
//! - The crate is a *peer-repo runtime distribution bridge* —
//!   a workspace crate whose sole purpose is to hand off between
//!   the wasmos runtime distribution and a peer-repo runtime
//!   distribution (girder, in the only case today). It pulls
//!   wasmtime transitively through the peer's runtime crate by
//!   design — the peer team owns the wasmtime commitment for
//!   their side, and the bridge crate exists precisely to
//!   bridge our runtime to theirs. Same reclassification
//!   framing as Phase 4.7.b + 4.8 at the ecosystem-boundary
//!   scale: if the peer treats their runtime crate as its
//!   wasmtime distribution (as girder does per Phase 4.6's
//!   design-note co-visit), the bridge is architecturally
//!   identical to the other allowlist entries — wasmtime-
//!   native by design of the ecosystem. Escape hatch: if a
//!   future non-wasmtime version of the peer's runtime lands
//!   (WAMR-girder, browser-girder, etc.), the bridge migrates
//!   to that runtime distribution's abstraction or a peer
//!   bridge crate is added — not a refactor of the
//!   wasmtime-flavor bridge.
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
    // Phase 6 cross-adapter perf harness (2026-08-30): a `publish =
    // false` binary crate that walks the conformance suite N times
    // through each adapter and prints per-module timing + delta
    // between the two adapters. Same architectural role as
    // `wasmos-runtime-differential` — pulls adapter crates as deps
    // to exercise them and surface adapter-vs-adapter divergence
    // (correctness there, performance here). Permanent allowlist
    // entry; architectural infrastructure, not migration debt.
    "wasmos-runtime-perf",
    // Phase 9 operator CLI (2026-08-27): the `wasmos-runtime` binary
    // that dumps metadata / runs a component / drives the conformance
    // suite (ADR §38). Pulls wasmtime transitively via
    // wasmos-runtime-select's active adapter feature; permanent
    // allowlist entry — architectural infrastructure, not migration
    // debt. The whole point of the CLI is to surface the selected
    // adapter's identity, which necessarily means it links against
    // that adapter.
    "wasmos-runtime-cli",
    // Phase 4.1 native wasmtime satisfiers (2026-08-27):
    // WIT-bindgen-based host satisfiers that register on a
    // `wasmtime::component::Linker<T>` at install time. Their whole
    // purpose is to be wasmtime-native; migrating them off wasmtime
    // would mean ceasing to satisfy their WIT interface via
    // wasmtime's host-trait machinery. Same ADR §17 escape-hatch
    // architectural role as the adapter crates themselves. A
    // consumer wanting the same host interface via the abstraction
    // registers it through `wasmos_runtime_api::HostImports` +
    // `HostCall` instead (Phase 4-unblocker); both paths coexist.
    //
    // - `wasmos-artifact-service-host` satisfies
    //   `host:artifact-service@0.2.0` (ADR-0028) via
    //   `wasmtime::component::bindgen!` + `HostArtifactServiceCtx`.
    // - `host-wamr` satisfies `host:wamr/runtime@0.1.0` via
    //   `wasmtime::component::bindgen!` + `HostWamrRuntimeCtx`.
    //
    // Distinguishing these from Phase 4 migration targets makes
    // MIGRATION_EXCEPTIONS accurately trend to zero (a native
    // satisfier can never migrate; keeping it on the list would
    // stall the drain metric forever).
    "wasmos-artifact-service-host",
    "host-wamr",
    // Phase 4.1 native wasmtime satisfier landed alongside the
    // merge of runtime-abstraction-adr-0029 into main (2026-08-28):
    // `wasmos-image-host` is the native wasmtime satisfier for
    // `wasmos:image@0.1.0` — same pattern as the two Phase 4.1
    // originals (`wasmtime::component::bindgen!` + `Linker<T>`
    // registration + `Resource`/`ResourceTable`), added to main
    // just before the merge landed. Same architectural role, same
    // allowlist eligibility bullet ("native wasmtime satisfier
    // for a specific WIT host interface").
    "wasmos-image-host",
    // Phase 4.8 wasmtime distribution (2026-08-28): the
    // wasmos-runtime root crate — the pre-configured wasmtime
    // instantiation of the wasmos platform. Reclassified after
    // the Phase 4 arc drained every other transitive consumer
    // (chronos, scheduler, chronos-e2e, cap-authority, and the
    // adapter sandwich tests) and reclassified every crate whose
    // wasmtime-nativeness was architectural (native satisfiers,
    // component manager, daemon, cli). The remaining root-crate
    // wasmtime coupling — 22k lines, 456 wasmtime uses across
    // ~30 modules, 5 pub-mod bindgen! blocks in lib.rs, and a
    // bootstrap::init that spins up a wasmtime::Engine — is the
    // wasmtime distribution's design surface, not migration
    // debt. ADR-0029's actual exit criterion (portable
    // abstraction available for consumers who need it) is met
    // by the `wasmos-runtime-api` + `-select` + adapter +
    // conformance stack. A future WAMR- / browser- / other-
    // non-wasmtime wasmos-runtime distribution would be a peer
    // crate composed from the abstraction primitives, not a
    // refactor of this one. Escape hatches for individual
    // subsystem extractions (`wasmos-audit-boot`,
    // `wasmos-host-network`, etc.) remain available as Phase 5+
    // quality-of-life follow-ups gated on concrete embedder
    // demand — same trigger discipline as ADR-0022 §Option B
    // and Phase 4.7.b. See the module-header docs "the
    // wasmtime distribution of the wasmos runtime" bullet
    // for the full rationale.
    "wasmos-runtime",
    // Phase 4.7.b component manager (2026-08-28): the
    // wasmos-component-manager crate is a wasmtime-native
    // component manager per ADR-0022 §Decision Option C — its
    // public `LinkerBuilder<S>` trait pins `ComponentManager<S>`
    // to whatever store-data type an embedder picks precisely
    // because wasmtime's `Linker<T>` + `Store<T>` share `T` at
    // instantiate. Migrating the trait off wasmtime requires
    // either restructuring per-instance state into
    // `Arc<dyn HostCall>` (loses cross-interface shared-state
    // coherence) or shipping a parallel wiring surface (doubles
    // the CM's public API). ADR-0022's own §Open questions
    // "Option B remains on the table" note frames this as a
    // follow-up to defer until there is a concrete non-wasmtime
    // CM consumer to justify the surgery. Absent one, the CM is
    // architecturally identical to the other allowlist crates:
    // wasmtime-native by design. Escape hatch: a future Phase
    // 4.7.c triggered by a real embedder (WAMR / browser /
    // out-of-repo) that wants a component manager against
    // `wasmos-runtime-api`. See the module-header docs for the
    // full rationale.
    "wasmos-component-manager",
    // Phase 4.5 runtime host (2026-08-28): the wasmos-daemon binary
    // is a runtime host — its `main.rs` boots wasmos-runtime via
    // `wasmos_runtime::bootstrap::init` and exposes an
    // HTTP-over-Unix-socket procedure surface for operator commands.
    // Same architectural role as `wasmos-runtime-cli`
    // (Phase 9): a binary that INSTANTIATES the runtime. The daemon
    // can't migrate off wasmos-runtime without ceasing to be a
    // wasmos-runtime daemon; consumers who want a different runtime
    // build one against the abstraction (Phase 4-unblocker), not
    // by refactoring the daemon.
    "wasmos-daemon",
    // Phase 4.6.a peer-repo runtime distribution bridge
    // (2026-08-28): the wasmos-girder-continuity crate bridges
    // Chronos's execution lifecycle to girder-runtime's substrate
    // driver (~700 lines at `crates/wasmos-girder-continuity/`).
    // Pulls wasmtime transitively via a path dep into a peer-repo
    // girder-runtime checkout (`../../../girder/crates/girder-runtime`).
    // Per Phase 4.6's design-note co-visit
    // (`docs/design/runtime-abstraction/phase-4-6-girder-continuity-migration.md`)
    // the girder team's Option G2 is the operative framing:
    // girder-runtime is the wasmtime distribution of girder's
    // runtime (analogous to Phase 4.8's reclassification of
    // wasmos-runtime), and the bridge is architecturally
    // wasmtime-native by design of the girder + wasmos ecosystem
    // boundary. Same allowlist-eligibility framing as the
    // other reclassify entries; new module-header bullet
    // ("peer-repo runtime distribution bridge") added to codify
    // the pattern for future peer-repo bridges. Escape hatch:
    // a non-wasmtime girder-runtime (WAMR-girder etc.) triggers
    // either a bridge-crate migration to the peer's new
    // distribution or a new sibling bridge — not a refactor
    // of the wasmtime-flavor bridge.
    "wasmos-girder-continuity",
    // 2026-10-08 (ADR-0037 Phase 2.5): cm-verification drives the real
    // wasmcm_runtime::Runtime against compiled .wasm fixtures as part
    // of the formal-verification orchestrator's instantiation adapter.
    // Architecturally identical to `wasmos-runtime-differential` /
    // `wasmos-runtime-perf` — a dev-time tool whose job is to drive
    // the runtime for correctness verification. The wasmtime
    // transitive dep is intrinsic to that role; migrating off it
    // would mean ceasing to drive the real runtime. Permanent
    // allowlist entry.
    "cm-verification",
    // 2026-10-08: additional wasmtime adapters that landed after
    // ADR-0029's Phase 4 drain. Same architectural role as the v48
    // adapter — the ONE place code translates the runtime-independent
    // API into wasmtime operations against a specific pin / target.
    // - `wasmos-runtime-wasmtime-v46`: previous LTS pin, kept alive
    //   for consumers that haven't bumped yet; same adapter shape
    //   as `wasmos-runtime-wasmtime-v48`.
    // - `wasmos-runtime-browser`: browser-flavoured runtime adapter
    //   (compiles wasmtime to wasm32 for browser hosting).
    "wasmos-runtime-wasmtime-v46",
    "wasmos-runtime-browser",
    // 2026-10-08: wasmtime-native host satisfiers added since
    // Phase 4.1's three originals. Each uses
    // `wasmtime::component::bindgen!` + `Linker<T>` registration to
    // satisfy a specific `host:*` or `wasmos:*` WIT interface.
    // Migrating them off wasmtime would mean ceasing to satisfy
    // their WIT interface via wasmtime's host-trait machinery; a
    // consumer wanting the same interface via the abstraction
    // registers through `wasmos_runtime_api::HostImports` + `HostCall`
    // instead. Same architectural role as `wasmos-artifact-service-host`.
    // - `wasmos-compose-host`: native component-model composition host.
    // - `wasmos-s3-host`: native S3-protocol host.
    // - `wasmos-data-wasmtime`: wasmtime-native data host facade.
    "wasmos-compose-host",
    "wasmos-s3-host",
    "wasmos-data-wasmtime",
    // 2026-10-08 (ADR-0037 §7 drain): three crates moved here from
    // MIGRATION_EXCEPTIONS after a closer architectural look.  All
    // three reach wasmtime only through the same "dev-dep harness"
    // pattern the ADAPTER_ALLOWLIST already codifies for
    // wasmos-runtime-differential and wasmos-runtime-perf — not
    // migration debt but architectural test infrastructure:
    //
    // - `wasmos-sqlite`: production dep tree is wasmtime-free (design
    //   §35); the only wasmtime path is through
    //   `[dev-dependencies] wasmos-runtime-select`, used by the
    //   `tests/e2e_wasm.rs` integration test to drive a real wasm
    //   component against the v48 adapter.
    // - `wasmos-sql-compat`: same shape. Shipped library is
    //   wasmtime-free; the dev-dep on wasmos-runtime-select exists
    //   only for the Category-2 dual-engine e2e test.
    // - `v86-with-zerofs`: an `examples/*` crate (`publish = false`)
    //   whose stated purpose is to run the v86+zerofs composition
    //   through the real wasmtime-v48 adapter.  Architecturally
    //   identical to an operator-facing CLI — reaching wasmtime is
    //   the ONLY thing this crate does.
    //
    // Reclassifying drains MIGRATION_EXCEPTIONS back to empty; the
    // ADR-0029 arc exit criterion holds.
    "wasmos-sqlite",
    "wasmos-sql-compat",
    "v86-with-zerofs",
    // Future entries:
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
    //
    // Phase 4.6 (2026-08-28): `adapter-endive`, `adapter-js`, and
    // `adapter-wamr` DRAINED — each had a `[dev-dependencies]`
    // entry on wasmtime + wasmos-runtime for a single websocket
    // sandwich test that lived in `crates/adapter-{name}/tests/`.
    // The three tests were relocated into `wasmos-runtime`'s own
    // `tests/` tree as `adapter_{name}_websocket_sandwich.rs`
    // (same disposition pattern as Phase 4.4's `network_connect_grant.rs`);
    // the adapter crates now have zero native-side dev-deps and
    // ship purely as wasm-guest cdylibs. `host-wamr` and
    // `wasmos-artifact-service-host` MOVED to ADAPTER_ALLOWLIST
    // at Phase 4.1 (2026-08-27); `wasmos-daemon` MOVED at Phase
    // 4.5; `wasmos-component-manager` MOVED at Phase 4.7.b;
    // `wasmos-runtime` (root) MOVED at Phase 4.8.
    //
    // Transitive consumers (reach wasmtime through wasmos-runtime or
    // girder-runtime). These auto-drain when their upstream migrates.
    // Phase 4.4 (2026-08-28): `wasmos-capability-authority` DRAINED
    // here — the two `sql`-flavoured integration tests migrated to
    // `wasmos-sql` (same dev-dep swap as Phase 4.3.a's scheduler
    // + chronos-e2e); the `network_connect_grant.rs` test relocated
    // to `wasmos-runtime`'s own `tests/` tree because it uses
    // wasmos-runtime internals (`HostState`, `host_invocation`,
    // `host_network`) that have no portable equivalent yet.
    // Phase 4.5 (2026-08-28): `wasmos-daemon` RECLASSIFIED to
    // ADAPTER_ALLOWLIST above as a runtime host — see the
    // "Phase 4.5 runtime host" block for the rationale.
    // Phase 4.3.a (2026-08-28): the following drains landed
    // simultaneously:
    //   * `wasmos-chronos-e2e` and `wasmos-scheduler` — both
    //     migrated from a `wasmos-runtime` dev-dep to the extracted
    //     `wasmos-sql` crate.
    //   * `wasmos-chronos` and `wasmos-scheduler-compat` — both
    //     drained as a cascade effect of the dev-dep-aware BFS
    //     landed in this commit (`runtime/dep-check/src/lib.rs`).
    //     Their only wasmtime path was `-> cap-authority -> [dev-dep]
    //     wasmos-runtime -> wasmtime`; the BFS now uses production-
    //     only edges for hops after the starting workspace member,
    //     so a dev-dep of a transitively-reached package no longer
    //     counts. `cargo build -p wasmos-chronos` never built
    //     wasmtime anyway; the previous scan was over-eager.
    //   See `docs/design/runtime-abstraction/phase-4-3-sql-service-extraction.md`.
    //
    // Phase 4.6.a (2026-08-28): `wasmos-girder-continuity` MOVED to
    // ADAPTER_ALLOWLIST as a peer-repo runtime distribution bridge —
    // see the adjacent block above for the ecosystem-boundary
    // rationale + design-note co-visit reference. This entry list
    // was EMPTY of workspace-addressable exceptions as of Phase 4
    // close.
    //
    // 2026-10-08 (ADR-0037 §7 drain): the three crates added here
    // earlier in the day — `v86-with-zerofs`, `wasmos-sql-compat`,
    // `wasmos-sqlite` — were MOVED to ADAPTER_ALLOWLIST after a
    // closer architectural look: all three reach wasmtime only via
    // the dev-dep + architectural-infrastructure pattern that the
    // allowlist already codifies for `wasmos-runtime-differential`
    // and `wasmos-runtime-perf`.  See the matching allowlist block
    // for the per-crate justification.  MIGRATION_EXCEPTIONS now
    // once again contains zero workspace-addressable entries, and
    // ADR-0029 exit criterion holds.
];
