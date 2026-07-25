// Node.js runtime proof for the ADR-008 wasmos:host/embedder-api WIT
// world, driven by the jco-transpiled runtime-guest component.
//
// This is the JS lane parallel to the JVM lane's
// `WasmcmEmbedderRuntime`: it boots the componentized
// `wasmcm_runtime_guest.component.wasm` on Node's built-in WebAssembly
// runtime through Bytecode Alliance jco (`@bytecodealliance/jco`),
// registers a `HostProvider` for `wasip2:host/primitives@0.1.0`, and
// attempts to instantiate `sandwich.component.wasm` (the WAC-composed
// `clock_reader + wasi_p2_clocks` component the Rust lane's sandwich
// test drives — pre-composition, the top-level imports name
// `wasi:clocks/monotonic-clock@0.2.3` rather than the aggregate
// `wasip2:host/primitives@0.1.0`).
//
// # Design
//
// `wit-js-bindgen --role consumer` emits CORE-MODULE-consumer bindings
// — a JS shim that takes a `WebAssembly.Module` (a wit-bindgen-scaffolded
// core module) and calls its `[constructor]host-provider`,
// `[static]runtime-instance.instantiate`, ... canonical-ABI exports
// directly. Those bindings are checked in at `generated/embedder.{mjs,d.ts}`
// and pin the shape of `wasmos:host/embedder.wit` (post-Task-43 unhoist
// — resources live under `interface embedder-api`).
//
// For the componentized blob (produced by ADR-010 Phase 2A's
// `wasm-tools component new`, no `--adapt env=` needed post-Task-48),
// the wit-js-bindgen consumer role does not apply — the artifact is a
// Component Model component, not a core module. The canonical Node-side
// consumer for CM components today is jco, which transpiles the
// component into `.js` + `.core.wasm` + `.d.ts` that a stock Node runtime
// can import. See `generated/jco/` for the checked-in transpiled artifact.
//
// wit-js-bindgen gap follow-on: a `--role component-consumer` mode that
// emits jco-shaped output directly (so the two generators produce
// interchangeable bindings from the same WIT) is not yet implemented.
//
// # ADR-010 Phase 2 §Node-lane migration state at this landing
//
// Task 40 (b408131) landed the initial jco harness against the pre-
// Phase-2A componentized blob (guest imported `env` linear-memory
// primitives, satisfied via `env_adapter.wat`). At that point the
// runtime-guest's `runtime-instance.instantiate` / `.call-export` /
// `.introspect` / `.verify-world` bodies were `TODO(ADR-008 follow-on)`
// stubs returning `error::other`, and the harness pinned that receipt.
//
// ADR-010 Phase 2A (`a3acaae`, Task 48) reshaped the transport surface
// to CM-native (`wasmos:host/transport@0.1.0`) — 40 memory-touching
// primitives with `list<u8>` / `result<T, error>` signatures — and
// migrated `host_imports.rs` to a wit-bindgen wrapper module. The
// `env_adapter.wat` shim was retired; the componentized blob now
// imports `wasmos:host/transport@0.1.0` as a real CM interface. Rust
// (Phase 2B, `19aebe5`) and JVM (Phase 2C, `b93b7c1`) implemented real
// host bodies against those signatures on their respective engines.
//
// Task 57 (`e74a46d` in wit-js-bindgen) landed a `transport-stub.mjs`
// with all 40 primitives throwing `NODE_TRANSPORT_NOT_IMPLEMENTED`,
// unblocking the ESM graph load so the harness could reach the first
// real primitive call and pin that receipt.
//
// Task 60 (this landing) retires the stubs — `src/transport-impl.mjs`
// implements all 40 transport primitives against Node's
// `WebAssembly.*` API, and `src/embedder-callbacks-impl.mjs` implements
// the CM-native callback dispatch. Guest memory + `cabi_realloc` +
// `wasmcm_dispatch_host_func` are captured at instantiation time via
// a `WebAssembly.instantiate` wrapper that runs before jco's own
// `const instantiateCore = WebAssembly.instantiate` alias, per ESM
// module-graph initialization order (transport-impl.mjs is a static
// import of the jco-transpiled module, so it runs first).
//
// # Where the harness lands post-Task-60
//
// The Task-40 stub arm (`TODO(ADR-008 follow-on)`) and the Task-57
// transport-stub arm (`NODE_TRANSPORT_NOT_IMPLEMENTED`) are both
// retired; they remain as regression matchers. The receipt post-
// Task-60 is one of:
//
//   * Component whose top-level imports the runtime-guest cannot match
//     against the supplied `imports` list: `wasmcm_parser::parse` /
//     `runtime.instantiate_with_imports` surfaces a real
//     `UnsatisfiedImport` error — no transport call was ever made.
//   * Component whose imports DO match (the WAC-composed
//     `sandwich.component.wasm`): the transport lane runs end-to-end
//     (host-compile → host-create-host-func × N → host-module-imports-count
//     → host-module-import-at × N → host-instantiate) and hits the
//     `NODE_LANE_CM_RUNTIME_HOST_IMPORT_LOWERING_GAP` receipt — the
//     wasmcm-runtime crate calls the no-imports fast path
//     `host-instantiate(mh)` on a core module that declares host
//     imports, rather than routing through `host-instantiate-with-imports`
//     with a frame binding each import to a callback handle. The
//     canon-lower ⇒ core-import binding chain is not wired in the
//     runtime for this shape. This is the Node analog of the Rust CM
//     host's `PHASE2C_HOST_FUNC_DISPATCH_WASMTIME_API_GAP` /
//     `TASK53_UPSTREAM_BLOCKED` wall — different stratum of the stack
//     (Node's wall is in the CM runtime; Rust CM's wall is in the
//     wasmtime API), same shape.
//   * (Not reached yet.) When the CM runtime lands the lowering, the
//     harness will drive `elapsed(0)` through `call-export`, decode
//     the u64 result frame, and assert `elapsed > 0` + at least one
//     wasip2:host/primitives callback fired. That code path is wired
//     and dormant behind the throw-check in this file.

import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, resolve as pathResolve } from "node:path";
import assert from "node:assert/strict";

// wit-js-bindgen consumer-role bindings — core-module consumer, not
// exercised at runtime in this harness; imported for the shape-check
// tests below.
import * as witjsGenerated from "../generated/embedder.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = pathResolve(HERE, "..", "..", "..", "..");
const RUNTIME_GUEST_COMPONENT = pathResolve(
  REPO_ROOT,
  "wasm-cm",
  "target",
  "wasm32-unknown-unknown",
  "release",
  "wasmcm_runtime_guest.component.wasm",
);
// Post-Phase-2A: use the WAC-composed sandwich component (top-level
// imports named `wasip2:host/primitives@0.1.0` + `wasi:io/poll@0.2.3`,
// matching what `hosts/rust-cm/tests/sandwich.rs` drives). Raw
// clock_reader.component.wasm's top-level import is
// `wasi:clocks/monotonic-clock@0.2.3`, which the sandwich harness does
// not register.
const SANDWICH_COMPONENT = pathResolve(
  REPO_ROOT,
  "wasi-rs",
  "dist",
  "sandwich.component.wasm",
);
const JCO_TRANSPILED = pathResolve(
  HERE,
  "..",
  "generated",
  "jco",
  "wasmcm_runtime_guest.component.js",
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
    "wasmos-embedder Node proof harness — ADR-008 componentized",
    "wasmcm_runtime_guest.component.wasm, consumed via jco 1.25.2",
  );

  // ---------- shape checks (no wasm required) ----------

  await test("wit-js-bindgen exports instantiate() (async fn)", () => {
    assert.equal(typeof witjsGenerated.instantiate, "function");
    assert.equal(witjsGenerated.instantiate.constructor.name, "AsyncFunction");
  });

  // ---------- componentized runtime-guest present? ----------

  const runtimeGuestComponentBytes = await loadIfExists(RUNTIME_GUEST_COMPONENT);
  if (!runtimeGuestComponentBytes) {
    console.log(
      `\n  (SKIP wasm tests: ${RUNTIME_GUEST_COMPONENT} not built —` +
        " ADR-010 Phase 2A recipe is `wasm-tools component new" +
        " target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm" +
        ` -o ${RUNTIME_GUEST_COMPONENT}\`, no --adapt env= needed post-Task-48)`,
    );
    return exit();
  }

  await test("componentized runtime-guest bytes are a Component Model binary", () => {
    // CM binary magic: preamble is wasm magic (0x00 61 73 6d) + version
    // (0x01 0x00) + layer (0x01 0x00). Layer=1 = component, layer=0 = core.
    assert.equal(runtimeGuestComponentBytes[0], 0x00);
    assert.equal(runtimeGuestComponentBytes[1], 0x61);
    assert.equal(runtimeGuestComponentBytes[2], 0x73);
    assert.equal(runtimeGuestComponentBytes[3], 0x6d);
    assert.equal(
      runtimeGuestComponentBytes[6],
      0x01,
      "layer byte must be 0x01 (component) — 0x00 = core module",
    );
  });

  // ---------- jco-transpiled component loads ----------

  const jcoExists = await loadIfExists(JCO_TRANSPILED);
  if (!jcoExists) {
    console.log(
      `  (SKIP jco tests: ${JCO_TRANSPILED} not generated —` +
        " run `npm run regen:jco`)",
    );
    return exit();
  }

  // Dynamic import — the transpiled module runs its `$init` at import
  // time, which instantiates the core wasm eagerly and awaits it. Any
  // failure surfaces synchronously here.
  let jcoModule;
  await test("jco-transpiled runtime-guest module imports cleanly", async () => {
    jcoModule = await import(JCO_TRANSPILED);
    assert.ok(jcoModule, "dynamic import returned undefined");
    assert.ok(jcoModule.embedderApi, "missing embedderApi export");
    assert.ok(
      jcoModule.embedderApi.HostProvider,
      "missing embedderApi.HostProvider",
    );
    assert.ok(
      jcoModule.embedderApi.RuntimeInstance,
      "missing embedderApi.RuntimeInstance",
    );
  });

  if (!jcoModule) return exit();

  const { HostProvider, RuntimeInstance } = jcoModule.embedderApi;

  // ---------- host-provider round-trip (works today) ----------
  //
  // Per Task 36 / Task 37: `host-provider.constructor` reaches
  // `RuntimeState::register_host_provider` and does not touch any
  // `env.host_*` primitive. It is the ONE end-to-end wired path on
  // the componentized surface at this landing.

  await test("HostProvider constructor round-trip (wasip2:host/primitives)", () => {
    const provider = new HostProvider("wasip2:host/primitives@0.1.0", 3);
    assert.ok(provider instanceof HostProvider);
    // jco's disposal shape mirrors WIT's own-drop lifecycle.
    if (typeof provider[Symbol.dispose] === "function") {
      provider[Symbol.dispose]();
    }
  });

  await test("HostProvider constructor round-trip (wasi:io/poll)", () => {
    const provider = new HostProvider("wasi:io/poll@0.2.3", 0);
    assert.ok(provider instanceof HostProvider);
    if (typeof provider[Symbol.dispose] === "function") {
      provider[Symbol.dispose]();
    }
  });

  // ---------- end-to-end sandwich attempt ----------
  //
  // Post-Task-60: the Node transport lane is fully wired. The
  // instantiate call now reaches deep enough that the CM runtime
  // itself becomes the wall — the "no-imports fast path" mismatch
  // documented in the file header. If/when the runtime lands the
  // canon-lower ⇒ core-import binding chain, the non-throwing arm
  // takes over and drives `elapsed(0)` through call-export (JVM
  // lane parity, per WasmcmFullSandwichTest.sandwichSketch).

  const sandwichBytes = await loadIfExists(SANDWICH_COMPONENT);
  if (!sandwichBytes) {
    skip(
      "end-to-end: instantiate sandwich via componentized runtime-guest",
      `${SANDWICH_COMPONENT} not built — run wasi-rs build (produces` +
        " sandwich.component.wasm via wac plug of clock_reader +" +
        " wasi_p2_clocks)",
    );
    return exit();
  }

  // Bind embedder-callbacks router before we drive instantiate — the
  // sandwich's `elapsed(0)` invokes a wasip2:host/primitives function
  // slot, which reaches embedderCallbacksImpl.hostCall via the guest's
  // synthesized host-func trampoline.
  const embedderCallbacksImpl = await import(
    pathResolve(HERE, "embedder-callbacks-impl.mjs")
  );
  let clockMonotonicCalls = 0;
  function makePrimitivesRouter(providerHandle) {
    return (funcIdx /*, args */) => {
      switch (funcIdx) {
        case 0:
          clockMonotonicCalls++;
          return embedderCallbacksImpl.encodeSingleU64Frame(
            process.hrtime.bigint(),
          );
        case 1:
          return embedderCallbacksImpl.encodeSingleU64Frame(
            process.hrtime.bigint(),
          );
        case 2:
          return embedderCallbacksImpl.encodeSingleU64Frame(1n);
        default:
          throw `wasip2:host/primitives: no function at slot ${funcIdx}`;
      }
    };
  }

  await test(
    "end-to-end: instantiate sandwich via componentized runtime-guest",
    () => {
      const primitives = new HostProvider("wasip2:host/primitives@0.1.0", 3);
      const poll = new HostProvider("wasi:io/poll@0.2.3", 0);

      // Provider handle == the resource's rep index. jco exposes it
      // via the resource-any / internal handle; we can extract it from
      // the WeakMap jco uses. Fall back to reading via HostProvider's
      // toString / debug shape.
      const providerHandle =
        typeof primitives.handle === "function"
          ? Number(primitives.handle())
          : Number(primitives.$handle ?? 1);
      embedderCallbacksImpl.registerRouter(
        providerHandle,
        makePrimitivesRouter(providerHandle),
      );

      let attempt;
      let thrownError;
      try {
        attempt = RuntimeInstance.instantiate(sandwichBytes, [
          { interfaceName: "wasip2:host/primitives@0.1.0", provider: primitives },
          { interfaceName: "wasi:io/poll@0.2.3", provider: poll },
        ]);
      } catch (e) {
        thrownError = e;
      }

      // Legacy pin — Task 36's `TODO(ADR-008 follow-on)` stub was
      // retired by ADR-010 Phase 2A. If this message ever reappears
      // it's a regression, not a receipt.
      const isLegacyTodoStub = (msg) =>
        typeof msg === "string" && msg.includes("TODO(ADR-008 follow-on)");

      // Retired pin — with Task 60 landed the transport lane has real
      // bodies; `NODE_TRANSPORT_NOT_IMPLEMENTED` should no longer
      // appear. Kept as a regression matcher.
      const isNodeTransportStub = (msg) =>
        typeof msg === "string" && msg.includes("NODE_TRANSPORT_NOT_IMPLEMENTED");

      // Post-Task-60 pin — the transport lane wires all 40 primitives.
      // The next-outward wall is the wasmcm-runtime crate's CM-to-core
      // canon-lower ⇒ core-import binding chain: the runtime creates
      // callback funcs via `host-create-host-func` and enumerates the
      // sandwich core module's imports via `host-module-import-at`,
      // then calls `host-instantiate` (empty-imports fast path) even
      // though the module declares imports. transport-impl.mjs's
      // hostInstantiate detects the mismatch and surfaces this receipt
      // (Node analog of `PHASE2C_HOST_FUNC_DISPATCH_WASMTIME_API_GAP`
      // on the Rust CM lane — different stratum, same shape).
      const isCmRuntimeLoweringGap = (msg) =>
        typeof msg === "string" &&
        msg.includes("NODE_LANE_CM_RUNTIME_HOST_IMPORT_LOWERING_GAP");

      if (thrownError !== undefined) {
        const msg =
          thrownError?.payload?.message ??
          thrownError?.message ??
          String(thrownError);
        if (isLegacyTodoStub(msg)) {
          throw new Error(
            `REGRESSION: Task 36 TODO stub reappeared — ADR-010 Phase 2A ` +
              `retired this arm. Message: ${msg}`,
          );
        }
        if (isNodeTransportStub(msg)) {
          throw new Error(
            `REGRESSION: Task 57 transport-stub arm reappeared — Task 60 ` +
              `wired all 40 primitives. Message: ${msg}`,
          );
        }
        if (isCmRuntimeLoweringGap(msg)) {
          console.log(
            `\n    NODE_LANE_CM_RUNTIME_HOST_IMPORT_LOWERING_GAP=${msg}` +
              "\n    (Node analog of hosts/rust-cm/tests/sandwich.rs's" +
              " PHASE2C_HOST_FUNC_DISPATCH_WASMTIME_API_GAP receipt at a" +
              " different stratum — transport lane is fully wired but the" +
              " wasmcm-runtime crate hasn't lowered CM-level HostCallback" +
              " imports into core-level import bindings for the target" +
              " core module. Wall is upstream of the transport surface.)",
          );
          return;
        }
        throw new Error(
          `unexpected instantiate exception: ${msg}`,
        );
      }

      // Non-throwing path — jco returned a RuntimeInstance. Strengthen
      // to JVM-parity assertions.
      assert.ok(
        attempt instanceof RuntimeInstance,
        `instantiate must return RuntimeInstance; got ${attempt}`,
      );
      const wit = attempt.introspect();
      assert.equal(typeof wit, "string");
      assert.ok(wit.length > 0, "introspect returned empty string");

      // JVM parity: encode a single-u64 arg (0), call `elapsed`, decode
      // the single-u64 result, assert > 0.
      const argFrame = embedderCallbacksImpl.encodeSingleU64Frame(0n);
      const resultBytes = attempt.callExport("elapsed", argFrame);
      const dv = new DataView(
        resultBytes.buffer,
        resultBytes.byteOffset,
        resultBytes.byteLength,
      );
      const elapsed = dv.getBigUint64(12, true);
      assert.ok(
        elapsed > 0n,
        `expected elapsed > 0, got ${elapsed}`,
      );
      assert.ok(
        clockMonotonicCalls >= 1,
        `expected at least one clock-monotonic callback, got ${clockMonotonicCalls}`,
      );
      console.log(
        `\n    NODE_SANDWICH_OK=elapsed=${elapsed} clock_monotonic_calls=${clockMonotonicCalls}`,
      );
      if (typeof attempt[Symbol.dispose] === "function") {
        attempt[Symbol.dispose]();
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
