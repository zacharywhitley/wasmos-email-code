//! `build.rs` helper for consumer crates that emit their own `.wasm`
//! cdylib and want ADR-016 proxies baked in at build time (Path B in
//! `docs/wamr-proxy-auto-injection-scoping.md`).
//!
//! ## Consumer usage
//!
//! Add `wasmcm-wamr-proxy` to `[build-dependencies]` in the guest
//! crate's `Cargo.toml`:
//!
//! ```toml
//! [build-dependencies]
//! wasmcm-wamr-proxy = { workspace = true }
//! ```
//!
//! Then in `build.rs`:
//!
//! ```no_run
//! fn main() {
//!     // Only rewrite on wasm targets — the crate's regular
//!     // native/test builds don't want proxy injection.
//!     if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
//!         let out_dir = std::env::var_os("OUT_DIR").unwrap();
//!         // Consumer resolves the cdylib output path however they
//!         // prefer — a common shape is `$OUT_DIR/../../../my_crate.wasm`.
//!         // See `resolve_cdylib_from_out_dir` for a convenience.
//!         let wasm_path = wasmcm_wamr_proxy::build::resolve_cdylib_from_out_dir(
//!             std::path::Path::new(&out_dir),
//!             "my_crate",
//!         ).expect("locate cdylib");
//!         wasmcm_wamr_proxy::build::inject_into_cdylib(&wasm_path)
//!             .expect("inject ADR-016 proxies");
//!     }
//! }
//! ```
//!
//! The helper is idempotent: running it twice on the same file no-ops
//! the second time (the [`InjectError::ExportCollision`] arm short-
//! circuits when the proxies are already present).
//!
//! ## Why this crate is thin
//!
//! Split from `hosts/wamr-cm` at commit `a77088c` specifically so a
//! consumer's build.rs pulls only `wasm-encoder + wasmparser + thiserror`
//! — not `wamr-sys` (which drags cmake + WAMR C sources).
//!
//! [`InjectError::ExportCollision`]: crate::InjectError::ExportCollision

use std::io;
use std::path::{Path, PathBuf};

use crate::{inject_wamr_proxies, InjectError};

/// Errors from [`inject_into_cdylib`] and
/// [`resolve_cdylib_from_out_dir`].
#[derive(Debug, thiserror::Error)]
pub enum BuildInjectError {
    /// The wasm file couldn't be read or written.
    #[error("io error on {path}: {source}")]
    Io {
        /// Path the io error was against.
        path: PathBuf,
        /// Underlying io error.
        #[source]
        source: io::Error,
    },
    /// The injector itself rejected the input bytes.
    #[error("injector rejected {path}: {source}")]
    Inject {
        /// Path of the wasm file the injector rejected.
        path: PathBuf,
        /// Underlying injector error.
        #[source]
        source: InjectError,
    },
    /// `resolve_cdylib_from_out_dir` failed to locate the cdylib
    /// output in the parent-directory walk.
    #[error("cdylib `{name}.wasm` not found in ancestors of {out_dir}")]
    NotFound {
        /// Name searched for (without `.wasm` suffix).
        name: String,
        /// `$OUT_DIR` starting point of the search.
        out_dir: PathBuf,
    },
}

/// Read the wasm at `wasm_path`, run [`inject_wamr_proxies`], write
/// the result back over the same path.  Idempotent — if the proxies
/// are already present the injector returns
/// [`InjectError::ExportCollision`], which this helper interprets as
/// "already done" and returns `Ok(())`.
///
/// # Errors
///
/// - [`BuildInjectError::Io`] if the read or write fails.
/// - [`BuildInjectError::Inject`] if the injector rejects the input
///   for reasons OTHER than a proxy-already-present collision.
pub fn inject_into_cdylib(wasm_path: &Path) -> Result<(), BuildInjectError> {
    let bytes = std::fs::read(wasm_path).map_err(|source| BuildInjectError::Io {
        path: wasm_path.to_path_buf(),
        source,
    })?;
    let rewritten = match inject_wamr_proxies(&bytes) {
        Ok(v) => v,
        // Idempotency: a re-run over an already-injected file sees the
        // proxy exports and refuses.  Treat that as a success no-op so
        // build systems that re-run the build.rs (e.g. via cargo's
        // out-of-date detection) don't spuriously fail.
        Err(InjectError::ExportCollision(_)) => return Ok(()),
        Err(other) => {
            return Err(BuildInjectError::Inject {
                path: wasm_path.to_path_buf(),
                source: other,
            })
        }
    };
    std::fs::write(wasm_path, rewritten).map_err(|source| BuildInjectError::Io {
        path: wasm_path.to_path_buf(),
        source,
    })
}

/// Convenience: walk `out_dir`'s ancestor chain looking for the
/// cdylib output `<name>.wasm`.  Cargo places cdylib outputs at
/// `target/<target-triple>/<profile>/<name>.wasm`, and `$OUT_DIR` for
/// a build script lives at `target/<target-triple>/<profile>/build/
/// <crate>-<hash>/out` — three parent directories back from `$OUT_DIR`
/// lands on the profile directory that contains the cdylib.
///
/// Returns the resolved path if `<profile-dir>/<name>.wasm` exists;
/// otherwise walks up to five ancestors before giving up.
///
/// # Errors
///
/// - [`BuildInjectError::NotFound`] if no matching file is found in
///   the ancestor walk.
pub fn resolve_cdylib_from_out_dir(
    out_dir: &Path,
    name: &str,
) -> Result<PathBuf, BuildInjectError> {
    let filename = format!("{name}.wasm");
    // Try up to 5 ancestor levels — enough to cover cargo's normal
    // build layout without wandering into system dirs.
    let mut candidate = out_dir.to_path_buf();
    for _ in 0..5 {
        let Some(parent) = candidate.parent() else {
            break;
        };
        let probe = parent.join(&filename);
        if probe.exists() {
            return Ok(probe);
        }
        candidate = parent.to_path_buf();
    }
    Err(BuildInjectError::NotFound {
        name: name.to_string(),
        out_dir: out_dir.to_path_buf(),
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn write_tmp_wasm(name: &str, wat: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wasmcm-wamr-proxy-buildtest-{name}"));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("{name}.wasm"));
        let bytes = wat::parse_bytes(wat).unwrap().into_owned();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn inject_into_cdylib_writes_back_rewritten_bytes() {
        let path = write_tmp_wasm(
            "inj",
            br#"(module
              (func $answer (result i32) i32.const 42)
              (table (export "t") 1 funcref)
              (elem (i32.const 0) $answer))"#,
        );
        let before = std::fs::read(&path).unwrap();
        inject_into_cdylib(&path).expect("inject succeeds");
        let after = std::fs::read(&path).unwrap();

        assert_ne!(before, after, "file should be rewritten");
        // Verify proxies present in the rewrite.
        let out_str = after.iter().map(|b| *b as char).collect::<String>();
        assert!(
            out_str.contains("__wasmcm_proxy__table_grow__t"),
            "grow proxy export name should appear in rewritten bytes"
        );
    }

    #[test]
    fn inject_into_cdylib_is_idempotent() {
        let path = write_tmp_wasm(
            "idem",
            br#"(module
              (func $answer (result i32) i32.const 42)
              (table (export "t") 1 funcref)
              (elem (i32.const 0) $answer))"#,
        );
        inject_into_cdylib(&path).expect("first inject");
        let after_first = std::fs::read(&path).unwrap();
        inject_into_cdylib(&path).expect("second inject is a no-op");
        let after_second = std::fs::read(&path).unwrap();
        assert_eq!(
            after_first, after_second,
            "second inject should not rewrite the file"
        );
    }

    #[test]
    fn resolve_cdylib_from_out_dir_finds_sibling() {
        let base =
            std::env::temp_dir().join("wasmcm-wamr-proxy-resolvetest");
        let out_dir = base.join("target/debug/build/xxx/out");
        std::fs::create_dir_all(&out_dir).unwrap();
        let wasm = base.join("target/debug/myguest.wasm");
        std::fs::create_dir_all(wasm.parent().unwrap()).unwrap();
        std::fs::write(&wasm, b"\x00asm\x01\x00\x00\x00").unwrap();

        let resolved =
            resolve_cdylib_from_out_dir(&out_dir, "myguest").expect("find cdylib");
        assert_eq!(resolved, wasm);
    }
}
