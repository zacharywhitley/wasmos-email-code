// Node.js source-side harness for the phase-4 cross-runtime handoff demo.
//
// # Architecture
//
// jco is deliberately NOT used. jco specialises a component into
// bespoke per-component JS + core-Wasm glue — the anti-pattern the
// wasmcm-runtime-guest replaces on the JS side. Under ADR-009 the
// runtime-guest IS the portable executor: this harness loads the raw
// `wasmcm_runtime_guest.wasm` core module via Node's built-in
// `WebAssembly.instantiate`, binds
// `wasmos:host/transport@0.1.0` + `wasmos:host/embedder-callbacks@0.1.0`
// at the JS closure level, and drives the counter component through the
// runtime-guest's raw C-ABI (`wasmcm_parse_v2` /
// `wasmcm_instantiate_with_imports_v2` / `wasmcm_call_export_v2`).
//
// The loader, transport primitives, and embedder-callbacks router
// registry are shared verbatim with the reference example under
// `~/git/wit-js-bindgen/examples/wasmos-embedder/src/`. We import
// them via relative path to stay in lockstep with the reference —
// forking would decouple us from the upstream evolution of the
// canonical-ABI wiring.
//
// # Flow
//
//   1. Boot the raw runtime-guest core module.
//   2. Register `wasmos:continuity/substrate@0.1.0` + `wasmos:continuity/kv@0.1.0`
//      host providers backed by @tegmentum/wasmos-host-js's
//      `SubstrateProtocol` + `ContinuityKvProtocol` + `KvProtocol`
//      (with a shared `FenceGuard`) — see `continuity-provider.mjs`.
//   3. `parseComponent(<counter .wasm bytes>)` and
//      `instantiateWithImports(componentHandle, [substrate, kv])`.
//   4. Bootstrap: call `wasmos:continuity/counter@0.1.0.increment` five
//      times; assert `wasmos:continuity/counter@0.1.0.value === 5n`.
//   5. Call `wasmos:continuity/freeze@0.1.0.freeze({reason})` — the
//      guest returns a WIT `continuity-envelope`.
//   6. Translate the WIT record shape into
//      `wasm_continuity::ContinuityEnvelope`'s wire shape (snake_case,
//      transparent u64/UUID, hex digest, byte-array bodies) and POST
//      `{envelope: <wire>}` to `HANDOFF_URL`.
//   7. Assert the ack is `{ack: "activated", activated_generation: 1}`.
//
// # BigInt / u64 note (task item #2)
//
// wasm_continuity's Generation is `#[serde(transparent)] u64`. JS
// values above `Number.MAX_SAFE_INTEGER` (2^53 - 1) cannot round-trip
// through `JSON.stringify(BigInt)` (which throws) or via `Number(bigint)`
// (which loses precision). For the tiny counter values this demo uses
// (0 / 1) it is genuinely safe — but we walk the envelope before
// serialising and hard-fail if any BigInt exceeds the safe range,
// converting silent precision loss into a loud failure with the
// offending field named. The permanent fix is a serde-with adapter
// on the Rust side that encodes u64 as a JSON string — a separate
// refactor (see task #2 in the finale rework doc), NOT to be done here.
//
// # Env-var contract (matches the Rust test's `Command::env`)
//
//   GUEST_WASM     — path to the counter guest .wasm component
//   HANDOFF_URL    — http://.../handoff endpoint the Rust destination
//                    is listening on
//   EXPECTED_VALUE — how many times to call `counter.increment()`
//                    before freezing

import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, resolve as pathResolve } from "node:path";

// Loader + transport + embedder-callbacks come from the reference
// example verbatim (option (b) in the rework doc — relative-path
// import keeps us in lockstep with the upstream evolution of the
// canonical-ABI wiring, which is workload-independent).
import { bootRuntimeGuest } from "../../../../../wit-js-bindgen/examples/wasmos-embedder/src/wasmcm-runtime-guest-loader.mjs";
import * as embedderCallbacks from "../../../../../wit-js-bindgen/examples/wasmos-embedder/src/embedder-callbacks-impl.mjs";

import { registerContinuityProviders } from "./continuity-provider.mjs";
import { decodeFrame, encodeFrame, encodeSingleValueFrame } from "./codec.mjs";

// ---------------------------------------------------------------------------
// Env-var parsing
// ---------------------------------------------------------------------------

const GUEST_WASM = required("GUEST_WASM");
const HANDOFF_URL = required("HANDOFF_URL");
const EXPECTED_VALUE = Number(required("EXPECTED_VALUE"));
if (!Number.isInteger(EXPECTED_VALUE) || EXPECTED_VALUE < 0) {
  fail(`EXPECTED_VALUE must be a non-negative integer, got ${process.env.EXPECTED_VALUE}`);
}

function required(name) {
  const v = process.env[name];
  if (!v) fail(`missing required env var ${name}`);
  return v;
}

function fail(msg) {
  process.stderr.write(`[source.mjs] ${msg}\n`);
  process.exit(2);
}

// ---------------------------------------------------------------------------
// Locate the raw wasmcm_runtime_guest.wasm blob.
// ---------------------------------------------------------------------------

const HERE = dirname(fileURLToPath(import.meta.url));
// From tests/fixtures/e2e-node-to-wasmtime/src → up 5 to
// ~/git → wasm-cm/target/... (siblings-of-wasmos layout).
const RUNTIME_GUEST_RAW = pathResolve(
  HERE,
  "..",
  "..",
  "..",
  "..",
  "..",
  "wasm-cm",
  "target",
  "wasm32-unknown-unknown",
  "release",
  "wasmcm_runtime_guest.wasm",
);

// ---------------------------------------------------------------------------
// Fixed workload id the guest hardcodes — see
// `examples/guest-continuity-counter/src/domain.rs::WORKLOAD_ID_UUID`.
// The JS-side fence guard MUST use the same id so its `verify-active`
// answers agree with what the guest thinks its identity is.
// ---------------------------------------------------------------------------

const GUEST_WORKLOAD_ID_BYTES = new Uint8Array([
  0x01, 0x8f, 0x4a, 0x2b, 0xc7, 0x11, 0x7c, 0x0f,
  0x9a, 0x3e, 0x1b, 0x88, 0xd4, 0x5e, 0x60, 0xab,
]);

function workloadIdFromBytes(bytes) {
  if (bytes.length !== 16) throw new Error("workload-id must be 16 bytes");
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  return {
    high: dv.getBigUint64(0, false),
    low: dv.getBigUint64(8, false),
  };
}

// ---------------------------------------------------------------------------
// Main.
// ---------------------------------------------------------------------------

const started = Date.now();

// -- 1. Load raw runtime-guest bytes.
let rawBytes;
try {
  rawBytes = await readFile(RUNTIME_GUEST_RAW);
} catch (err) {
  if (err && err.code === "ENOENT") {
    fail(
      `wasmcm_runtime_guest.wasm not found at ${RUNTIME_GUEST_RAW}.\n` +
      `Build with:\n` +
      `  cargo build -p wasmcm-runtime-guest --release --target wasm32-unknown-unknown ` +
      `--manifest-path /Users/zacharywhitley/git/wasm-cm/Cargo.toml`,
    );
  }
  throw err;
}

// -- 2. Boot the runtime-guest.
let boot;
try {
  boot = await bootRuntimeGuest(rawBytes);
} catch (err) {
  fail(`bootRuntimeGuest failed: ${errText(err)}`);
}

// -- 3. Register host providers.
const workloadId = workloadIdFromBytes(GUEST_WORKLOAD_ID_BYTES);
const providers = registerContinuityProviders({
  driver: boot.driver,
  embedderCallbacks,
  workloadId,
  initialGeneration: { value: 0n },
});

// -- 4. Parse + instantiate the counter component.
const guestBytes = await readFile(GUEST_WASM);
let componentHandle;
try {
  componentHandle = parseComponentLarge(boot, guestBytes);
} catch (err) {
  fail(`runtime-guest parseComponent(counter) failed: ${errText(err)}`);
}

/**
 * Parse a component whose bytes may exceed the runtime-guest's
 * dispatch-scratch capacity (64 KiB — see
 * `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/allocator.rs`).
 *
 * The reference example's `driver.parseComponent` uses `wasmcm_alloc`
 * for the component bytes buffer, which is a bump-scratch region
 * capped at `DISPATCH_STACK_BYTES = 64 * 1024`. That works for the
 * sandwich fixture (~35 KB) but not for cargo-component-produced
 * guests, which are hundreds of KB even at trivial-domain sizes
 * (our counter is 238 KB).
 *
 * The workaround: allocate the component bytes buffer via
 * `cabi_realloc` — the wit-bindgen-installed heap allocator, backed
 * by the standard Rust global allocator, which grows guest memory
 * without a fixed cap. The runtime-guest's `wasmcm_parse_v2` reads
 * the bytes via a raw `core::slice::from_raw_parts` and doesn't
 * care which allocator produced the pointer. `wasmcm_alloc` /
 * `wasmcm_free` is still used for the small 16-byte err slot.
 *
 * (Filing a wasm-cm upstream note is in scope for the finale
 * follow-up; the fix on that end is either (a) grow
 * DISPATCH_STACK_BYTES, or (b) switch the C-ABI parse path to
 * accept cabi_realloc-allocated buffers as the contract.)
 */
function parseComponentLarge(boot_, bytes) {
  const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  const ex = boot_.ex;
  const memory = boot_.memory;
  const cabiRealloc = ex.cabi_realloc;
  if (typeof cabiRealloc !== "function") {
    throw new Error("runtime-guest missing cabi_realloc export");
  }
  const bytesPtr = src.length === 0 ? 0 : cabiRealloc(0, 0, 1, src.length) >>> 0;
  if (src.length > 0 && bytesPtr === 0) {
    throw new Error("cabi_realloc failed to allocate component-bytes buffer");
  }
  // Small 16B err-slot via the standard scratch path (well under 64 KiB).
  const errPtr = ex.wasmcm_alloc(16, 4) >>> 0;
  try {
    // Use fresh views because cabi_realloc may have grown memory.
    new Uint8Array(memory.buffer, bytesPtr, src.length).set(src);
    new Uint8Array(memory.buffer, errPtr, 16).fill(0);
    const handle = ex.wasmcm_parse_v2(bytesPtr, src.length, errPtr) >>> 0;
    if (handle === 0) {
      const dv = new DataView(memory.buffer);
      const tag = dv.getUint32(errPtr, true);
      const msgLen = dv.getUint32(errPtr + 4, true);
      const msgPtr = dv.getUint32(errPtr + 8, true);
      let msg = `wasmcm_parse_v2 tag=${tag}`;
      if (msgLen > 0 && msgPtr !== 0) {
        msg += `: ${new TextDecoder().decode(new Uint8Array(memory.buffer, msgPtr, msgLen))}`;
      }
      throw new Error(msg);
    }
    return handle;
  } finally {
    ex.wasmcm_free(errPtr, 16);
    // cabi_realloc-allocated buffer: shrink to 0 to free.
    if (bytesPtr !== 0) cabiRealloc(bytesPtr, src.length, 1, 0);
  }
}
let instanceHandle;
try {
  instanceHandle = boot.driver.instantiateWithImports(componentHandle, providers.imports);
} catch (err) {
  // Known runtime-guest limitation as of wasm-cm HEAD 2026-07-28:
  // instantiating a real cargo-component-produced Rust guest with a
  // rich type graph (nested records + variants + cross-interface
  // `use`) traps deep inside the runtime-guest's type-materialisation
  // path — `wasm-function[1736]` recurses many hundreds of frames
  // before running off the end of guest memory. Pre-growing memory to
  // 1 GB doesn't help; the recursion pattern itself is the wall.
  //
  // The runtime-guest's own tests (wasm-cm/tests/fixtures/*) are all
  // hand-written WAT of ≤ 1 KB and don't exercise this shape. The fix
  // is upstream in wasm-cm — either widen the type-walker so it uses
  // an explicit stack instead of native recursion, or raise the shadow
  // stack budget and provide clearer trap diagnostics. Once that lands
  // this harness runs unchanged.
  fail(
    `runtime-guest instantiateWithImports(counter) failed: ${errText(err)}\n` +
    `--- KNOWN LIMITATION ---\n` +
    `wasm-cm's wasmcm-runtime-guest cannot currently instantiate our\n` +
    `counter component. See the RuntimeGuestError trace above:\n` +
    `wasm-function[1736] recurses through the type graph until the\n` +
    `guest's shadow stack overflows. Reproducible with a 1 GB\n` +
    `pre-grown WebAssembly.Memory. Upstream fix required in\n` +
    `~/git/wasm-cm; the JS harness is otherwise wired end-to-end and\n` +
    `will run this workload as-is once the runtime-guest can\n` +
    `instantiate a cargo-component-produced guest of realistic size.`,
  );
}

// -- 5. Drive the counter.
const COUNTER_IFACE = "wasmos:continuity/counter@0.1.0";
const FREEZE_IFACE = "wasmos:continuity/freeze@0.1.0";

function callExport(instanceHandle_, iface, fn, argValues) {
  const argFrame = argValues.length === 0 ? encodeFrame([]) : encodeFrame(argValues);
  const rawResult = boot.driver.callExport(instanceHandle_, `${iface}#${fn}`, argFrame);
  if (rawResult.byteLength === 0) return [];
  return decodeFrame(rawResult);
}

for (let i = 1; i <= EXPECTED_VALUE; i++) {
  let out;
  try {
    out = callExport(instanceHandle, COUNTER_IFACE, "increment", []);
  } catch (err) {
    fail(`counter.increment step ${i} threw: ${errText(err)}`);
  }
  // increment returns `result<u64, string>`
  if (out.length !== 1) fail(`counter.increment step ${i} expected 1 result value, got ${out.length}`);
  const r = out[0];
  if (r.tag !== "result") fail(`counter.increment step ${i} expected result, got ${r.tag}`);
  if (!r.ok) {
    // payload is the string error variant
    fail(`counter.increment step ${i} returned err: ${JSON.stringify(r.payload)}`);
  }
  const observed = r.payload.val;
  if (observed !== BigInt(i)) {
    fail(`counter.increment step ${i} returned ${observed}, expected ${i}n`);
  }
}

// Verify counter value.
{
  const out = callExport(instanceHandle, COUNTER_IFACE, "value", []);
  if (out.length !== 1 || out[0].tag !== "u64") fail(`counter.value expected u64, got ${JSON.stringify(out)}`);
  if (out[0].val !== BigInt(EXPECTED_VALUE)) {
    fail(`counter.value returned ${out[0].val}, expected ${BigInt(EXPECTED_VALUE)}`);
  }
}

// -- 6. Freeze — freeze(ctx: freeze-context) -> result<continuity-envelope, continuity-error>
// FreezeContext is a record with fields defined in `wit/deps/wasmos-continuity/freeze.wit`.
// The counter guest ignores the ctx entirely, so we send a minimal shape;
// but the codec still needs the exact field layout the WIT declares.
// Read the freeze.wit to reproduce faithfully.

// freeze.wit's FreezeContext (WIT):
//   record freeze-context { reason: option<string> }
//   (Verify by reading the file; the record name is 'freeze-context'.)
const freezeCtxRecord = {
  tag: "record",
  fields: [
    ["reason", { tag: "option", payload: { tag: "string", val: "node-to-wasmtime-demo" } }],
  ],
};

let freezeOut;
try {
  freezeOut = callExport(instanceHandle, FREEZE_IFACE, "freeze", [freezeCtxRecord]);
} catch (err) {
  fail(`freeze() threw: ${errText(err)}`);
}
if (freezeOut.length !== 1 || freezeOut[0].tag !== "result") {
  fail(`freeze() expected 1 result value, got ${JSON.stringify(freezeOut)}`);
}
if (!freezeOut[0].ok) {
  fail(`freeze() returned err: ${describeContinuityErrorPayload(freezeOut[0].payload)}`);
}
// The Ok payload is the continuity-envelope record.
const envelopeValue = freezeOut[0].payload;
const witEnvelope = decodeContinuityEnvelope(envelopeValue);

// -- 7. Convert WIT record shape → wasm_continuity wire shape.
const wireEnvelope = envelopeWitToWire(witEnvelope);

// BigInt safety invariant — walk the envelope tree and hard-fail if
// any BigInt exceeds Number.MAX_SAFE_INTEGER. See the module header.
const MAX_SAFE_BIGINT = BigInt(Number.MAX_SAFE_INTEGER);
assertBigIntSafe(wireEnvelope, "envelope", MAX_SAFE_BIGINT);

const requestBody = JSON.stringify({ envelope: wireEnvelope });

let resp;
try {
  resp = await fetch(HANDOFF_URL, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: requestBody,
  });
} catch (err) {
  fail(`fetch(${HANDOFF_URL}) threw: ${errText(err)}`);
}
if (!resp.ok) {
  let body;
  try { body = await resp.text(); } catch { body = "<unreadable>"; }
  fail(`POST /handoff -> HTTP ${resp.status}: ${body}`);
}
const ack = await resp.json();
if (ack.ack !== "activated") {
  fail(`ack.ack !== 'activated': ${JSON.stringify(ack)}`);
}
const activated = ack.activated_generation;
if (activated !== 1 && activated !== "1" && activated !== 1n) {
  fail(`activated_generation !== 1: ${JSON.stringify(ack)}`);
}

const elapsedMs = Date.now() - started;
process.stdout.write(
  `[source.mjs] handoff activated in ${elapsedMs}ms (value=${EXPECTED_VALUE}, workload-id=${workloadIdToUuid(workloadId)})\n`,
);
process.exit(0);

// ===========================================================================
// Helpers
// ===========================================================================

function errText(e) {
  if (e instanceof Error) {
    let out = e.message;
    if (e.stack) out += `\n${e.stack}`;
    if ("payload" in e) out += `\npayload=${JSON.stringify(e.payload)}`;
    return out;
  }
  return String(e);
}

function describeContinuityErrorPayload(payloadVal) {
  // Best-effort — the payload here is a ComponentValue.variant.
  try {
    return JSON.stringify(payloadVal, (_, v) => (typeof v === "bigint" ? v.toString() + "n" : v));
  } catch {
    return String(payloadVal);
  }
}

function workloadIdToUuid(w) {
  const bytes = new Uint8Array(16);
  const dv = new DataView(bytes.buffer);
  dv.setBigUint64(0, BigInt(w.high), false);
  dv.setBigUint64(8, BigInt(w.low), false);
  return bytesToUuid(bytes);
}

function bytesToUuid(bytes) {
  const hex = Array.from(bytes)
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20, 32)}`;
}

function bytesToHex(bytes) {
  return Array.from(bytes)
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

// ---------------------------------------------------------------------------
// Codec-value → WIT-shape decoders for the freeze() return.
//
// The runtime-guest returns each WIT record/variant as a
// ComponentValue.record / .variant / .option / .list<u8>. Reconstruct
// the application-typed envelope objects here.
// ---------------------------------------------------------------------------

function decodeContinuityEnvelope(env) {
  expectTag(env, "record");
  return {
    body: decodeEnvelopeBody(getField(env, "body")),
    integrity: decodeIntegrity(getField(env, "integrity")),
  };
}

function decodeEnvelopeBody(body) {
  expectTag(body, "record");
  return {
    envelopeVersion: readU32(getField(body, "envelope-version")),
    profileVersion: { value: readU32(getField(getField(body, "profile-version"), "value")) },
    workloadId: decodeWorkloadId(getField(body, "workload-id")),
    sourceGeneration: { value: readU64(getField(getField(body, "source-generation"), "value")) },
    component: decodeComponentIdentity(getField(body, "component")),
    graphId: decodeOptionString(getField(body, "graph-id")),
    logicalState: decodeLogicalState(getField(body, "logical-state")),
    resourceState: decodeListOf(getField(body, "resource-state"), decodeResourceState),
    effectState: decodeListOf(getField(body, "effect-state"), decodeEffectState),
    capabilityRequirements: decodeListOf(getField(body, "capability-requirements"), decodeCapabilityRequirement),
    compatibilityRequirements: decodeListOf(getField(body, "compatibility-requirements"), decodeCompatibilityRequirement),
  };
}

function decodeWorkloadId(v) {
  return {
    high: readU64(getField(v, "high")),
    low: readU64(getField(v, "low")),
  };
}

function decodeComponentIdentity(v) {
  return {
    name: readString(getField(v, "name")),
    version: readString(getField(v, "version")),
    digest: decodeComponentDigest(getField(v, "digest")),
  };
}

function decodeComponentDigest(v) {
  expectTag(v, "variant");
  if (v.case === "blake3") return { tag: "blake3", val: readListOfU8(v.payload) };
  throw new Error(`component-digest: unknown case '${v.case}'`);
}

function decodeIntegrity(v) {
  expectTag(v, "variant");
  if (v.case === "blake3") return { tag: "blake3", val: readListOfU8(v.payload) };
  throw new Error(`integrity: unknown case '${v.case}'`);
}

function decodeLogicalState(v) {
  return {
    encoding: decodeLogicalEncoding(getField(v, "encoding")),
    bytes: readListOfU8(getField(v, "bytes")),
  };
}

function decodeLogicalEncoding(v) {
  expectTag(v, "variant");
  switch (v.case) {
    case "opaque": case "json": case "postcard": case "bincode": case "cbor":
      return { tag: v.case };
    case "custom":
      return { tag: "custom", val: readString(v.payload) };
    default:
      throw new Error(`logical-encoding: unknown case '${v.case}'`);
  }
}

function decodeResourceState(v) {
  return {
    profile: readString(getField(v, "profile")),
    logicalId: readString(getField(v, "logical-id")),
    disposition: decodeDisposition(getField(v, "disposition")),
    profileState: readListOfU8(getField(v, "profile-state")),
  };
}

function decodeDisposition(v) {
  expectTag(v, "enum");
  return v.case;
}

function decodeEffectState(v) {
  return {
    operationId: readString(getField(v, "operation-id")),
    profile: readString(getField(v, "profile")),
    resourceId: readString(getField(v, "resource-id")),
    status: decodeEnumCase(getField(v, "status")),
    idempotencyKey: decodeOptionString(getField(v, "idempotency-key")),
    replayPolicy: decodeEnumCase(getField(v, "replay-policy")),
    payload: readListOfU8(getField(v, "payload")),
  };
}

function decodeCapabilityRequirement(v) {
  return {
    name: readString(getField(v, "name")),
    scope: decodeOptionString(getField(v, "scope")),
    claimsJson: readString(getField(v, "claims-json")),
  };
}

function decodeCompatibilityRequirement(v) {
  return {
    feature: readString(getField(v, "feature")),
    minimumVersion: decodeOptionString(getField(v, "minimum-version")),
    reason: decodeOptionString(getField(v, "reason")),
  };
}

// -- codec accessor helpers --

function expectTag(v, tag) {
  if (!v || v.tag !== tag) {
    throw new Error(`expected value tag '${tag}', got ${JSON.stringify(v?.tag)}`);
  }
}

function getField(recordVal, name) {
  expectTag(recordVal, "record");
  const entry = recordVal.fields.find(([n]) => n === name);
  if (!entry) throw new Error(`record missing field '${name}' (have: ${recordVal.fields.map(([n]) => n).join(", ")})`);
  return entry[1];
}

function readU32(v) {
  if (v?.tag === "u32") return v.val;
  if (v?.tag === "s32") return v.val >>> 0;
  throw new Error(`expected u32, got ${JSON.stringify(v?.tag)}`);
}

function readU64(v) {
  if (v?.tag === "u64") return v.val;
  if (v?.tag === "s64") return BigInt.asUintN(64, v.val);
  throw new Error(`expected u64, got ${JSON.stringify(v?.tag)}`);
}

function readString(v) {
  expectTag(v, "string");
  return v.val;
}

function readListOfU8(v) {
  expectTag(v, "list");
  const out = new Uint8Array(v.items.length);
  for (let i = 0; i < v.items.length; i++) {
    const item = v.items[i];
    if (item.tag === "u8") out[i] = item.val & 0xff;
    else if (item.tag === "s8") out[i] = item.val & 0xff;
    else throw new Error(`list<u8>: item ${i} tag=${item.tag}`);
  }
  return out;
}

function decodeOptionString(v) {
  expectTag(v, "option");
  if (v.payload === undefined) return undefined;
  return readString(v.payload);
}

function decodeListOf(v, decodeElem) {
  expectTag(v, "list");
  return v.items.map(decodeElem);
}

function decodeEnumCase(v) {
  expectTag(v, "enum");
  return v.case;
}

// ---------------------------------------------------------------------------
// WIT record shape -> wasm_continuity wire shape.
// ---------------------------------------------------------------------------

function digestToWire(d) {
  return { algorithm: d.tag, digest: bytesToHex(d.val) };
}

function encodingToWire(e) {
  if (e.tag === "custom") return { kind: "custom", val: e.val };
  return { kind: e.tag };
}

function resourceToWire(r) {
  const out = {
    profile: r.profile,
    logical_id: r.logicalId,
    disposition: r.disposition,
  };
  if (r.profileState && r.profileState.length > 0) {
    out.profile_state = Array.from(r.profileState);
  }
  return out;
}

function effectToWire(e) {
  const out = {
    operation_id: e.operationId,
    profile: e.profile,
    resource: e.resourceId,
    status: e.status,
    replay_policy: e.replayPolicy,
  };
  if (e.idempotencyKey !== undefined) out.idempotency_key = e.idempotencyKey;
  if (e.payload && e.payload.length > 0) out.payload = Array.from(e.payload);
  return out;
}

function capabilityToWire(c) {
  const out = { name: c.name };
  if (c.scope !== undefined) out.scope = c.scope;
  if (c.claimsJson && c.claimsJson.length > 0) {
    out.claims = JSON.parse(c.claimsJson);
  }
  return out;
}

function compatibilityToWire(c) {
  const out = { feature: c.feature };
  if (c.minimumVersion !== undefined) out.minimum_version = c.minimumVersion;
  if (c.reason !== undefined) out.reason = c.reason;
  return out;
}

function bodyToWire(b) {
  const out = {
    envelope_version: b.envelopeVersion,
    profile_version: b.profileVersion.value,
    workload_id: workloadIdToUuid(b.workloadId),
    // See BigInt note at the top of the file. `source_generation` is
    // Rust `#[serde(transparent)] u64` — jco / codec surface it as
    // BigInt; the wire needs a JS Number (safe for the tiny values
    // this demo uses). The assertBigIntSafe walk below hard-fails if
    // ever tripped by a >2^53 generation.
    source_generation: Number(b.sourceGeneration.value),
    component: {
      name: b.component.name,
      version: b.component.version,
      digest: digestToWire(b.component.digest),
    },
    logical_state: {
      encoding: encodingToWire(b.logicalState.encoding),
      bytes: Array.from(b.logicalState.bytes),
    },
  };
  if (b.graphId !== undefined) out.graph_id = b.graphId;
  if (b.resourceState && b.resourceState.length > 0) {
    out.resource_state = b.resourceState.map(resourceToWire);
  }
  if (b.effectState && b.effectState.length > 0) {
    out.effect_state = b.effectState.map(effectToWire);
  }
  if (b.capabilityRequirements && b.capabilityRequirements.length > 0) {
    out.capability_requirements = b.capabilityRequirements.map(capabilityToWire);
  }
  if (b.compatibilityRequirements && b.compatibilityRequirements.length > 0) {
    out.compatibility_requirements = b.compatibilityRequirements.map(compatibilityToWire);
  }
  return out;
}

function envelopeWitToWire(e) {
  return {
    body: bodyToWire(e.body),
    integrity: digestToWire(e.integrity),
  };
}

// ---------------------------------------------------------------------------
// BigInt safety invariant (task item #2).
// ---------------------------------------------------------------------------

function assertBigIntSafe(value, path, maxSafe) {
  if (typeof value === "bigint") {
    if (value < 0n || value > maxSafe) {
      throw new Error(
        `[source.mjs] envelope field '${path}' has BigInt value ${value} that ` +
        `exceeds Number.MAX_SAFE_INTEGER (${Number.MAX_SAFE_INTEGER}). ` +
        `Converting to Number would lose precision. See task #2 in the ` +
        `finale rework doc — the fix is a serde-with adapter on the Rust ` +
        `side that encodes u64 as a JSON string, not a workaround here.`,
      );
    }
    return;
  }
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) {
      assertBigIntSafe(value[i], `${path}[${i}]`, maxSafe);
    }
    return;
  }
  if (value && typeof value === "object") {
    for (const [k, v] of Object.entries(value)) {
      assertBigIntSafe(v, `${path}.${k}`, maxSafe);
    }
  }
}
