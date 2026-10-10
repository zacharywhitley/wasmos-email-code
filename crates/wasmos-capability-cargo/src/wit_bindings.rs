//! Track E — generated bindings for `tegmentum:cargo@0.1.0`.
//!
//! Pulls the WIT package defined in `wit/cargo/build.wit` into the
//! Rust type system via `wit_bindgen::generate!`. The macro produces
//! Rust types that mirror the WIT records / variants / enums:
//!
//! - `Operation` — enum build | check | test
//! - `BuildRequest` — record { workspace, operation, release, target, features }
//! - `BuildResult` — record { job_id }
//! - `BuildError` — variant { Unauthorized, InvalidWorkspace, ... }
//!
//! A follow-on (track E-full) wires the generated host-side Build
//! trait to the existing `CargoCapability` so a WIT-driven consumer
//! can invoke the capability through component model bindings.

wit_bindgen::generate!({
    inline: r#"
        package tegmentum:cargo@0.1.0;

        interface build {
            enum operation {
                build,
                check,
                test,
            }
            record build-request {
                workspace: string,
                operation: operation,
                release: bool,
                target: option<string>,
                features: list<string>,
            }
            record build-result {
                job-id: string,
            }
            variant build-error {
                unauthorized,
                invalid-workspace,
                unsupported-toolchain,
                resource-exhausted,
                service-unavailable,
                internal-error(string),
            }
            submit: func(request: build-request) -> result<build-result, build-error>;
            cancel: func(job-id: string) -> result<_, build-error>;
        }

        world cargo-agent {
            import build;
        }
    "#,
    world: "cargo-agent",
    generate_all,
});

#[cfg(test)]
mod tests {
    use super::*;
    use tegmentum::cargo::build::{BuildError, BuildRequest, Operation};

    #[test]
    fn operation_variants_exist() {
        // Smoke test: the macro produced all three enum values.
        let _ = Operation::Build;
        let _ = Operation::Check;
        let _ = Operation::Test;
    }

    #[test]
    fn build_request_record_constructs() {
        let r = BuildRequest {
            workspace: "ws/foo".into(),
            operation: Operation::Build,
            release: true,
            target: Some("wasm32-wasip2".into()),
            features: vec!["alpha".into(), "beta".into()],
        };
        assert_eq!(r.workspace, "ws/foo");
        assert_eq!(r.features.len(), 2);
    }

    #[test]
    fn build_error_variants_cover_wit_definition() {
        let _ = BuildError::Unauthorized;
        let _ = BuildError::InvalidWorkspace;
        let _ = BuildError::UnsupportedToolchain;
        let _ = BuildError::ResourceExhausted;
        let _ = BuildError::ServiceUnavailable;
        let _ = BuildError::InternalError("x".into());
    }
}
