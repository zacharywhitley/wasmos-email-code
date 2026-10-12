// Final acceptance slice: gates 5-7 + base64 transport measurements,
// executed inside Mohabi's SpiderMonkey — not just at the Rust level.
//
// Gate 7 (Second WIT interface, same engine, same transport):
//   - A fresh WIT (`wasmos:greet/greeter@0.1.0`) with no overlap
//     against SQLite is served through the SAME bridge subprocess,
//     with:
//       * No Mohabi engine change — same createMohabi, same
//         registry.registerAsync, same async-ticket protocol.
//       * No new generator — the existing wit-js-bindgen produced
//         `greet.runtime-guest.mjs` from the new WIT.
//       * Only Rust-side change: a tiny `HostCall` impl registered on
//         `ctx.host_imports` under the greet interface name.
//     This gate exits iff `greet("world") === "hello, world!"` AND
//     `countByte("banana", 110) === 2` return correctly through the
//     generated bindings running in SpiderMonkey.
//
// Gate 5 (Authorization denial, SpiderMonkey-side):
//   - Spawn bridge with `--readonly` → the ReadOnlySqlPolicy is
//     installed via `ExecutionContext::with_authority` on the Rust
//     side (same AuthorizedHostCall decorator as the Phase-1 tests).
//   - Mohabi guest executes a mutating SQL (CREATE TABLE) through
//     the generated bindings → policy fires inside the Rust-side
//     dispatch → RuntimeError::Unauthorized → driver surfaces as
//     DriverError::Unauthorized → bridge JSON-RPC error with
//     code: "unauthorized" → guest sees it as a structured
//     database-error-shaped failure.
//   - Verify no mutation: run a SELECT against sqlite_master in
//     the same session (read allowed by policy) and confirm no
//     table was created.
//
// Gate 6 (Instance isolation, SpiderMonkey-side):
//   - One bridge, two independent NativeDriver instance handles
//     (instA, instB) sharing the SAME backend service.
//   - Mohabi guest opens a database in instanceA, gets handle h.
//   - Guest attempts to use h via a callExport bound to instanceB.
//   - Expect UnknownResource (the per-instance guest_resources map
//     doesn't contain h for instanceB).
//
// Measurement (baseline, no optimization):
//   - Time 100 open+connect+create+insert+select+drop cycles via
//     Mohabi and via plain Node. Report mean/p50/p95 for each.

import { readFile } from "node:fs/promises";
import { resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { startBridge } from "./bridge-client.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const MOHABI_ROOT = resolve(
  "/Users/zacharywhitley/git/mohabi-wasm/browser-shim-host",
);
const { createMohabi } = await import(resolve(MOHABI_ROOT, "src/index.mjs"));

const SQLITE_IFACE = "wasmos:sqlite/session@1.0.0";
const DATA_IFACE = "wasmos:data/result-set@1.0.0";

async function bootMohabiWithBridge({ readonly }) {
  const { driver: bridge, child } = startBridge(readonly ? ["--readonly"] : []);
  const componentHandle = await bridge.parseComponent(SQLITE_IFACE);
  const sqliteProvider = await bridge.registerHostProvider(SQLITE_IFACE, 1);
  const dataProvider = await bridge.registerHostProvider(DATA_IFACE, 1);
  await bridge.registerRouter(sqliteProvider);
  await bridge.registerRouter(dataProvider);
  const instance = await bridge.instantiateWithImports(componentHandle, [
    { interfaceName: SQLITE_IFACE, providerHandle: sqliteProvider },
    { interfaceName: DATA_IFACE, providerHandle: dataProvider },
  ]);

  const generatedMjs = await readFile(
    resolve(HERE, "generated/sqlite.runtime-guest.mjs"),
    "utf8",
  );

  const mohabi = await createMohabi({
    runtimeGuestWasm: resolve(MOHABI_ROOT, "public/wasmcm_runtime_guest.wasm"),
    engineCoreWasm: resolve(MOHABI_ROOT, "public/engine-core.component.wasm"),
  });

  const callbackId = mohabi.registry.registerAsync(
    "__sqlite_call_export",
    (args) => {
      const [instArg, nameArg, b64Arg] = args;
      const ticket = mohabi.asyncTasks.allocateTicket();
      (async () => {
        try {
          const argFrame = new Uint8Array(Buffer.from(b64Arg, "base64"));
          const resultFrame = await bridge.callExport(
            instArg,
            nameArg,
            argFrame,
          );
          const resultB64 = Buffer.from(resultFrame).toString("base64");
          mohabi.asyncTasks.complete(ticket, {
            tag: "ret-primitive",
            val: { tag: "string", val: resultB64 },
          });
        } catch (e) {
          // Bridge RPC error → surface to guest as a thrown exception.
          mohabi.asyncTasks.complete(ticket, {
            tag: "throw",
            val: {
              name: e.code || "BridgeError",
              message: String((e && e.message) || e),
            },
          });
        }
      })();
      return { tag: "async-ticket", val: ticket };
    },
  );
  await mohabi.inst.installGlobalFunctionAsync(
    mohabi.realm,
    "__sqlite_call_export",
    callbackId,
  );

  // Shared bootstrap: driver + base64 helpers + inline bindings.
  const bootstrap = buildBootstrap();
  await mohabi.run(bootstrap);
  const inlined = inlineBindings(generatedMjs);
  await mohabi.run(inlined);

  return { mohabi, bridge, instance, child };
}

function buildBootstrap() {
  return `
    const _B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    function _b64enc(u8) {
      let bin = "";
      for (let i = 0; i < u8.length; i++) bin += String.fromCharCode(u8[i]);
      let out = "", i = 0;
      for (; i + 2 < bin.length; i += 3) {
        const n = (bin.charCodeAt(i)<<16)|(bin.charCodeAt(i+1)<<8)|bin.charCodeAt(i+2);
        out += _B64[(n>>18)&63]+_B64[(n>>12)&63]+_B64[(n>>6)&63]+_B64[n&63];
      }
      const r = bin.length - i;
      if (r === 1) {
        const n = bin.charCodeAt(i)<<16;
        out += _B64[(n>>18)&63]+_B64[(n>>12)&63]+"==";
      } else if (r === 2) {
        const n = (bin.charCodeAt(i)<<16)|(bin.charCodeAt(i+1)<<8);
        out += _B64[(n>>18)&63]+_B64[(n>>12)&63]+_B64[(n>>6)&63]+"=";
      }
      return out;
    }
    function _b64dec(s) {
      const t = Object.create(null);
      for (let i = 0; i < 64; i++) t[_B64[i]] = i;
      let out = "";
      s = s.replace(/[^A-Za-z0-9+/=]/g, "");
      for (let i = 0; i < s.length; i += 4) {
        const c0 = s[i], c1 = s[i+1], c2 = s[i+2], c3 = s[i+3];
        if (c0 === undefined || c1 === undefined) break;
        const b0 = t[c0] ?? 0, b1 = t[c1] ?? 0;
        out += String.fromCharCode((b0<<2)|(b1>>4));
        if (c2 === undefined || c2 === "=") break;
        const b2 = t[c2] ?? 0;
        out += String.fromCharCode(((b1&0xF)<<4)|(b2>>2));
        if (c3 === undefined || c3 === "=") break;
        const b3 = t[c3] ?? 0;
        out += String.fromCharCode(((b2&3)<<6)|b3);
      }
      const u8 = new Uint8Array(out.length);
      for (let i = 0; i < out.length; i++) u8[i] = out.charCodeAt(i);
      return u8;
    }
    // Factory for per-instance drivers (gate 6 needs multiple).
    globalThis._makeDriver = function(instanceId) {
      return {
        callExport: async (_ignoredInst, name, argFrame) => {
          const b64 = _b64enc(argFrame);
          const resultB64 = await __sqlite_call_export(instanceId, name, b64);
          return _b64dec(resultB64);
        },
        parseComponent: () => 1,
        registerHostProvider: () => 1,
        registerRouter: () => {},
        instantiateWithImports: () => instanceId,
      };
    };
  `;
}

function inlineBindings(src) {
  return (
    src
      .replace(/\bexport function (encodeFrame|decodeFrame)\b/g, "function $1")
      .replace(
        /\bexport class (Database|Connection|Statement|Transaction|ResultSet)\b/g,
        "class $1",
      )
      .replace(
        /\bexport (async )?function instantiate\b/g,
        "$1function instantiate",
      )
      .replace(
        /\bexport (function|class|const|let|var|async function) /g,
        "$1 ",
      ) +
    `
    ;globalThis._bindings = { encodeFrame, decodeFrame, Database, Connection, Statement, Transaction, ResultSet };
  `
  );
}

// ------------------------------------------------------------------
// Gate 5 — Authorization denial inside Mohabi
// ------------------------------------------------------------------
async function gate5_authorization_denial() {
  console.log("\n==== GATE 5: Authorization denial (ReadOnlySqlPolicy via Mohabi) ====");
  const { mohabi, bridge, instance } = await bootMohabiWithBridge({
    readonly: true,
  });
  const workflow = `
    globalThis._results = {};
    (async () => {
      try {
        const { encodeFrame, decodeFrame, Database } = _bindings;
        const INSTANCE = ${instance};
        const IFACE = "${SQLITE_IFACE}";
        const _driver = _makeDriver(INSTANCE);

        const openFrame = encodeFrame([]);
        const openRaw = await _driver.callExport(INSTANCE, IFACE + "#open", openFrame);
        const openVals = decodeFrame(openRaw);
        if (openVals[0].tag !== "result" || !openVals[0].ok)
          throw new Error("open failed: unexpected result");
        const dbHandle = openVals[0].payload.handle;

        const db = new Database(_driver, INSTANCE, dbHandle, { owned: true });
        const connResult = await db.connect();
        if (connResult.tag !== "ok") throw new Error("connect failed");
        const conn = connResult.val;

        // Try mutation. Expected: callExport throws (bridge returns
        // code: "unauthorized"); the generated binding surfaces that
        // as a thrown error since the frame never arrives.
        let threw = null;
        try {
          await conn.execute("CREATE TABLE t (n INTEGER)", []);
        } catch (e) {
          threw = { name: e.name, message: String(e.message || e) };
        }
        _results.mutationDenied = threw !== null;
        _results.denyError = threw;

        // Verify no mutation: SELECT (allowed by policy) against
        // sqlite_master. No 't' table should exist.
        const queryResult = await conn.query(
          "SELECT name FROM sqlite_master WHERE type='table' AND name='t'",
          [],
        );
        if (queryResult.tag !== "ok") {
          _results.queryFailed = true;
          _results.queryError = queryResult.val && queryResult.val.message;
        } else {
          const rs = queryResult.val;
          const batchResult = await rs.nextBatch();
          const batch = batchResult.val && batchResult.val.val
            ? batchResult.val.val
            : batchResult.val;
          _results.sqliteMasterRows = batch
            ? String(batch.rowCount)
            : "no-batch";
        }
        _results.status = "ok";
      } catch (e) {
        _results.status = "err";
        _results.error = String(e && e.message || e);
      }
    })()
  `;
  await mohabi.run(workflow);
  let out;
  for (let i = 0; i < 200; i++) {
    out = await mohabi.get(
      "JSON.stringify(_results, (k,v) => typeof v === 'bigint' ? v.toString() : v)",
    );
    if (out && out !== "{}" && JSON.parse(out).status) break;
    await new Promise((r) => setTimeout(r, 50));
  }
  const r = JSON.parse(out || "{}");
  console.log("gate 5 results:", r);
  await mohabi.dispose();
  await bridge._shutdown();

  if (r.status !== "ok") throw new Error("gate 5 workflow failed: " + r.error);
  if (!r.mutationDenied) throw new Error("gate 5: CREATE TABLE should have been denied");
  const msg = r.denyError.message || "";
  if (!msg.includes("ReadOnlySqlPolicy") && !msg.includes("authorization denied")) {
    throw new Error("gate 5: expected policy-origin error, got: " + msg);
  }
  // "no-batch" (option<row-batch> = None) OR "0" (empty batch) both prove no 't' table.
  if (r.sqliteMasterRows !== "0" && r.sqliteMasterRows !== "no-batch") {
    throw new Error(
      "gate 5: NO MUTATION gate failed — sqlite_master query returned: " + r.sqliteMasterRows,
    );
  }
  console.log(
    "  ✓ CREATE TABLE denied by policy; follow-up SELECT confirms sqlite_master has 0 't' rows (no mutation).",
  );
}

// ------------------------------------------------------------------
// Gate 6 — Instance isolation inside Mohabi
// ------------------------------------------------------------------
async function gate6_instance_isolation() {
  console.log("\n==== GATE 6: Instance isolation (two Mohabi instances, cross-handle rejection) ====");
  const { driver: bridge, child } = startBridge();
  const comp = await bridge.parseComponent(SQLITE_IFACE);
  const sqlProv = await bridge.registerHostProvider(SQLITE_IFACE, 1);
  const dataProv = await bridge.registerHostProvider(DATA_IFACE, 1);
  await bridge.registerRouter(sqlProv);
  await bridge.registerRouter(dataProv);
  const instanceA = await bridge.instantiateWithImports(comp, [
    { interfaceName: SQLITE_IFACE, providerHandle: sqlProv },
    { interfaceName: DATA_IFACE, providerHandle: dataProv },
  ]);
  const instanceB = await bridge.instantiateWithImports(comp, [
    { interfaceName: SQLITE_IFACE, providerHandle: sqlProv },
    { interfaceName: DATA_IFACE, providerHandle: dataProv },
  ]);

  const mohabi = await createMohabi({
    runtimeGuestWasm: resolve(MOHABI_ROOT, "public/wasmcm_runtime_guest.wasm"),
    engineCoreWasm: resolve(MOHABI_ROOT, "public/engine-core.component.wasm"),
  });
  const cbId = mohabi.registry.registerAsync(
    "__sqlite_call_export",
    (args) => {
      const [instArg, nameArg, b64Arg] = args;
      const ticket = mohabi.asyncTasks.allocateTicket();
      (async () => {
        try {
          const argFrame = new Uint8Array(Buffer.from(b64Arg, "base64"));
          const resultFrame = await bridge.callExport(instArg, nameArg, argFrame);
          mohabi.asyncTasks.complete(ticket, {
            tag: "ret-primitive",
            val: {
              tag: "string",
              val: Buffer.from(resultFrame).toString("base64"),
            },
          });
        } catch (e) {
          mohabi.asyncTasks.complete(ticket, {
            tag: "throw",
            val: {
              name: e.code || "BridgeError",
              message: String(e.message || e),
            },
          });
        }
      })();
      return { tag: "async-ticket", val: ticket };
    },
  );
  await mohabi.inst.installGlobalFunctionAsync(
    mohabi.realm,
    "__sqlite_call_export",
    cbId,
  );

  const generatedMjs = await readFile(
    resolve(HERE, "generated/sqlite.runtime-guest.mjs"),
    "utf8",
  );
  await mohabi.run(buildBootstrap());
  await mohabi.run(inlineBindings(generatedMjs));

  const workflow = `
    globalThis._results = {};
    (async () => {
      try {
        const { encodeFrame, decodeFrame } = _bindings;
        const IFACE = "${SQLITE_IFACE}";
        const INST_A = ${instanceA};
        const INST_B = ${instanceB};

        const driverA = _makeDriver(INST_A);
        const driverB = _makeDriver(INST_B);

        // A opens a database. The native driver mints the handle in
        // INSTANCE A's guest_resources map.
        const aOpen = decodeFrame(await driverA.callExport(INST_A, IFACE + "#open", encodeFrame([])));
        if (aOpen[0].tag !== "result" || !aOpen[0].ok) throw new Error("A.open failed");
        const dbHandleA = aOpen[0].payload.handle;
        _results.dbHandleA = dbHandleA;

        // B does NOT open anything. Its guest_resources map is empty.
        // When B's driver passes a handle number that's valid in A's
        // table, the native driver looks it up in INSTANCE B's own
        // table and finds nothing → UnknownResource → bridge returns
        // code: "unknown-resource".
        let threw = null;
        try {
          const connectArgs = encodeFrame([{ tag: "own", handle: dbHandleA }]);
          await driverB.callExport(INST_B, IFACE + "#[method]database.connect", connectArgs);
        } catch (e) {
          threw = { name: e.name, code: e.code, message: String(e.message || e) };
        }
        _results.crossRejected = threw !== null;
        _results.crossError = threw;

        // Prove A is still intact: A.connect(dbHandleA) continues to
        // work — the attempted smuggling didn't destabilize A's table.
        const aConnect = decodeFrame(
          await driverA.callExport(INST_A, IFACE + "#[method]database.connect",
            encodeFrame([{ tag: "borrow", handle: dbHandleA }])),
        );
        _results.aStillAlive = aConnect[0].tag === "result" && aConnect[0].ok;

        _results.status = "ok";
      } catch (e) {
        _results.status = "err";
        _results.error = String(e && e.message || e);
      }
    })()
  `;
  await mohabi.run(workflow);
  let out;
  for (let i = 0; i < 200; i++) {
    out = await mohabi.get(
      "JSON.stringify(_results, (k,v) => typeof v === 'bigint' ? v.toString() : v)",
    );
    if (out && out !== "{}" && JSON.parse(out).status) break;
    await new Promise((r) => setTimeout(r, 50));
  }
  const r = JSON.parse(out || "{}");
  console.log("gate 6 results:", r);
  await mohabi.dispose();
  await bridge._shutdown();

  if (r.status !== "ok") throw new Error("gate 6 workflow failed: " + r.error);
  if (!r.crossRejected) throw new Error("gate 6: cross-instance handle was accepted");
  const msg = r.crossError.message || "";
  const code = r.crossError.code || "";
  // Bridge classify() maps UnknownResource → "unknown-resource". If
  // the SpiderMonkey throw tag didn't propagate the code field, fall
  // back to message substring match.
  if (
    code !== "unknown-resource" &&
    !msg.includes("unknown resource") &&
    !msg.includes("unknown-resource") &&
    !msg.includes("UnknownResource")
  ) {
    throw new Error("gate 6: expected unknown-resource error, got: code=" + code + " msg=" + msg);
  }
  if (!r.aStillAlive) {
    throw new Error("gate 6: INSTANCE A should still own dbHandleA after B's probe");
  }
  console.log(
    "  ✓ A's handle rejected by B's driver context (unknown-resource); A still intact.",
  );
}

// ------------------------------------------------------------------
// Measurement — baseline Mohabi callback RTT
// ------------------------------------------------------------------
async function measure_transport() {
  console.log("\n==== MEASUREMENT: Base64 transport callback RTT ====");
  const { mohabi, bridge, instance } = await bootMohabiWithBridge({
    readonly: false,
  });
  const workflow = `
    globalThis._timings = { opens: [], frameSizes: {} };
    (async () => {
      const { encodeFrame, decodeFrame } = _bindings;
      const IFACE = "${SQLITE_IFACE}";
      const INSTANCE = ${instance};
      const _driver = _makeDriver(INSTANCE);
      const emptyFrame = encodeFrame([]);
      _timings.frameSizes.open_args = emptyFrame.length;
      // Warm-up (3 ops)
      for (let i = 0; i < 3; i++) {
        await _driver.callExport(INSTANCE, IFACE + "#open", emptyFrame);
      }
      // 100 open ops — each a round-trip through the full stack.
      const N = 100;
      for (let i = 0; i < N; i++) {
        const t0 = Date.now();
        const raw = await _driver.callExport(INSTANCE, IFACE + "#open", emptyFrame);
        const t1 = Date.now();
        _timings.opens.push(t1 - t0);
        if (i === 0) _timings.frameSizes.open_result = raw.length;
      }
      _timings.status = "ok";
    })()
  `;
  await mohabi.run(workflow);
  let out;
  for (let i = 0; i < 400; i++) {
    out = await mohabi.get(
      "JSON.stringify(_timings, (k,v) => typeof v === 'bigint' ? v.toString() : v)",
    );
    if (out && out !== "{}" && JSON.parse(out).status) break;
    await new Promise((r) => setTimeout(r, 50));
  }
  const r = JSON.parse(out || "{}");
  const ts = r.opens.slice().sort((a, b) => a - b);
  const mean = ts.reduce((a, b) => a + b, 0) / ts.length;
  const p50 = ts[Math.floor(ts.length * 0.5)];
  const p95 = ts[Math.floor(ts.length * 0.95)];
  const p99 = ts[Math.floor(ts.length * 0.99)];
  console.log(`  Round-trips: ${ts.length}`);
  console.log(`  mean=${mean.toFixed(3)}ms  p50=${p50.toFixed(3)}ms  p95=${p95.toFixed(3)}ms  p99=${p99.toFixed(3)}ms`);
  console.log(`  frame sizes: args=${r.frameSizes.open_args} bytes, result=${r.frameSizes.open_result} bytes`);
  await mohabi.dispose();
  await bridge._shutdown();
}

// ------------------------------------------------------------------
// Gate 7 — Second WIT interface, same engine, same transport
// ------------------------------------------------------------------
async function gate7_second_wit_interface() {
  console.log("\n==== GATE 7: Second WIT interface (wasmos:greet) ====");
  const GREET_IFACE = "wasmos:greet/greeter@0.1.0";
  const { driver: bridge, child } = startBridge();
  // Same NativeDriver API, different interface name — proves the
  // driver's host-backed path isn't SQLite-specific.
  const comp = await bridge.parseComponent(GREET_IFACE);
  const greetProv = await bridge.registerHostProvider(GREET_IFACE, 2);
  await bridge.registerRouter(greetProv);
  const instance = await bridge.instantiateWithImports(comp, [
    { interfaceName: GREET_IFACE, providerHandle: greetProv },
  ]);

  const mohabi = await createMohabi({
    runtimeGuestWasm: resolve(MOHABI_ROOT, "public/wasmcm_runtime_guest.wasm"),
    engineCoreWasm: resolve(MOHABI_ROOT, "public/engine-core.component.wasm"),
  });
  // The SAME callback shape as gate 5/6. If anything, the ONLY name
  // that differs is the registry key; everything else is identical.
  const cbId = mohabi.registry.registerAsync(
    "__greet_call_export",
    (args) => {
      const [instArg, nameArg, b64Arg] = args;
      const ticket = mohabi.asyncTasks.allocateTicket();
      (async () => {
        try {
          const argFrame = new Uint8Array(Buffer.from(b64Arg, "base64"));
          const resultFrame = await bridge.callExport(instArg, nameArg, argFrame);
          mohabi.asyncTasks.complete(ticket, {
            tag: "ret-primitive",
            val: {
              tag: "string",
              val: Buffer.from(resultFrame).toString("base64"),
            },
          });
        } catch (e) {
          mohabi.asyncTasks.complete(ticket, {
            tag: "throw",
            val: {
              name: e.code || "BridgeError",
              message: String(e.message || e),
            },
          });
        }
      })();
      return { tag: "async-ticket", val: ticket };
    },
  );
  await mohabi.inst.installGlobalFunctionAsync(
    mohabi.realm,
    "__greet_call_export",
    cbId,
  );

  const generatedMjs = await readFile(
    resolve(HERE, "generated/greet.runtime-guest.mjs"),
    "utf8",
  );

  // Driver bootstrap, parameterized by callback name.
  const bootstrap = `
    const _B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    function _b64enc(u8) {
      let bin = "";
      for (let i = 0; i < u8.length; i++) bin += String.fromCharCode(u8[i]);
      let out = "", i = 0;
      for (; i + 2 < bin.length; i += 3) {
        const n = (bin.charCodeAt(i)<<16)|(bin.charCodeAt(i+1)<<8)|bin.charCodeAt(i+2);
        out += _B64[(n>>18)&63]+_B64[(n>>12)&63]+_B64[(n>>6)&63]+_B64[n&63];
      }
      const r = bin.length - i;
      if (r === 1) {
        const n = bin.charCodeAt(i)<<16;
        out += _B64[(n>>18)&63]+_B64[(n>>12)&63]+"==";
      } else if (r === 2) {
        const n = (bin.charCodeAt(i)<<16)|(bin.charCodeAt(i+1)<<8);
        out += _B64[(n>>18)&63]+_B64[(n>>12)&63]+_B64[(n>>6)&63]+"=";
      }
      return out;
    }
    function _b64dec(s) {
      const t = Object.create(null);
      for (let i = 0; i < 64; i++) t[_B64[i]] = i;
      let out = "";
      s = s.replace(/[^A-Za-z0-9+/=]/g, "");
      for (let i = 0; i < s.length; i += 4) {
        const c0 = s[i], c1 = s[i+1], c2 = s[i+2], c3 = s[i+3];
        if (c0 === undefined || c1 === undefined) break;
        const b0 = t[c0] ?? 0, b1 = t[c1] ?? 0;
        out += String.fromCharCode((b0<<2)|(b1>>4));
        if (c2 === undefined || c2 === "=") break;
        const b2 = t[c2] ?? 0;
        out += String.fromCharCode(((b1&0xF)<<4)|(b2>>2));
        if (c3 === undefined || c3 === "=") break;
        const b3 = t[c3] ?? 0;
        out += String.fromCharCode(((b2&3)<<6)|b3);
      }
      const u8 = new Uint8Array(out.length);
      for (let i = 0; i < out.length; i++) u8[i] = out.charCodeAt(i);
      return u8;
    }
    globalThis._greetDriver = {
      callExport: async (inst, name, argFrame) => {
        const b64 = _b64enc(argFrame);
        const resultB64 = await __greet_call_export(inst, name, b64);
        return _b64dec(resultB64);
      },
    };
  `;
  await mohabi.run(bootstrap);

  // The greet bindings export `bindRuntimeGuest(driver, instance) → api`.
  // Strip the `export` so we can stash it on globalThis.
  const inlined = generatedMjs.replace(
    /\bexport (function|class|const|let|var|async function) /g,
    "$1 ",
  ) + `
    ;globalThis._greet = bindRuntimeGuest(_greetDriver, ${instance});
  `;
  await mohabi.run(inlined);

  const workflow = `
    globalThis._results = {};
    (async () => {
      try {
        const api = _greet["${GREET_IFACE}"];
        _results.greeting = await api.greet("world");
        _results.count = await api.countByte("banana", 110); // 'n' = 110
        _results.status = "ok";
      } catch (e) {
        _results.status = "err";
        _results.error = String(e && e.message || e);
      }
    })()
  `;
  await mohabi.run(workflow);
  let out;
  for (let i = 0; i < 200; i++) {
    out = await mohabi.get(
      "JSON.stringify(_results, (k,v) => typeof v === 'bigint' ? v.toString() : v)",
    );
    if (out && out !== "{}" && JSON.parse(out).status) break;
    await new Promise((r) => setTimeout(r, 50));
  }
  const r = JSON.parse(out || "{}");
  console.log("gate 7 results:", r);
  await mohabi.dispose();
  await bridge._shutdown();

  if (r.status !== "ok") throw new Error("gate 7 workflow failed: " + r.error);
  if (r.greeting !== "hello, world!") {
    throw new Error("gate 7: expected 'hello, world!', got " + JSON.stringify(r.greeting));
  }
  if (r.count !== 2) {
    throw new Error("gate 7: expected count=2, got " + JSON.stringify(r.count));
  }
  console.log(
    "  ✓ Fresh WIT served through SAME bridge/engine/transport: greet('world')='hello, world!'; countByte('banana', 'n')=2.",
  );
}

// ------------------------------------------------------------------
// Main
// ------------------------------------------------------------------
async function main() {
  await gate5_authorization_denial();
  await gate6_instance_isolation();
  await gate7_second_wit_interface();
  await measure_transport();
  console.log("\nFINAL ACCEPTANCE PASS — gates 5 + 6 + 7 + measurement baseline complete.");
}

main().catch((e) => {
  console.error("FATAL:", e);
  process.exit(1);
});
