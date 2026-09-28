//! Additional integration-level coverage for the routing predicates.
//!
//! The live end-to-end case (`end_to_end_smoke_two_backends`) composes the
//! mux with two adapter-wrapped wasi:filesystem backends and drives the
//! composed component's aggregated `wasi:filesystem` export from wasmtime.
//! It skips cleanly if the pre-built fixture (`tests/fixtures/composed.wasm`)
//! isn't present -- see `tests/fixtures/README.md` for how to build it. That
//! keeps `cargo test -p fs-mux` green on a bare checkout while still turning
//! into a real end-to-end assertion once the fixture is available.

use fs_mux::{prefix_preopen, ProviderTag};

#[test]
fn preopen_prefix_is_mount_prefix_when_backend_root() {
    // The most common shape: a backend advertises a single "/" preopen
    // (as ZeroFS's guest does today). The mux should surface that as
    // "/a" or "/b" so std::fs picks the mount point cleanly.
    assert_eq!(prefix_preopen(ProviderTag::A, "/"), "/a");
    assert_eq!(prefix_preopen(ProviderTag::B, "/"), "/b");
}

#[test]
fn preopen_prefix_is_stable_under_iteration() {
    // Idempotence: repeated calls should not accumulate segments.
    let one = prefix_preopen(ProviderTag::A, "/data");
    let two = prefix_preopen(ProviderTag::A, "/data");
    assert_eq!(one, two);
    assert_eq!(one, "/a/data");
}

// ---------------------------------------------------------------------------
// End-to-end smoke: composed graph drives real wasmtime.
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
mod e2e {
    use std::path::PathBuf;

    use anyhow::Result;
    use wasmtime::error::Context;
    use wasmtime::component::{Linker, ResourceAny, Val};
    use wasmtime::{Config, Engine, Store};
    use wasmtime_wasi::{
        DirPerms, FilePerms, ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView,
    };

    /// Store state for wasmtime -- only wasi ctx + resource table. The
    /// composed component's other imports (`mux:fs/backend-types`) are
    /// pure type interfaces with no functions, so no per-store fields are
    /// needed for them.
    pub struct HostState {
        pub wasi: WasiCtx,
        pub table: ResourceTable,
    }

    impl WasiView for HostState {
        fn ctx(&mut self) -> WasiCtxView<'_> {
            WasiCtxView {
                ctx: &mut self.wasi,
                table: &mut self.table,
            }
        }
    }

    pub fn fixture_path() -> PathBuf {
        // Relative to the fs-mux crate; CARGO_MANIFEST_DIR is set by cargo
        // during test compilation.
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("composed.wasm")
    }

    /// Build a wasmtime engine + linker with wasmtime-wasi wired in and a
    /// single preopened temp dir (mounted at guest path "/"). Both backend
    /// adapters share this one wasi:filesystem import; the mux mounts them
    /// as "/a" and "/b" through its aggregation.
    pub fn build_env(temp_dir: &std::path::Path) -> Result<(Engine, Linker<HostState>, Store<HostState>)> {
        // wasmtime 47 always-supports async; the Config knob is a no-op.
        let config = Config::new();
        let engine = Engine::new(&config)?;

        let mut linker: Linker<HostState> = Linker::new(&engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker)
            .context("adding wasi to linker")?;

        let wasi = WasiCtxBuilder::new()
            .preopened_dir(temp_dir, "/", DirPerms::all(), FilePerms::all())?
            .build();
        let state = HostState {
            wasi,
            table: ResourceTable::new(),
        };
        let store = Store::new(&engine, state);
        Ok((engine, linker, store))
    }

    /// Look up an interface instance on the component and return its
    /// exported func index by name. Returns `None` if either the interface
    /// or the func isn't present -- lets the test skip cleanly on a
    /// mis-shaped fixture rather than trap.
    pub async fn call_get_directories(
        store: &mut Store<HostState>,
        instance: &wasmtime::component::Instance,
    ) -> Result<Vec<(ResourceAny, String)>> {
        // wasi:filesystem/preopens@0.2.12 -> get-directories
        let preopens_export = instance
            .get_export_index(&mut *store, None, "wasi:filesystem/preopens@0.2.12")
            .context("composed component is missing wasi:filesystem/preopens export")?;
        let get_dirs_export = instance
            .get_export_index(&mut *store, Some(&preopens_export), "get-directories")
            .context("preopens instance is missing get-directories")?;
        let get_dirs = instance
            .get_func(&mut *store, get_dirs_export)
            .context("get-directories is not a function export")?;

        let mut results = [Val::Bool(false)];
        get_dirs.call_async(&mut *store, &[], &mut results).await?;

        let list = match &results[0] {
            Val::List(v) => v.clone(),
            other => anyhow::bail!("get-directories returned non-list: {other:?}"),
        };

        let mut out = Vec::new();
        for entry in list {
            match entry {
                Val::Tuple(fields) if fields.len() == 2 => {
                    let handle = match &fields[0] {
                        Val::Resource(r) => r.clone(),
                        other => anyhow::bail!("preopen[0] not a resource: {other:?}"),
                    };
                    let path = match &fields[1] {
                        Val::String(s) => s.clone(),
                        other => anyhow::bail!("preopen[1] not a string: {other:?}"),
                    };
                    out.push((handle, path));
                }
                other => anyhow::bail!("preopen entry not a tuple: {other:?}"),
            }
        }
        Ok(out)
    }

    /// Drive the composed component's `rename-at` with a "new_descriptor"
    /// borrowed from a DIFFERENT backend, asserting the mux short-circuits
    /// with `error-code::cross-device` (variant tag 34 in the wasi:filesystem
    /// error-code enum). Returns `Ok(true)` iff cross-device was returned.
    ///
    /// This is the routing-tag test: descriptors from adapter-A and
    /// adapter-B are distinct Rust types on the mux side, so the mux MUST
    /// reject the mixed pair without ever touching either backend.
    pub async fn expect_cross_device_rename(
        store: &mut Store<HostState>,
        instance: &wasmtime::component::Instance,
        src: &ResourceAny,
        dst: &ResourceAny,
    ) -> Result<bool> {
        let types_export = instance
            .get_export_index(&mut *store, None, "wasi:filesystem/types@0.2.12")
            .context("composed component missing wasi:filesystem/types export")?;
        let rename_at_export = instance
            .get_export_index(&mut *store, Some(&types_export), "[method]descriptor.rename-at")
            .context("descriptor.rename-at not exported")?;
        let rename_at = instance
            .get_func(&mut *store, rename_at_export)
            .context("descriptor.rename-at is not a function export")?;

        // rename-at(self, old-path, new-descriptor, new-path) -> result<_, error-code>
        let args = [
            Val::Resource(src.clone()),
            Val::String("does-not-exist".to_string()),
            Val::Resource(dst.clone()),
            Val::String("also-not-exist".to_string()),
        ];
        let mut results = [Val::Bool(false)];
        rename_at
            .call_async(&mut *store, &args, &mut results)
            .await?;

        // result<_, error-code> comes back as Val::Result(Err(Some(Val::Enum("cross-device"))))
        Ok(matches!(&results[0],
            Val::Result(Err(Some(inner))) if matches!(inner.as_ref(),
                Val::Enum(name) if name == "cross-device")))
    }

    /// Open a file under `base` via the mux's exported wasi:filesystem/types
    /// and return the resulting descriptor. Exercises the open-at routing
    /// path (mux -> adapter -> host wasi:filesystem) without touching
    /// streams -- driving `read-via-stream`'s host-owned stream from the
    /// raw wasmtime Val API needs wasi:io/streams host-side scaffolding
    /// we haven't wired here; see TODO below.
    ///
    /// TODO: extend to `read-via-stream` + `input-stream.blocking-read`
    /// once we wire wasmtime-wasi's host-side stream-method dispatch
    /// (or add a small wasmtime bindgen! for wasi:io/streams). Getting
    /// this far still validates: routing tag, path-plumbing, descriptor
    /// resource creation, and open-flags/descriptor-flags conversion.
    pub async fn open_under(
        store: &mut Store<HostState>,
        instance: &wasmtime::component::Instance,
        base: &ResourceAny,
        path: &str,
    ) -> Result<ResourceAny> {
        let types_export = instance
            .get_export_index(&mut *store, None, "wasi:filesystem/types@0.2.12")
            .context("wasi:filesystem/types export missing")?;
        let open_at_export = instance
            .get_export_index(&mut *store, Some(&types_export), "[method]descriptor.open-at")
            .context("descriptor.open-at not exported")?;
        let open_at = instance.get_func(&mut *store, open_at_export).unwrap();

        // open-at(self, path-flags=0, path, open-flags=0, %flags={read}).
        // wasi:filesystem/types names each flag by its WIT identifier;
        // the Val::Flags list contains the enabled names.
        let args = [
            Val::Resource(base.clone()),
            Val::Flags(vec![]),
            Val::String(path.to_string()),
            Val::Flags(vec![]),
            Val::Flags(vec!["read".to_string()]),
        ];
        let mut open_res = [Val::Bool(false)];
        open_at
            .call_async(&mut *store, &args, &mut open_res)
            .await?;
        match &open_res[0] {
            Val::Result(Ok(Some(inner))) => match inner.as_ref() {
                Val::Resource(r) => Ok(r.clone()),
                other => anyhow::bail!("open-at returned non-resource ok payload: {other:?}"),
            },
            Val::Result(Err(e)) => anyhow::bail!("open-at failed: {e:?}"),
            other => anyhow::bail!("open-at returned unexpected: {other:?}"),
        }
    }
}

#[test]
fn end_to_end_smoke_two_backends() {
    // Skip-if-missing: keeps `cargo test -p fs-mux` green on a fresh
    // checkout. Presence of the fixture means the operator ran the
    // `compose-test.wac` recipe (see tests/fixtures/README.md); once
    // present, the test asserts hard.
    let fixture = e2e::fixture_path();
    if !fixture.exists() {
        eprintln!(
            "SKIP end_to_end_smoke_two_backends: {} not built. See tests/fixtures/README.md.",
            fixture.display()
        );
        return;
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");

    rt.block_on(async {
        let tmp = tempdir_within_target();
        std::fs::create_dir_all(&tmp).unwrap();
        // Seed a file so open-at has something to find under both mounts.
        std::fs::write(tmp.join("hello.txt"), b"hello from backend").unwrap();

        let (_engine, linker, mut store) = e2e::build_env(&tmp).expect("wasmtime env");
        let component = wasmtime::component::Component::from_file(store.engine(), &fixture)
            .expect("load composed.wasm");
        let instance = linker
            .instantiate_async(&mut store, &component)
            .await
            .expect("instantiate composed graph");

        // --- Assertion 1: both /a and /b appear in the aggregated preopens.
        let preopens = e2e::call_get_directories(&mut store, &instance)
            .await
            .expect("get-directories");
        let paths: Vec<String> = preopens.iter().map(|(_, p)| p.clone()).collect();
        eprintln!("aggregated preopens: {paths:?}");

        let a_pre: Vec<_> = preopens
            .iter()
            .filter(|(_, p)| p.starts_with("/a"))
            .collect();
        let b_pre: Vec<_> = preopens
            .iter()
            .filter(|(_, p)| p.starts_with("/b"))
            .collect();
        assert!(
            !a_pre.is_empty(),
            "expected at least one /a-prefixed preopen; got {paths:?}"
        );
        assert!(
            !b_pre.is_empty(),
            "expected at least one /b-prefixed preopen; got {paths:?}"
        );

        // --- Assertion 2: `open-at` on /a's descriptor returns a fresh
        //     descriptor, proving the path plumbing (mux -> adapter ->
        //     host wasi:filesystem) end to end. Full read-via-stream
        //     coverage lives behind a TODO in e2e::open_under -- see
        //     tests/fixtures/README.md.
        let a_dir = a_pre[0].0.clone();
        let hello_fd = e2e::open_under(&mut store, &instance, &a_dir, "hello.txt")
            .await
            .expect("open hello.txt through /a");
        // Drop the fresh descriptor; wasmtime routes the drop back through
        // the mux and adapter to the underlying wasi:filesystem descriptor.
        hello_fd
            .resource_drop_async(&mut store)
            .await
            .expect("drop opened descriptor");

        // --- Assertion 3: cross-backend rename returns cross-device.
        // Take one descriptor from each backend; the mux MUST short-circuit
        // to error-code::cross-device without dispatching to either backend.
        let src = a_pre[0].0.clone();
        let dst = b_pre[0].0.clone();
        let is_cross_dev = e2e::expect_cross_device_rename(&mut store, &instance, &src, &dst)
            .await
            .expect("rename-at call");
        assert!(
            is_cross_dev,
            "cross-backend rename should return error-code::cross-device"
        );
    });
}

/// Uses a stable subdir under `target/` (rather than /tmp) so repeated runs
/// don't pile temp dirs and so CI has a predictable location to clean.
fn tempdir_within_target() -> std::path::PathBuf {
    let mut p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop(); // -> crates/
    p.pop(); // -> repo root
    p.push("target");
    p.push("fs-mux-smoke-tmp");
    // Fresh each run.
    let _ = std::fs::remove_dir_all(&p);
    p
}
