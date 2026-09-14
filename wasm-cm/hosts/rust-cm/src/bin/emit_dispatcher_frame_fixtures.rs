//! Dispatcher-frame v1 fixture emitter.
//!
//! Serialises a canonical set of encoded frames + their metadata to
//! `hosts/rust-cm/tests/fixtures/dispatcher_frame_v1/` for use as
//! byte-parity golden vectors by sibling ports (currently the JS
//! codec at `hosts/js-cm/src/dispatcher_frame.mjs`).
//!
//! Each vector emits two sibling files:
//!   - `{name}.bin`  — raw wire bytes produced by `encode_frame`.
//!   - `{name}.json` — the input value list in a language-agnostic
//!                     form + the expected `frame_layout` output
//!                     (offsets + size + align).
//!
//! # JSON value shapes
//!
//! All floating-point values are encoded via bit patterns to preserve
//! NaN payloads across JSON. All i64 / u64 values are encoded as
//! decimal strings to avoid JavaScript's 2^53 integer precision cap.
//!
//! | tag        | payload                                            |
//! |------------|----------------------------------------------------|
//! | i32        | `{"val": <i32>}`                                   |
//! | i64        | `{"val_str": "<i64 decimal>"}`                     |
//! | f32        | `{"bits": <u32>}`                                  |
//! | f64        | `{"bits_str": "<u64 decimal>"}`                    |
//! | v128       | `{"lo_str": "<u64 decimal>", "hi_str": "..."}`     |
//! | funcref    | `{"val": null}`                                    |
//! | externref  | `{"val": null}`                                    |
//!
//! # Location choice
//!
//! Fixtures live under this crate's `tests/fixtures/dispatcher_frame_v1/`
//! (the canonical Rust reference) rather than a shared testing crate:
//!   - The reference impl (`encode_frame`, `frame_layout`) lives here.
//!   - Sibling ports (JS today; WAMR later) read across the workspace
//!     via relative paths — one canonical home, no duplication.
//!   - No cross-crate dependency graph to maintain.
//!
//! Regenerate with:
//!   `cargo run --release --bin emit_dispatcher_frame_fixtures -p wasmcm-cm-host-rust`

use std::fs;
use std::path::{Path, PathBuf};

use wasmcm_cm_host::bindings::wasmcm::host::core_engine as ce;
use wasmcm_cm_host::guest_dispatch::{encode_frame, frame_offsets};
use wasmtime::Val;

/// A single test vector — name + value list + the wasmtime `Val`s used
/// to produce the encoded bytes.
struct Vector {
    name: &'static str,
    description: &'static str,
    types: Vec<ce::CoreValType>,
    vals: Vec<Val>,
    /// Parallel to `vals`: a serialisable representation used to emit
    /// the JSON metadata (language-agnostic form).
    json_vals: Vec<JsonVal>,
}

/// Language-agnostic value form for JSON emission. Mirrors the JS
/// `{ tag, val }` shape but with bit-exact payloads for floats.
enum JsonVal {
    I32(i32),
    I64(i64),
    /// Raw u32 bit pattern (preserves NaN across JSON).
    F32Bits(u32),
    /// Raw u64 bit pattern (preserves NaN across JSON, avoids JS 2^53 cap).
    F64Bits(u64),
    V128 {
        lo: u64,
        hi: u64,
    },
    FuncrefNull,
    ExternrefNull,
}

impl JsonVal {
    fn to_json(&self) -> String {
        match self {
            JsonVal::I32(v) => format!(r#"{{"tag":"i32","val":{v}}}"#),
            JsonVal::I64(v) => format!(r#"{{"tag":"i64","val_str":"{v}"}}"#),
            JsonVal::F32Bits(b) => format!(r#"{{"tag":"f32","bits":{b}}}"#),
            JsonVal::F64Bits(b) => format!(r#"{{"tag":"f64","bits_str":"{b}"}}"#),
            JsonVal::V128 { lo, hi } => {
                format!(r#"{{"tag":"v128","lo_str":"{lo}","hi_str":"{hi}"}}"#)
            }
            JsonVal::FuncrefNull => r#"{"tag":"funcref","val":null}"#.to_string(),
            JsonVal::ExternrefNull => r#"{"tag":"externref","val":null}"#.to_string(),
        }
    }
}

fn type_str(t: &ce::CoreValType) -> &'static str {
    match t {
        ce::CoreValType::I32 => "i32",
        ce::CoreValType::I64 => "i64",
        ce::CoreValType::F32 => "f32",
        ce::CoreValType::F64 => "f64",
        ce::CoreValType::V128 => "v128",
        ce::CoreValType::Funcref => "funcref",
        ce::CoreValType::Externref => "externref",
    }
}

fn vectors() -> Vec<Vector> {
    // v128 = raw bytes 0..15 LE → u128 with low byte = 0, high byte = 15.
    // lo u64 = bytes 0..8  = 0x0706_0504_0302_0100
    // hi u64 = bytes 8..16 = 0x0f0e_0d0c_0b0a_0908
    let v128_0_15_lo: u64 = 0x0706_0504_0302_0100;
    let v128_0_15_hi: u64 = 0x0f0e_0d0c_0b0a_0908;
    let v128_0_15_u128: u128 = (u128::from(v128_0_15_hi) << 64) | u128::from(v128_0_15_lo);

    // NaN we want to lock: the canonical quiet NaN bit pattern.
    // The JS `Number.NaN.getFloat64` -> to bits sometimes returns
    // 0x7ff8000000000000; we pin the same pattern on the Rust side
    // rather than rely on `f64::NAN.to_bits()` (implementation-defined).
    let nan_f64_bits: u64 = 0x7ff8_0000_0000_0000;

    let mut out = Vec::new();

    out.push(Vector {
        name: "empty",
        description: "empty value sequence — frame is 0 bytes, align 1",
        types: vec![],
        vals: vec![],
        json_vals: vec![],
    });

    out.push(Vector {
        name: "single_i32_42",
        description: "single i32 = 42 → 4 bytes LE",
        types: vec![ce::CoreValType::I32],
        vals: vec![Val::I32(42)],
        json_vals: vec![JsonVal::I32(42)],
    });

    out.push(Vector {
        name: "single_i64_neg1",
        description: "single i64 = -1 → 8 bytes 0xFF..",
        types: vec![ce::CoreValType::I64],
        vals: vec![Val::I64(-1)],
        json_vals: vec![JsonVal::I64(-1)],
    });

    out.push(Vector {
        name: "single_f32_1_0",
        description: "single f32 = 1.0 → IEEE754 bits 0x3f800000 LE",
        types: vec![ce::CoreValType::F32],
        vals: vec![Val::F32(1.0_f32.to_bits())],
        json_vals: vec![JsonVal::F32Bits(1.0_f32.to_bits())],
    });

    out.push(Vector {
        name: "single_f64_nan",
        description: "single f64 = quiet-NaN 0x7ff8_0000_0000_0000 → NaN bits preserved",
        types: vec![ce::CoreValType::F64],
        vals: vec![Val::F64(nan_f64_bits)],
        json_vals: vec![JsonVal::F64Bits(nan_f64_bits)],
    });

    out.push(Vector {
        name: "single_v128_0_15",
        description: "single v128 with raw bytes 0..15 LE",
        types: vec![ce::CoreValType::V128],
        vals: vec![Val::V128(v128_0_15_u128.into())],
        json_vals: vec![JsonVal::V128 {
            lo: v128_0_15_lo,
            hi: v128_0_15_hi,
        }],
    });

    out.push(Vector {
        name: "single_funcref_null",
        description: "single funcref = null → 8 zero bytes (MVP null-ref)",
        types: vec![ce::CoreValType::Funcref],
        // The MVP encode_frame writes 8 zero bytes regardless of the Val
        // payload for funcref/externref slots — see guest_dispatch.rs.
        // Use I64(0) as a stand-in Val so the type-shape assertion passes.
        vals: vec![Val::I64(0)],
        json_vals: vec![JsonVal::FuncrefNull],
    });

    out.push(Vector {
        name: "single_externref_null",
        description: "single externref = null → 8 zero bytes (MVP null-ref)",
        types: vec![ce::CoreValType::Externref],
        vals: vec![Val::I64(0)],
        json_vals: vec![JsonVal::ExternrefNull],
    });

    out.push(Vector {
        name: "pair_i32_i64",
        description: "(i32, i64) — 4 bytes + 4 pad + 8 bytes = 16 bytes, align 8",
        types: vec![ce::CoreValType::I32, ce::CoreValType::I64],
        vals: vec![Val::I32(0x0102_0304), Val::I64(0x1122_3344_5566_7788_i64)],
        json_vals: vec![
            JsonVal::I32(0x0102_0304),
            JsonVal::I64(0x1122_3344_5566_7788_i64),
        ],
    });

    out.push(Vector {
        name: "triple_i32_v128_i32",
        description:
            "(i32, v128, i32) — i32 at 0, v128 aligned to 16, trailing i32 at 32, size 48 align 16",
        types: vec![
            ce::CoreValType::I32,
            ce::CoreValType::V128,
            ce::CoreValType::I32,
        ],
        vals: vec![
            Val::I32(0xAAAA_BBBBu32 as i32),
            Val::V128(v128_0_15_u128.into()),
            Val::I32(0xCCCC_DDDDu32 as i32),
        ],
        json_vals: vec![
            JsonVal::I32(0xAAAA_BBBBu32 as i32),
            JsonVal::V128 {
                lo: v128_0_15_lo,
                hi: v128_0_15_hi,
            },
            JsonVal::I32(0xCCCC_DDDDu32 as i32),
        ],
    });

    out.push(Vector {
        name: "pair_funcref_i32",
        description: "(funcref, i32) — 8 null bytes + 4 bytes = 16, align 8",
        types: vec![ce::CoreValType::Funcref, ce::CoreValType::I32],
        vals: vec![Val::I64(0), Val::I32(0x1234_5678)],
        json_vals: vec![JsonVal::FuncrefNull, JsonVal::I32(0x1234_5678)],
    });

    out.push(Vector {
        name: "mixed_8_all_types",
        description:
            "8-value sequence covering every v1 core type: i32, i64, f32, f64, v128, funcref, externref, i32",
        types: vec![
            ce::CoreValType::I32,
            ce::CoreValType::I64,
            ce::CoreValType::F32,
            ce::CoreValType::F64,
            ce::CoreValType::V128,
            ce::CoreValType::Funcref,
            ce::CoreValType::Externref,
            ce::CoreValType::I32,
        ],
        vals: vec![
            Val::I32(-42),
            Val::I64(0x0F1E_2D3C_4B5A_6978_i64),
            Val::F32(2.5_f32.to_bits()),
            Val::F64(std::f64::consts::PI.to_bits()),
            Val::V128(v128_0_15_u128.into()),
            Val::I64(0),
            Val::I64(0),
            Val::I32(0x7FFF_FFFF),
        ],
        json_vals: vec![
            JsonVal::I32(-42),
            JsonVal::I64(0x0F1E_2D3C_4B5A_6978_i64),
            JsonVal::F32Bits(2.5_f32.to_bits()),
            JsonVal::F64Bits(std::f64::consts::PI.to_bits()),
            JsonVal::V128 {
                lo: v128_0_15_lo,
                hi: v128_0_15_hi,
            },
            JsonVal::FuncrefNull,
            JsonVal::ExternrefNull,
            JsonVal::I32(0x7FFF_FFFF),
        ],
    });

    out
}

fn emit_vector(dir: &Path, v: &Vector) -> std::io::Result<(usize, usize)> {
    // Bytes: run through the Rust reference encoder.
    let bytes = encode_frame(&v.vals, &v.types);
    let bin_path = dir.join(format!("{}.bin", v.name));
    fs::write(&bin_path, &bytes)?;

    // Metadata JSON.
    let (offsets, size, align) = frame_offsets(&v.types);
    let types_json = v
        .types
        .iter()
        .map(|t| format!("\"{}\"", type_str(t)))
        .collect::<Vec<_>>()
        .join(",");
    let values_json = v
        .json_vals
        .iter()
        .map(JsonVal::to_json)
        .collect::<Vec<_>>()
        .join(",");
    let offsets_json = offsets
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let json = format!(
        r#"{{
  "name": "{name}",
  "description": "{desc}",
  "types": [{types}],
  "values": [{values}],
  "layout": {{
    "offsets": [{offsets}],
    "size": {size},
    "align": {align}
  }}
}}
"#,
        name = v.name,
        desc = v.description,
        types = types_json,
        values = values_json,
        offsets = offsets_json,
        size = size,
        align = align,
    );
    let json_path = dir.join(format!("{}.json", v.name));
    fs::write(&json_path, &json)?;

    Ok((bytes.len(), json.len()))
}

/// Emit all fixtures under `out_dir`. Public so a conformance test can
/// regenerate into a tempdir and compare against the checked-in tree.
pub fn emit_all(out_dir: &Path) -> std::io::Result<Vec<(String, usize)>> {
    fs::create_dir_all(out_dir)?;
    let mut summary = Vec::new();
    for v in vectors() {
        let (bin_bytes, _json_bytes) = emit_vector(out_dir, &v)?;
        summary.push((v.name.to_string(), bin_bytes));
    }
    Ok(summary)
}

fn main() -> std::io::Result<()> {
    // Locate the fixtures directory relative to the crate manifest so
    // `cargo run` from anywhere in the workspace finds the right home.
    let crate_dir: PathBuf = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out_dir = crate_dir.join("tests/fixtures/dispatcher_frame_v1");

    let summary = emit_all(&out_dir)?;
    println!(
        "emitted {} fixtures under {}",
        summary.len(),
        out_dir.display()
    );
    for (name, bin_bytes) in &summary {
        println!("  {name}.bin  ({bin_bytes} bytes)  + {name}.json");
    }
    Ok(())
}
