// Browser (chromium) source-side harness for the Phase 4 cross-runtime
// freeze/restore handoff demo. The delta from the Node fixture is
// intentionally tiny — only the file-load and lifecycle-status surface
// change here; every other module is imported verbatim.
//
// See the sibling `../e2e-node-to-wasmtime/src/source.mjs` for the full
// architectural narrative (jco-free, raw runtime-guest, provider
// registration + memory attach, freeze/POST/ack). This file is the
// browser lane of the same script:
//
//   1. Read `handoff`/`expected` query params off `location.search`.
//   2. `fetch()` the raw wasmcm_runtime_guest.wasm + counter guest .wasm
//      (both served over HTTP by the Rust orchestrator's static server).
//   3. Import the runtime-guest loader, embedder-callbacks, and the
//      continuity-provider registration + codec via relative path from
//      the Node fixture so both fixtures stay in lockstep.
//   4. Boot + register providers + parseComponent (with the same
//      cabi_realloc large-bytes path source.mjs documents) +
//      instantiate + drive counter increments + freeze.
//   5. POST the wire envelope. Assert `activated_generation === 1`.
//   6. Publish DONE / FAILED into `<div id="status">` and on
//      `window.__demoStatus` so the Playwright driver can observe both.
//
// # Bundling notes
//
// The bundler entry is this file. `src/build.mjs` esbuild-bundles it
// with the following aliases (see that file for the definitive list):
//
//   * `node:fs/promises`             -> src/shims/fs.mjs
//     (unused in the browser flow; the loader statically imports readFile
//     for a helper we never call)
//   * `node:crypto`                  -> src/shims/crypto.mjs
//     (unused in the counter workload; ditto for readRandom /
//     randomFillSync)
//   * `@tegmentum/wasmos-host-js/node` -> `@tegmentum/wasmos-host-js/browser`
//     (the shared continuity-provider.mjs imports the `/node` subpath;
//     the exported class names are identical across `/node` and
//     `/browser`, so the alias is safe and lets us reuse the file
//     verbatim.)
//
// The banner esbuild injects also polyfills `process.hrtime.bigint` —
// needed because embedder-callbacks-impl.mjs's `nowMonotonicNs` uses it;
// again, unused in this flow, but statically referenced.

import { bootRuntimeGuest } from "../../../../../wit-js-bindgen/examples/wasmos-embedder/src/wasmcm-runtime-guest-loader.mjs";
import * as embedderCallbacks from "../../../../../wit-js-bindgen/examples/wasmos-embedder/src/embedder-callbacks-impl.mjs";

// Reuse the Node fixture's provider registration + codec verbatim —
// they're workload-shape-specific, not runtime-specific, and the whole
// point of the browser fixture is to prove the same JS drives cross-
// runtime handoff regardless of the embedder.
import { registerContinuityProviders } from "../../e2e-node-to-wasmtime/src/continuity-provider.mjs";
import { decodeFrame, encodeFrame } from "../../e2e-node-to-wasmtime/src/codec.mjs";

// -----------------------------------------------------------------------------
// Status surface — the Playwright test polls both a DOM node and a JS
// global. The DOM node is authoritative; the global carries structured
// diagnostics for the test harness to include in failure output.
// -----------------------------------------------------------------------------

const statusEl = () => document.getElementById("status");

function setStatus(text, extra) {
  const el = statusEl();
  if (el) el.textContent = text;
  window.__demoStatus = {
    text,
    at: Date.now(),
    ...(extra || {}),
  };
}

function fail(msg, extra) {
  const line = `FAILED: ${msg}`;
  // eslint-disable-next-line no-console
  console.error(`[browser-main] ${line}`, extra || "");
  setStatus(line, { error: msg, ...(extra || {}) });
  // Do NOT throw beyond the top-level: Playwright detects DONE/FAILED via
  // the status div; unhandled promise rejections show up as console
  // errors but don't block the test poll.
}

// -----------------------------------------------------------------------------
// Fixed workload id the guest hardcodes — must match the counter
// guest's `WORKLOAD_ID_UUID`. Duplicated (not imported) because
// this constant is a demo invariant, not derived state.
// -----------------------------------------------------------------------------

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

// -----------------------------------------------------------------------------
// Main.
// -----------------------------------------------------------------------------

async function main() {
  setStatus("BOOTING");

  const params = new URLSearchParams(location.search);
  const handoffUrl = params.get("handoff");
  const expectedRaw = params.get("expected");
  if (!handoffUrl) return fail("missing 'handoff' query param");
  if (!expectedRaw) return fail("missing 'expected' query param");
  const expectedValue = Number(expectedRaw);
  if (!Number.isInteger(expectedValue) || expectedValue < 0) {
    return fail(`'expected' must be a non-negative integer, got '${expectedRaw}'`);
  }

  const started = performance.now();

  // -- 1. Fetch the raw wasmcm_runtime_guest.wasm and counter guest .wasm.
  //
  // Both files are served by the Rust orchestrator's static server on
  // paths hard-coded relative to the fixture root (see the .rs test).
  setStatus("FETCH_WASM");
  let runtimeGuestBytes;
  let guestBytes;
  try {
    const [rg, g] = await Promise.all([
      fetch("./wasm/wasmcm_runtime_guest.wasm").then(assertOk("runtime-guest .wasm")),
      fetch("./wasm/guest_continuity_counter.wasm").then(assertOk("guest counter .wasm")),
    ]);
    runtimeGuestBytes = new Uint8Array(await rg.arrayBuffer());
    guestBytes = new Uint8Array(await g.arrayBuffer());
  } catch (err) {
    return fail(`fetch wasm blobs: ${errText(err)}`);
  }

  // -- 2. Boot the runtime-guest.
  setStatus("BOOT_RUNTIME_GUEST");
  let boot;
  try {
    boot = await bootRuntimeGuest(runtimeGuestBytes);
  } catch (err) {
    return fail(`bootRuntimeGuest failed: ${errText(err)}`);
  }

  // -- 3. Register host providers.
  setStatus("REGISTER_PROVIDERS");
  const workloadId = workloadIdFromBytes(GUEST_WORKLOAD_ID_BYTES);
  let providers;
  try {
    providers = registerContinuityProviders({
      driver: boot.driver,
      embedderCallbacks,
      workloadId,
      initialGeneration: { value: 0n },
    });
  } catch (err) {
    return fail(`registerContinuityProviders failed: ${errText(err)}`);
  }

  // -- 4. Parse + instantiate the counter component.
  setStatus("PARSE_COMPONENT");
  let componentHandle;
  try {
    componentHandle = parseComponentLarge(boot, guestBytes);
  } catch (err) {
    return fail(`runtime-guest parseComponent(counter) failed: ${errText(err)}`);
  }

  setStatus("INSTANTIATE_COMPONENT");
  let instanceHandle;
  try {
    instanceHandle = boot.driver.instantiateWithImports(
      componentHandle,
      providers.imports,
    );
  } catch (err) {
    return fail(`runtime-guest instantiateWithImports(counter) failed: ${errText(err)}`);
  }

  // -- 5. Drive the counter to `expectedValue`.
  setStatus("DRIVE_COUNTER");
  const COUNTER_IFACE = "wasmos:continuity/counter@0.1.0";
  const FREEZE_IFACE = "wasmos:continuity/freeze@0.1.0";

  function callExport(iface, fn, argValues) {
    const argFrame = argValues.length === 0 ? encodeFrame([]) : encodeFrame(argValues);
    const rawResult = boot.driver.callExport(instanceHandle, `${iface}#${fn}`, argFrame);
    if (rawResult.byteLength === 0) return [];
    return decodeFrame(rawResult);
  }

  try {
    for (let i = 1; i <= expectedValue; i++) {
      const out = callExport(COUNTER_IFACE, "increment", []);
      if (out.length !== 1) throw new Error(`increment step ${i} expected 1 result value, got ${out.length}`);
      const r = out[0];
      if (r.tag !== "result") throw new Error(`increment step ${i} expected result, got ${r.tag}`);
      if (!r.ok) throw new Error(`increment step ${i} returned err: ${JSON.stringify(r.payload)}`);
      const observed = r.payload.val;
      if (observed !== BigInt(i)) {
        throw new Error(`increment step ${i} returned ${observed}, expected ${i}n`);
      }
    }
    const valOut = callExport(COUNTER_IFACE, "value", []);
    if (valOut.length !== 1 || valOut[0].tag !== "u64") {
      throw new Error(`counter.value expected u64, got ${JSON.stringify(valOut)}`);
    }
    if (valOut[0].val !== BigInt(expectedValue)) {
      throw new Error(`counter.value returned ${valOut[0].val}, expected ${BigInt(expectedValue)}`);
    }
  } catch (err) {
    return fail(`drive counter: ${errText(err)}`);
  }

  // -- 6. Freeze.
  setStatus("FREEZE");
  const freezeCtxRecord = {
    tag: "record",
    fields: [
      ["reason", { tag: "option", payload: { tag: "string", val: "browser-to-wasmtime-demo" } }],
    ],
  };
  let freezeOut;
  try {
    freezeOut = callExport(FREEZE_IFACE, "freeze", [freezeCtxRecord]);
  } catch (err) {
    return fail(`freeze() threw: ${errText(err)}`);
  }
  if (freezeOut.length !== 1 || freezeOut[0].tag !== "result") {
    return fail(`freeze() expected 1 result value, got ${JSON.stringify(freezeOut)}`);
  }
  if (!freezeOut[0].ok) {
    return fail(`freeze() returned err: ${describeContinuityErrorPayload(freezeOut[0].payload)}`);
  }

  // -- 7. Envelope → wire; POST.
  setStatus("BUILD_ENVELOPE");
  let wireEnvelope;
  try {
    const witEnvelope = decodeContinuityEnvelope(freezeOut[0].payload);
    wireEnvelope = envelopeWitToWire(witEnvelope);
    const MAX_SAFE_BIGINT = BigInt(Number.MAX_SAFE_INTEGER);
    assertBigIntSafe(wireEnvelope, "envelope", MAX_SAFE_BIGINT);
  } catch (err) {
    return fail(`build wire envelope: ${errText(err)}`);
  }

  setStatus("POST_HANDOFF");
  let resp;
  try {
    resp = await fetch(handoffUrl, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ envelope: wireEnvelope }),
    });
  } catch (err) {
    return fail(`fetch(${handoffUrl}) threw: ${errText(err)}`);
  }
  if (!resp.ok) {
    let body;
    try {
      body = await resp.text();
    } catch {
      body = "<unreadable>";
    }
    return fail(`POST /handoff -> HTTP ${resp.status}: ${body}`);
  }
  let ack;
  try {
    ack = await resp.json();
  } catch (err) {
    return fail(`ack JSON parse: ${errText(err)}`);
  }
  if (ack.ack !== "activated") {
    return fail(`ack.ack !== 'activated': ${JSON.stringify(ack)}`);
  }
  const activated = ack.activated_generation;
  if (activated !== 1 && activated !== "1" && activated !== 1n) {
    return fail(`activated_generation !== 1: ${JSON.stringify(ack)}`);
  }

  const elapsedMs = Math.round(performance.now() - started);
  setStatus("DONE", {
    elapsedMs,
    expectedValue,
    ack,
  });
  // eslint-disable-next-line no-console
  console.log(`[browser-main] handoff activated in ${elapsedMs}ms`);
}

main().catch((err) => fail(`unhandled top-level: ${errText(err)}`));

// ===========================================================================
// Component-bytes parse workaround — same 64 KiB dispatch-scratch cap as the
// Node fixture. See the sibling source.mjs::parseComponentLarge for the
// explanation; this is a straight copy — the wire is runtime-agnostic.
// ===========================================================================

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
  const errPtr = ex.wasmcm_alloc(16, 4) >>> 0;
  try {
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
    if (bytesPtr !== 0) cabiRealloc(bytesPtr, src.length, 1, 0);
  }
}

// ===========================================================================
// Envelope decoders + WIT → wire encoders. Straight copies from
// source.mjs — no runtime-specific behaviour. Duplicated (not imported)
// so this file stays a single self-contained entry point for the bundler.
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

function assertOk(what) {
  return (resp) => {
    if (!resp.ok) {
      throw new Error(`fetch ${what}: HTTP ${resp.status} ${resp.statusText}`);
    }
    return resp;
  };
}

function describeContinuityErrorPayload(payloadVal) {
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
    case "opaque":
    case "json":
    case "postcard":
    case "bincode":
    case "cbor":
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

function assertBigIntSafe(value, path, maxSafe) {
  if (typeof value === "bigint") {
    if (value < 0n || value > maxSafe) {
      throw new Error(
        `[browser-main] envelope field '${path}' has BigInt value ${value} that ` +
          `exceeds Number.MAX_SAFE_INTEGER (${Number.MAX_SAFE_INTEGER}). ` +
          `Converting to Number would lose precision.`,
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
