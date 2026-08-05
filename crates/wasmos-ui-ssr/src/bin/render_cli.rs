//! `wasmos-ui-ssr-render-cli` — the subprocess Node's `packages/ssr`
//! supervisor spawns.
//!
//! Reads framed JSON `RenderRequest`s on stdin, dispatches them
//! against a shared `SsrRuntime`, writes framed JSON `RenderReply`s
//! on stdout. Log output (tracing) goes to stderr and is captured
//! by the supervisor.
//!
//! Two request kinds are supported:
//!
//! - `"render"` — one-shot; emits exactly one reply frame with
//!   `result.kind = "ok"` or `"err"`.
//! - `"render-stream"` — emits zero or more `result.kind = "chunk"`
//!   frames followed by one terminator `result.kind = "descriptor"`
//!   or `"err"`.
//!
//! Exits cleanly on stdin EOF. On a fatal error (engine build
//! failure, panic) it prints a diagnostic to stderr and exits
//! nonzero; the supervisor is expected to respawn.

use std::process::ExitCode;

use tokio::io::{stdin, stdout};
use tokio::sync::mpsc;

use wasmos_ui_ssr::protocol::{
    read_frame, write_frame, RenderReply, RenderRequest, RenderResult, STREAM_CHUNK_BYTES,
    REQUEST_KIND_RENDER, REQUEST_KIND_RENDER_STREAM,
};
use wasmos_ui_ssr::{RuntimeError, SsrRuntime};

#[tokio::main]
async fn main() -> ExitCode {
    // Log to stderr so stdout stays reserved for framed replies.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let runtime = match SsrRuntime::builder().build() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("wasmos-ui-ssr-render-cli: failed to build runtime: {e}");
            return ExitCode::from(2);
        }
    };

    // Pump requests through a single-consumer mpsc so we can spawn
    // renders concurrently while keeping stdout writes ordered.
    let (reply_tx, mut reply_rx) = mpsc::channel::<RenderReply>(64);

    // Writer task: owns stdout, writes replies serially.
    let writer = tokio::spawn(async move {
        let mut out = stdout();
        while let Some(reply) = reply_rx.recv().await {
            if let Err(e) = write_frame(&mut out, &reply).await {
                eprintln!("wasmos-ui-ssr-render-cli: write reply failed: {e}");
                break;
            }
        }
    });

    // Reader loop: reads requests, spawns per-request handlers that
    // dispatch through the runtime and enqueue their replies.
    let mut input = stdin();
    loop {
        let req: RenderRequest = match read_frame::<_, RenderRequest>(&mut input).await {
            Ok(Some(v)) => v,
            Ok(None) => {
                // Clean EOF — Node closed stdin, we exit.
                break;
            }
            Err(e) => {
                eprintln!("wasmos-ui-ssr-render-cli: read frame failed: {e}");
                return ExitCode::from(3);
            }
        };
        let runtime = runtime.clone();
        let tx = reply_tx.clone();
        tokio::spawn(async move {
            dispatch(runtime, req, tx).await;
        });
    }

    // Signal writer to flush and exit.
    drop(reply_tx);
    let _ = writer.await;
    ExitCode::SUCCESS
}

async fn dispatch(
    runtime: SsrRuntime,
    req: RenderRequest,
    tx: mpsc::Sender<RenderReply>,
) {
    let request_id = req.request_id;
    match req.kind.as_str() {
        REQUEST_KIND_RENDER => {
            let reply = dispatch_render(runtime, req).await;
            let _ = tx.send(reply).await;
        }
        REQUEST_KIND_RENDER_STREAM => {
            dispatch_render_stream(runtime, request_id, req, tx).await;
        }
        other => {
            let _ = tx
                .send(RenderReply {
                    request_id,
                    result: RenderResult::Err {
                        code: "bad-request".to_string(),
                        message: format!("unknown request kind {other:?}"),
                    },
                })
                .await;
        }
    }
}

async fn dispatch_render(runtime: SsrRuntime, req: RenderRequest) -> RenderReply {
    let request_id = req.request_id;
    let wit_req = req.req.into_wit();
    let result = match runtime.render(wit_req).await {
        Ok(rv) => RenderResult::Ok {
            html: rv.html,
            descriptor: rv.descriptor,
        },
        Err(RuntimeError::View(view)) => RenderResult::Err {
            code: "view-error".to_string(),
            message: format!("{view:?}"),
        },
        Err(e) => RenderResult::Err {
            code: "internal".to_string(),
            message: format!("{e:#}"),
        },
    };
    RenderReply { request_id, result }
}

/// Streaming dispatch: run the same render pipeline, then split the
/// emitted HTML into `STREAM_CHUNK_BYTES` chunks and push each as its
/// own Chunk frame, followed by the terminator Descriptor frame.
///
/// The current wasmos-ui-ssr renderer builds the full HTML string
/// before returning (see `crate::html::emit_html`); "streaming" here
/// happens at the wire boundary rather than inside the wasmtime call.
/// A future emit_html rewrite could push chunks as it walks the
/// subtree, which is a drop-in swap under this same wire shape.
async fn dispatch_render_stream(
    runtime: SsrRuntime,
    request_id: u64,
    req: RenderRequest,
    tx: mpsc::Sender<RenderReply>,
) {
    let wit_req = req.req.into_wit();
    let rendered = match runtime.render(wit_req).await {
        Ok(rv) => rv,
        Err(RuntimeError::View(view)) => {
            let _ = tx
                .send(RenderReply {
                    request_id,
                    result: RenderResult::Err {
                        code: "view-error".to_string(),
                        message: format!("{view:?}"),
                    },
                })
                .await;
            return;
        }
        Err(e) => {
            let _ = tx
                .send(RenderReply {
                    request_id,
                    result: RenderResult::Err {
                        code: "internal".to_string(),
                        message: format!("{e:#}"),
                    },
                })
                .await;
            return;
        }
    };

    // Chunk the HTML and push. Note: byte-slicing UTF-8 at arbitrary
    // offsets would split characters. We advance by whole `char`
    // boundaries via `char_indices()` so every chunk is valid UTF-8.
    let html = rendered.html;
    let bytes = html.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        let end_target = (cursor + STREAM_CHUNK_BYTES).min(bytes.len());
        // Walk back to the nearest char boundary.
        let mut end = end_target;
        while end > cursor && !html.is_char_boundary(end) {
            end -= 1;
        }
        if end == cursor {
            // A single multi-byte char is larger than the chunk
            // window (should not happen for HTML), fall through to
            // char boundary walking forward.
            let mut e = end_target;
            while e < bytes.len() && !html.is_char_boundary(e) {
                e += 1;
            }
            end = e;
        }
        // Safe slice: `end` is on a char boundary.
        let chunk = &html[cursor..end];
        let sent = tx
            .send(RenderReply {
                request_id,
                result: RenderResult::Chunk {
                    html: chunk.to_string(),
                },
            })
            .await;
        if sent.is_err() {
            // Writer went away; abandon.
            return;
        }
        cursor = end;
    }

    // Terminator: the final descriptor frame.
    let _ = tx
        .send(RenderReply {
            request_id,
            result: RenderResult::Descriptor {
                descriptor: rendered.descriptor,
            },
        })
        .await;
}
