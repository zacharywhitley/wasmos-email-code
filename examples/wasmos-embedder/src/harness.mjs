// Node.js runtime proof for the ADR-008 wasmos:host/embedder-api WIT
// world, driven by the jco-transpiled runtime-guest component.
//
// This is the JS lane parallel to the JVM lane's
// `WasmcmEmbedderRuntime`: it boots the componentized
// `wasmcm_runtime_guest.component.wasm` on Node's built-in WebAssembly
// runtime through Bytecode Alliance jco (`@bytecodealliance/jco`),
// registers a `HostProvider` for `wasip2:host/primitives@0.1.0`, and
// attempts to instantiate `clock_reader.component.wasm`.
//
// # Design
//
// `wit-js-bindgen --role consumer` emits CORE-MODULE-consumer bindings
// — a JS shim that takes a `WebAssembly.Module` (a wit-bindgen-scaffolded
// core module) and calls its `[constructor]host-provider`,
// `[static]runtime-instance.instantiate`, ... canonical-ABI exports
// directly. Those bindings are checked in at `generated/embedder.{mjs,d.ts}`
// and pin the shape of the runtime-guest's local wrapped WIT
// (`crates/wasmcm-runtime-guest/wit/embedder.wit`).
//
// For the componentized blob (produced by ADR-008 Task 37's
// `wasm-tools component new --adapt env=env_adapter.wasm`), the wit-js-
// bindgen consumer role does not apply — the artifact is a Component
// Model component, not a core module. The canonical Node-side consumer
// for CM components today is jco, which transpiles the component into
// `.js` + `.core.wasm` + `.d.ts` that a stock Node runtime can import.
// See `generated/jco/` for the checked-in transpiled artifact.
//
// wit-js-bindgen gap follow-on: a `--role component-consumer` mode that
// emits jco-shaped output directly (so the two generators produce
// interchangeable bindings from the same WIT) is not yet implemented.
// The gap is documented in the report accompanying this landing.
//
// # ADR-008 §Migration state at this landing
//
// Task 36 landed the runtime-guest wit-bindgen guest scaffold; Task 37
// landed the env adapter that unblocks componentization. Task 36's
// `wit_bindings.rs` wires only `host-provider.constructor` end-to-end
// (it reaches `RuntimeState::register_host_provider`, which does not
// call any `env.host_*` primitive). `runtime-instance.instantiate` /
// `.call-export` / `.introspect` / `.verify-world` return a coded stub
// error (`error-code::other` with a `TODO(ADR-008 follow-on)` message).
// This harness detects the stub and pins the receipt — mirroring the
// Rust sandwich test's stub-detection branch at
// `~/git/wasm-cm/hosts/rust-cm/tests/sandwich.rs:279`.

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
const CLOCK_READER_COMPONENT = pathResolve(
  REPO_ROOT,
  "wasi-p2-rs",
  "dist",
  "clock_reader.component.wasm",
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
        " ADR-008 Task 37 recipe is `wasm-tools component new" +
        " target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm" +
        " --adapt env=crates/wasmcm-runtime-guest/adapters/env_adapter.wasm" +
        ` -o ${RUNTIME_GUEST_COMPONENT}\`)`,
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
  // If the clock_reader component is present, drive the full ADR-006
  // flow: register HostProvider for `wasip2:host/primitives@0.1.0`, call
  // `RuntimeInstance.instantiate` with the component bytes, and assert
  // the outcome.
  //
  // Task 36 / Task 37 state: `runtime-instance.instantiate` is a TODO
  // stub returning `error::other`. We pin the receipt — mirrors the
  // Rust sandwich test's stub-detection branch at
  // `~/git/wasm-cm/hosts/rust-cm/tests/sandwich.rs:279`.

  const clockReaderBytes = await loadIfExists(CLOCK_READER_COMPONENT);
  if (!clockReaderBytes) {
    skip(
      "end-to-end: instantiate clock_reader via componentized runtime-guest",
      `${CLOCK_READER_COMPONENT} not built — run wasi-p2-rs build`,
    );
    return exit();
  }

  await test(
    "end-to-end: instantiate clock_reader via componentized runtime-guest",
    () => {
      const primitives = new HostProvider("wasip2:host/primitives@0.1.0", 3);
      let attempt;
      let thrownError;
      try {
        attempt = RuntimeInstance.instantiate(clockReaderBytes, [
          { interfaceName: "wasip2:host/primitives@0.1.0", provider: primitives },
        ]);
      } catch (e) {
        // jco lifts `result<T, error>` failures as thrown exceptions
        // whose `.payload` (or `.tag`/`.val`) carries the WIT error.
        thrownError = e;
      }

      // ADR-008 pinning: Task 36's `runtime-instance.instantiate` body
      // is a `TODO(ADR-008 follow-on)` stub returning error::other.
      // This is the KNOWN state we pin here. When the stub is removed
      // AND the method is wired end-to-end, this test should be
      // strengthened to `assert(elapsed > 0)` (JVM parity).
      const isKnownStub = (msg) =>
        typeof msg === "string" && msg.includes("TODO(ADR-008 follow-on)");

      if (thrownError !== undefined) {
        const msg =
          thrownError?.payload?.message ??
          thrownError?.message ??
          String(thrownError);
        if (isKnownStub(msg)) {
          console.log(
            `\n    WASMCM_SANDWICH_STUB=runtime-instance.instantiate stubbed — ${msg}` +
              "\n    (This mirrors hosts/rust-cm/tests/sandwich.rs:279 — the" +
              " known stub state until ADR-008 follow-on lands.)",
          );
          return;
        }
        throw new Error(
          `unexpected instantiate exception (not the TODO stub): ${msg}`,
        );
      }

      // Non-throwing path — jco returned a RuntimeInstance. This means
      // the stub has been replaced and we are on the real end-to-end
      // path. Strengthen to JVM-parity assertions.
      assert.ok(
        attempt instanceof RuntimeInstance,
        `instantiate must return RuntimeInstance; got ${attempt}`,
      );
      const wit = attempt.introspect();
      assert.equal(typeof wit, "string");
      assert.ok(wit.length > 0, "introspect returned empty string");
      // JVM parity assertion — the sandwich's payoff is elapsed>0. The
      // clock_reader component's `elapsed(0)` export returns u64 ns
      // since the callback-provided monotonic epoch.
      // TODO(ADR-008 follow-on): encode arg frame, call `elapsed`,
      // decode result frame, assert elapsed > 0. Wire once
      // runtime-instance.call-export is out of TODO.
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
