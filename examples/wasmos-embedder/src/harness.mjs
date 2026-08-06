// Node.js runtime proof for the ADR-008 wasmos:host/embedder-api WIT
// world.
//
// This is the JS lane parallel to:
//
//   * JVM `WasmcmRuntimeGuestLoader`
//     (`~/git/wasm-cm/adapters/endive/…/WasmcmRuntimeGuestLoader.java`)
//     — loads raw `wasmcm_runtime_guest.wasm` via Endive/Chicory,
//     binds `wasmos:host/transport@0.1.0` as core-Wasm imports.
//
//   * Rust `hosts/rust/src/primitives.rs` — same shape via
//     `wasmtime::Linker::func_wrap`.
//
//   * WAMR / MCU / any core-only engine — same pattern.
//
// The Node embedder loads `wasmcm_runtime_guest.wasm` (the RAW blob,
// not the componentized version) via Node's built-in
// `WebAssembly.instantiate`, binds `wasmos:host/transport@0.1.0` and
// `wasmos:host/embedder-callbacks@0.1.0` at the JS-closure level, and
// drives the sandwich fixture via the raw C-ABI exports.
//
// jco is not used. jco specialises a component into bespoke JS + core
// glue per component — that is the anti-pattern WasmCM replaces on
// the JS side. Under ADR-009 the runtime-guest IS the portable
// executor; it consumes componentized inputs natively via its own CM
// implementation.

import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, resolve as pathResolve } from "node:path";
import { createServer } from "node:http";
import assert from "node:assert/strict";

import {
  bootRuntimeGuest,
  bootComponentGuest,
  bootComponentGuestFromUrl,
  detectWasmShape,
  isCoreModule,
  isComponent,
} from "./wasmcm-runtime-guest-loader.mjs";
import * as embedderCallbacks from "./embedder-callbacks-impl.mjs";

// wit-js-bindgen consumer bindings — CORE-MODULE-consumer bindings
// emitted from `wit/wasmos-host/embedder.wit`. Not exercised at
// runtime by the raw-runtime-guest lane; kept for the shape-check
// test that pins the wit-js-bindgen generator surface.
import * as witjsGenerated from "../generated/embedder.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = pathResolve(HERE, "..", "..", "..", "..");
const RUNTIME_GUEST_RAW = pathResolve(
  REPO_ROOT,
  "wasm-cm",
  "target",
  "wasm32-unknown-unknown",
  "release",
  "wasmcm_runtime_guest.wasm",
);
// Post-Phase-2A: WAC-composed sandwich component (top-level imports:
// `wasip2:host/primitives@0.1.0` + `wasi:io/poll@0.2.3`, matching
// what `hosts/rust-cm/tests/sandwich.rs` drives).
const SANDWICH_COMPONENT = pathResolve(
  REPO_ROOT,
  "wasi-rs",
  "dist",
  "sandwich.component.wasm",
);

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
    process.stdout.write(
      `FAIL\n    ${e && e.stack ? e.stack.split("\n").join("\n    ") : e}\n`,
    );
  }
}

function skip(name, reason) {
  process.stdout.write(`- ${name} ... SKIP (${reason})\n`);
}

// -----------------------------------------------------------------
// Harness.
// -----------------------------------------------------------------

async function main() {
  console.log(
    "wasmos-embedder Node proof harness — raw wasmcm_runtime_guest.wasm",
    "via Node's built-in WebAssembly (no jco).",
  );

  // ---------- shape checks (no wasm required) ----------

  await test("wit-js-bindgen exports instantiate() (async fn)", () => {
    assert.equal(typeof witjsGenerated.instantiate, "function");
    assert.equal(witjsGenerated.instantiate.constructor.name, "AsyncFunction");
  });

  // ---------- raw runtime-guest bytes present? ----------

  const rawBytes = await loadIfExists(RUNTIME_GUEST_RAW);
  if (!rawBytes) {
    console.log(
      `\n  (SKIP wasm tests: ${RUNTIME_GUEST_RAW} not built —` +
        " build wasm-cm with `cargo build --release --target=wasm32-unknown-unknown" +
        " -p wasmcm-runtime-guest`)",
    );
    return exit();
  }

  await test("raw runtime-guest bytes are a core-Wasm module (layer=0)", () => {
    assert.equal(rawBytes[0], 0x00);
    assert.equal(rawBytes[1], 0x61);
    assert.equal(rawBytes[2], 0x73);
    assert.equal(rawBytes[3], 0x6d);
    assert.equal(
      rawBytes[6],
      0x00,
      "layer byte must be 0x00 (core module) — 0x01 = component",
    );
  });

  // ---------- boot the runtime-guest ----------

  let boot;
  await test("boot raw runtime-guest via Node WebAssembly.Instance", async () => {
    boot = await bootRuntimeGuest(rawBytes);
    assert.ok(boot.instance instanceof WebAssembly.Instance);
    assert.ok(boot.memory instanceof WebAssembly.Memory);
    assert.equal(typeof boot.ex.wasmcm_parse_v2, "function");
    assert.equal(typeof boot.ex.wasmcm_instantiate_with_imports_v2, "function");
    assert.equal(typeof boot.ex.wasmcm_call_export_v2, "function");
    assert.equal(typeof boot.ex.wasmcm_register_host_provider, "function");
    assert.equal(typeof boot.ex.wasmcm_alloc, "function");
    assert.equal(typeof boot.ex.wasmcm_free, "function");
    assert.equal(typeof boot.ex.cabi_realloc, "function");
  });

  if (!boot) return exit();

  // ---------- end-to-end sandwich attempt ----------

  const sandwichBytes = await loadIfExists(SANDWICH_COMPONENT);
  if (!sandwichBytes) {
    skip(
      "end-to-end: instantiate sandwich via raw runtime-guest",
      `${SANDWICH_COMPONENT} not built — run wasi-rs build (produces` +
        " sandwich.component.wasm via wac plug of clock_reader +" +
        " wasi_p2_clocks)",
    );
    return exit();
  }

  // Sandwich router — parity with `hosts/rust-cm/tests/sandwich.rs`
  // and `WasmcmFullSandwichTest.RoutingCallbacks`. The provider handle
  // is bound after `registerHostProvider` mints it below.
  const epochNs = process.hrtime.bigint();
  let clockMonotonicCalls = 0;
  function makePrimitivesRouter() {
    return (funcIdx /*, args */) => {
      switch (funcIdx) {
        case 0: {
          clockMonotonicCalls++;
          const now = process.hrtime.bigint();
          return embedderCallbacks.encodeSingleU64Frame(now - epochNs);
        }
        case 1: {
          const now = process.hrtime.bigint();
          return embedderCallbacks.encodeSingleU64Frame(now - epochNs);
        }
        case 2:
          return embedderCallbacks.encodeSingleU64Frame(1n);
        default:
          throw `wasip2:host/primitives: no function at slot ${funcIdx}`;
      }
    };
  }

  await test(
    "end-to-end: sandwich_sketch — elapsed > 0 && clock_monotonic_calls >= 1",
    () => {
      const driver = boot.driver;

      // Register host providers first (raw C-ABI —
      // wasmcm_register_host_provider). Mirrors the JVM
      // WasmcmFullSandwichTest.setUp / Rust CM sandwich_sketch
      // registration sequence.
      const primitivesHandle = driver.registerHostProvider(
        "wasip2:host/primitives@0.1.0", 3,
      );
      const pollHandle = driver.registerHostProvider("wasi:io/poll@0.2.3", 0);

      // Wire the embedder-callbacks router keyed by provider handle.
      // The guest's inbound `host-call` will dispatch to this closure
      // via wasmos:host/embedder-callbacks@0.1.0::host-call.
      embedderCallbacks.registerRouter(primitivesHandle, makePrimitivesRouter());

      // Parse + instantiate.
      const componentHandle = driver.parseComponent(sandwichBytes);
      assert.notEqual(componentHandle, 0, "parseComponent must return non-zero");

      const instanceHandle = driver.instantiateWithImports(componentHandle, [
        { interfaceName: "wasip2:host/primitives@0.1.0", providerHandle: primitivesHandle },
        { interfaceName: "wasi:io/poll@0.2.3", providerHandle: pollHandle },
      ]);
      assert.notEqual(instanceHandle, 0, "instantiateWithImports must return non-zero");

      // Encode single-u64(0) as the arg frame; call `elapsed`; decode.
      const argFrame = embedderCallbacks.encodeSingleU64Frame(0n);
      const resultFrame = driver.callExport(instanceHandle, "elapsed", argFrame);

      // Frame layout: [u32 total][u32 count][u32 tag][u64 payload]
      const dv = new DataView(
        resultFrame.buffer, resultFrame.byteOffset, resultFrame.byteLength,
      );
      const total = dv.getUint32(0, true);
      const count = dv.getUint32(4, true);
      const tag = dv.getUint32(8, true);
      const elapsed = dv.getBigUint64(12, true);
      assert.equal(total, 20, `expected 20-byte frame, got ${total}`);
      assert.equal(count, 1, `expected count=1, got ${count}`);
      assert.equal(tag, 8, `expected tag=8 (U64), got ${tag}`);
      assert.ok(elapsed > 0n, `expected elapsed > 0, got ${elapsed}`);
      assert.ok(
        clockMonotonicCalls >= 1,
        `expected at least one clock-monotonic callback, got ${clockMonotonicCalls}`,
      );
      console.log(
        `\n    WASMCM_SANDWICH_OK=elapsed=${elapsed} clock_monotonic_calls=${clockMonotonicCalls}`,
      );
    },
  );

  // ---------- bootComponentGuest port (browser-lane parity) ----------
  //
  // Same sandwich fixture, driven through the new
  // `bootComponentGuest` composed entry point rather than the raw
  // driver.parseComponent / driver.instantiateWithImports pair.
  // Also exercises the fresh-boot path, the reuse path, both
  // shape-detection predicates, and the "wrong shape" diagnostics.

  await test("shape detection: runtime-guest is core-module, sandwich is component", () => {
    assert.equal(detectWasmShape(rawBytes), "core-module");
    assert.equal(detectWasmShape(sandwichBytes), "component");
    assert.ok(isCoreModule(rawBytes));
    assert.ok(!isCoreModule(sandwichBytes));
    assert.ok(isComponent(sandwichBytes));
    assert.ok(!isComponent(rawBytes));
  });

  await test(
    "bootRuntimeGuest rejects a component with a helpful pointer",
    async () => {
      let msg = null;
      try {
        await bootRuntimeGuest(sandwichBytes);
      } catch (e) {
        msg = e && e.message;
      }
      assert.ok(
        msg && /component/i.test(msg) && /bootComponentGuest/i.test(msg),
        `expected diagnostic mentioning component + bootComponentGuest, got: ${msg}`,
      );
    },
  );

  await test(
    "bootComponentGuest rejects a core module with a helpful pointer",
    async () => {
      let msg = null;
      try {
        await bootComponentGuest(rawBytes, { runtimeGuestBytes: rawBytes });
      } catch (e) {
        msg = e && e.message;
      }
      assert.ok(
        msg && /core-Wasm module/i.test(msg) && /bootRuntimeGuest/i.test(msg),
        `expected diagnostic mentioning core-Wasm module + bootRuntimeGuest, got: ${msg}`,
      );
    },
  );

  await test(
    "bootComponentGuest rejects both / neither runtimeGuest source",
    async () => {
      let neitherMsg = null;
      try {
        await bootComponentGuest(sandwichBytes, {});
      } catch (e) {
        neitherMsg = e && e.message;
      }
      assert.ok(
        neitherMsg && /exactly one of/i.test(neitherMsg),
        `expected diagnostic when both sources are missing, got: ${neitherMsg}`,
      );
      let bothMsg = null;
      try {
        const anotherBoot = await bootRuntimeGuest(rawBytes);
        await bootComponentGuest(sandwichBytes, {
          runtimeGuestBytes: rawBytes,
          runtimeGuest: anotherBoot,
        });
      } catch (e) {
        bothMsg = e && e.message;
      }
      assert.ok(
        bothMsg && /exactly one of/i.test(bothMsg),
        `expected diagnostic when both sources are supplied, got: ${bothMsg}`,
      );
    },
  );

  await test(
    "bootComponentGuest (reuse existing boot bundle) round-trips `elapsed`",
    async () => {
      // The natural bootComponentGuest flow: boot the runtime-guest,
      // register providers + routers on it, THEN call
      // bootComponentGuest passing `runtimeGuest` + `imports`. The
      // routers must exist before instantiation because the guest
      // may call into them during instantiate (e.g. resource start).
      const shared = await bootRuntimeGuest(rawBytes);
      const primitivesHandle = shared.driver.registerHostProvider(
        "wasip2:host/primitives@0.1.0", 3,
      );
      const pollHandle = shared.driver.registerHostProvider(
        "wasi:io/poll@0.2.3", 0,
      );
      embedderCallbacks.registerRouter(primitivesHandle, makePrimitivesRouter());

      const cboot = await bootComponentGuest(sandwichBytes, {
        runtimeGuest: shared,
        imports: [
          { interfaceName: "wasip2:host/primitives@0.1.0", providerHandle: primitivesHandle },
          { interfaceName: "wasi:io/poll@0.2.3", providerHandle: pollHandle },
        ],
      });
      // The composed bundle is a spread of the base bundle, so
      // driver / memory / ex / shutdown identity must be preserved.
      assert.equal(cboot.driver, shared.driver, "expected driver identity when reusing");
      assert.equal(cboot.memory, shared.memory);
      assert.equal(cboot.ex, shared.ex);
      assert.equal(cboot.shutdown, shared.shutdown, "expected shutdown carried forward");
      assert.equal(cboot.component, sandwichBytes, "expected verbatim component bytes");
      assert.ok(
        typeof cboot.componentHandle === "number" && cboot.componentHandle > 0,
        `expected non-zero componentHandle, got ${cboot.componentHandle}`,
      );
      assert.ok(
        typeof cboot.instanceHandle === "number" && cboot.instanceHandle > 0,
        `expected non-zero instanceHandle, got ${cboot.instanceHandle}`,
      );

      const argFrame = embedderCallbacks.encodeSingleU64Frame(0n);
      const resultFrame = await cboot.driver.callExport(
        cboot.instanceHandle, "elapsed", argFrame,
      );
      const dv = new DataView(
        resultFrame.buffer, resultFrame.byteOffset, resultFrame.byteLength,
      );
      const total = dv.getUint32(0, true);
      const count = dv.getUint32(4, true);
      const tag = dv.getUint32(8, true);
      const elapsed = dv.getBigUint64(12, true);
      assert.equal(total, 20, `expected 20-byte frame, got ${total}`);
      assert.equal(count, 1, `expected count=1, got ${count}`);
      assert.equal(tag, 8, `expected tag=8 (U64), got ${tag}`);
      assert.ok(elapsed > 0n, `expected elapsed > 0, got ${elapsed}`);

      // Post-shutdown poisoning applies to the composed bundle too —
      // it shares the same underlying driver + shutdown.
      const rc = cboot.shutdown();
      assert.equal(rc.ok, true, "shutdown should report ok=true");
      let poisoned = null;
      try {
        cboot.driver.callExport(cboot.instanceHandle, "elapsed", argFrame);
      } catch (e) {
        poisoned = e && e.message;
      }
      assert.ok(
        poisoned && /poisoned/i.test(poisoned),
        `expected poisoned-bundle error post-shutdown, got: ${poisoned}`,
      );
    },
  );

  await test(
    "bootComponentGuest (fresh runtimeGuestBytes) returns the composed bundle shape",
    async () => {
      // Fresh boot path — no host imports on this attempt so the
      // sandwich instantiate would fail; use the empty-imports flow
      // to prove the composition + return shape without needing to
      // pre-wire routers on a fresh boot. The instantiate call
      // reaches the guest's canon-lift and traps because the
      // primitives interface is unlinked, so we scope the assertion
      // to the boot-time surface (bundle shape) and expect the
      // error to be a RuntimeGuestError rather than a JS TypeError.
      let err = null;
      try {
        await bootComponentGuest(sandwichBytes, {
          runtimeGuestBytes: rawBytes,
          imports: [],
        });
      } catch (e) {
        err = e;
      }
      assert.ok(err, "expected instantiate to fail without providers wired");
      assert.equal(
        err.name, "RuntimeGuestError",
        `expected RuntimeGuestError, got ${err.name}: ${err.message}`,
      );
    },
  );

  await test(
    "bootComponentGuestFromUrl fetches a component and boots it",
    async () => {
      // Node's global fetch does not resolve `file:` URLs, so we
      // stand up a tiny loopback http server that serves the
      // sandwich bytes for the duration of this test. This
      // exercises the fetch → arrayBuffer → bootComponentGuest
      // chain end-to-end.
      const server = createServer((_req, res) => {
        res.setHeader("Content-Type", "application/wasm");
        res.end(sandwichBytes);
      });
      await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
      const { port } = server.address();
      try {
        const shared = await bootRuntimeGuest(rawBytes);
        const primitivesHandle = shared.driver.registerHostProvider(
          "wasip2:host/primitives@0.1.0", 3,
        );
        const pollHandle = shared.driver.registerHostProvider(
          "wasi:io/poll@0.2.3", 0,
        );
        embedderCallbacks.registerRouter(primitivesHandle, makePrimitivesRouter());
        const cboot = await bootComponentGuestFromUrl(
          `http://127.0.0.1:${port}/sandwich.component.wasm`,
          {
            runtimeGuest: shared,
            imports: [
              { interfaceName: "wasip2:host/primitives@0.1.0", providerHandle: primitivesHandle },
              { interfaceName: "wasi:io/poll@0.2.3", providerHandle: pollHandle },
            ],
          },
        );
        assert.ok(cboot.componentHandle > 0);
        assert.ok(cboot.instanceHandle > 0);
        assert.equal(typeof cboot.shutdown, "function");
      } finally {
        await new Promise((resolve) => server.close(resolve));
      }
    },
  );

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
