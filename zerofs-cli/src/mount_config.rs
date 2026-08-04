//! Shared `--preopen` CLI wiring for `demo` / `bench` / `stdfs`.
//!
//! Each backend is turned into a live [`Backend`] via
//! [`PreopenSpec::build`]. When no `--preopen` is passed, we fall back to a
//! single [`Backend::Zerofs`] preopen at `/`, backed by the historical
//! [`ObjectStoreConfig::from_env()`] surface -- so existing invocations
//! (`ZEROFS_S3_BUCKET=... zerofs demo`) keep working unchanged.

use anyhow::{Context, Result};
use zerofs_host::{
    parse_preopen_spec, Backend, ObjectStoreConfig, PreopenSpec,
};

/// One resolved preopen: its spec, the materialized [`Backend`], and a short
/// backend-provided label for logging.
pub struct MountedBackend {
    pub spec: PreopenSpec,
    pub backend: Backend,
    pub store_label: String,
}

/// Resolve the CLI's repeated `--preopen` flags into a list of [`MountedBackend`]s.
///
/// If `raw_specs` is empty, falls back to a single Zerofs preopen at `/`
/// wired to `ObjectStoreConfig::from_env()` -- preserves the pre-multi-backend
/// invocation shape.
pub fn resolve(raw_specs: &[String]) -> Result<Vec<MountedBackend>> {
    if raw_specs.is_empty() {
        let (store, label) = ObjectStoreConfig::from_env().build()?;
        let spec = PreopenSpec {
            kind: zerofs_host::PreopenKind::Zerofs,
            mount: "/".to_string(),
            uri: "<from-env>".to_string(),
        };
        return Ok(vec![MountedBackend {
            spec,
            backend: Backend::zerofs(store),
            store_label: label,
        }]);
    }
    let mut out = Vec::with_capacity(raw_specs.len());
    for raw in raw_specs {
        let spec: PreopenSpec = parse_preopen_spec(raw)
            .map_err(|e| anyhow::anyhow!("{e}"))
            .with_context(|| format!("parsing --preopen {raw:?}"))?;
        let (backend, store_label) = spec
            .build()
            .with_context(|| format!("building backend for --preopen {raw:?}"))?;
        out.push(MountedBackend {
            spec,
            backend,
            store_label,
        });
    }
    Ok(out)
}

/// Pick the mount the subcommand should operate against. Chooses by
/// `--preopen-name` (matched against the spec's mount path) or defaults to
/// the first one. Errors if none are registered or the name doesn't match.
pub fn pick<'a>(
    mounts: &'a [MountedBackend],
    preopen_name: Option<&str>,
) -> Result<&'a MountedBackend> {
    if mounts.is_empty() {
        anyhow::bail!("no preopen backends registered");
    }
    let Some(name) = preopen_name else {
        return Ok(&mounts[0]);
    };
    mounts
        .iter()
        .find(|m| m.spec.mount == name)
        .ok_or_else(|| {
            let known: Vec<&str> = mounts.iter().map(|m| m.spec.mount.as_str()).collect();
            anyhow::anyhow!(
                "--preopen-name {name:?} did not match any registered mount (known: {known:?})"
            )
        })
}

/// True when any registered mount uses `s3ro` -- signals the caller to build
/// the linker via `zerofs_host::build_linker_with_ro_preopens` (which swaps
/// in the native read-only wasi:filesystem shim for those mounts) instead of
/// `zerofs_host::build_linker` (wasmtime-wasi's full stack).
pub fn has_ro_backend(mounts: &[MountedBackend]) -> bool {
    mounts
        .iter()
        .any(|m| m.spec.kind == zerofs_host::PreopenKind::S3Ro)
}

/// Push every `Backend::ReadOnlyObjectStore` mount into `state.ro_fs` so
/// `build_linker_with_ro_preopens`'s preopens handler can enumerate them.
/// Zerofs mounts are a no-op here (their preopen surface is served by the
/// guest export, not this registry).
pub fn register_all<O: zerofs_host::ObjectStoreObserver>(
    mounts: &[MountedBackend],
    state: &mut zerofs_host::HostState<O>,
) -> Result<()> {
    // The current `Backend::register` signature takes both a WasiCtxBuilder
    // and the ro_fs registry, but only the RO variant touches the registry
    // and neither variant touches the builder we pass here. We use a scratch
    // builder that gets dropped -- WasiCtx is already inside `state.wasi`.
    let mut scratch = wasmtime_wasi::WasiCtxBuilder::new();
    for m in mounts {
        m.backend
            .register(&mut scratch, &mut state.ro_fs, &m.spec.mount)
            .with_context(|| {
                format!("registering {} preopen at {:?}", m.spec.kind.as_str(), m.spec.mount)
            })?;
    }
    Ok(())
}

/// Log-friendly summary of every registered mount.
pub fn print_summary(prefix: &str, mounts: &[MountedBackend]) {
    for (i, m) in mounts.iter().enumerate() {
        println!(
            "{prefix} preopen[{i}] kind={} mount={:?} uri={:?} store={}",
            m.spec.kind.as_str(),
            m.spec.mount,
            m.spec.uri,
            m.store_label,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_empty_falls_back_to_zerofs_root() {
        // No env vars set -> ObjectStoreConfig::from_env picks InMemory.
        let mounts = resolve(&[]).expect("empty resolve should fall back");
        assert_eq!(mounts.len(), 1);
        assert_eq!(mounts[0].spec.mount, "/");
        assert_eq!(mounts[0].spec.kind.as_str(), "zerofs");
    }

    #[test]
    fn resolve_two_backends_yields_two_mounts() {
        // Integration-style: register two backends at distinct mount paths and
        // assert both come back materialized. This is the multi-preopen shape
        // the CLI exposes end-to-end.
        let raw = vec![
            "zerofs:/mnt/z:memory:///".to_string(),
            "s3ro:/mnt/ro:memory:///".to_string(),
        ];
        let mounts = resolve(&raw).expect("resolve both");
        assert_eq!(mounts.len(), 2);
        assert_eq!(mounts[0].spec.mount, "/mnt/z");
        assert_eq!(mounts[0].spec.kind.as_str(), "zerofs");
        assert_eq!(mounts[1].spec.mount, "/mnt/ro");
        assert_eq!(mounts[1].spec.kind.as_str(), "s3ro");
        // Both must expose a usable ObjectStore handle for the caller to
        // wire into HostState. The s3ro wrapper's Display marker is the
        // evidence we didn't unwrap it back to the raw InMemory.
        let ro_store = mounts[1].backend.object_store();
        let disp = format!("{ro_store}");
        assert!(
            disp.contains("WriteTrappingObjectStore"),
            "s3ro should surface via the write-trap wrapper: {disp:?}"
        );
    }

    #[test]
    fn pick_defaults_to_first_when_no_name() {
        let raw = vec![
            "zerofs:/mnt/a:memory:///".to_string(),
            "zerofs:/mnt/b:memory:///".to_string(),
        ];
        let mounts = resolve(&raw).unwrap();
        let picked = pick(&mounts, None).unwrap();
        assert_eq!(picked.spec.mount, "/mnt/a");
    }

    #[test]
    fn pick_by_name_selects_matching_mount() {
        let raw = vec![
            "zerofs:/mnt/a:memory:///".to_string(),
            "zerofs:/mnt/b:memory:///".to_string(),
        ];
        let mounts = resolve(&raw).unwrap();
        let picked = pick(&mounts, Some("/mnt/b")).unwrap();
        assert_eq!(picked.spec.mount, "/mnt/b");
    }

    #[test]
    fn pick_by_unknown_name_errors_with_helpful_message() {
        let raw = vec!["zerofs:/mnt/a:memory:///".to_string()];
        let mounts = resolve(&raw).unwrap();
        let e = match pick(&mounts, Some("/mnt/missing")) {
            Ok(_) => panic!("expected pick to fail on unknown mount name"),
            Err(e) => e,
        };
        let msg = format!("{e:#}");
        assert!(msg.contains("/mnt/missing"), "err msg = {msg}");
        assert!(msg.contains("/mnt/a"), "err msg should list known: {msg}");
    }

    #[test]
    fn resolve_reports_parse_errors_with_context() {
        let raw = vec!["bogus".to_string()];
        // Can't use `unwrap_err` because MountedBackend doesn't (and needn't)
        // impl Debug -- match instead.
        let e = match resolve(&raw) {
            Ok(_) => panic!("expected parse error on bogus spec"),
            Err(e) => e,
        };
        let msg = format!("{e:#}");
        assert!(msg.contains("bogus"), "err msg should quote input: {msg}");
    }
}
