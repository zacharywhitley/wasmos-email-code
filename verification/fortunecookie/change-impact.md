# FortuneCookie formal-verification change-impact matrix

**Plan reference:** `docs/design/fortunecookie-formal-verification-plan.md`
§16.2. **Status:** 2026-10-08.

A change to any crate on the left triggers the FC verification steps
on the right. CI's path-based triggers encode a conservative
superset of this matrix (any `fortunecookie/runtime/crates/fc-authz-*/**`
edit runs the full FC matrix). This document is the authoritative
mapping; CI is a tier below it.

## 1. Crate → verification step map

| Changed crate                                            | TLA+ specs re-checked                                   | Rust test crates re-run                                              |
| -------------------------------------------------------- | ------------------------------------------------------- | -------------------------------------------------------------------- |
| `fc-authz-request`                                       | AuthzRequest, AuthzRequestConcurrency, Dependencies     | all cm-verification FC tests + fortunecookie-formal-conformance      |
| `fc-authz-store`                                         | AuthzRequest, AuthzRequestConcurrency, Dependencies, Retry | fortunecookie_conformance + concurrency + dependencies + retry + fault_injection |
| `fc-authz-cap`                                           | Authorization, Revocation                                | fortunecookie_authorization                                          |
| `fc-authz-manager`                                       | AuthzRequest, Dependencies                               | (observational-only; not driven directly today — see §3)             |
| `fc-admission-component`                                 | Authorization                                            | fc-admission-component-tests (happy_path + formal_level_1_conformance + formal_subsystem_adapter) |
| `fc-admission-component-tests`                           | —                                                        | fc-admission-component-tests                                         |
| `fc-conformance-formal`                                  | —                                                        | fc-conformance-formal lib unit tests (standalone; no wasmtime dev-dep)|
| `fc-revocation`                                          | Revocation                                               | (observational-only; see §3)                                         |
| `crates/cm-verification/src/subsystems/fortunecookie.rs` | — (adapter only)                                         | all cm-verification FC tests + fortunecookie-formal-conformance      |
| `crates/cm-verification/src/subsystems/fc_admission.rs`  | — (adapter only)                                         | fc-admission-component-tests (formal_subsystem_adapter) + lib subsystems::fc_admission unit |
| `verification/fortunecookie/tla/*.tla`                   | the touched spec + its mutants                           | — (no Rust tests re-run; the mutant runner catches invariant drift)  |
| `verification/fortunecookie/manifests/*.yaml`            | — (manifest-level validation only)                       | `cm list --strict` + `cm check <id>`                                 |

## 2. Reverse map: verification step → upstream crates

| Verification step                                        | Depends on                                                                              |
| -------------------------------------------------------- | --------------------------------------------------------------------------------------- |
| TLC on `FortuneCookieAuthzRequest.tla`                   | fc-authz-request semantics + fc-authz-store §46 enforcement rules                       |
| TLC on `FortuneCookieAuthzRequestConcurrency.tla`        | fc-authz-store `compare_and_set_state` §47 contract                                     |
| TLC on `FortuneCookieAuthorization.tla`                  | fc-authz-cap §30 operation-hash derivation + verify_binding                             |
| TLC on `FortuneCookieDependencies.{tla,liveness.cfg}`    | fc-authz-manager Allow-gate + fc-authz-store requirement-satisfaction rules             |
| TLC on `FortuneCookieDependencyGraph_*.tla`              | fc-authz-manager cross-request dependency scheduling (abstracted)                       |
| TLC on `FortuneCookieRetry.tla`                          | fc-authz-store §26 response_id dedup                                                    |
| TLC on `FortuneCookieRevocation.tla`                     | fc-revocation gate semantics (future-decisions-blocking)                                |
| `fortunecookie_conformance.rs` + `fortunecookie_concurrency.rs` | fc-authz-request + fc-authz-store + cm-verification subsystem adapter             |
| `fortunecookie_authorization.rs`                         | fc-authz-cap verify_binding + §32 policy-version                                        |
| `fortunecookie_dependencies.rs`                          | fc-authz-store submit_value + requirement-satisfaction                                  |
| `fortunecookie_retry.rs`                                 | fc-authz-store to_bytes/from_bytes + §26 response_id dedup                              |
| `fortunecookie_fault_injection.rs`                       | fc-authz-store §9.3 crash semantics                                                     |
| `fortunecookie_formal_hook.rs`                           | fc-conformance-formal public shape (standalone crate)                                   |
| `fortunecookie-formal-conformance` crate                 | cm-verification subsystem adapter + fc-authz-{request,store,cap}                        |
| `formal_level_1_conformance.rs` (admission)              | pre-built fc-admission-component wasm + fc_verify + fc_manifest + fc_issuer + fc_signer |
| `formal_subsystem_adapter.rs` (admission)                | fc-admission-component wasm + cm-verification::subsystems::fc_admission + fc_verify + fc_manifest |
| `fortunecookie_change_impact.rs` (mechanical enforcer)   | this doc + the CI workflow + every FC Rust test file (names) + every FC TLA+ base (names) |

## 3. Known gaps (observational-only wiring)

Two crates have TLA+ invariants defined but are not driven by Rust
conformance adapters today:

- **`fc-authz-manager`.** The manager-level entry points (`cancel`,
  `expire`, `submit_value` fan-out) are modeled by
  `FortuneCookieAuthzRequest.tla` + `FortuneCookieDependencies.tla`
  but exercised only through `fc-authz-store` directly in the FC
  conformance suite. A change to the manager that is purely
  additive and does not affect the store's observable semantics
  is not caught by this matrix; CI's path-based trigger is the
  catch-all.
- **`fc-revocation`.** The TLA+ Revocation module encodes the
  "future-decisions-blocking" gate; `fc-revocation` itself (fs
  store + poller) is not yet driven by a Rust conformance adapter.
  A follow-on arc would add one.

Both are explicitly scoped per the plan's §13 deferrals and
captured in the closure report's open-items table.

## 4. CI trigger-path superset

The current workflow at `.github/workflows/component-verification.yml`
uses a *path-based* trigger that re-runs the FC matrix on any edit to:

- `fortunecookie/runtime/crates/fc-authz-request/**`
- `fortunecookie/runtime/crates/fc-authz-store/**`
- `fortunecookie/runtime/crates/fc-authz-cap/**`
- `verification/**`

This is a deliberate superset of the per-crate map above: path-based
triggers never miss an impactful change. If false positives become a
problem, promote this document to a tool-consumable form (YAML
anchor + GitHub Actions matrix) rather than paring down the
trigger paths.

## 5. Who updates this document

- A new TLA+ spec: add a row to §1 and §2 before merging.
- A new conformance test crate: same.
- A production crate rename or deletion: update both tables, run
  `./verification/fortunecookie/tools/run-mutants.sh` to confirm
  no mutant drifted silently.

## 6. Mechanical enforcement

The mapping is machine-checked by
`crates/cm-verification/tests/fortunecookie_change_impact.rs`:

- `every_referenced_path_exists` — every path mentioned here
  must exist on disk. Rename or delete a path without updating
  this doc, and the test fails.
- `doc_names_every_fc_tla_spec` — every FC TLA+ base under
  `verification/fortunecookie/tla/` must appear in this doc. Add
  a spec without listing it, and the test fails.
- `doc_names_every_fc_rust_test_crate` — every FC integration
  test file inside `crates/cm-verification/tests/` must appear
  here. Add a test file without listing it, and the test fails.
- `ci_workflow_triggers_match_doc_crates` — every production
  crate the §1 column lists must also be a trigger path in the
  CI workflow. Add a crate without extending triggers, and the
  test fails.

Run as `cargo test -p cm-verification --test
fortunecookie_change_impact`.
