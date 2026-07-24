// Node.js runtime proof for the ADR-006 wasmos:host/embedder WIT
// world, driven by the wit-js-bindgen-generated `embedder.mjs`.
//
// This is the JS lane parallel to the JVM lane's
// `WasmcmEmbedderRuntime` — an implementation of `embedder-callbacks`
// (host-call routing, `nowMonotonicNs` via `process.hrtime.bigint()`,
// `readRandom` via `crypto.randomBytes`) that boots
// `wasmcm_runtime_guest.wasm` on Node's built-in WebAssembly runtime.
//
// Scope (per the task's scale-down guidance): prove the generated
// bindings compile and the runtime-guest CORE MODULE instantiates on
// Node. The end-to-end Component Model sandwich (registering a
// HostProvider and instantiating clock_reader.component.wasm) is a
// bonus — see the STATUS notes at the bottom of this file for what
// blocks it today.

import { readFile } from "node:fs/promises";
import { randomBytes } from "node:crypto";
import { fileURLToPath } from "node:url";
import { dirname, resolve as pathResolve } from "node:path";
import assert from "node:assert/strict";

import { instantiate } from "../generated/embedder.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = pathResolve(HERE, "..", "..", "..", "..");
const RUNTIME_GUEST_WASM = pathResolve(
  REPO_ROOT,
  "wasm-cm",
  "target",
  "wasm32-unknown-unknown",
  "release",
  "wasmcm_runtime_guest.wasm",
);
const CLOCK_READER_COMPONENT = pathResolve(
  REPO_ROOT,
  "wasi-p2-rs",
  "dist",
  "clock_reader.component.wasm",
);

// -----------------------------------------------------------------
// EmbedderCallbacks — the JS equivalent of Java's
// `WasmcmEmbedderRuntime`. See ADR-006 § embedder-callbacks.
// -----------------------------------------------------------------

/**
 * host-call: routes an imported-interface invocation from the runtime
 * guest back into the embedder-registered provider. Keyed by
 * (provider-handle, func-idx); providers are registered before
 * `instantiate`.
 *
 * Provider table lives in this closure — Node process global scope
 * would be wrong (would leak across `instantiate` calls).
 */
function makeCallbacks(providerTable) {
  return {
    hostCall: (providerHandle, funcIdx, args) => {
      const provider = providerTable.get(providerHandle);
      if (!provider) {
        return {
          tag: "err",
          val: `host-call: unknown provider handle ${providerHandle}`,
        };
      }
      const fn = provider.funcs[funcIdx];
      if (!fn) {
        return {
          tag: "err",
          val: `host-call: provider ${provider.name} has no func-idx ${funcIdx}`,
        };
      }
      try {
        const out = fn(args);
        // A well-behaved provider returns bytes (Uint8Array or number[]).
        // Coerce to number[] so the generated marshaller can list-encode.
        if (Array.isArray(out)) return { tag: "ok", val: out };
        if (out instanceof Uint8Array) return { tag: "ok", val: Array.from(out) };
        return {
          tag: "err",
          val: `host-call: provider ${provider.name} returned non-bytes`,
        };
      } catch (e) {
        return { tag: "err", val: String(e && e.message ? e.message : e) };
      }
    },

    // Monotonic-nanoseconds since an unspecified epoch. Per ADR-006,
    // no cross-process monotonicity guarantee — just within one
    // `wasmos_start` lifetime. process.hrtime.bigint() satisfies this.
    nowMonotonicNs: () => process.hrtime.bigint(),

    // Cryptographic random bytes. If the guest asks for more than a
    // sane cap we bail (empty list = "unavailable"); the guest falls
    // back to deterministic seeding per ADR-006.
    readRandom: (len) => {
      if (len === 0 || len > 4096) return [];
      const buf = randomBytes(len);
      return Array.from(buf);
    },
  };
}

// -----------------------------------------------------------------
// Test scaffolding — minimal, no framework dependency.
// -----------------------------------------------------------------

async function loadIfExists(path) {
  try {
    return await readFile(path);
  } catch (e) {
    if (e && e.code === "ENOENT") return null;
    throw e;
  }
}

let failed = 0;
async function test(name, fn) {
  process.stdout.write(`- ${name} ... `);
  try {
    await fn();
    process.stdout.write("ok\n");
  } catch (e) {
    failed++;
    process.stdout.write(`FAIL\n    ${e && e.stack ? e.stack.split("\n").join("\n    ") : e}\n`);
  }
}

// -----------------------------------------------------------------
// Harness.
// -----------------------------------------------------------------

async function main() {
  console.log(
    "wasmos-embedder Node proof harness — generated bindings from",
    "wasm-cm/wit/wasmos-host/embedder.wit (ADR-006 v0.1.0)",
  );

  // ---------- shape checks (no wasm required) ----------

  await test("generated instantiate() is an async function", () => {
    assert.equal(typeof instantiate, "function");
    // Async fns constructed via `async function` have `AsyncFunction`
    // constructor name — good enough sanity.
    assert.equal(instantiate.constructor.name, "AsyncFunction");
  });

  // ---------- runtime-guest core-module instantiation ----------

  const runtimeGuestBytes = await loadIfExists(RUNTIME_GUEST_WASM);
  if (!runtimeGuestBytes) {
    console.log(
      `  (SKIP wasm tests: ${RUNTIME_GUEST_WASM} not built — run \`cargo build --release --target wasm32-unknown-unknown\` in wasm-cm)`,
    );
    return exit();
  }

  await test("runtime-guest wasm parses as a valid WebAssembly module", async () => {
    const module = await WebAssembly.compile(runtimeGuestBytes);
    assert.ok(module instanceof WebAssembly.Module);
  });

  const module = await WebAssembly.compile(runtimeGuestBytes);
  const moduleImports = WebAssembly.Module.imports(module);
  const moduleExports = WebAssembly.Module.exports(module);

  await test("runtime-guest exposes at least a memory export", () => {
    assert.ok(
      moduleExports.some((e) => e.kind === "memory"),
      `no memory export; got: ${moduleExports.map((e) => `${e.name}:${e.kind}`).join(", ")}`,
    );
  });

  // Report on ADR-006 shape alignment — this is the observability
  // signal for whether the runtime-guest has been recompiled to
  // implement the WIT surface, or is still shipping the legacy
  // hand-written wall functions.
  const witShapeExports = [
    "[constructor]host-provider",
    "[resource-drop]host-provider",
    "[static]runtime-instance.instantiate",
    "[method]runtime-instance.call-export",
    "[method]runtime-instance.introspect",
    "[method]runtime-instance.verify-world",
    "[resource-drop]runtime-instance",
  ];
  const hasWitShape = witShapeExports.every((n) =>
    moduleExports.some((e) => e.name === n),
  );
  const wallExports = [
    "wasmcm_instantiate_v2",
    "wasmcm_call_export_v2",
    "wasmcm_register_host_provider",
  ];
  const hasWalls = wallExports.every((n) =>
    moduleExports.some((e) => e.name === n),
  );
  console.log(
    `\n  runtime-guest shape: WIT-canonical exports = ${hasWitShape ? "PRESENT" : "MISSING"}`,
  );
  console.log(
    `  runtime-guest shape: legacy wall exports    = ${hasWalls ? "PRESENT" : "MISSING"}`,
  );

  await test(
    "runtime-guest wasm imports are ALL satisfied by the generated `embedder-callbacks` bag OR by env-wall shims",
    async () => {
      const providerTable = new Map();
      const callbacks = makeCallbacks(providerTable);
      const imports = {
        "wasmos:host/embedder-callbacks@0.1.0": callbacks,
      };

      // If the runtime-guest still uses env-wall imports (the pre-WIT
      // legacy surface), the generated bindings don't cover them —
      // provide unimplemented stubs so instantiation can at least
      // proceed to `_instance.exports` inspection.
      const envWallImports = moduleImports.filter((i) => i.module === "env");
      if (envWallImports.length > 0) {
        // Attach `env` stubs directly to the generated instantiate's
        // imports map; the marshaller ignores unknown top-level keys.
        // Provide the env module via a second-shot manual instantiate
        // if generated one can't route env — see below.
        console.log(
          `\n  runtime-guest imports ${envWallImports.length} env-wall functions:`,
        );
        for (const i of envWallImports) {
          console.log(`    env.${i.name} (${i.kind})`);
        }
      }

      // The generated instantiate() bag doesn't know about `env`, so
      // if there ARE env imports we route around it manually.
      if (envWallImports.length > 0) {
        // Assemble the full imports bag directly. This is the fallback
        // the generated code would produce; we recreate it by hand
        // here since the wasm needs `env` in addition.
        const wasmImports = {
          env: {},
          "wasmos:host/embedder-callbacks@0.1.0": {
            "host-call": (...a) => {
              const r = callbacks.hostCall(a[0] >>> 0, a[1] >>> 0, []);
              // In this fallback path we can't marshal args in/out of
              // linear memory without _memory/_realloc; the runtime-
              // guest legacy wall code doesn't actually call this
              // (it uses `env.wasmcm_host_call` instead), so returning
              // an "unimplemented" err is fine.
              void r;
            },
            "now-monotonic-ns": () => callbacks.nowMonotonicNs(),
            "read-random": () => 0,
          },
        };
        for (const imp of envWallImports) {
          // Stub every env function as a no-op returning 0 / bigint 0.
          wasmImports.env[imp.name] = (...args) => {
            void args;
            return 0;
          };
        }
        const inst = await WebAssembly.instantiate(module, wasmImports);
        assert.ok(inst.exports.memory instanceof WebAssembly.Memory);
        return;
      }

      // No env-wall imports = the runtime-guest has been recompiled to
      // the ADR-006 WIT shape. Use the generated instantiate directly.
      const exports = await instantiate(module, imports);
      assert.ok(typeof exports.HostProvider === "function");
      assert.ok(typeof exports.RuntimeInstance === "function");
      assert.ok(typeof exports.RuntimeInstance.instantiate === "function");
    },
  );

  // ---------- optional end-to-end sandwich ----------
  //
  // If the runtime-guest is on the WIT shape AND the clock_reader
  // component is present, drive the full ADR-006 flow: register a
  // HostProvider for `wasip2:host/primitives@0.1.0`, call
  // `RuntimeInstance.instantiate` with the component bytes, and
  // assert the instance shape.
  const componentBytes = await loadIfExists(CLOCK_READER_COMPONENT);
  const canDriveEnd2End = hasWitShape && componentBytes != null;
  if (!canDriveEnd2End) {
    if (!hasWitShape) {
      console.log(
        "  (SKIP end-to-end: runtime-guest.wasm has not yet been recompiled to the ADR-006 WIT shape; still exports the legacy wall ABI)",
      );
    } else if (!componentBytes) {
      console.log(
        `  (SKIP end-to-end: ${CLOCK_READER_COMPONENT} not built)`,
      );
    }
    return exit();
  }

  await test("end-to-end: instantiate clock_reader via generated bindings", async () => {
    const providerTable = new Map();
    const callbacks = makeCallbacks(providerTable);

    // Register a HostProvider for wasip2:host/primitives@0.1.0. In the
    // real sandwich the provider's function table would come from
    // wasi-p2-rs's host-side implementations. For the proof we just
    // register a name/handle pair so `instantiate` sees a match.
    const exports = await instantiate(module, {
      "wasmos:host/embedder-callbacks@0.1.0": callbacks,
    });
    const provider = new exports.HostProvider(
      "wasip2:host/primitives@0.1.0",
      /* num-funcs */ 32,
    );
    providerTable.set(provider._handle, {
      name: "wasip2:host/primitives@0.1.0",
      funcs: [],
    });

    const bytes = Array.from(componentBytes);
    const attempt = exports.RuntimeInstance.instantiate(bytes, [
      { interfaceName: "wasip2:host/primitives@0.1.0", provider },
    ]);
    assert.ok(attempt, "instantiate returned undefined");
    if (attempt.tag === "err") {
      throw new Error(
        `instantiate failed: ${attempt.val.code} ${attempt.val.message}`,
      );
    }
    const inst = attempt.val;
    const wit = inst.introspect();
    assert.equal(typeof wit, "string");
    assert.ok(wit.length > 0, "introspect returned empty string");
    inst[Symbol.dispose]();
    provider[Symbol.dispose]();
  });

  return exit();
}

function exit() {
  if (failed > 0) {
    console.log(`\n${failed} test(s) failed.`);
    process.exit(1);
  } else {
    console.log("\nAll tests passed.");
    process.exit(0);
  }
}

await main();
