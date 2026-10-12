// Phase 4 Gate 7 — Mohabi/SpiderMonkey SELECT-only side of the
// cross-language shared-service test. The companion Rust test in
// `wasmos-py-sqlite-ext/tests/gate_7_cross_language.rs` seeds a
// file-backed SqliteService via a Sapera-shaped guest, then spawns
// this script with the file path on argv to prove that unmodified
// Mohabi JS SELECTs the rows the Sapera-shaped guest inserted.
//
// Usage:
//   cd ~/git/mohabi-wasm/browser-shim-host
//   node /path/to/mohabi-gate7-select-only.mjs <sqlite-file-path>
//
// Writes a single JSON line to stdout on success:
//   {"ok": true, "values": [10, 20, 30]}
//
// On failure, exits non-zero with the error reason on stderr.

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

const dbPath = process.argv[2];
if (!dbPath) {
  console.error("usage: mohabi-gate7-select-only.mjs <sqlite-file-path>");
  process.exit(2);
}

const { driver: bridge } = startBridge(["--db-file", dbPath]);
const componentHandle = await bridge.parseComponent(SQLITE_IFACE);
const sqliteProvider = await bridge.registerHostProvider(SQLITE_IFACE, 1);
const dataProvider = await bridge.registerHostProvider(DATA_IFACE, 1);
await bridge.registerRouter(sqliteProvider);
await bridge.registerRouter(dataProvider);
const instance = await bridge.instantiateWithImports(componentHandle, [
  { interfaceName: SQLITE_IFACE, providerHandle: sqliteProvider },
  { interfaceName: DATA_IFACE, providerHandle: dataProvider },
]);

const mohabi = await createMohabi({
  runtimeGuestWasm: resolve(MOHABI_ROOT, "public/wasmcm_runtime_guest.wasm"),
  engineCoreWasm: resolve(MOHABI_ROOT, "public/engine-core.component.wasm"),
});

const cbId = mohabi.registry.registerAsync("__sqlite_call_export", (args) => {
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
});
await mohabi.inst.installGlobalFunctionAsync(
  mohabi.realm,
  "__sqlite_call_export",
  cbId,
);

const generatedMjs = await readFile(
  resolve(HERE, "generated/sqlite.runtime-guest.mjs"),
  "utf8",
);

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
  globalThis._driver = {
    callExport: async (inst, name, argFrame) => {
      const b64 = _b64enc(argFrame);
      const resultB64 = await __sqlite_call_export(inst, name, b64);
      return _b64dec(resultB64);
    },
    parseComponent: () => 1,
    registerHostProvider: () => 1,
    registerRouter: () => {},
    instantiateWithImports: () => 1,
  };
`;
await mohabi.run(bootstrap);

const inlined =
  generatedMjs
    .replace(/\bexport function (encodeFrame|decodeFrame)\b/g, "function $1")
    .replace(
      /\bexport class (Database|Connection|Statement|Transaction|ResultSet)\b/g,
      "class $1",
    )
    .replace(/\bexport (async )?function instantiate\b/g, "$1function instantiate")
    .replace(/\bexport (function|class|const|let|var|async function) /g, "$1 ") +
  `
  ;globalThis._bindings = { encodeFrame, decodeFrame, Database, Connection };
`;
await mohabi.run(inlined);

const workflow = `
  globalThis._results = {};
  (async () => {
    try {
      const { Database } = _bindings;
      const INSTANCE = ${instance};
      const IFACE = "${SQLITE_IFACE}";

      const openFrame = _bindings.encodeFrame([]);
      const openRaw = await _driver.callExport(INSTANCE, IFACE + "#open", openFrame);
      const openVals = _bindings.decodeFrame(openRaw);
      if (openVals[0].tag !== "result" || !openVals[0].ok)
        throw new Error("open failed");
      const dbHandle = openVals[0].payload.handle;

      const db = new Database(_driver, INSTANCE, dbHandle, { owned: true });
      const connResult = await db.connect();
      if (connResult.tag !== "ok") throw new Error("connect failed");
      const conn = connResult.val;

      // Pure SELECT — no mutation. The file was seeded by the
      // Sapera-shaped guest from the Rust test.
      const queryResult = await conn.query("SELECT n FROM t ORDER BY id", []);
      if (queryResult.tag !== "ok") throw new Error("query failed: " + JSON.stringify(queryResult.val));
      const rs = queryResult.val;
      const values = [];
      for (;;) {
        const batchResult = await rs.nextBatch();
        if (batchResult.tag !== "ok") throw new Error("next-batch failed");
        if (!batchResult.val || batchResult.val.tag === "none") break;
        const batch = batchResult.val.val || batchResult.val;
        if (!batch || !batch.columns || batch.rowCount === 0) break;
        for (const cell of batch.columns[0].values) {
          if (cell == null) values.push(null);
          else if (cell.tag === "s64") values.push(Number(cell.val));
          else values.push("?" + cell.tag);
        }
      }
      _results.values = values;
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
await mohabi.dispose();
await bridge._shutdown();

if (r.status !== "ok") {
  console.error("gate 7 Mohabi workflow failed:", r.error);
  process.exit(1);
}
process.stdout.write(JSON.stringify({ ok: true, values: r.values }) + "\n");
