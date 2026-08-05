//! `wasmos-ui-ssr-render-cli` — the subprocess Node's `packages/ssr`
//! supervisor spawns.
//!
//! Reads framed JSON `RenderRequest`s on stdin, dispatches them
//! against a shared `SsrRuntime`, writes framed JSON `RenderReply`s
//! on stdout. Log output (tracing) goes to stderr and is captured
//! by the supervisor.
//!
//! Exits cleanly on stdin EOF. On a fatal error (engine build
//! failure, panic) it prints a diagnostic to stderr and exits
//! nonzero; the supervisor is expected to respawn.

use std::process::ExitCode;

use tokio::io::{stdin, stdout};
use tokio::sync::mpsc;

use wasmos_ui_ssr::protocol::{
    read_frame, write_frame, RenderRequest, RenderReply, RenderResult,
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
    let (reply_tx, mut reply_rx) = mpsc::channel::<RenderReply>(16);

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
    // dispatch through the runtime and enqueue their reply.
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
            let reply = dispatch(runtime, req).await;
            let _ = tx.send(reply).await;
        });
    }

    // Signal writer to flush and exit.
    drop(reply_tx);
    let _ = writer.await;
    ExitCode::SUCCESS
}

async fn dispatch(runtime: SsrRuntime, req: RenderRequest) -> RenderReply {
    let request_id = req.request_id;
    if req.kind != "render" {
        return RenderReply {
            request_id,
            result: RenderResult::Err {
                code: "bad-request".to_string(),
                message: format!("unknown kind {:?}", req.kind),
            },
        };
    }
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
