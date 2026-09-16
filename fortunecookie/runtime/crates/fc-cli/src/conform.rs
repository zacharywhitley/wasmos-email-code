//! Implementation of `fc conform`.
//!
//! Emits the reference runtime's machine-readable conformance
//! statement per FC-0012 §Conformance statement. The values here
//! reflect what the currently-shipping crates actually implement:
//!
//! * `target_specs` lists the RFCs whose parsers / structural checks
//!   are implemented in-tree at this crate revision.
//! * `wit_pins` names the WASI interfaces the runtime consumes.
//! * `capabilities.supported` reports the coarse capabilities the
//!   runtime advertises today.
//! * `modes` reports the runtime-lifecycle features supported.
//! * `algorithms.signature` lists the COSE algorithms `fc-signature`
//!   accepts.
//!
//! The output is TOML. Callers who want a machine-friendly path can
//! pipe it through `toml2json` or similar; integration tests decode it
//! with `toml` directly.

use std::io::Write;

use crate::ExitCode;

/// The literal conformance statement emitted by `fc conform`. Kept as
/// a `const &str` so tests can compare against it directly and so a
/// human editor knows exactly which byte moves when the statement
/// changes.
pub const CONFORMANCE_STATEMENT: &str = r#"runtime = "fortunecookie-reference"
runtime_version = "0.1.0"
target_specs = [
    "FC-0002",
    "FC-0003",
    "FC-0005",
    "FC-0006",
    "FC-0012",
    "FC-0014",
]

[wit_pins]
"wasi:clocks/wall-clock"      = "0.2.6"
"wasi:clocks/monotonic-clock" = "0.2.6"
"wasi:random/random"          = "0.2.6"
"wasi:filesystem/types"       = "0.2.6"
"wasi:http/types"             = "0.2.6"
"wasi:http/outgoing-handler"  = "0.2.6"

[capabilities.supported]
wasi_clocks     = true
wasi_random     = true
wasi_filesystem = false
wasi_http       = false
wasi_sockets    = false
fortunecookie_pkcs11 = false
fortunecookie_oidc   = false
fortunecookie_tpm    = false

[modes]
static_instantiation  = true
dynamic_acquisition   = false
deterministic         = false
offline_registry      = true

[algorithms]
signature = ["EdDSA", "ES256", "ES384", "PS256"]
"#;

/// Run `fc conform`. Writes the statement to `stdout` and returns
/// [`ExitCode::Allow`]. Any IO failure surfaces on stderr and lands at
/// [`ExitCode::Framing`].
pub fn run(stdout: &mut dyn Write, stderr: &mut dyn Write) -> ExitCode {
    match stdout.write_all(CONFORMANCE_STATEMENT.as_bytes()) {
        Ok(()) => ExitCode::Allow,
        Err(e) => {
            let _ = writeln!(stderr, "fc conform: writing statement failed: {e}");
            ExitCode::Framing
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statement_declares_reference_runtime() {
        assert!(CONFORMANCE_STATEMENT.contains(r#"runtime = "fortunecookie-reference""#));
    }

    #[test]
    fn statement_lists_the_shipping_algorithms() {
        // fc-signature accepts EdDSA, ES256, ES384, PS256.
        for alg in ["EdDSA", "ES256", "ES384", "PS256"] {
            assert!(
                CONFORMANCE_STATEMENT.contains(&format!("\"{alg}\"")),
                "algorithm {alg} missing from conformance statement",
            );
        }
    }

    #[test]
    fn conform_writes_statement_to_stdout() {
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        let code = run(&mut out, &mut err);
        assert_eq!(code, ExitCode::Allow);
        assert_eq!(out.as_slice(), CONFORMANCE_STATEMENT.as_bytes());
        assert!(err.is_empty());
    }
}
