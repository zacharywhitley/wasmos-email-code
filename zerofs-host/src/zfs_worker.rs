//! A synchronous handle onto a NATIVE ZeroFS instance running on a dedicated
//! worker thread with its own current-thread tokio runtime.
//!
//! Why a worker thread? A custom `wasi:filesystem` host (e.g. `v86-fs-host`)
//! returns `input-stream`/`output-stream` resources whose `read`/`write`/
//! `flush` trait methods are SYNCHRONOUS, yet ZeroFS ops are async. wasmtime
//! drives the host on a tokio runtime, so we cannot `block_on` a fresh runtime
//! from inside those sync methods (nested-runtime panic), nor block the
//! wasmtime runtime thread on its own work. Isolating ZeroFS on its own thread
//! + runtime lets ANY caller (async filesystem Host methods OR sync stream
//! methods) submit a job and block for the reply, while ZeroFS's async I/O
//! makes progress on the worker.
//!
//! For a single-guest driver this serializes filesystem ops, which is fine.

use std::sync::mpsc;
use std::sync::Arc;
use std::thread;

use anyhow::{anyhow, Context, Result};
use zerofs::fs::ZeroFS;

/// Construct a single-node read-write ZeroFS over `store`, natively.
///
/// ZeroFS's `new_with_object_store` convenience constructor is gated to
/// `#[cfg(any(test, target_family = "wasm"))]`, so it's unavailable in a plain
/// native binary. We replicate its (public) body here: build a slatedb `Db`
/// with ZeroFS's block transformer / filter policies / segment extractor,
/// then hand it to the public `ZeroFS::new_with_slatedb`. The
/// `slatedb`/`object_store` crate versions match ZeroFS's (same git rev +
/// workspace [patch]), so the trait objects unify.
async fn build_zerofs(store: Arc<dyn object_store::ObjectStore>) -> anyhow::Result<ZeroFS> {
    use slatedb::object_store::path::Path;
    use slatedb::{BlockTransformer, DbBuilder};
    use zerofs::block_transformer::ZeroFsBlockTransformer;
    use zerofs::config::CompressionConfig;
    use zerofs::db::SlateDbHandle;
    use zerofs::frame_codec::FrameCodec;
    use zerofs::fs::filter_policy::filter_policies;
    use zerofs::segment::SEGMENT_INFO;
    use zerofs::segment_extractor::ZeroFsSegmentExtractor;

    let encryption_key = [0u8; 32];
    let block_transformer: Arc<dyn BlockTransformer> =
        ZeroFsBlockTransformer::new_arc(&encryption_key, CompressionConfig::default());

    let slatedb = Arc::new(
        DbBuilder::new(Path::from("zerofs".to_string()), store.clone())
            .with_block_transformer(block_transformer)
            .with_filter_policies(filter_policies())
            .with_segment_extractor(Arc::new(ZeroFsSegmentExtractor))
            .build()
            .await?,
    );

    let segment_codec =
        FrameCodec::new(&encryption_key, SEGMENT_INFO, CompressionConfig::default());
    ZeroFS::new_with_slatedb(
        SlateDbHandle::ReadWrite(slatedb),
        u64::MAX,
        None,
        false,
        store,
        segment_codec,
    )
    .await
}

/// A job: given the ZeroFS instance, produce a boxed future that runs to
/// completion on the worker's runtime. The job owns its own reply channel.
type Job = Box<dyn FnOnce(ZeroFS) -> futures::future::BoxFuture<'static, ()> + Send>;

#[derive(Clone)]
pub struct ZfsHandle {
    tx: mpsc::Sender<Job>,
}

impl ZfsHandle {
    /// Build the ZeroFS instance on a dedicated worker thread and return a
    /// clonable sync handle to it. Blocks until construction succeeds or fails.
    pub fn spawn(store: std::sync::Arc<dyn object_store::ObjectStore>) -> Result<Self> {
        let (tx, rx) = mpsc::channel::<Job>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();

        thread::Builder::new()
            .name("zerofs-worker".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("build runtime: {e}")));
                        return;
                    }
                };
                let fs = rt.block_on(build_zerofs(store));
                let fs = match fs {
                    Ok(fs) => fs,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("mount ZeroFS: {e:#}")));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                // Serve jobs until the handle is dropped.
                while let Ok(job) = rx.recv() {
                    rt.block_on(job(fs.clone()));
                }
            })
            .context("spawn zerofs worker thread")?;

        ready_rx
            .recv()
            .context("zerofs worker ready signal")?
            .map_err(|e| anyhow!("{e}"))?;
        Ok(ZfsHandle { tx })
    }

    /// Run `f` (an async op against the ZeroFS instance) on the worker runtime
    /// and BLOCK the calling thread for its result. Safe to call from both
    /// async host methods and sync stream methods.
    pub fn block<T, F, Fut>(&self, f: F) -> T
    where
        F: FnOnce(ZeroFS) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        use futures::FutureExt;
        let (reply_tx, reply_rx) = mpsc::channel::<T>();
        let job: Job = Box::new(move |fs| {
            async move {
                let out = f(fs).await;
                // If the caller is gone, drop the result silently.
                let _ = reply_tx.send(out);
            }
            .boxed()
        });
        self.tx.send(job).expect("zerofs worker thread died");
        reply_rx.recv().expect("zerofs worker dropped reply")
    }
}
