//! fs + http consumer: a wasm32-wasip2 command component whose world imports
//! BOTH `wasi:filesystem` (via `std::fs`) and `wasi:http` (bound below). This is
//! the exact resource-sharing shape that blocks `wac` composition (both share
//! `wasi:io/streams`) and that the ZeroFS-backed host proves it can satisfy.
//!
//! It exports `wasi:cli/run`. On run it: creates `/data`, writes a file via
//! `std::fs`, fsyncs it, reads it back, and lists the directory — exercising the
//! stream path (`write-via-stream` / `read-via-stream`) through the host's
//! ZeroFS-backed `wasi:filesystem`.

#[allow(warnings)]
mod bindings;

use std::fs;
use std::io::Write;

use bindings::exports::wasi::cli::run::Guest;
// Actually issuing an outgoing request forces the `wasi:http` import to survive
// into the final component, so it imports filesystem AND http (sharing
// io/streams) -- the reproduced constraint.
use bindings::wasi::http::outgoing_handler;
use bindings::wasi::http::types::{Fields, Method, OutgoingRequest, Scheme};

struct Component;

impl Guest for Component {
    fn run() -> Result<(), ()> {
        match body() {
            Ok(()) => Ok(()),
            Err(e) => {
                eprintln!("fshost-consumer: FAILED: {e}");
                Err(())
            }
        }
    }
}

fn body() -> Result<(), String> {
    // Prove the wasi:http import is real (and thus shares io/streams with fs) by
    // actually building and issuing an outgoing request. We do NOT depend on it
    // succeeding -- reaching `outgoing_handler::handle` is what forces the http
    // import into the component and reproduces the fs+http resource-sharing
    // constraint. The host may return an error (no network); that's fine.
    let req = OutgoingRequest::new(Fields::new());
    let _ = req.set_method(&Method::Get);
    let _ = req.set_scheme(Some(&Scheme::Https));
    let _ = req.set_authority(Some("example.com"));
    let _ = req.set_path_with_query(Some("/"));
    match outgoing_handler::handle(req, None) {
        Ok(_future) => println!("fshost-consumer: wasi:http outgoing request accepted by host"),
        Err(e) => println!("fshost-consumer: wasi:http request errored (expected, no net): {e:?}"),
    }

    // ---- routing test ----
    // When V86_FS_ROUTE_TEST is set, exercise the routing filesystem:
    //   1. read a file from the HOST-backed area (must come from the real host
    //      dir, NOT ZeroFS);
    //   2. write + read a file under /workspace (must persist to ZeroFS).
    // Only the /workspace write should appear as objects in the bucket.
    if std::env::var("V86_FS_ROUTE_TEST").is_ok() {
        // (1) Host-backed read: the host preseeds /host-file.txt in the real dir.
        let hostfile = "/host-file.txt";
        let hb = fs::read_to_string(hostfile)
            .map_err(|e| format!("read host-backed {hostfile}: {e}"))?;
        println!("fshost-consumer: HOST-backed read {hostfile:?} = {hb:?}");

        // (2) /workspace write+read (ZeroFS-backed).
        fs::create_dir_all("/workspace")
            .map_err(|e| format!("create_dir_all /workspace: {e}"))?;
        let wpath = "/workspace/note.txt";
        let wmsg = "workspace write persisted to ZeroFS";
        {
            let wf = fs::File::create(wpath).map_err(|e| format!("create {wpath}: {e}"))?;
            let mut w = &wf;
            w.write_all(wmsg.as_bytes())
                .map_err(|e| format!("write {wpath}: {e}"))?;
            wf.sync_all().map_err(|e| format!("sync {wpath}: {e}"))?;
        }
        let wback =
            fs::read_to_string(wpath).map_err(|e| format!("read back {wpath}: {e}"))?;
        if wback != wmsg {
            return Err(format!("/workspace round-trip mismatch: {wback:?} != {wmsg:?}"));
        }
        println!("fshost-consumer: WORKSPACE (ZeroFS) round-trip {wpath:?} = {wback:?}");

        // A run-counter under /workspace proves cross-process durability to the
        // object store (climbs across host runs against the same bucket).
        let counter = "/workspace/run-counter.txt";
        let prev: u64 = fs::read_to_string(counter)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let run = prev + 1;
        {
            let cf = fs::File::create(counter).map_err(|e| format!("create {counter}: {e}"))?;
            let mut w = &cf;
            w.write_all(run.to_string().as_bytes())
                .map_err(|e| format!("write counter: {e}"))?;
            cf.sync_all().map_err(|e| format!("sync counter: {e}"))?;
        }
        println!("fshost-consumer: WORKSPACE run-counter {prev} -> {run}");

        // (3) Host-backed WRITE: writing outside /workspace must land in the real
        // host dir (proving host writes bypass ZeroFS). The test harness checks
        // the real dir for this file afterward.
        let hout = "/hostout.txt";
        let hmsg = "written by guest to the host-backed area";
        {
            let hf = fs::File::create(hout).map_err(|e| format!("create {hout}: {e}"))?;
            let mut w = &hf;
            w.write_all(hmsg.as_bytes())
                .map_err(|e| format!("write {hout}: {e}"))?;
            hf.sync_all().map_err(|e| format!("sync {hout}: {e}"))?;
        }
        let hback = fs::read_to_string(hout).map_err(|e| format!("read back {hout}: {e}"))?;
        if hback != hmsg {
            return Err(format!("host-backed write round-trip mismatch: {hback:?}"));
        }
        println!("fshost-consumer: HOST-backed write+read {hout:?} = {hback:?}");
        println!("fshost-consumer: ROUTE TEST OK");
        return Ok(());
    }

    // The filesystem round-trip through the host's ZeroFS-backed wasi:filesystem.
    fs::create_dir_all("/data").map_err(|e| format!("create_dir_all /data: {e}"))?;
    let path = "/data/hello.txt";
    let msg = "hello from fs+http consumer backed by ZeroFS";

    // File::create -> write_all -> sync_all exercises open-at + write-via-stream
    // (the std::fs write path) and then the descriptor's `sync` (fsync), which is
    // the durability barrier the host maps to ZeroFS client_fsync.
    let f = fs::File::create(path).map_err(|e| format!("create {path}: {e}"))?;
    {
        let mut w = &f;
        w.write_all(msg.as_bytes())
            .map_err(|e| format!("write_all: {e}"))?;
    }
    f.sync_all().map_err(|e| format!("sync_all: {e}"))?;
    drop(f);

    // read_to_string exercises open-at + read-via-stream.
    let back = fs::read_to_string(path).map_err(|e| format!("read_to_string {path}: {e}"))?;
    if back != msg {
        return Err(format!("round-trip mismatch: {back:?} != {msg:?}"));
    }
    println!("fshost-consumer: wrote and read back {back:?} from {path}");

    // read_dir exercises read-directory + directory-entry-stream.
    let mut names: Vec<String> = fs::read_dir("/data")
        .map_err(|e| format!("read_dir /data: {e}"))?
        .map(|e| {
            e.map(|e| e.file_name().to_string_lossy().into_owned())
                .map_err(|e| format!("dir entry: {e}"))
        })
        .collect::<Result<_, _>>()?;
    names.sort();
    println!("fshost-consumer: /data entries = {names:?}");
    if !names.iter().any(|n| n == "hello.txt") {
        return Err("hello.txt not found in /data listing".to_string());
    }

    // Cross-process durability evidence: read a run-counter a PRIOR host process
    // may have left, increment it, write it back, and fsync. Running this against
    // the same (S3) store repeatedly must show the counter climb -- proof the
    // write survived process exit, went through ZeroFS's client_fsync (the
    // descriptor `sync`), and landed durably in the object store.
    let counter = "/data/run-counter.txt";
    let prev: u64 = fs::read_to_string(counter)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    let run = prev + 1;
    {
        let cf = fs::File::create(counter).map_err(|e| format!("create {counter}: {e}"))?;
        let mut w = &cf;
        w.write_all(run.to_string().as_bytes())
            .map_err(|e| format!("write counter: {e}"))?;
        cf.sync_all().map_err(|e| format!("sync counter: {e}"))?;
    }
    if prev == 0 {
        println!("fshost-consumer: durability: first run against this store; run-counter now 1");
    } else {
        println!("fshost-consumer: durability: a PRIOR process left run-counter={prev}; now {run}");
    }

    println!("fshost-consumer: OK");
    Ok(())
}

bindings::export!(Component with_types_in bindings);
