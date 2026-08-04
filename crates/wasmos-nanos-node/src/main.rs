//! `wasmos-nanos-node` — the Nanos-loadable ELF for ADR-0019 Phase N1.
//!
//! Nanos treats the loaded ELF as a normal Linux binary. This entry
//! point:
//!
//! 1. Reads `WASMOS_*` env vars (see [`wasmos_nanos_node::config`]).
//! 2. Constructs the delivery-layer Composed source (FsCache +
//!    HttpSource) via `wasmos_delivery_boot`.
//! 3. Resolves the manifest closure end-to-end.
//! 4. Emits a JSON boot summary on stdout — the Nanos console shows
//!    it verbatim, so this is the primary operator-facing signal.
//!
//! Exit codes match `wasmos-boot`:
//!
//! - `0` — pipeline succeeded, JSON on stdout.
//! - `1` — expected error (bad env config, network failure, signature
//!   failure, resolve failure). Human-readable diagnostic on stderr.
//! - `2` — unexpected error (reserved; the current pipeline surfaces
//!   every error as `1`).
//!
//! Under Nanos the JSON stdout line is the last thing the operator
//! sees before the guest's next-phase behaviour (instantiation, service
//! wiring — all N1-follow-on work). Under a native `cargo run` the
//! same stdout goes to the terminal.

use std::process::ExitCode;

use wasmos_nanos_node::run::boot_from_env;

fn main() -> ExitCode {
    match boot_from_env() {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(msg) => {
            eprintln!("wasmos-nanos-node: {msg}");
            ExitCode::from(1)
        }
    }
}
