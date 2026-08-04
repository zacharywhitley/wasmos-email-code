//! Multi-backend preopen wiring (Option A).
//!
//! Each [`Backend`] variant produces one wasi preopen at a chosen mount path.
//! An operator registers N backends via the CLI's repeatable `--preopen`
//! flag; each becomes a distinct preopened directory visible to the guest.
//!
//! # Materialization strategy per variant
//!
//! * [`Backend::Zerofs`]: the guest cdylib already EXPORTS
//!   `wasi:filesystem/preopens` (see `guest/wit/world.wit`), so registering
//!   this variant DOES NOT touch [`WasiCtxBuilder`]. It simply records the
//!   object-store the guest sees over its `object-store` WIT import; the
//!   preopen surface is served by the guest.
//!
//! * [`Backend::ReadOnlyObjectStore`]: turning a bare `ObjectStore` into a
//!   working `wasi:filesystem` preopen without spinning up a full LSM guest
//!   requires either (a) a native `impl wasi:filesystem` in Rust that
//!   dispatches to the wrapped store, or (b) a variant of the existing
//!   zerofs guest that treats writes as EROFS. Both are non-trivial and out
//!   of scope for this landing. The [`WriteTrappingObjectStore`] wrapper is
//!   in place and unit-tested, so the ObjectStore-layer half is done; the
//!   preopen materialization returns a diagnostic error in `register` with
//!   a TODO pointer.
//!
//! Adding a new variant (OPFS via a JS host, memory-only, http-directory-
//! listing) is additive here -- extend the enum + the `register` match.

use std::str::FromStr;
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use object_store::path::Path as OsPath;
use object_store::ObjectStore;
use wasmtime_wasi::WasiCtxBuilder;

use super::read_only::WriteTrappingObjectStore;

/// A named filesystem backend registerable as a wasi preopen.
///
/// Each [`Backend`] produces exactly one preopened directory (per call to
/// [`Backend::register`]) that the runtime adds to [`WasiCtxBuilder`] under
/// the chosen mount path. Zerofs is one implementation; ReadOnlyObjectStore
/// is another; more (OPFS via a JS host, memory-only, http-directory-listing)
/// can slot in as future variants without touching the host code that
/// registers them.
pub enum Backend {
    /// The existing zerofs LSM-over-object-store backend.
    Zerofs {
        object_store: Arc<dyn ObjectStore>,
    },

    /// Read-only mirror of an object_store prefix. Writes trap via
    /// [`WriteTrappingObjectStore`].
    ReadOnlyObjectStore {
        object_store: Arc<WriteTrappingObjectStore>,
        prefix: Option<OsPath>,
    },
}

impl Backend {
    /// Convenience constructor for the [`Backend::Zerofs`] variant.
    pub fn zerofs(object_store: Arc<dyn ObjectStore>) -> Self {
        Backend::Zerofs { object_store }
    }

    /// Convenience constructor for the [`Backend::ReadOnlyObjectStore`]
    /// variant. Wraps the raw store in [`WriteTrappingObjectStore`].
    pub fn read_only_object_store(inner: Arc<dyn ObjectStore>, prefix: Option<OsPath>) -> Self {
        Backend::ReadOnlyObjectStore {
            object_store: Arc::new(WriteTrappingObjectStore::new(inner)),
            prefix,
        }
    }

    /// Short human-readable tag for logging (e.g. `"zerofs"`, `"s3ro"`).
    pub fn kind_str(&self) -> &'static str {
        match self {
            Backend::Zerofs { .. } => "zerofs",
            Backend::ReadOnlyObjectStore { .. } => "s3ro",
        }
    }

    /// The underlying store this backend serves.
    ///
    /// Callers use this to wire the store into `HostState` for the `Zerofs`
    /// variant (whose guest export serves the wasi:filesystem preopen). For
    /// `ReadOnlyObjectStore`, returns the wrapper as a `dyn ObjectStore`.
    pub fn object_store(&self) -> Arc<dyn ObjectStore> {
        match self {
            Backend::Zerofs { object_store } => object_store.clone(),
            Backend::ReadOnlyObjectStore { object_store, .. } => object_store.clone(),
        }
    }

    /// Register this backend as a wasi preopen at `mount_path` on `builder`.
    ///
    /// See the module-level docs for the per-variant materialization
    /// strategy. In particular:
    ///
    /// * `Zerofs` is a no-op on `WasiCtxBuilder` -- the guest itself exports
    ///   `wasi:filesystem/preopens`, so the preopen surface is served
    ///   through the composed guest, not through wasmtime's WasiCtx.
    /// * `ReadOnlyObjectStore` currently returns an error: the
    ///   ObjectStore-layer half is done (see [`WriteTrappingObjectStore`])
    ///   but the wasi:filesystem preopen shim is deferred.
    pub fn register(&self, _builder: &mut WasiCtxBuilder, mount_path: &str) -> Result<()> {
        if mount_path.is_empty() {
            return Err(anyhow!("mount_path must be non-empty"));
        }
        match self {
            Backend::Zerofs { .. } => {
                // The zerofs guest cdylib exports `wasi:filesystem/preopens`
                // itself (see `guest/wit/world.wit`). "Registering" the
                // Zerofs preopen means wiring the object store into
                // HostState; the preopen surface is served by the guest.
                // Nothing to add to WasiCtxBuilder.
                Ok(())
            }
            Backend::ReadOnlyObjectStore { .. } => {
                // TODO(multi-backend): materialize as a wasi preopen.
                //
                // Options:
                //   (a) Ship a minimal native `impl wasi:filesystem` in Rust
                //       (a small linker-registered custom impl) that
                //       dispatches to the wrapped ObjectStore.
                //   (b) Extend the zerofs guest with a read-only mode marker
                //       that returns EROFS on every write op; register a
                //       second instance of that guest under the mount path.
                //
                // Neither is achievable in the scope of this landing. The
                // ObjectStore-layer read-only enforcement
                // (WriteTrappingObjectStore) is ready; this is the
                // remaining piece.
                Err(anyhow!(
                    "ReadOnlyObjectStore wasi preopen wiring pending (mount {mount_path:?}): \
                     needs either a native wasi:filesystem shim over ObjectStore or a \
                     read-only-mode variant of the zerofs guest. \
                     WriteTrappingObjectStore is already in place."
                ))
            }
        }
    }
}

/// The kind of backend a `--preopen` spec asks for. Each kind maps to
/// exactly one [`Backend`] variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreopenKind {
    /// `zerofs` -- LSM-over-object-store, read/write.
    Zerofs,
    /// `s3ro` -- read-only mirror of an ObjectStore URL. Writes trap.
    S3Ro,
}

impl PreopenKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            PreopenKind::Zerofs => "zerofs",
            PreopenKind::S3Ro => "s3ro",
        }
    }
}

impl FromStr for PreopenKind {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "zerofs" => Ok(PreopenKind::Zerofs),
            "s3ro" | "s3-ro" | "readonly" => Ok(PreopenKind::S3Ro),
            other => Err(format!(
                "unknown preopen kind {other:?} (known: zerofs, s3ro)"
            )),
        }
    }
}

/// A parsed `--preopen` CLI spec: `<kind>:<mount>:<uri>`.
///
/// * `<kind>` picks the backend variant ([`PreopenKind`]).
/// * `<mount>` is the wasi guest-visible mount path (e.g. `/mnt/z`).
/// * `<uri>` is an `object_store::parse_url`-compatible URL (memory://,
///   s3://bucket/prefix, file://, ...).
///
/// Colons in the URL are preserved (parsing uses `splitn(3, ':')`).
#[derive(Debug, Clone)]
pub struct PreopenSpec {
    pub kind: PreopenKind,
    pub mount: String,
    pub uri: String,
}

/// Parse a raw `<kind>:<mount>:<uri>` string. Exposed for `clap`'s
/// `value_parser`.
pub fn parse_preopen_spec(s: &str) -> std::result::Result<PreopenSpec, String> {
    let mut it = s.splitn(3, ':');
    let kind_str = it
        .next()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| "empty preopen spec".to_string())?;
    let mount = it
        .next()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| {
            format!(
                "preopen spec {s:?} missing <mount> segment (want <kind>:<mount>:<uri>)"
            )
        })?
        .to_string();
    let uri = it
        .next()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| {
            format!(
                "preopen spec {s:?} missing <uri> segment (want <kind>:<mount>:<uri>)"
            )
        })?
        .to_string();
    let kind = kind_str.parse::<PreopenKind>()?;
    Ok(PreopenSpec { kind, mount, uri })
}

impl FromStr for PreopenSpec {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        parse_preopen_spec(s)
    }
}

impl PreopenSpec {
    /// Materialize this spec into a [`Backend`] by parsing `uri` via
    /// [`object_store::parse_url`]. Returns the backend plus the human-
    /// readable label of the store (from `Display`) for logging.
    pub fn build(&self) -> Result<(Backend, String)> {
        let url = url::Url::parse(&self.uri)
            .with_context(|| format!("parsing preopen uri {:?}", self.uri))?;
        let (store, prefix) = object_store::parse_url(&url)
            .with_context(|| format!("object_store::parse_url({:?})", self.uri))?;
        let label = format!("{}", store);
        let store: Arc<dyn ObjectStore> = Arc::from(store);
        let prefix_opt = if prefix.as_ref().is_empty() {
            None
        } else {
            Some(prefix)
        };
        let backend = match self.kind {
            PreopenKind::Zerofs => Backend::zerofs(store),
            PreopenKind::S3Ro => Backend::read_only_object_store(store, prefix_opt),
        };
        Ok((backend, label))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use object_store::memory::InMemory;

    // ---- PreopenSpec parsing ---------------------------------------------

    #[test]
    fn parse_zerofs_memory_spec() {
        let spec: PreopenSpec = "zerofs:/mnt/z:memory:///".parse().unwrap();
        assert_eq!(spec.kind, PreopenKind::Zerofs);
        assert_eq!(spec.mount, "/mnt/z");
        assert_eq!(spec.uri, "memory:///");
    }

    #[test]
    fn parse_s3ro_spec_preserves_colons_in_uri() {
        let spec: PreopenSpec = "s3ro:/mnt/ro:s3://my-bucket/some/prefix".parse().unwrap();
        assert_eq!(spec.kind, PreopenKind::S3Ro);
        assert_eq!(spec.mount, "/mnt/ro");
        // Everything past the second ':' must survive verbatim.
        assert_eq!(spec.uri, "s3://my-bucket/some/prefix");
    }

    #[test]
    fn parse_rejects_missing_uri() {
        let e = "zerofs:/mnt/z".parse::<PreopenSpec>().unwrap_err();
        assert!(e.contains("missing <uri>"), "got {e:?}");
    }

    #[test]
    fn parse_rejects_missing_mount() {
        let e = "zerofs".parse::<PreopenSpec>().unwrap_err();
        assert!(e.contains("missing <mount>"), "got {e:?}");
    }

    #[test]
    fn parse_rejects_unknown_kind() {
        let e = "hopscotch:/mnt/h:memory:///".parse::<PreopenSpec>().unwrap_err();
        assert!(e.contains("unknown preopen kind"), "got {e:?}");
    }

    #[test]
    fn parse_accepts_kind_aliases() {
        assert_eq!(
            "s3-ro:/mnt/ro:memory:///"
                .parse::<PreopenSpec>()
                .unwrap()
                .kind,
            PreopenKind::S3Ro
        );
        assert_eq!(
            "readonly:/mnt/ro:memory:///"
                .parse::<PreopenSpec>()
                .unwrap()
                .kind,
            PreopenKind::S3Ro
        );
    }

    // ---- PreopenSpec::build ---------------------------------------------

    #[test]
    fn build_zerofs_from_memory_uri() {
        let spec: PreopenSpec = "zerofs:/mnt/z:memory:///".parse().unwrap();
        let (backend, label) = spec.build().expect("build zerofs backend");
        assert_eq!(backend.kind_str(), "zerofs");
        assert!(label.contains("InMemory"), "unexpected label {label:?}");
    }

    #[test]
    fn build_s3ro_wraps_in_write_trap() {
        let spec: PreopenSpec = "s3ro:/mnt/ro:memory:///".parse().unwrap();
        let (backend, label) = spec.build().expect("build s3ro backend");
        assert_eq!(backend.kind_str(), "s3ro");
        assert!(
            label.contains("InMemory"),
            "s3ro should still name the inner store: {label:?}"
        );
        // Prove the top-level store is our wrapper by confirming its Display
        // adds the wrapper prefix.
        let store = backend.object_store();
        let disp = format!("{store}");
        assert!(
            disp.contains("WriteTrappingObjectStore"),
            "top store should be the write-trap wrapper: {disp:?}"
        );
    }

    // ---- Backend::register ------------------------------------------------

    #[test]
    fn register_zerofs_is_noop_on_builder() {
        // We can't observe WasiCtxBuilder internals, but we can assert
        // that registration succeeds (the Zerofs variant is intentionally
        // a no-op here: its preopen is served by the guest export).
        let inner: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let backend = Backend::zerofs(inner);
        let mut b = WasiCtxBuilder::new();
        backend.register(&mut b, "/").expect("zerofs register");
    }

    #[test]
    fn register_readonly_returns_todo_error() {
        let inner: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let backend = Backend::read_only_object_store(inner, None);
        let mut b = WasiCtxBuilder::new();
        let e = backend
            .register(&mut b, "/mnt/ro")
            .expect_err("ReadOnlyObjectStore should return the TODO diagnostic");
        let msg = format!("{e}");
        assert!(msg.contains("pending"), "expected TODO diagnostic, got {msg}");
        assert!(
            msg.contains("WriteTrappingObjectStore"),
            "diagnostic should mention the wrapper landed"
        );
    }

    #[test]
    fn register_rejects_empty_mount_path() {
        let inner: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let backend = Backend::zerofs(inner);
        let mut b = WasiCtxBuilder::new();
        let e = backend.register(&mut b, "").unwrap_err();
        assert!(format!("{e}").contains("non-empty"));
    }
}
