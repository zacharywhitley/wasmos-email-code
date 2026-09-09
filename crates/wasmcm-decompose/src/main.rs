//! `wasmcm-decompose` — extract every core module from a component
//! and emit a manifest.
//!
//! ```text
//! wasmcm-decompose <component.wasm> --out <dir> [--compress <algo>]
//! ```
//!
//! Writes:
//!
//!   * `<dir>/component-stripped.wasmbin`
//!   * `<dir>/manifest.json`
//!   * `<dir>/core-modules/<hash>.wasm` (CompiledWasm rule, one per unique embedded module)
//!   * `<dir>/core-modules/<hash>.wasmbin` (Data rule, byte-identical mirror)
//!
//! With `--compress brotli` (the default) or `--compress gzip`,
//! ALSO writes:
//!
//!   * `<dir>/component-stripped.wasmbin.<ext>`
//!   * `<dir>/core-modules/<hash>.wasmbin.<ext>`
//!
//! where `<ext>` is `br` or `gz`. `--compress none` disables the
//! v3 compressed sidecars (the manifest is still v3-shaped).
//!
//! See the library crate doc-comment for the motivation.

use std::path::PathBuf;
use std::process::ExitCode;

use wasmcm_decompose::Compression;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::from(1)
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    // Very small hand-rolled arg parser. Flags:
    //   --out=<dir> / --out <dir>
    //   --compress=<algo> / --compress <algo>  (brotli | gzip | none)
    // plus a positional path. No clap dep to keep the toolchain small.
    let mut out_dir: Option<PathBuf> = None;
    let mut positional: Option<PathBuf> = None;
    // Default: brotli. The best-compression choice we can serve;
    // callers with an older workerd or a bundler quirk pick
    // `--compress gzip` (or `none`) explicitly.
    let mut compression = Compression::Brotli;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if let Some(v) = a.strip_prefix("--out=") {
            out_dir = Some(PathBuf::from(v));
            i += 1;
        } else if a == "--out" {
            let next = args
                .get(i + 1)
                .ok_or_else(|| "--out requires a directory argument".to_string())?;
            out_dir = Some(PathBuf::from(next));
            i += 2;
        } else if let Some(v) = a.strip_prefix("--compress=") {
            compression = Compression::from_flag(v).ok_or_else(|| {
                format!("--compress: unknown algorithm '{v}'; expected brotli, gzip, or none")
            })?;
            i += 1;
        } else if a == "--compress" {
            let next = args.get(i + 1).ok_or_else(|| {
                "--compress requires an argument (brotli, gzip, or none)".to_string()
            })?;
            compression = Compression::from_flag(next).ok_or_else(|| {
                format!("--compress: unknown algorithm '{next}'; expected brotli, gzip, or none")
            })?;
            i += 2;
        } else if a == "--help" || a == "-h" {
            eprintln!("{}", usage());
            return Ok(());
        } else if a.starts_with("--") {
            return Err(format!("unknown flag: {a}"));
        } else {
            if positional.is_some() {
                return Err("expected exactly one <component.wasm> path".into());
            }
            positional = Some(PathBuf::from(a));
            i += 1;
        }
    }
    let input = positional.ok_or_else(|| usage().to_string())?;
    let out_dir = out_dir.unwrap_or_else(|| PathBuf::from("./decomposed"));

    let bytes = std::fs::read(&input).map_err(|e| format!("read {}: {e}", input.display()))?;
    let decomposed = wasmcm_decompose::decompose(&bytes).map_err(|e| e.to_string())?;
    let manifest = wasmcm_decompose::write_decomposed_with_compression(
        &decomposed,
        &bytes,
        &out_dir,
        compression,
    )
    .map_err(|e| e.to_string())?;

    // Re-read the stripped file to report its actual byte size —
    // that's the meaningful number for anyone deciding whether to
    // inline it into their bundle vs fetch at boot.
    let stripped_path = out_dir.join("component-stripped.wasmbin");
    let stripped_size = std::fs::metadata(&stripped_path).map_or(0, |m| m.len());
    let stripped_size_usize = usize::try_from(stripped_size).unwrap_or(usize::MAX);
    let removed_bytes = bytes.len().saturating_sub(stripped_size_usize);
    println!(
        "Wrote {}/component-stripped.wasmbin ({} B; input was {} B, {} B of module bytes moved to sidecars, manifest schema v{})",
        out_dir.display(),
        stripped_size,
        bytes.len(),
        removed_bytes,
        manifest.version,
    );
    if let Some(comp_size) = manifest.stripped_compressed_size {
        // Reporting the compression name alongside the size makes it
        // easy to eyeball whether the ratio matches expectations.
        let algo = manifest.compression.as_deref().unwrap_or("?");
        println!(
            "Wrote {}/component-stripped.wasmbin.{} ({} B; {} codec)",
            out_dir.display(),
            match compression {
                Compression::None => "",
                Compression::Brotli => "br",
                Compression::Gzip => "gz",
            },
            comp_size,
            algo,
        );
    }
    println!(
        "Wrote {}/manifest.json ({} unique core module{})",
        out_dir.display(),
        manifest.core_modules.len(),
        if manifest.core_modules.len() == 1 {
            ""
        } else {
            "s"
        },
    );
    for m in &manifest.core_modules {
        // Print raw size + compressed size (if any). The compressed
        // column is what a Cloudflare Workers script-size budget
        // check cares about; the raw column matters when the host
        // consumes the uncompressed `.wasm` via CompiledWasm.
        let compressed_note = match (m.compressed_bytes_size, manifest.compression.as_deref()) {
            (Some(sz), Some(algo)) => format!(", {sz} B {algo}"),
            _ => String::new(),
        };
        println!(
            "  {}  {} B{}  ({})",
            &m.hash[..16],
            m.size,
            compressed_note,
            m.path,
        );
    }
    Ok(())
}

fn usage() -> &'static str {
    "usage: wasmcm-decompose <component.wasm> [--out <dir>] [--compress <algo>]\n\
     \n\
     Decomposes a component into per-core-module sidecar .wasm files plus\n\
     a manifest.json mapping SHA-256 hashes to paths. Enables hosts that\n\
     forbid dynamic Wasm compilation (Cloudflare Workers, etc.) to\n\
     pre-compile every embedded core module at build time.\n\
     \n\
     --compress <algo>   brotli | gzip | none (default: brotli). Emits\n\
                         compressed `.wasmbin.br` / `.wasmbin.gz`\n\
                         sidecars alongside the raw bytes so\n\
                         script-size-constrained hosts can inline the\n\
                         smaller form. The `.wasm` sidecar is never\n\
                         compressed (bundlers need raw wasm to\n\
                         build-time-compile a WebAssembly.Module)."
}
