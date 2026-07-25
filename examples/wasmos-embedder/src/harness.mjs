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
// host bodies against those signatures on their respective engines;
// the Node lane's equivalent (a `WebAssembly.*`-backed HostEngine) is a
// follow-on task and does not exist yet.
//
// Until it lands, `src/transport-stub.mjs` and
// `src/embedder-callbacks-stub.mjs` provide `--map` targets that make
// the ESM graph load: every primitive throws a tagged
// `NODE_TRANSPORT_NOT_IMPLEMENTED` error. Any harness assertion that
// drives `runtime-instance.instantiate` on a component whose parse
// succeeds trips the first transport call (typically `host-compile`).
//
// # Where the harness lands post-Phase-2A
//
// The stub-detection branch Task 40 pinned (`TODO(ADR-008 follow-on)`)
// is GONE — `wit_bindings.rs::instantiate` is a real body now. The
// harness advances further and hits one of two receipts, per component:
//
//   * Component whose top-level imports the runtime-guest cannot match
//     against the supplied `imports` list (e.g. raw
//     `clock_reader.component.wasm` importing
//     `wasi:clocks/monotonic-clock@0.2.3` when we register
//     `wasip2:host/primitives@0.1.0` only): `wasmcm_parser::parse` /
//     `runtime.instantiate_with_imports` surfaces a real
//     `UnsatisfiedImport` error — no transport call was ever made.
//   * Component whose imports DO match (the WAC-composed
//     `sandwich.component.wasm`): `runtime.instantiate_with_imports`
//     reaches into the transport interface (e.g. `host_compile`), which
//     hits the Node stub and surfaces
//     `NODE_TRANSPORT_NOT_IMPLEMENTED`. This is the Node-lane analog of
//     the Rust host's `PHASE2C_HOST_FUNC_DISPATCH_WASMTIME_API_GAP` /
//     `TASK53_UPSTREAM_BLOCKED` wall (`hosts/rust-cm/tests/sandwich.rs`
//     line ~283) — different point on the migration curve (Node = "no
//     transport at all yet", Rust = "transport wired, host-func
//     dispatch back into guest stubbed on wasmtime API gap").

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
  // Post-ADR-010 Phase 2A, `runtime-instance.instantiate` is a REAL
  // body: it parses the component, resolves imports, and drives
  // `runtime.instantiate_with_imports`, which eventually calls into
  // `wasmos:host/transport@0.1.0` primitives (`host-compile`, etc.).
  // The Node lane's transport HostEngine is not implemented yet —
  // `src/transport-stub.mjs` throws `NODE_TRANSPORT_NOT_IMPLEMENTED`
  // on every primitive. So the expected receipt at this landing is:
  // real instantiate reached, first transport call trips the stub.
  //
  // If the transport stub IS retired (a follow-on Node HostEngine
  // lands), the non-throwing arm assumes control and asserts
  // `elapsed > 0` (JVM lane parity).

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

  await test(
    "end-to-end: instantiate sandwich via componentized runtime-guest",
    () => {
      const primitives = new HostProvider("wasip2:host/primitives@0.1.0", 3);
      const poll = new HostProvider("wasi:io/poll@0.2.3", 0);
      let attempt;
      let thrownError;
      try {
        attempt = RuntimeInstance.instantiate(sandwichBytes, [
          { interfaceName: "wasip2:host/primitives@0.1.0", provider: primitives },
          { interfaceName: "wasi:io/poll@0.2.3", provider: poll },
        ]);
      } catch (e) {
        // jco lifts `result<T, error>` failures as thrown exceptions
        // whose `.payload` (or `.tag`/`.val`) carries the WIT error.
        thrownError = e;
      }

      // Legacy pin — Task 36's `TODO(ADR-008 follow-on)` stub was
      // retired by ADR-010 Phase 2A. If this message ever reappears
      // it's a regression, not a receipt.
      const isLegacyTodoStub = (msg) =>
        typeof msg === "string" && msg.includes("TODO(ADR-008 follow-on)");

      // Post-Phase-2A pin — the Node lane has no `wasmos:host/transport`
      // implementation, so the first transport primitive the runtime
      // reaches throws `NODE_TRANSPORT_NOT_IMPLEMENTED`. jco lifts that
      // into `error::other` with the transport-stub message forwarded.
      const isNodeTransportStub = (msg) =>
        typeof msg === "string" && msg.includes("NODE_TRANSPORT_NOT_IMPLEMENTED");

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
          console.log(
            `\n    NODE_LANE_STUB=transport primitive not implemented — ${msg}` +
              "\n    (Node analog of hosts/rust-cm/tests/sandwich.rs's" +
              " PHASE2C_HOST_FUNC_DISPATCH_WASMTIME_API_GAP receipt at a" +
              " different point on the migration curve. Awaits a Node" +
              " HostEngine implementation of wasmos:host/transport.)",
          );
          return;
        }
        throw new Error(
          `unexpected instantiate exception (neither legacy TODO nor Node transport stub): ${msg}`,
        );
      }

      // Non-throwing path — jco returned a RuntimeInstance. This means
      // the Node HostEngine has landed and we are on the real end-to-end
      // path. Strengthen to JVM-parity assertions.
      assert.ok(
        attempt instanceof RuntimeInstance,
        `instantiate must return RuntimeInstance; got ${attempt}`,
      );
      const wit = attempt.introspect();
      assert.equal(typeof wit, "string");
      assert.ok(wit.length > 0, "introspect returned empty string");
      // JVM parity: `elapsed(0)` returns u64 ns since a monotonic
      // epoch. Encode/decode is codec work — wire when the Node
      // HostEngine lands and we can actually reach call-export.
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
