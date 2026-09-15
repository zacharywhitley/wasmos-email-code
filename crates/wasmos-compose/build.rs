//! Build-time compiler for adapter component blobs.
//!
//! Each `.wit` file under `wit/adapters/` declares a WIT world whose
//! imports and re-exports pin the resource identity of one or more
//! cross-import `use` pairs (e.g. `wasi:http/types@0.2.3` sharing its
//! `input-stream` type with `wasi:io/streams@0.2.3`).  This script
//! runs `wit_component::dummy_module` + `ComponentEncoder` on each
//! world to produce a component `.wasm` blob whose outer world
//! materializes the correct `alias outer …` type chain.  The blobs
//! ship into `OUT_DIR`; `src/adapter_blobs.rs` exposes them via
//! `include_bytes!`.
//!
//! The WIT dependency directory `wit/deps/` is a pinned copy of the
//! wasi:*@0.2.3 interfaces that ships with cognition-model-component.
//! Keeping it here means the crate builds without needing an external
//! `wit-deps` fetch step and the emitted blobs match the WIT surface
//! cognition consumers actually import.

use std::path::PathBuf;

use anyhow::{Context, Result};
use wit_component::{ComponentEncoder, StringEncoding};
use wit_parser::{LiftLowerAbi, ManglingAndAbi, Resolve};

#[path = "src/forwarding.rs"]
mod forwarding;

fn main() -> Result<()> {
    // Rerun triggers: this script emits ADAPTER blobs derived from the
    // wit/adapters worlds against the wit/deps types, and the encoder
    // gets bumped with wit-component.  We rerun whenever any input
    // changes.
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=wit");

    let crate_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").context("CARGO_MANIFEST_DIR")?);
    let adapters_dir = crate_dir.join("wit").join("adapters");
    let deps_dir = crate_dir.join("wit").join("deps");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").context("OUT_DIR")?);
    let blobs_out = out_dir.join("adapter_blobs");
    std::fs::create_dir_all(&blobs_out)
        .with_context(|| format!("create {}", blobs_out.display()))?;

    // Collect all `*.wit` files directly under `wit/adapters/` — each
    // one contributes one adapter world (its own `package` + `world`
    // declaration).  We iterate in sorted order so build output stays
    // deterministic across platforms.
    let mut wit_files: Vec<PathBuf> = std::fs::read_dir(&adapters_dir)
        .with_context(|| format!("read_dir {}", adapters_dir.display()))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map(|e| e == "wit").unwrap_or(false))
        .collect();
    wit_files.sort();

    for wit_path in &wit_files {
        let stem = wit_path
            .file_stem()
            .and_then(|s| s.to_str())
            .with_context(|| format!("bad stem {}", wit_path.display()))?
            .to_string();

        let bytes = compile_adapter(wit_path, &deps_dir)
            .with_context(|| format!("compiling adapter `{stem}`"))?;

        let out_path = blobs_out.join(format!("{stem}.wasm"));
        std::fs::write(&out_path, &bytes)
            .with_context(|| format!("write {}", out_path.display()))?;
        println!(
            "cargo:warning=adapter-synth: built `{stem}` ({} bytes) -> {}",
            bytes.len(),
            out_path.display()
        );
    }

    // Emit a small manifest listing the built blob file stems so
    // `src/adapter_blobs.rs` can `include_bytes!` them without
    // scanning at compile time.
    let manifest_path = out_dir.join("adapter_blobs.manifest");
    let manifest: String = wit_files
        .iter()
        .filter_map(|p| p.file_stem().and_then(|s| s.to_str()))
        .map(|s| format!("{s}\n"))
        .collect();
    std::fs::write(&manifest_path, manifest)
        .with_context(|| format!("write {}", manifest_path.display()))?;

    Ok(())
}

fn compile_adapter(wit_path: &std::path::Path, deps_dir: &std::path::Path) -> Result<Vec<u8>> {
    let mut resolve = Resolve::default();

    // `wit-parser` resolves `deps/` implicitly when `push_dir` is
    // called on the ROOT wit directory of a package.  Build a temp
    // workspace per adapter that mirrors this convention:
    //   <tmp>/adapter.wit
    //   <tmp>/deps/… (copied from wit/deps)
    // and push the workspace.  Copying is used instead of symlinking
    // for cross-platform predictability; the deps tree is tiny.
    let tmp = tempdir(&std::env::var("OUT_DIR").context("OUT_DIR")?)?;
    let tmp_root = tmp.as_path();
    let tmp_adapter = tmp_root.join("adapter.wit");
    std::fs::copy(wit_path, &tmp_adapter)
        .with_context(|| format!("copy {} -> {}", wit_path.display(), tmp_adapter.display()))?;
    if deps_dir.is_dir() {
        let tmp_deps = tmp_root.join("deps");
        copy_dir_all(deps_dir, &tmp_deps)
            .with_context(|| format!("copy deps {} -> {}", deps_dir.display(), tmp_deps.display()))?;
    }

    let (pkg_id, _) = resolve
        .push_dir(tmp_root)
        .with_context(|| format!("push_dir {}", tmp_root.display()))?;

    let world_id = resolve
        .select_world(&[pkg_id], None)
        .with_context(|| format!("select_world for {}", wit_path.display()))?;

    let mut module = forwarding::forwarding_module(
        &resolve,
        world_id,
        ManglingAndAbi::Legacy(LiftLowerAbi::Sync),
    );
    wit_component::embed_component_metadata(
        &mut module,
        &resolve,
        world_id,
        StringEncoding::UTF8,
    )
    .with_context(|| format!("embed metadata for {}", wit_path.display()))?;

    let mut encoder = ComponentEncoder::default().validate(true).module(&module)?;
    let bytes = encoder
        .encode()
        .with_context(|| format!("encode {}", wit_path.display()))?;
    Ok(bytes)
}

/// Recursively copies a directory tree.  Enough for `wit/deps` which
/// is a few dozen small files.
fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) -> Result<()> {
    std::fs::create_dir_all(dst).with_context(|| format!("create_dir_all {}", dst.display()))?;
    for entry in std::fs::read_dir(src).with_context(|| format!("read_dir {}", src.display()))? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let ft = entry.file_type()?;
        if ft.is_dir() {
            copy_dir_all(&src_path, &dst_path)?;
        } else if ft.is_file() {
            std::fs::copy(&src_path, &dst_path).with_context(|| {
                format!("copy {} -> {}", src_path.display(), dst_path.display())
            })?;
        }
    }
    Ok(())
}

/// A minimalist tempdir helper that avoids pulling `tempfile` as a
/// build-dependency for one call-site.  Each adapter compile lives in
/// its own subdirectory of `OUT_DIR`, so the directory is cleaned up
/// by cargo when it wipes `target/`.
struct BuildTempDir {
    path: PathBuf,
}
impl BuildTempDir {
    fn as_path(&self) -> &std::path::Path {
        &self.path
    }
}
impl Drop for BuildTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn tempdir(base: &str) -> Result<BuildTempDir> {
    // Use monotonic nanoseconds since UNIX epoch for uniqueness across
    // concurrent adapter compiles within a single build.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let path = PathBuf::from(base).join(format!("adapter-scratch-{pid}-{nanos}"));
    std::fs::create_dir_all(&path)
        .with_context(|| format!("create_dir_all {}", path.display()))?;
    Ok(BuildTempDir { path })
}
