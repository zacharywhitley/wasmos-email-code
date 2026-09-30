/**
 * End-to-end instantiation test for `dist/wasmos-init.wasm`.
 *
 * Reads the artifact `just wasmos-init` publishes, runs it through
 * {@link instantiateWasmosInit}, and asserts the state machine
 * reaches RUNNING (status 0) with an empty config.
 *
 * When the artifact is absent the test skips with an actionable
 * message rather than failing — CI images without the wasm32 toolchain
 * are expected to hit the skip path.
 */

import { existsSync, readFileSync, statSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

import { describe, expect, it } from "vitest";

import { ShimError } from "./errors.js";
import {
  WASMOS_INIT_STATUS,
  describeWasmosInitStatus,
  encodeWasmosInitConfig,
  instantiateWasmosInit,
} from "./wasmos-init.js";

const HERE = dirname(fileURLToPath(import.meta.url));
// packages/wasmos-deployment-boot/src → ../../.. == repo root
const REPO_ROOT = resolve(HERE, "../../..");
const WASMOS_INIT_PATH = resolve(REPO_ROOT, "dist/wasmos-init.wasm");

function loadWasmosInit(): Uint8Array | null {
  if (!existsSync(WASMOS_INIT_PATH)) return null;
  const st = statSync(WASMOS_INIT_PATH);
  if (!st.isFile() || st.size === 0) return null;
  return new Uint8Array(readFileSync(WASMOS_INIT_PATH));
}

describe("encodeWasmosInitConfig", () => {
  it("emits a valid empty envelope: magic + version + zero fields", () => {
    const bytes = encodeWasmosInitConfig();
    expect(bytes.byteLength).toBe(12);
    const view = new DataView(bytes.buffer);
    // little-endian 0x4954_494E aka "INIT" reversed on the wire.
    expect(view.getUint32(0, /* littleEndian */ true)).toBe(0x4954_494e);
    expect(view.getUint32(4, true)).toBe(1);
    expect(view.getUint32(8, true)).toBe(0);
  });

  it("packs runtime + desiredSystem fields deterministically", () => {
    const bytes = encodeWasmosInitConfig({
      runtime: {
        provider: "wasmtime",
        featuresWanted: ["simd", "threads"],
        allowProvisioning: true,
      },
      desiredSystem: { required: ["component-model"] },
      controlPlane: "tenant-a-cp",
    });
    // header (12) + 5 fields each with 8-byte prefix + payload:
    //   provider="wasmtime" (8)
    //   features="simd,threads" (12)
    //   allow_provisioning=[1] (1)
    //   required="component-model" (15)
    //   controlPlane="tenant-a-cp" (11)
    // = 12 + 5*8 + 8 + 12 + 1 + 15 + 11 = 99
    expect(bytes.byteLength).toBe(99);

    const view = new DataView(bytes.buffer);
    expect(view.getUint32(0, true)).toBe(0x4954_494e);
    expect(view.getUint32(4, true)).toBe(1);
    expect(view.getUint32(8, true)).toBe(5);
  });

  it("skips empty CSV lists rather than emitting a zero-length payload", () => {
    // An empty featuresWanted array must not produce a field — the
    // decoder would accept it, but the invariant we want is that an
    // "unset" field never lands on the wire.
    const bytes = encodeWasmosInitConfig({
      runtime: { featuresWanted: [] },
      desiredSystem: { preferred: [], optional: [] },
    });
    expect(bytes.byteLength).toBe(12);
    const view = new DataView(bytes.buffer);
    expect(view.getUint32(8, true)).toBe(0);
  });
});

describe("instantiateWasmosInit (real dist/wasmos-init.wasm)", () => {
  const bytes = loadWasmosInit();

  if (!bytes) {
    it.skip(`dist/wasmos-init.wasm not built — run 'just wasmos-init' from the repo root (looked at ${WASMOS_INIT_PATH})`, () => {
      // Skip surfaces the reason in the vitest report.
    });
    return;
  }

  it("compiles, instantiates, and reaches RUNNING with an empty config", async () => {
    const result = await instantiateWasmosInit(bytes);
    expect(
      result.status,
      `expected status=0 (RUNNING); got ${result.status} (${describeWasmosInitStatus(result.status)})`,
    ).toBe(WASMOS_INIT_STATUS.ok);
    expect(result.instance.exports["init"]).toBeInstanceOf(Function);
    expect(result.instance.exports["memory"]).toBeInstanceOf(WebAssembly.Memory);
    expect(result.module).toBeInstanceOf(WebAssembly.Module);
  });

  it("reports config-decode when the caller ships obviously wrong bytes", async () => {
    // Bypass encodeWasmosInitConfig to feed the guest raw garbage.
    // We reuse the instantiator by pre-compiling once and then
    // driving the exports directly to hit the decode path.
    const module = await WebAssembly.compile(new Uint8Array(bytes));
    const instance = await WebAssembly.instantiate(module, {});
    const memory = instance.exports["memory"] as WebAssembly.Memory;
    const init = instance.exports["init"] as (p: number, l: number) => number;

    const previousPages = memory.grow(1);
    const ptr = previousPages * 65536;
    const view = new Uint8Array(memory.buffer);
    // Wrong magic — guaranteed ConfigDecode.
    view.set(new Uint8Array([0xff, 0xff, 0xff, 0xff, 1, 0, 0, 0, 0, 0, 0, 0]), ptr);

    const status = init(ptr, 12);
    expect(status).toBe(WASMOS_INIT_STATUS.configDecode);
  });

  it("reuses a caller-supplied pre-compiled module", async () => {
    const module = await WebAssembly.compile(new Uint8Array(bytes));
    const result = await instantiateWasmosInit(bytes, { module });
    expect(result.status).toBe(WASMOS_INIT_STATUS.ok);
    expect(result.module).toBe(module);
  });

  it("rejects the module if it declares any imports", async () => {
    // Craft a tiny wasm module that DOES declare an import so we
    // exercise the shim's import-guard branch without touching the
    // real wasmos-init artifact.
    const wasmWithImport = new Uint8Array([
      // magic + version
      0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
      // type section: [] -> []
      0x01, 0x04, 0x01, 0x60, 0x00, 0x00,
      // import section: import "env" "foo" as func 0 of type 0
      0x02, 0x0b, 0x01,
      0x03, 0x65, 0x6e, 0x76,
      0x03, 0x66, 0x6f, 0x6f,
      0x00, 0x00,
    ]);
    let caught: unknown;
    try {
      await instantiateWasmosInit(wasmWithImport);
    } catch (err) {
      caught = err;
    }
    if (!(caught instanceof ShimError)) {
      throw new Error(`expected ShimError, got ${String(caught)}`);
    }
    expect(caught.tag).toBe("internal-error");
    expect(caught.message).toContain("env::foo");
  });
});
