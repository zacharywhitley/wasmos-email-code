//! Stateful, path-based filesystem API over ZeroFS.
//!
//! The component holds one ZeroFS instance (and its current-thread runtime) in a
//! thread-local for the lifetime of the instance, so data written in one export
//! call is visible in later calls. Paths are absolute and resolved from the root
//! inode (0) by walking components with `lookup`.

use std::cell::RefCell;
use std::future::Future;
use std::sync::Arc;

use bytes::Bytes;
use zerofs::fs::errors::FsError;
use zerofs::fs::inode::InodeId;
use zerofs::fs::permissions::Credentials;
use zerofs::fs::types::{AuthContext, SetAttributes};
use zerofs::fs::ZeroFS;

use crate::host_object_store::HostObjectStore;
use crate::wit_aead::WitAead;
use crate::wit_compression::WitCompressor;

struct State {
    rt: tokio::runtime::Runtime,
    fs: ZeroFS,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

const ROOT: InodeId = 0;

pub fn creds() -> Credentials {
    Credentials {
        uid: 0,
        gid: 0,
        groups: [0u32; 16],
        groups_count: 1,
    }
}

pub fn auth() -> AuthContext {
    AuthContext {
        uid: 0,
        gid: 0,
        gids: vec![0],
    }
}

pub fn components(path: &str) -> Vec<&str> {
    path.split('/').filter(|c| !c.is_empty()).collect()
}

fn build_state() -> Result<State, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .map_err(|e| format!("build runtime: {e}"))?;
    // Two Arcs to the SAME HostObjectStore: one typed as `dyn ObjectStore` for
    // ZeroFS + slatedb, and one typed as `dyn BatchGetRanges` for slatedb's
    // batch side-channel (added via `DbBuilder::with_batch_reader`). Sharing
    // the object matters -- both paths go through the same WIT import.
    let host_store = Arc::new(HostObjectStore::new());
    let store: Arc<dyn object_store::ObjectStore> = host_store.clone();
    let batch_reader: Arc<dyn slatedb::batch_reader::BatchObjectStore> = host_store;

    // Inline the ZeroFS + slatedb construction that `ZeroFS::new_with_object_store`
    // does, so we can insert `.with_batch_reader(...)` -- there is no
    // convenience constructor variant that takes a batch reader today.
    let fs = rt
        .block_on(async {
            use slatedb::object_store::path::Path as SlPath;
            use slatedb::{BlockTransformer, DbBuilder};
            use zerofs::block_transformer::ZeroFsBlockTransformer;
            use zerofs::config::CompressionConfig;
            use zerofs::db::SlateDbHandle;
            use zerofs::frame_codec::FrameCodec;
            use zerofs::fs::filter_policy::filter_policies;
            use zerofs::segment::SEGMENT_INFO;
            use zerofs::segment_extractor::ZeroFsSegmentExtractor;

            let key = [0u8; 32];
            // Build the SST block transformer's FrameCodec with the WIT AEAD
            // AND the WIT compressor wired in, then wrap via `from_codec_arc`.
            // Without this, SST block seal/open would fall back to the
            // in-process cipher/lz4 while segment seal/open (below) uses the
            // WIT versions -- inconsistent.
            //
            // Shared trait objects so both FrameCodec instances point at
            // the same imported components. The compressor default level (3)
            // is a middle-ground the WIT contract's `level: u8` range 0..=9
            // treats as balanced across most codecs.
            let wit_aead: Arc<dyn zerofs::frame_codec::WasmAead> = Arc::new(WitAead);
            let wit_compressor: Arc<dyn zerofs::frame_codec::WasmCompressor> =
                Arc::new(WitCompressor::new(3));
            let block_codec = zerofs::frame_codec::FrameCodec::new(
                &key,
                zerofs::block_transformer::ENCRYPTION_INFO,
                CompressionConfig::default(),
            )
            .with_wasm_aead(wit_aead.clone())
            .with_wasm_compressor(wit_compressor.clone());
            let block_transformer: Arc<dyn BlockTransformer> =
                ZeroFsBlockTransformer::from_codec_arc(block_codec);

            let slatedb = Arc::new(
                DbBuilder::new(SlPath::from("zerofs".to_string()), store.clone())
                    .with_block_transformer(block_transformer)
                    .with_filter_policies(filter_policies())
                    .with_segment_extractor(Arc::new(ZeroFsSegmentExtractor))
                    .with_batch_reader(batch_reader.clone())
                    .build()
                    .await?,
            );

            // Also wire the WIT-imported AEAD into the segment codec. Under
            // wasm the composed `xchacha20poly1305-wasm` plug takes over
            // frame seal/open; wire-format-compatible with data written
            // natively (both are XChaCha20-Poly1305). If no plug is composed
            // the guest falls back to the in-process `chacha20poly1305`
            // crate that was already built in.
            let segment_codec = FrameCodec::new(&key, SEGMENT_INFO, CompressionConfig::default())
                .with_wasm_aead(wit_aead)
                .with_wasm_compressor(wit_compressor);
            // Also wire the batch reader into ZeroFS's segment store so the
            // ExtentStore write-path RMW fan-out (extent.rs `write()` calls
            // `read_many`) coalesces its N concurrent segment GETs into ONE
            // WIT hop. Without this, only slatedb's cold-block-read path
            // benefits from the batch surface.
            ZeroFS::new_with_slatedb_and_batch_reader(
                SlateDbHandle::ReadWrite(slatedb),
                u64::MAX,
                None,
                false,
                store,
                segment_codec,
                Some(batch_reader),
            )
            .await
        })
        .map_err(|e: anyhow::Error| format!("mount: {e:#}"))?;
    Ok(State { rt, fs })
}

/// Construct the ZeroFS instance on first use (lazy mount). Idempotent, so the
/// wasi:filesystem preopen path works without an explicit `mount` call.
fn ensure_mounted() -> Result<(), String> {
    STATE.with(|s| {
        if s.borrow().is_none() {
            let st = build_state()?;
            *s.borrow_mut() = Some(st);
        }
        Ok(())
    })
}

/// Explicit mount (also happens lazily on first op).
pub fn mount() -> Result<(), String> {
    ensure_mounted()
}

/// Run `f` (an async op against the mounted fs) on the held runtime, mounting
/// lazily. String-error variant used by the convenience path exports.
fn with_fs<T, F, Fut>(f: F) -> Result<T, String>
where
    F: FnOnce(ZeroFS) -> Fut,
    Fut: Future<Output = Result<T, String>>,
{
    ensure_mounted()?;
    STATE.with(|s| {
        let borrow = s.borrow();
        let st = borrow.as_ref().expect("mounted above");
        // ZeroFS is Clone (Arc-backed); clone it out so the future doesn't borrow
        // the RefCell guard.
        let fs = st.fs.clone();
        st.rt.block_on(f(fs))
    })
}

/// FsError-preserving variant used by the wasi:filesystem export, which maps
/// FsError to wasi error-codes.
pub fn run<T, F, Fut>(f: F) -> Result<T, FsError>
where
    F: FnOnce(ZeroFS) -> Fut,
    Fut: Future<Output = Result<T, FsError>>,
{
    ensure_mounted().map_err(|_| FsError::IoError)?;
    STATE.with(|s| {
        let borrow = s.borrow();
        let st = borrow.as_ref().expect("mounted above");
        let fs = st.fs.clone();
        st.rt.block_on(f(fs))
    })
}

/// Walk `comps` from the root, returning the final inode (dir or file).
async fn resolve(fs: &ZeroFS, comps: &[&str]) -> Result<InodeId, String> {
    let c = creds();
    let mut id = ROOT;
    for comp in comps {
        id = fs
            .lookup(&c, id, comp.as_bytes())
            .await
            .map_err(|e| format!("lookup {comp:?}: {e:?}"))?;
    }
    Ok(id)
}

pub fn make_dir(path: &str) -> Result<(), String> {
    with_fs(|fs| async move {
        let comps = components(path);
        let (name, parents) = comps.split_last().ok_or("cannot mkdir the root")?;
        let parent = resolve(&fs, parents).await?;
        fs.mkdir(&creds(), parent, name.as_bytes(), &SetAttributes::default())
            .await
            .map(|_| ())
            .map_err(|e| format!("mkdir {path:?}: {e:?}"))
    })
}

pub fn write_file(path: &str, data: Vec<u8>) -> Result<(), String> {
    with_fs(|fs| async move {
        let comps = components(path);
        let (name, parents) = comps.split_last().ok_or("empty path")?;
        let parent = resolve(&fs, parents).await?;
        let c = creds();
        let a = auth();
        // Overwrite cleanly: unlink any existing entry, then create fresh.
        if fs.lookup(&c, parent, name.as_bytes()).await.is_ok() {
            fs.remove(&a, parent, name.as_bytes())
                .await
                .map_err(|e| format!("unlink existing {path:?}: {e:?}"))?;
        }
        let (fid, _) = fs
            .create(&c, parent, name.as_bytes(), &SetAttributes::default())
            .await
            .map_err(|e| format!("create {path:?}: {e:?}"))?;
        fs.write(&a, fid, 0, &Bytes::from(data))
            .await
            .map(|_| ())
            .map_err(|e| format!("write {path:?}: {e:?}"))
    })
}

pub fn read_file(path: &str) -> Result<Vec<u8>, String> {
    with_fs(|fs| async move {
        let comps = components(path);
        let fid = resolve(&fs, &comps).await?;
        let a = auth();
        let mut buf = Vec::new();
        let mut offset = 0u64;
        loop {
            let (data, eof) = fs
                .read_file(&a, fid, offset, 65536)
                .await
                .map_err(|e| format!("read {path:?}: {e:?}"))?;
            offset += data.len() as u64;
            buf.extend_from_slice(&data);
            if eof || data.is_empty() {
                break;
            }
        }
        Ok(buf)
    })
}

pub fn sync() -> Result<(), String> {
    with_fs(|fs| async move { fs.client_fsync().await.map_err(|e| format!("sync: {e:?}")) })
}

/// Durability barrier for the wasi:filesystem path: flush pending writes to the
/// object store (seal open segment + commit slatedb manifest). FsError-preserving
/// so callers can map to a wasi error-code. This is the POSIX `fsync` semantics —
/// `write` buffers, `sync`/`sync-data` makes it durable.
pub fn fsync() -> Result<(), FsError> {
    run(|fs| async move { fs.client_fsync().await })
}

/// Diagnostic: enumerate every segment (via ZeroFS's 256-shard listing
/// fan-out through `BatchObjectStore::list_many`) and return the count.
/// Used by the bench probe to verify the list-many batch surface.
pub fn probe_list_segments() -> Result<u32, String> {
    with_fs(|fs| async move {
        let segids = fs
            .extent_store
            .list_segments()
            .await
            .map_err(|e| format!("list_segments: {e:?}"))?;
        Ok(u32::try_from(segids.len()).unwrap_or(u32::MAX))
    })
}

pub fn list_dir(path: &str) -> Result<Vec<String>, String> {
    with_fs(|fs| async move {
        let comps = components(path);
        let dir = resolve(&fs, &comps).await?;
        let listing = fs
            .readdir(&auth(), dir, 0, 4096)
            .await
            .map_err(|e| format!("readdir {path:?}: {e:?}"))?;
        Ok(listing
            .entries
            .iter()
            .map(|e| String::from_utf8_lossy(&e.name).into_owned())
            .collect())
    })
}
