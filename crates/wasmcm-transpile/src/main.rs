//! `wasmcm-transpile` CLI.
//!
//! Usage: `wasmcm-transpile <component.wasm> <out.wasm> --runtime-guest <path>`
//!
//! `--runtime-guest` defaults to
//! `target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm`
//! (relative to the current working directory), matching where a
//! workspace `cargo build -p wasmcm-runtime-guest --target
//! wasm32-unknown-unknown --release` lands the artifact.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let mut positional: Vec<PathBuf> = Vec::new();
    let mut runtime_guest: Option<PathBuf> = None;

    while let Some(a) = args.next() {
        match a.as_str() {
            "--runtime-guest" => {
                let Some(v) = args.next() else {
                    eprintln!("--runtime-guest requires a path argument");
                    return ExitCode::from(2);
                };
                runtime_guest = Some(PathBuf::from(v));
            }
            "-h" | "--help" => {
                print_usage();
                return ExitCode::SUCCESS;
            }
            _ => positional.push(PathBuf::from(a)),
        }
    }

    let [component_path, out_path] = if let [a, b] = positional.as_slice() {
        [a.clone(), b.clone()]
    } else {
        print_usage();
        return ExitCode::from(2);
    };

    let runtime_guest = runtime_guest.unwrap_or_else(|| {
        PathBuf::from("target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm")
    });

    let component_bytes = match fs::read(&component_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("could not read {}: {e}", component_path.display());
            return ExitCode::FAILURE;
        }
    };
    let runtime_guest_bytes = match fs::read(&runtime_guest) {
        Ok(b) => b,
        Err(e) => {
            eprintln!(
                "could not read runtime-guest {}: {e}\n(build it first: cargo build -p wasmcm-runtime-guest --target wasm32-unknown-unknown --release)",
                runtime_guest.display()
            );
            return ExitCode::FAILURE;
        }
    };

    let output = match wasmcm_transpile::transpile(&component_bytes, &runtime_guest_bytes) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("transpile failed: {e}");
            return ExitCode::FAILURE;
        }
    };

    if let Err(e) = fs::write(&out_path, &output.wasm) {
        eprintln!("could not write {}: {e}", out_path.display());
        return ExitCode::FAILURE;
    }

    eprintln!(
        "wrote {} bytes to {} (component embedded at ptr={}, len={})",
        output.wasm.len(),
        out_path.display(),
        output.component_ptr,
        output.component_len
    );
    ExitCode::SUCCESS
}

fn print_usage() {
    eprintln!(
        "usage: wasmcm-transpile <component.wasm> <out.wasm> [--runtime-guest <path>]\n"
    );
}
