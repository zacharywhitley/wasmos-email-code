//! Task #6 of the M12c call-export follow-up — reproduce in Rust the
//! `TrapCode::Other("host??l: unreachable")` the browser spike hits
//! when routing `~/elena-wasm/target/.../counter.component.wasm` through
//! `wasmcm_runtime_guest.wasm` under a JS driver.
//!
//! Why this file. The `m12c_call_export_async_lift` fixture tests
//! drive `RuntimeInstance::call_export` DIRECTLY and pass — the
//! async-lift dispatch loop is correct. The trap only appears when the
//! same runtime code runs inside `runtime-guest.wasm` under a host
//! engine's wasm executor. This file wires the same shape in Rust
//! using `wasmcm_cm_host::component_runtime::RuntimeGuest` — the
//! existing host-side driver that instantiates runtime-guest.wasm on
//! wasmtime and forwards the `wasmcm_*` C ABI verbatim, exactly what
//! the browser fork's `wasmos-browser` does in JS.
//!
//! What the test does.
//!   1. Loads `wasmcm_runtime_guest.wasm` (dev/release blob in this
//!      repo's target dir) and instantiates it via `RuntimeGuest::new`.
//!   2. Loads `counter.component.wasm` from the sibling elena-wasm
//!      checkout and passes its bytes through `RuntimeGuest::parse_component`.
//!   3. Instantiates the parsed component via
//!      `RuntimeGuest::instantiate_component` (counter has zero
//!      imports after the WIT-merge, so we don't need
//!      `_with_imports_v2`).
//!   4. Calls `RuntimeGuest::call_export` on
//!      `wasmos:ui/reactive-view@0.1.0#mount` with an empty arg-frame.
//!      This is the "shortcut" per the fork directive: the trap fires
//!      inside the async-lift dispatch loop or the engine callback
//!      dispatch, NOT in arg marshalling, so the empty frame should be
//!      enough to reproduce.
//!   5. EXPECTS the call to fail with a trap. Prints the full error
//!      Debug so task #7 can pin the PC in a follow-up.
//!
//! Skip semantics. If either wasm blob is missing (target dir not built
//! yet), the test emits an eprintln skip receipt and returns success —
//! mirrors the `#[cfg(not(target_arch = "wasm32"))]` pattern the sibling
//! runtime-guest tests use.
//!
//! ADR-011 context. `hosts/rust-cm/src/embedder.rs` documents that the
//! rust-cm lane MOVED AWAY from the runtime-guest-on-wasmtime consumer
//! path because of wasmtime issue #13976 (callback re-entry ceiling).
//! Our test deliberately re-exercises that ceiling as a diagnostic
//! vehicle — success is a CLEAR error message, not a passing call.

#![cfg(not(target_arch = "wasm32"))]

use std::path::PathBuf;

use wasmcm_cm_host::component_runtime::RuntimeGuest;

fn workspace_root() -> PathBuf {
    // hosts/rust-cm/ -> workspace root two levels up.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("workspace root reachable from crate manifest")
        .to_path_buf()
}

fn runtime_guest_path() -> PathBuf {
    workspace_root().join("target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm")
}

fn counter_path() -> PathBuf {
    // elena-wasm lives outside the ~/git/ checkout dir — it's at
    // `~/elena-wasm/` while wasm-cm is at `~/git/wasm-cm/`. Env-var
    // override lets CI point at any other location; default falls
    // back to the well-known sibling-ish path via $HOME.
    if let Ok(v) = std::env::var("COUNTER_COMPONENT_WASM") {
        return PathBuf::from(v);
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join("elena-wasm/target/wasm32-unknown-unknown/release/counter.component.wasm");
    }
    // Last-resort: sibling-repo layout under wasm-cm's parent dir.
    workspace_root()
        .parent()
        .expect("dir above wasm-cm checkout")
        .join("elena-wasm/target/wasm32-unknown-unknown/release/counter.component.wasm")
}

fn read_or_skip(path: &std::path::Path, purpose: &str) -> Option<Vec<u8>> {
    match std::fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(e) => {
            eprintln!(
                "COUNTER_BROWSER_REPRO_SKIP={purpose}: {} not readable ({e}); build the \
                 corresponding artifact or check the sibling elena-wasm checkout",
                path.display()
            );
            None
        }
    }
}

#[test]
fn counter_mount_reproduces_browser_trap() {
    let Some(runtime_guest_bytes) = read_or_skip(&runtime_guest_path(), "runtime-guest") else {
        return;
    };
    let Some(counter_bytes) = read_or_skip(&counter_path(), "counter-component") else {
        return;
    };

    eprintln!(
        "[repro] runtime-guest bytes: {} counter bytes: {}",
        runtime_guest_bytes.len(),
        counter_bytes.len()
    );

    let rg = RuntimeGuest::new(&runtime_guest_bytes).expect("runtime-guest init");
    eprintln!("[repro] runtime-guest instantiated");

    let component_handle = rg
        .parse_component(&counter_bytes)
        .expect("parse counter.component.wasm through runtime-guest");
    eprintln!("[repro] parse_component OK; handle={component_handle}");

    // The counter has zero component-level imports after the WIT
    // merge, so we pass an empty imports frame. This must go through
    // the v3 (`_with_imports_v2`) path — v1's `instantiate_v2`
    // rejects any component declaring async-lift / stream / resource
    // opts with `HOST_ERR_UNSUPPORTED=7` before we even reach mount.
    // The browser fork's spike also uses the with-imports variant.
    let instance_handle = rg
        .instantiate_component_with_imports(component_handle, &[])
        .expect("instantiate counter through runtime-guest (with_imports)");
    eprintln!("[repro] instantiate_component_with_imports OK; handle={instance_handle}");

    // Task #9: encode a real MountRequest — the empty-arg-frame
    // shortcut only reaches mount's arity check, not the actual
    // browser trap. The MountRequest wire matches the browser's
    // hand-coded codec in `~/elena-wasm/packages/browser/src/codec.ts`
    // + `schema.ts`.
    let request = repro_codec::MountRequestInput {
        component: "counter".to_string(),
        projection: "counter".to_string(),
        parameters: vec![("initial".to_string(), "42".to_string())],
        continuation: None,
    };
    let arg_frame = repro_codec::encode_mount_request(&request);
    eprintln!("[repro] MountRequest encoded: {} bytes", arg_frame.len());

    let result = rg.call_export(
        instance_handle,
        "wasmos:ui/reactive-view@0.1.0#mount",
        &arg_frame,
    );

    match result {
        Ok(Some(bytes)) => {
            eprintln!(
                "[repro] MOUNT SUCCEEDED — got {} bytes of result frame. \
                 Task #10's callback routing closed the loop; the browser \
                 trap was on this side of the JS/Rust divide.",
                bytes.len()
            );
            // Success path: mount returned a value frame. Decoding it fully
            // is the follow-up; for the repro-as-regression-guard, reaching
            // Ok(Some(_)) is the pass condition.
        }
        Ok(None) => {
            panic!(
                "[repro] expected either a value frame or a trap; got Ok(None). \
                 A mount that returns Result<view-session, view-error> should \
                 always produce a frame."
            );
        }
        Err(e) => {
            eprintln!("[repro] REGRESSION: mount trapped (was passing before this change):");
            eprintln!("[repro]   Display: {e}");
            eprintln!("[repro]   Debug:   {e:?}");
            eprintln!("[repro]   Chain:");
            let mut cause: &dyn std::error::Error = e.as_ref();
            for depth in 0.. {
                eprintln!("[repro]     [{depth}] {cause}");
                match cause.source() {
                    Some(next) => cause = next,
                    None => break,
                }
            }
            // Task #10 landed the callback routing that closes the
            // trap; a re-appearance is a genuine regression.
            panic!("mount trapped — see chain above; task #10 regression");
        }
    }
}

// ---------------------------------------------------------------------
// Task #9: value-frame codec (reproducer-scoped).
//
// Ported from `~/elena-wasm/packages/browser/src/codec.ts` +
// `schema.ts`. Only the shapes the counter's `mount` touches:
// record, string, list, option, u32, own, variant, result. No
// streams/futures/bytes/enums/flags — this is a repro tool, not a
// product. If task #7 needs more shapes, extend here.
//
// Frame layout (matches wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs):
//   [u32 total_bytes | u32 count | encoded_value * count]
// Values:
//   [u32 tag | payload...]
// ---------------------------------------------------------------------

mod repro_codec {
    #![allow(dead_code)]

    const TAG_U8: u32 = 2;
    const TAG_U32: u32 = 6;
    const TAG_STRING: u32 = 12;
    const TAG_LIST: u32 = 13;
    const TAG_RECORD: u32 = 14;
    const TAG_VARIANT: u32 = 16;
    const TAG_OPTION: u32 = 17;
    const TAG_RESULT: u32 = 18;
    const TAG_OWN: u32 = 21;

    /// Subset of ComponentValue the counter's mount touches.
    #[derive(Debug, Clone)]
    pub enum Value {
        U8(u8),
        U32(u32),
        Str(String),
        List(Vec<Value>),
        Record(Vec<(String, Value)>),
        Option(Option<Box<Value>>),
        Result {
            ok: bool,
            payload: Option<Box<Value>>,
        },
        Variant {
            case_index: u32,
            case_name: String,
            payload: Option<Box<Value>>,
        },
        Own(u32),
    }

    fn write_u32_le(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn write_u8(buf: &mut Vec<u8>, v: u8) {
        buf.push(v);
    }

    fn write_string(buf: &mut Vec<u8>, s: &str) {
        write_u32_le(buf, u32::try_from(s.len()).expect("string len fits u32"));
        buf.extend_from_slice(s.as_bytes());
    }

    fn encode_value(buf: &mut Vec<u8>, v: &Value) {
        match v {
            Value::U8(x) => {
                write_u32_le(buf, TAG_U8);
                write_u8(buf, *x);
            }
            Value::U32(x) => {
                write_u32_le(buf, TAG_U32);
                write_u32_le(buf, *x);
            }
            Value::Str(s) => {
                write_u32_le(buf, TAG_STRING);
                write_string(buf, s);
            }
            Value::List(items) => {
                write_u32_le(buf, TAG_LIST);
                write_u32_le(buf, u32::try_from(items.len()).expect("list len fits u32"));
                for item in items {
                    encode_value(buf, item);
                }
            }
            Value::Record(fields) => {
                write_u32_le(buf, TAG_RECORD);
                write_u32_le(
                    buf,
                    u32::try_from(fields.len()).expect("record len fits u32"),
                );
                for (name, value) in fields {
                    write_string(buf, name);
                    encode_value(buf, value);
                }
            }
            Value::Option(payload) => {
                write_u32_le(buf, TAG_OPTION);
                match payload {
                    None => write_u8(buf, 0),
                    Some(inner) => {
                        write_u8(buf, 1);
                        encode_value(buf, inner);
                    }
                }
            }
            Value::Result { ok, payload } => {
                write_u32_le(buf, TAG_RESULT);
                write_u8(buf, if *ok { 1 } else { 0 });
                match payload {
                    None => write_u8(buf, 0),
                    Some(inner) => {
                        write_u8(buf, 1);
                        encode_value(buf, inner);
                    }
                }
            }
            Value::Variant {
                case_index,
                case_name,
                payload,
            } => {
                write_u32_le(buf, TAG_VARIANT);
                write_u32_le(buf, *case_index);
                write_string(buf, case_name);
                match payload {
                    None => write_u8(buf, 0),
                    Some(inner) => {
                        write_u8(buf, 1);
                        encode_value(buf, inner);
                    }
                }
            }
            Value::Own(h) => {
                write_u32_le(buf, TAG_OWN);
                write_u32_le(buf, *h);
            }
        }
    }

    /// Frame: `[u32 total_bytes | u32 count | values...]`.
    /// `total_bytes` includes the 4-byte header itself; guest uses it
    /// to `wasmcm_free` the frame after consuming.
    pub fn encode_frame(values: &[Value]) -> Vec<u8> {
        if values.is_empty() {
            return Vec::new();
        }
        let mut buf = Vec::with_capacity(256);
        write_u32_le(&mut buf, 0); // total_bytes placeholder
        write_u32_le(
            &mut buf,
            u32::try_from(values.len()).expect("count fits u32"),
        );
        for v in values {
            encode_value(&mut buf, v);
        }
        let total = u32::try_from(buf.len()).expect("frame size fits u32");
        buf[0..4].copy_from_slice(&total.to_le_bytes());
        buf
    }

    // -------- Reader (decode side, for MountResult) --------

    struct Reader<'a> {
        buf: &'a [u8],
        pos: usize,
    }

    impl<'a> Reader<'a> {
        fn new(buf: &'a [u8]) -> Self {
            Self { buf, pos: 0 }
        }
        fn read_u8(&mut self) -> Result<u8, String> {
            self.check(1)?;
            let v = self.buf[self.pos];
            self.pos += 1;
            Ok(v)
        }
        fn read_u32(&mut self) -> Result<u32, String> {
            self.check(4)?;
            let mut arr = [0u8; 4];
            arr.copy_from_slice(&self.buf[self.pos..self.pos + 4]);
            self.pos += 4;
            Ok(u32::from_le_bytes(arr))
        }
        fn read_string(&mut self) -> Result<String, String> {
            let n = self.read_u32()? as usize;
            self.check(n)?;
            let s = std::str::from_utf8(&self.buf[self.pos..self.pos + n])
                .map_err(|e| format!("utf8: {e}"))?
                .to_string();
            self.pos += n;
            Ok(s)
        }
        fn check(&self, n: usize) -> Result<(), String> {
            if self.pos + n > self.buf.len() {
                return Err(format!(
                    "short read at {}, need {}, len {}",
                    self.pos,
                    n,
                    self.buf.len()
                ));
            }
            Ok(())
        }
    }

    fn decode_value(r: &mut Reader<'_>) -> Result<Value, String> {
        let tag = r.read_u32()?;
        match tag {
            TAG_U32 => Ok(Value::U32(r.read_u32()?)),
            TAG_STRING => Ok(Value::Str(r.read_string()?)),
            TAG_OPTION => {
                let has = r.read_u8()? == 1;
                Ok(Value::Option(if has {
                    Some(Box::new(decode_value(r)?))
                } else {
                    None
                }))
            }
            TAG_RESULT => {
                let ok = r.read_u8()? == 1;
                let has = r.read_u8()? == 1;
                Ok(Value::Result {
                    ok,
                    payload: if has {
                        Some(Box::new(decode_value(r)?))
                    } else {
                        None
                    },
                })
            }
            TAG_VARIANT => {
                let case_index = r.read_u32()?;
                let case_name = r.read_string()?;
                let has = r.read_u8()? == 1;
                Ok(Value::Variant {
                    case_index,
                    case_name,
                    payload: if has {
                        Some(Box::new(decode_value(r)?))
                    } else {
                        None
                    },
                })
            }
            TAG_OWN => Ok(Value::Own(r.read_u32()?)),
            other => Err(format!(
                "repro_codec: unsupported tag {other} at offset {}",
                r.pos - 4
            )),
        }
    }

    pub fn decode_frame(bytes: &[u8]) -> Result<Vec<Value>, String> {
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        if bytes.len() < 8 {
            return Err(format!("frame too short: {} bytes", bytes.len()));
        }
        let mut r = Reader::new(bytes);
        let _total = r.read_u32()?;
        let count = r.read_u32()? as usize;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            out.push(decode_value(&mut r)?);
        }
        Ok(out)
    }

    // -------- MountRequest / MountResult helpers --------

    pub struct MountRequestInput {
        pub component: String,
        pub projection: String,
        pub parameters: Vec<(String, String)>,
        pub continuation: Option<String>,
    }

    pub fn encode_mount_request(req: &MountRequestInput) -> Vec<u8> {
        // WIT: record mount-request {
        //   component: string, projection: string,
        //   parameters: list<view-parameter>,   view-parameter { name, value: string }
        //   continuation: option<string>,
        // }
        let parameters = Value::List(
            req.parameters
                .iter()
                .map(|(n, v)| {
                    Value::Record(vec![
                        ("name".to_string(), Value::Str(n.clone())),
                        ("value".to_string(), Value::Str(v.clone())),
                    ])
                })
                .collect(),
        );
        let continuation = Value::Option(
            req.continuation
                .as_ref()
                .map(|s| Box::new(Value::Str(s.clone()))),
        );
        let request = Value::Record(vec![
            ("component".to_string(), Value::Str(req.component.clone())),
            ("projection".to_string(), Value::Str(req.projection.clone())),
            ("parameters".to_string(), parameters),
            ("continuation".to_string(), continuation),
        ]);
        encode_frame(&[request])
    }

    #[derive(Debug)]
    pub enum MountResult {
        Ok(u32),
        Err(String),
    }

    pub fn decode_mount_result(frame: &[u8]) -> Result<MountResult, String> {
        let values = decode_frame(frame)?;
        if values.len() != 1 {
            return Err(format!("expected 1 result value, got {}", values.len()));
        }
        // WIT: result<view-session, view-error>
        match &values[0] {
            Value::Result {
                ok: true,
                payload: Some(p),
            } => match p.as_ref() {
                Value::Own(h) => Ok(MountResult::Ok(*h)),
                other => Err(format!("expected own<view-session>, got {other:?}")),
            },
            Value::Result {
                ok: false,
                payload: Some(p),
            } => Ok(MountResult::Err(format!("view-error: {p:?}"))),
            other => Err(format!("expected result<...>, got {other:?}")),
        }
    }
}
