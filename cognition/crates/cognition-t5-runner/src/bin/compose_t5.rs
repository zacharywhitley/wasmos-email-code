//! `cognition-t5-compose` — compose the T5 stack via
//! wasmos-compose. Writes a single
//! `text-generation.t5.composed.wasm` whose only remaining
//! imports are `wasi:*` + `host:onnx-runtime@0.1.0`.
//!
//! # Usage
//!
//! ```text
//! cognition-t5-compose \
//!     --t5-ort   dist/text-generation.t5.wasm \
//!     --tokenizer path/to/stringcheese_tokenizer_component_t5.wasm \
//!     --out      dist/text-generation.t5.composed.wasm
//! ```
//!
//! Default paths point at the artefacts the workspace's own
//! build scripts produce so a caller can omit every flag when
//! stringcheese is checked out at `../stringcheese` and its
//! T5 pack was built with:
//!
//! ```text
//! cd ../stringcheese/crates/stringcheese-tokenizer-component-t5
//! cargo component build --release --target wasm32-wasip1 \
//!     --features wit-component,parity-real-vocab
//! ```
//!
//! `cargo component build` (NOT plain `cargo build`) is required
//! — the stringcheese pack's exports only get encoded as a real
//! WIT component under cargo-component's post-build pass. Plain
//! `cargo build` produces a core module with an empty world and
//! wasmos-compose rejects it with `package "tokenizer" is not a
//! binary-encoded WebAssembly component`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};

use cognition_t5_runner::compose::compose_from_files;

const DEFAULT_T5_ORT: &str = "dist/text-generation.t5.wasm";
const DEFAULT_TOKENIZER: &str = "../stringcheese/crates/stringcheese-tokenizer-component-t5/target/wasm32-wasip1/release/stringcheese_tokenizer_component_t5.wasm";
const DEFAULT_OUT: &str = "dist/text-generation.t5.composed.wasm";

struct Args {
    t5_ort: PathBuf,
    tokenizer: PathBuf,
    out: PathBuf,
}

fn usage() -> &'static str {
    "cognition-t5-compose — compose T5 + stringcheese tokenizer via wasmos-compose\n\n\
     USAGE:\n  \
       cognition-t5-compose [--t5-ort PATH] [--tokenizer PATH] [--out PATH]\n\n\
     OPTIONAL:\n  \
       --t5-ort PATH      cognition-t5-component-ort.wasm\n                     \
                          (default: dist/text-generation.t5.wasm)\n  \
       --tokenizer PATH   stringcheese_tokenizer_component_t5.wasm\n                     \
                          (default: ../stringcheese/.../release/*.wasm)\n  \
       --out PATH         Composed output\n                     \
                          (default: dist/text-generation.t5.composed.wasm)\n  \
       -h, --help         Show this help.\n"
}

fn parse_args() -> Result<Args> {
    let mut t5_ort: PathBuf = DEFAULT_T5_ORT.into();
    let mut tokenizer: PathBuf = DEFAULT_TOKENIZER.into();
    let mut out: PathBuf = DEFAULT_OUT.into();
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        match k.as_str() {
            "--t5-ort" => {
                t5_ort = PathBuf::from(it.next().context("--t5-ort needs a value")?);
            }
            "--tokenizer" => {
                tokenizer = PathBuf::from(it.next().context("--tokenizer needs a value")?);
            }
            "--out" => {
                out = PathBuf::from(it.next().context("--out needs a value")?);
            }
            "-h" | "--help" => {
                print!("{}", usage());
                std::process::exit(0);
            }
            other => anyhow::bail!("unknown flag {other}\n{}", usage()),
        }
    }
    Ok(Args { t5_ort, tokenizer, out })
}

fn run(args: Args) -> Result<()> {
    for (label, p) in [("--t5-ort", &args.t5_ort), ("--tokenizer", &args.tokenizer)] {
        if !p.is_file() {
            anyhow::bail!("{label} does not exist: {}", p.display());
        }
    }

    eprintln!(
        "composing:\n  t5-ort    = {}\n  tokenizer = {}\n  → out     = {}",
        args.t5_ort.display(),
        args.tokenizer.display(),
        args.out.display()
    );

    let bytes = compose_from_files(&args.t5_ort, &args.tokenizer)
        .context("wasmos_compose::compose")?;

    if let Some(parent) = args.out.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create_dir_all({})", parent.display()))?;
    }
    std::fs::write(&args.out, &bytes)
        .with_context(|| format!("write {}", args.out.display()))?;

    eprintln!("wrote {} ({} bytes)", args.out.display(), bytes.len());
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e:#}");
            return ExitCode::from(2);
        }
    };
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("compose failed: {e:#}");
            ExitCode::FAILURE
        }
    }
}

// Small silence-the-warning guard — `Path` is only referenced
// via the imported helper in run().
#[allow(dead_code)]
fn _touch_path_type(_: &Path) {}
