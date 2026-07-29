// Host-provider registration for the counter guest's continuity + KV
// imports.
//
// # Simplified WIT returns (demo compromise)
//
// The host-import return signatures in
// `wit/deps/wasmos-continuity/{substrate,kv}.wit` are currently `u32`
// / `u64` status codes rather than aggregate `result<T,E>` /
// `option<T>` shapes. See those files for the code semantics and the
// wasm-cm limitation motivating the collapse. The concrete effect
// here is that this router's return codec is much simpler than the
// original: no `V.ok` / `V.err` / `V.some` / `V.none` wrapping, no
// KV variant record marshalling. Each router case just constructs a
// primitive u32/u64 ComponentValue and returns it.
//
// The wasmcm-runtime-guest CM interpreter, when the componentized
// counter guest calls into a WIT-imported host function
// (e.g. `wasmos:continuity/substrate.verify-active`), encodes the
// call's arguments as a codec `ComponentValue` frame (see
// `src/codec.mjs`) and invokes the JS closure bound to
// `wasmos:host/embedder-callbacks@0.1.0::host-call` with
//    (providerHandle, funcIdx, argBytes) -> Uint8Array
// The `providerHandle` comes from `wasmcm_register_host_provider`
// (via `driver.registerHostProvider("wasmos:continuity/substrate@0.1.0", 1)`);
// `funcIdx` is the WIT-order index of the function on that interface.
//
// This module wires the provider handles to a router that
//   1. decodes `argBytes` into ComponentValues,
//   2. translates them into the shape the wasmos-host-js protocol
//      classes expect (kebab-case → camelCase, `{tag,val}` variants),
//   3. calls the impl method,
//   4. classifies the impl's return into the appropriate status code
//      and encodes it as a primitive u32/u64 ComponentValue.
//
// This is the codec-format analogue of what wit-js-bindgen's
// `createImportBag` does for the canonical-ABI path. The
// wit-js-bindgen-generated bindings under `./generated/` still ride
// along for the shape-check test and as type-reference documentation
// (they show the WIT primitive returns in JS terms), but they don't
// get invoked at runtime — the runtime-guest never speaks canonical
// ABI to us.
//
// Function-index ordering — MUST match the tree-shaken projection the
// runtime-guest's CM interpreter assigns; the two must agree because
// a `registerHostProvider` binds a bag of N callable slots referred
// to by numeric index only, no name. Guest's tree-shaken imports (per
// `wasm-tools component wit` on the counter component):
//
//   wasmos:continuity/substrate@0.1.0 (1 func):
//     0 = verify-active
//
//   wasmos:continuity/kv@0.1.0 (2 funcs):
//     0 = create-namespace
//     1 = apply
//
// The guest does NOT import `lookup-op` (that path is host-side
// reconciliation, not guest-side).

import {
  ContinuityKvProtocol,
  FenceGuard,
  KvProtocol,
  SubstrateProtocol,
} from "@tegmentum/wasmos-host-js/node";

import {
  decodeFrame,
  encodeFrame,
} from "./codec.mjs";

// -----------------------------------------------------------------------------
// Fully-qualified WIT interface identifiers.
// -----------------------------------------------------------------------------

const SUBSTRATE_IFACE = "wasmos:continuity/substrate@0.1.0";
const KV_IFACE = "wasmos:continuity/kv@0.1.0";
// `types` is a type-only interface (records/variants/enums), no
// functions. The runtime-guest CM linker still requires it to appear
// on the imports frame — we register a zero-function provider that
// the guest never dispatches into (parity with the sandwich fixture's
// `wasi:io/poll@0.2.3` slot, which is also a marker registration).
const TYPES_IFACE = "wasmos:continuity/types@0.1.0";

// -----------------------------------------------------------------------------
// Status-code tables — MUST match the WIT `///` doc-comments in
// `wit/deps/wasmos-continuity/{substrate,kv}.wit`.
// -----------------------------------------------------------------------------

// wasmos:continuity/kv#create-namespace
const CNS_OK = 0;
const CNS_UNKNOWN_NAMESPACE = 1;
const CNS_INTERNAL = 2;

// wasmos:continuity/kv#apply
const APPLY_COMMITTED = 0;
const APPLY_REJECTED = 1;
const APPLY_UNCERTAIN = 2;
const APPLY_ERROR = 3;

// wasmos:continuity/substrate#verify-active
// 0 = not-active; non-zero = raw generation + 1 (the host offsets by
// 1 so a bootstrapped generation value of 0 is distinguishable from
// the fault sentinel). The guest subtracts 1 on receipt.
const VA_NOT_ACTIVE = 0n;

// -----------------------------------------------------------------------------
// ComponentValue helpers.
// -----------------------------------------------------------------------------

const V = {
  u32: (n) => ({ tag: "u32", val: n >>> 0 }),
  u64: (n) => ({ tag: "u64", val: typeof n === "bigint" ? n : BigInt(n) }),
  string: (s) => ({ tag: "string", val: s }),
  list: (items) => ({ tag: "list", items }),
  option: (payload) => ({ tag: "option", payload }),
  record: (fields) => ({ tag: "record", fields }),
  variant: (cases, caseName, payload) => {
    const caseIndex = cases.indexOf(caseName);
    if (caseIndex < 0) throw new Error(`variant: unknown case '${caseName}' (cases: ${cases.join(", ")})`);
    return { tag: "variant", case: caseName, caseIndex, payload };
  },
};

// -----------------------------------------------------------------------------
// Decoded-frame helpers (arg-side only — the sole side that still
// needs to look inside compound values under the simplified return
// shape).
// -----------------------------------------------------------------------------

function expect(v, tag) {
  if (!v || v.tag !== tag) {
    throw new Error(`expected value tag '${tag}', got ${JSON.stringify(v?.tag)}`);
  }
  return v;
}

function getRecordField(recordVal, name) {
  const rec = expect(recordVal, "record");
  const entry = rec.fields.find(([n]) => n === name);
  if (!entry) throw new Error(`record missing field '${name}' (have: ${rec.fields.map(([n]) => n).join(", ")})`);
  return entry[1];
}

function readOption(optVal) {
  const opt = expect(optVal, "option");
  return opt.payload; // undefined for none; the inner value for some
}

function readString(v) {
  return expect(v, "string").val;
}

function readListOfU8(v) {
  const l = expect(v, "list");
  const out = new Uint8Array(l.items.length);
  for (let i = 0; i < l.items.length; i++) {
    const item = l.items[i];
    if (item.tag === "u8") out[i] = item.val & 0xff;
    else if (item.tag === "s8") out[i] = item.val & 0xff;
    else throw new Error(`list<u8>: item ${i} tag=${item.tag}, expected 'u8'`);
  }
  return out;
}

function decodeKvOp(opVal) {
  const rec = expect(opVal, "record");
  const id = readString(getRecordField(rec, "id"));
  const idempotencyOpt = readOption(getRecordField(rec, "idempotency-key"));
  const idempotencyKey = idempotencyOpt === undefined ? undefined : readString(idempotencyOpt);
  const kindVar = expect(getRecordField(rec, "kind"), "variant");
  let kind;
  switch (kindVar.case) {
    case "get":
      kind = {
        tag: "get",
        val: {
          namespace: readString(getRecordField(kindVar.payload, "namespace")),
          key: readString(getRecordField(kindVar.payload, "key")),
        },
      };
      break;
    case "put":
      kind = {
        tag: "put",
        val: {
          namespace: readString(getRecordField(kindVar.payload, "namespace")),
          key: readString(getRecordField(kindVar.payload, "key")),
          value: readListOfU8(getRecordField(kindVar.payload, "value")),
        },
      };
      break;
    case "delete":
      kind = {
        tag: "delete",
        val: {
          namespace: readString(getRecordField(kindVar.payload, "namespace")),
          key: readString(getRecordField(kindVar.payload, "key")),
        },
      };
      break;
    default:
      throw new Error(`kv-op.kind: unknown case '${kindVar.case}'`);
  }
  return { id, idempotencyKey, kind };
}

// -----------------------------------------------------------------------------
// Return-status classifiers. The wasmos-host-js protocol classes still
// return their rich `{ tag, val }` variant shapes internally; we
// classify at this router boundary into the primitive u32/u64
// ComponentValue the WIT now declares. When the natural signatures
// are restored, this router regains the aggregate encoders — none of
// the impl code needs to change.
// -----------------------------------------------------------------------------

/** Classify a `createNamespace` return into the WIT u32 code. */
function classifyCreateNamespace(result) {
  if (result.tag === "ok") return CNS_OK;
  if (result.val?.tag === "unknown-namespace") return CNS_UNKNOWN_NAMESPACE;
  return CNS_INTERNAL;
}

/** Classify an `apply` return into the WIT u32 code. */
function classifyApply(result) {
  if (result.tag === "err") return APPLY_ERROR;
  const outcome = result.val;
  switch (outcome.tag) {
    case "committed": return APPLY_COMMITTED;
    case "rejected":  return APPLY_REJECTED;
    case "uncertain": return APPLY_UNCERTAIN;
    default: return APPLY_ERROR;
  }
}

/**
 * Encode a `verifyActive` return into the WIT u64.
 *
 * The impl still returns `{ tag: 'ok' | 'err', val: ... }`. Contract:
 *   err                           -> 0n
 *   ok(Generation{value: raw})    -> raw + 1 (the offset the guest
 *                                    subtracts to recover raw)
 * `raw === u64::MAX` (astronomically unreachable) collapses to 0n
 * rather than wrapping around.
 */
function encodeVerifyActive(result) {
  if (result.tag !== "ok") return VA_NOT_ACTIVE;
  const raw = BigInt(result.val.value);
  const MAX_U64 = (1n << 64n) - 1n;
  if (raw === MAX_U64) return VA_NOT_ACTIVE;
  return raw + 1n;
}

// -----------------------------------------------------------------------------
// Router factories.
// -----------------------------------------------------------------------------

function makeSubstrateRouter(substrate) {
  // Tree-shaken slot: 0=verify-active
  return (funcIdx, argBytes) => {
    const args = decodeFrame(argBytes);
    switch (funcIdx) {
      case 0: {
        // verify-active() -> u64
        void args;
        const result = substrate.verifyActive();
        return encodeFrame([V.u64(encodeVerifyActive(result))]);
      }
      default:
        throw new Error(`substrate: no function at slot ${funcIdx}`);
    }
  };
}

function makeContinuityKvRouter(kvProtocol) {
  // Tree-shaken slots: 0=create-namespace, 1=apply
  return (funcIdx, argBytes) => {
    const args = decodeFrame(argBytes);
    switch (funcIdx) {
      case 0: {
        // create-namespace(namespace: string) -> u32
        const ns = readString(args[0]);
        const result = kvProtocol.createNamespace(ns);
        return encodeFrame([V.u32(classifyCreateNamespace(result))]);
      }
      case 1: {
        // apply(op: kv-op) -> u32
        const op = decodeKvOp(args[0]);
        const result = kvProtocol.apply(op);
        return encodeFrame([V.u32(classifyApply(result))]);
      }
      default:
        throw new Error(`continuity/kv: no function at slot ${funcIdx}`);
    }
  };
}

// -----------------------------------------------------------------------------
// Holdout-3.5 memory-mode attach — direct raw-extern call. The loader
// at ~/git/wit-js-bindgen/examples/wasmos-embedder/src/wasmcm-runtime-guest-loader.mjs
// does not expose a wrapper for `wasmcm_host_provider_attach_memory`
// yet; call the underlying C-ABI export directly via `driver.ex`.
// -----------------------------------------------------------------------------

const STRING_ENCODING_UTF8 = 0;

// Sentinel handles — opaque to the runtime-guest. The routers registered
// via `embedderCallbacks.registerRouter` don't disambiguate memory /
// realloc by handle value today (there's exactly one guest instance in
// this fixture), so any non-zero u64 satisfies the guest's stash.
const SENTINEL_MEMORY_HANDLE = 1n;
const SENTINEL_REALLOC_HANDLE = 1n;

function attachHostProviderMemory(driver, providerHandle) {
  const errPtr = driver.alloc(16, 4);
  try {
    new Uint8Array(driver.mem.memory.buffer, errPtr, 16).fill(0);
    const ok = driver.ex.wasmcm_host_provider_attach_memory(
      providerHandle >>> 0,
      SENTINEL_MEMORY_HANDLE,
      SENTINEL_REALLOC_HANDLE,
      STRING_ENCODING_UTF8,
      errPtr,
    );
    if (ok === 0) {
      const dv = new DataView(driver.mem.memory.buffer);
      const tag = dv.getUint32(errPtr, true);
      const msgLen = dv.getUint32(errPtr + 4, true);
      const msgPtr = dv.getUint32(errPtr + 8, true);
      const msg = msgLen > 0 && msgPtr !== 0
        ? new TextDecoder("utf-8").decode(new Uint8Array(driver.mem.memory.buffer, msgPtr, msgLen))
        : "(no message)";
      throw new Error(`wasmcm_host_provider_attach_memory failed (tag=${tag}): ${msg}`);
    }
  } finally {
    driver.free(errPtr, 16);
  }
}

// -----------------------------------------------------------------------------
// Public entry.
// -----------------------------------------------------------------------------

/**
 * Register the counter guest's continuity + KV host providers with a
 * booted runtime-guest driver. Returns the raw provider handles + the
 * underlying protocol instances so the harness can drive them.
 *
 * @param {object} params
 * @param {import("./wasmcm-runtime-guest-loader.mjs").RuntimeGuestDriver} params.driver
 * @param {object} params.embedderCallbacks - `../../.../embedder-callbacks-impl.mjs`
 * @param {object} params.workloadId - `{ high: bigint, low: bigint }` matching the guest's hardcoded id
 * @param {object} [params.initialGeneration] - `{ value: bigint }`; defaults to `{ value: 0n }`
 */
export function registerContinuityProviders({
  driver,
  embedderCallbacks,
  workloadId,
  initialGeneration = { value: 0n },
}) {
  const kvBackend = new KvProtocol();
  const fence = new FenceGuard(workloadId, initialGeneration);
  const substrate = new SubstrateProtocol({ fence });
  const kvProtocol = new ContinuityKvProtocol({ kv: kvBackend });

  // Func counts reflect the guest's tree-shaken imports (see router
  // comments above): substrate={verify-active}, kv={create-namespace, apply}.
  const substrateHandle = driver.registerHostProvider(SUBSTRATE_IFACE, 1);
  const kvHandle = driver.registerHostProvider(KV_IFACE, 2);
  const typesHandle = driver.registerHostProvider(TYPES_IFACE, 0);

  // Holdout-3.5 memory-mode: attach memory context to any provider
  // that speaks memory-mode leaves (strings, lists). Substrate's sole
  // remaining func (verify-active) is scalar-only, so it doesn't need
  // one. KV's create-namespace(string) and apply(kv-op with string
  // fields) both trip the trampoline's memory-mode wall without this.
  // The u64 handles are opaque to the runtime-guest — it stashes them
  // and hands them back through host-call so the JS router can look
  // up "which memory / which realloc" it should read from / call.
  // Since we operate in the runtime-guest's own linear memory, using
  // a sentinel handle value of 1 is fine — the router doesn't
  // disambiguate.
  attachHostProviderMemory(driver, kvHandle);

  embedderCallbacks.registerRouter(substrateHandle, makeSubstrateRouter(substrate));
  embedderCallbacks.registerRouter(kvHandle, makeContinuityKvRouter(kvProtocol));

  return {
    imports: [
      { interfaceName: SUBSTRATE_IFACE, providerHandle: substrateHandle },
      { interfaceName: KV_IFACE, providerHandle: kvHandle },
      { interfaceName: TYPES_IFACE, providerHandle: typesHandle },
    ],
    substrate,
    kvProtocol,
    kvBackend,
    fence,
    substrateHandle,
    kvHandle,
    typesHandle,
  };
}
