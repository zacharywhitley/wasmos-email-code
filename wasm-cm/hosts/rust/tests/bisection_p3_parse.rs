//! Bisection driver for wasmparser wasm32 parse trap.
//!
//! Loads the guest at `WASMCM_GUEST_WASM` (default:
//! `target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm`)
//! and calls `wasmcm_parse_v2` on the fixture at `WASMCM_PARSE_FIXTURE`
//! (default: the P3 http fixture from `~/git/wasi-rs`). Prints a single
//! line: `RESULT=OK handle=<n>` on parse success, `RESULT=ERR tag=<n>`
//! on structured parse failure, or panics with the wasmtime trap on
//! the wasm32-only corruption we are bisecting.
//!
//! Used from a shell loop that pins `wasmparser` to different versions
//! + toggles the `wp-le-252` compat feature. See
//! `docs/wasmparser-p3-wasm32-bisection.md`.

use std::path::PathBuf;

use wasmcm_host::HostedLinker;
use wasmtime::TypedFunc;

fn default_fixture() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home)
        .join("git/wasi-rs/target/wasm32-unknown-unknown/release/wasi_p3_http_cm.component.wasm")
}

fn workspace_root() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop(); // hosts/
    p.pop(); // <workspace>
    p
}

fn default_guest() -> PathBuf {
    workspace_root().join("target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm")
}

#[test]
fn parse_trap_bisection_driver() {
    let rt_path = std::env::var("WASMCM_GUEST_WASM")
        .map(PathBuf::from)
        .unwrap_or_else(|_| default_guest());
    let cmp_path = std::env::var("WASMCM_PARSE_FIXTURE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| default_fixture());
    if !rt_path.exists() {
        eprintln!("SKIP: guest not built at {}", rt_path.display());
        return;
    }
    if !cmp_path.exists() {
        eprintln!("SKIP: fixture missing at {}", cmp_path.display());
        return;
    }
    eprintln!("guest    = {}", rt_path.display());
    eprintln!(
        "fixture  = {} ({} bytes)",
        cmp_path.display(),
        std::fs::metadata(&cmp_path).map(|m| m.len()).unwrap_or(0)
    );

    let runtime_bytes = std::fs::read(&rt_path).expect("read guest");
    let component_bytes = std::fs::read(&cmp_path).expect("read fixture");

    let mut hosted = HostedLinker::new().expect("host + linker");
    let instance = hosted
        .instantiate_runtime_guest(&runtime_bytes)
        .expect("instantiate runtime-guest");
    let store = &mut hosted.store;

    let memory = instance.get_memory(&mut *store, "memory").expect("memory");
    let alloc: TypedFunc<(u32, u32), u32> = instance
        .get_typed_func(&mut *store, "wasmcm_alloc")
        .expect("wasmcm_alloc typed");
    let parse: TypedFunc<(u32, u32, u32), u32> = instance
        .get_typed_func(&mut *store, "wasmcm_parse_v2")
        .expect("wasmcm_parse_v2 typed");

    let cmp_len = u32::try_from(component_bytes.len()).expect("component fits u32");
    // Match Endive's exact behaviour on large fixtures: it calls
    // `wasmcm_alloc(len, 1)`, gets 0 back (140 KB exceeds the 64 KB
    // dispatch-scratch stack), then writes to address 0 anyway. That
    // clobbers the guest's `.data` section, which is what actually
    // triggers the wasmparser trap downstream. Reproducing this exact
    // shape is required — writing to a fresh grown page parses cleanly.
    // Two placement modes controlled by WASMCM_WRITE_MODE:
    // - "clobber": call wasmcm_alloc(len,1), use the null return
    //   verbatim (matches Endive on large fixtures — clobbers .data);
    // - "grow" (default): memory.grow past the current top and write
    //   into fresh pages (safe placement).
    let mode = std::env::var("WASMCM_WRITE_MODE").unwrap_or_else(|_| "grow".to_string());
    let cmp_ptr = match mode.as_str() {
        "clobber" => {
            let p = alloc.call(&mut *store, (cmp_len, 1)).unwrap_or(0);
            eprintln!("wasmcm_alloc({cmp_len}, 1) = {p}  [WASMCM_WRITE_MODE=clobber]");
            p
        }
        _ => {
            let extra_pages = ((component_bytes.len() + 65535) / 65536 + 1) as u64;
            let current_pages = memory.size(&mut *store);
            memory
                .grow(&mut *store, extra_pages)
                .expect("grow memory for fixture");
            let p = u32::try_from(current_pages * 65536).expect("cmp_ptr fits u32");
            eprintln!("memory.grow(+{extra_pages}p) -> cmp_ptr={p}  [WASMCM_WRITE_MODE=grow]");
            p
        }
    };
    memory
        .write(&mut *store, cmp_ptr as usize, &component_bytes)
        .expect("write component bytes");

    let err_ptr = alloc.call(&mut *store, (16, 4)).expect("alloc err slot");
    assert!(err_ptr > 0, "err alloc returned zero");

    // Do NOT unwrap — we want to observe the trap shape distinctly from
    // a structured parse failure.
    let handle = match parse.call(&mut *store, (cmp_ptr, cmp_len, err_ptr)) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("RESULT=TRAP err={e}");
            eprintln!("chain:");
            for cause in e.chain() {
                eprintln!("  - {cause}");
            }
            panic!("parse trapped (expected on wasm32 P3 with buggy wasmparser)");
        }
    };
    if handle == 0 {
        let mut buf = [0u8; 4];
        let _ = memory.read(&mut *store, err_ptr as usize, &mut buf);
        let err_tag = u32::from_le_bytes(buf);
        println!("RESULT=ERR tag={err_tag}");
    } else {
        println!("RESULT=OK handle={handle}");
    }
}
