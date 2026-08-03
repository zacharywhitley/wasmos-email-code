//! wasm32-wasip2 smoke guest for `wasmos-audit-provider`.
//!
//! Drives one initialization + 3 audit-event round-trip against a
//! real `wasmos:audit@0.1.0/audit` implementation (the composed
//! `wasmos-audit-provider` component) which itself forwards to a
//! real `secure-log:log@0.1.0/log` backend. Composition wire-up
//! lives in `docs/design/audit-e2e-wasm-harness.md` and the
//! sibling `../README.md`.
//!
//! Returns `Ok("audit ok: 3 events sealed")` on success so the native
//! host `#[test]` can assert on the exact prefix; on failure returns
//! the failing step + the underlying error via `Err(...)`.
//!
//! # Why we call `secure-log:log/log.open` here
//!
//! `wasmos-audit-provider` deliberately does NOT call
//! `secure-log:log/log.open` (see the crate's module docs) — a real
//! deployment has the outer runtime open the store at boot before
//! any wasm-guest is instantiated. The smoke collapses that step
//! into the guest itself so the whole round-trip can be driven
//! through a single `smoke.run()` call from the wasmtime host.
//! Both `wasmos:audit/audit` and `secure-log:log/log` are declared
//! as imports on the smoke world; `wac plug` satisfies both with
//! the composed provider + secure-log stack.
//!
//! # Why everything lives under `#[cfg(target_family = "wasm")]`
//!
//! The crate is a `cdylib` whose sole output is the wasm32 component.
//! On native (`cargo check --manifest-path <this>/Cargo.toml`) the
//! `wit_bindgen::generate!` macro would still expand — but the WIT
//! world we declare exports a function whose signature only makes
//! sense in the wasm-guest ABI. Gating the whole implementation
//! surface produces a native cdylib that compiles cleanly and does
//! nothing, mirroring the pattern in
//! `tests/e2e-wasm32/guest/src/lib.rs` and
//! `crates/wasmos-audit-provider/src/lib.rs`.

#![deny(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

// Native no-op — see the module-level rustdoc.
#[cfg(not(target_family = "wasm"))]
mod component {}

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        path: "wit",
        world: "smoke-world",
        generate_all,
    });

    use exports::wasmos::audit_e2e_wasm_guest::smoke::Guest as SmokeGuest;
    use secure_log::log::log as sl_log;
    use wasmos::audit::audit as audit_wit;
    use wasmos::audit::types::{Event as WitEvent, Field as WitField, Outcome as WitOutcome};

    /// Fallback log-file path when the guest is instantiated without
    /// `WASMOS_AUDIT_LOG_PATH` in the environment. The wasmtime host
    /// driver in `../host/tests/smoke.rs` always sets the env var
    /// (points at a per-test tempdir) — the fallback exists so a
    /// manual `wasmtime run` invocation for hand-debugging still
    /// picks a well-known path rather than trapping on an empty
    /// `open("")` config (the secure-log-file store rejects empty
    /// config with "file store: init config is empty; pass a log
    /// file path").
    const DEFAULT_LOG_PATH: &str = "/scratch/audit.log";

    /// Env var the wasmtime host sets to steer the secure-log
    /// backend's file at a per-test tempdir. Kept in sync with
    /// `wasmos_audit_e2e_wasm_host::LOG_PATH_ENV`.
    const LOG_PATH_ENV: &str = "WASMOS_AUDIT_LOG_PATH";

    struct Component;

    impl SmokeGuest for Component {
        fn run() -> Result<String, String> {
            // 1. Initialize the secure-log backend. Uses env var so
            //    the wasmtime host can hand-pick a per-test tempdir
            //    without recompiling the guest.
            let path = std::env::var(LOG_PATH_ENV)
                .unwrap_or_else(|_| DEFAULT_LOG_PATH.to_string());
            sl_log::open(&path)
                .map_err(|e| format!("open ({}): {}", path, e))?;

            // 2. Emit 3 audit events covering the three outcome
            //    arms (success / failure / denied) so the smoke
            //    exercises the ADR-0016 default severity mapping
            //    end-to-end (success→info, failure→error,
            //    denied→warning).
            audit_wit::append(&job_create_success());
            audit_wit::append(&grant_create_failure());
            audit_wit::append(&kv_delete_denied());

            Ok("audit ok: 3 events sealed".to_string())
        }
    }

    export!(Component);

    // ---------------------------------------------------------------
    // Test fixture events. Structural shape is what a real caller
    // would emit — dotted `kind`, imperative `action`, application-
    // level `subject`/`resource`, plus a couple of structured fields.
    // ---------------------------------------------------------------

    fn job_create_success() -> WitEvent {
        WitEvent {
            kind: "chronos.job.create".into(),
            action: "create-scheduled-job".into(),
            outcome: WitOutcome::Success,
            subject: Some("user:alice".into()),
            resource: Some("job:daily-report".into()),
            fields: vec![
                WitField {
                    key: "namespace".into(),
                    value: "reporting".into(),
                },
                WitField {
                    key: "schedule".into(),
                    value: "0 8 * * *".into(),
                },
            ],
        }
    }

    fn grant_create_failure() -> WitEvent {
        WitEvent {
            kind: "capability-authority.grant.create".into(),
            action: "issue-scoped-grant".into(),
            outcome: WitOutcome::Failure,
            subject: Some("service:onboarding".into()),
            resource: Some("capability:kv/read@1.0.0".into()),
            fields: vec![WitField {
                key: "reason".into(),
                value: "downstream-store-timeout".into(),
            }],
        }
    }

    fn kv_delete_denied() -> WitEvent {
        WitEvent {
            kind: "kv.key.delete".into(),
            action: "drop-key".into(),
            outcome: WitOutcome::Denied,
            subject: Some("user:bob".into()),
            resource: Some("kv:tenant/production/config".into()),
            fields: vec![WitField {
                key: "policy".into(),
                value: "production-key-immutable".into(),
            }],
        }
    }
}
