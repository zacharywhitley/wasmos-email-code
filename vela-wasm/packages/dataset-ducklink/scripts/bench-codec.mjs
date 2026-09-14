// Micro-benchmark for the runtime-guest byte-frame codec on the
// DuckLink hot path.
//
// Answers the plan doc's question: given DuckLink's columnar
// `callback-dispatch.call-scalar-batch-col` invocation carries a
// `list<colvec>` with `colvec = { column, list<u8>, u32 }` and
// `column` is a 27-arm variant, what does the codec cost per
// batch of N rows for a representative shape?
//
// Run:
//   node scripts/bench-codec.mjs
//
// Reports median encode + decode wall time for four batch sizes
// (1k / 10k / 100k / 1M rows) and three column shapes:
//   - int32          — smallest per-value payload (5 bytes wire)
//   - text (short)   — u32 len + short payload (~12 bytes wire)
//   - text (long)    — u32 len + 100 bytes wire
//
// Not a comparison against jco's canonical-ABI memcpy — jco's
// browser boot is currently unreachable on this workload (per the
// investigation in docs/investigations/); a pure encode/decode
// figure isolates the codec cost from linear-memory lift/lower and
// is directly comparable to the wasm-cm codec source of truth
// (`wasmcm-runtime-guest/src/codec.rs`).

import {
  encodeFrame,
  decodeFrame,
} from "../src/bindings-runtime-guest/libduckdb.runtime-guest.mjs";

const ROW_COUNTS = [1_000, 10_000, 100_000, 1_000_000];
const SHAPES = ["int32", "text-short", "text-long"];
const ITERATIONS = 5;

function makeColvec(shape, rows) {
  // Build a `colvec` as the runtime-guest emitter's encode expects
  // (record { data: column, validity: list<u8>, rows: u32 }).
  // The `column` payload is the tagged-variant shape the emitter
  // encodes — for int32 that's { tag: "int32", val: number[] }.
  const validity = new Array(rows).fill(1);
  switch (shape) {
    case "int32": {
      const data = { tag: "int32", val: new Array(rows).fill(0).map((_, i) => i | 0) };
      return { data, validity, rows };
    }
    case "text-short": {
      const data = { tag: "text", val: new Array(rows).fill(0).map((_, i) => `row-${i}`) };
      return { data, validity, rows };
    }
    case "text-long": {
      const filler = "x".repeat(100);
      const data = { tag: "text", val: new Array(rows).fill(0).map((_, i) => `${filler}-${i}`) };
      return { data, validity, rows };
    }
    default:
      throw new Error(`unknown shape ${shape}`);
  }
}

// Manual `_encode_colvec` — the internal codec helper is not
// exported (only `encodeFrame`/`decodeFrame` are), so we encode
// the record shape by hand here. Matches
// `_encode_colvec` in `libduckdb.runtime-guest.mjs`.
function encodeColvec(cv) {
  return {
    tag: "record",
    fields: [
      { name: "data", value: encodeColumn(cv.data) },
      {
        name: "validity",
        value: {
          tag: "list",
          items: cv.validity.map((v) => ({ tag: "u8", val: v & 0xff })),
        },
      },
      { name: "rows", value: { tag: "u32", val: cv.rows >>> 0 } },
    ],
  };
}

function encodeColumn(col) {
  switch (col.tag) {
    case "int32":
      return {
        tag: "variant",
        caseIndex: 4,
        case: "int32",
        payload: {
          tag: "list",
          items: col.val.map((v) => ({ tag: "s32", val: v | 0 })),
        },
      };
    case "text":
      return {
        tag: "variant",
        caseIndex: 18,
        case: "text",
        payload: {
          tag: "list",
          items: col.val.map((v) => ({ tag: "string", val: v })),
        },
      };
    default:
      throw new Error(`bench: unhandled column tag ${col.tag}`);
  }
}

function median(xs) {
  const s = [...xs].sort((a, b) => a - b);
  const m = Math.floor(s.length / 2);
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
}

function formatMs(ms) {
  if (ms < 1) return `${(ms * 1000).toFixed(1)} us`;
  if (ms < 1000) return `${ms.toFixed(2)} ms`;
  return `${(ms / 1000).toFixed(2)} s`;
}

function formatSize(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
}

function bench(shape, rows) {
  const cv = makeColvec(shape, rows);
  const encoded = encodeColvec(cv);
  // Warm-up.
  const frame = encodeFrame([encoded]);
  decodeFrame(frame);

  const encMs = [];
  const decMs = [];
  for (let i = 0; i < ITERATIONS; i++) {
    const t0 = performance.now();
    const f = encodeFrame([encoded]);
    const t1 = performance.now();
    encMs.push(t1 - t0);
    const t2 = performance.now();
    decodeFrame(f);
    const t3 = performance.now();
    decMs.push(t3 - t2);
  }
  return {
    frameBytes: frame.byteLength,
    encMedian: median(encMs),
    decMedian: median(decMs),
  };
}

console.log("dataset-ducklink runtime-guest codec micro-bench");
console.log("=".repeat(96));
console.log(
  "shape".padEnd(14),
  "rows".padStart(10),
  "wire-size".padStart(13),
  "encode".padStart(14),
  "decode".padStart(14),
  "e ns/row".padStart(12),
  "d ns/row".padStart(12),
);
console.log("-".repeat(96));

for (const shape of SHAPES) {
  for (const rows of ROW_COUNTS) {
    // Skip text-long @ 1M — >100 MB wire; not representative for
    // browser workloads and blows out the encode buffer.
    if (shape === "text-long" && rows === 1_000_000) continue;
    const r = bench(shape, rows);
    console.log(
      shape.padEnd(14),
      String(rows).padStart(10),
      formatSize(r.frameBytes).padStart(13),
      formatMs(r.encMedian).padStart(14),
      formatMs(r.decMedian).padStart(14),
      String(Math.round((r.encMedian * 1e6) / rows)).padStart(12),
      String(Math.round((r.decMedian * 1e6) / rows)).padStart(12),
    );
  }
}
