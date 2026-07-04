// M2b: run real ZeroFS filesystem operations inside a wasip2 component, backed
// by the host-provided object store (via the object-store WIT import).
#[allow(warnings)]
mod bindings;
mod fs_api;
mod host_object_store;
mod wasi_fs;
mod wasi_io;
mod wasi_virt;

use std::sync::Arc;

use bindings::Guest;

use host_object_store::HostObjectStore;
use zerofs::fs::permissions::Credentials;
use zerofs::fs::types::{AuthContext, SetAttributes};
use zerofs::fs::ZeroFS;

struct Component;

impl Guest for Component {
    fn version() -> String {
        format!(
            "zerofs-wasm fs-core component; linked {} / {}",
            std::any::type_name::<zerofs::db::Db>(),
            std::any::type_name::<zerofs::fs::ZeroFS>(),
        )
    }

    fn run_selftest() -> Result<String, String> {
        // ZeroFS is async (tokio). Drive it on a current-thread runtime — wasm
        // is single-threaded, so no multi-thread/io driver, just time.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .map_err(|e| format!("build runtime: {e}"))?;
        rt.block_on(selftest()).map_err(|e| format!("{e:#}"))
    }

    fn mount() -> Result<(), String> {
        fs_api::mount()
    }

    fn make_dir(path: String) -> Result<(), String> {
        fs_api::make_dir(&path)
    }

    fn write_file(path: String, data: Vec<u8>) -> Result<(), String> {
        fs_api::write_file(&path, data)
    }

    fn read_file(path: String) -> Result<Vec<u8>, String> {
        fs_api::read_file(&path)
    }

    fn list_dir(path: String) -> Result<Vec<String>, String> {
        fs_api::list_dir(&path)
    }

    fn sync() -> Result<(), String> {
        fs_api::sync()
    }
}

async fn selftest() -> anyhow::Result<String> {
    // ZeroFS over the host-provided object store (via the object-store import).
    let store: Arc<dyn object_store::ObjectStore> = Arc::new(HostObjectStore::new());
    let fs = ZeroFS::new_with_object_store(store, &[0u8; 32], "zerofs", u64::MAX, false).await?;

    let creds = Credentials {
        uid: 0,
        gid: 0,
        groups: [0u32; 16],
        groups_count: 1,
    };
    let auth = AuthContext {
        uid: 0,
        gid: 0,
        gids: vec![0],
    };

    // mkdir /testdir  (root is inode 0)
    let (dir_id, _) = fs
        .mkdir(&creds, 0, b"testdir", &SetAttributes::default())
        .await?;

    // create /testdir/hello.txt, write, read back
    let (file_id, _) = fs
        .create(&creds, dir_id, b"hello.txt", &SetAttributes::default())
        .await?;
    let payload = b"hello from a wasip2 component";
    fs.write(&auth, file_id, 0, &bytes::Bytes::from_static(payload))
        .await?;
    let (data, _eof) = fs.read_file(&auth, file_id, 0, 1024).await?;
    let readback = String::from_utf8_lossy(&data).into_owned();

    // readdir /
    let listing = fs.readdir(&auth, 0, 0, 100).await?;
    let names: Vec<String> = listing
        .entries
        .iter()
        .map(|e| String::from_utf8_lossy(&e.name).into_owned())
        .collect();

    anyhow::ensure!(
        readback.as_bytes() == payload,
        "read-back mismatch: {readback:?}"
    );

    Ok(format!(
        "OK: mkdir+create+write+read round-trip in wasm; read back {readback:?}; root entries {names:?}"
    ))
}

bindings::export!(Component with_types_in bindings);
