// Node-based smoke boot for the DuckLink runtime-guest wire path.
//
// Boots the ducklink core wasip2 component through the runtime-guest
// interpreter — no browser, no vite, no jco. Registers WASI providers
// (from `@wasmos/runtime-guest-bridge`) + duckdb:extension host stubs,
// then calls `open(':memory:')` and executes a trivial `SELECT 1`
// through the emitted bindings.
//
// Runs from the elena-wasm repo root against the sibling ducklink
// build (`$DUCKLINK_CORE` / default `~/git/ducklink/web/public/…`)
// and the runtime-guest interpreter shipped by
// `@tegmentum/wasmos-browser` (`$RUNTIME_GUEST_WASM` / default
// `~/git/wit-js-bindgen/…`).
//
// The bindings under `packages/dataset-ducklink/src/bindings-runtime-
// guest/` are generated from the ACTUAL wasm binary rather than from
// ducklink's WIT source — see the `gen-ducklink` justfile recipe —
// so the interface set below moves with the shipped ducklink build.
//
// Exit codes (contract with scripts/run-smokes.sh):
//   0  — reached `SELECT 1 -> ok` and printed `[smoke] OK`.
//   1  — reached the runtime but a genuine step failed (open err,
//        execute err, or an unexpected exception).
//   2  — hit a known blocker (wasm-cm interpreter stack overflow at
//        `instantiateWithImports`). Distinct code so the smoke wrapper
//        can surface it as a persistent regression rather than a novel
//        break.
//   77 — SKIPPED: a required artifact is not on disk (sibling
//        wit-js-bindgen / ducklink build, or this package's own dist/).
//        POSIX-style skip code; the smoke wrapper treats 77 as
//        neither pass nor fail.

import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { pathToFileURL, fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const PKG_ROOT = resolve(HERE, "..");
const REPO_ROOT = resolve(PKG_ROOT, "..", "..");

const RUNTIME_GUEST_WASM =
  process.env.RUNTIME_GUEST_WASM ??
  "/Users/zacharywhitley/git/wit-js-bindgen/examples/wasmos-browser/runtime-guest/wasmcm_runtime_guest.wasm";
const DUCKLINK_CORE =
  process.env.DUCKLINK_CORE ??
  "/Users/zacharywhitley/git/ducklink/web/public/ducklink_core.wasm";

const WASMOS_BROWSER_INDEX = resolve(
  REPO_ROOT,
  "packages/dataset-ducklink/node_modules/@tegmentum/wasmos-browser/src/index.mjs",
);
const RUNTIME_GUEST_BRIDGE_INDEX = resolve(
  REPO_ROOT,
  "packages/runtime-guest-bridge/dist/index.js",
);
const DUCKLINK_BINDINGS = resolve(
  REPO_ROOT,
  "packages/dataset-ducklink/dist/bindings-runtime-guest/libduckdb.runtime-guest.mjs",
);

const artifactChecks = [
  ["RUNTIME_GUEST_WASM", RUNTIME_GUEST_WASM],
  ["DUCKLINK_CORE", DUCKLINK_CORE],
  ["@tegmentum/wasmos-browser (pnpm install)", WASMOS_BROWSER_INDEX],
  ["@wasmos/runtime-guest-bridge dist (pnpm -r build)", RUNTIME_GUEST_BRIDGE_INDEX],
  ["@wasmos/dataset-ducklink dist (pnpm -r build)", DUCKLINK_BINDINGS],
];
const missingArtifacts = artifactChecks.filter(([, p]) => !existsSync(p));
if (missingArtifacts.length > 0) {
  console.error("[smoke] SKIP: required artifact(s) not on disk:");
  for (const [name, path] of missingArtifacts) {
    console.error(`[smoke]   ${name}`);
    console.error(`[smoke]     ${path}`);
  }
  console.error(
    "[smoke] Set RUNTIME_GUEST_WASM / DUCKLINK_CORE env vars to relocate, or",
  );
  console.error(
    "[smoke] build the sibling repos + run `pnpm install && pnpm -r build`.",
  );
  process.exit(77);
}

const wasmosBrowser = await import(pathToFileURL(WASMOS_BROWSER_INDEX).href);
const bridge = await import(pathToFileURL(RUNTIME_GUEST_BRIDGE_INDEX).href);
const bindings = await import(pathToFileURL(DUCKLINK_BINDINGS).href);

console.log("[smoke] loaded modules");

const rgBytes = await readFile(RUNTIME_GUEST_WASM);
console.log(`[smoke] runtime-guest wasm ${rgBytes.length} bytes`);
// JSPI unlocks the sync/async bridge that lets wasm-cm resume
// interpretation across async provider callbacks. `auto` picks it
// when available; Node 26+ enables it by default.
const boot = await wasmosBrowser.bootRuntimeGuest(rgBytes, {
  jspi: process.env.RUNTIME_GUEST_JSPI === "off" ? false : "auto",
});
const driver = Object.assign(boot.driver, {
  registerRouter: wasmosBrowser.registerRouter,
});
console.log(
  "[smoke] runtime-guest booted (has registerRouter=" +
    (typeof driver.registerRouter === "function") +
    ")",
);

const componentBytes = await readFile(DUCKLINK_CORE);
console.log(`[smoke] component ${componentBytes.length} bytes`);

// Wasi interface set the built `ducklink_core.wasm` currently
// imports — tagged @0.2.9. The polyfill's version-agnostic
// resolver satisfies these from @0.2.0-registered plugins.
const wasiInterfaces = [
  "wasi:cli/environment@0.2.9",
  "wasi:cli/exit@0.2.9",
  "wasi:cli/stdin@0.2.9",
  "wasi:cli/stdout@0.2.9",
  "wasi:cli/stderr@0.2.9",
  "wasi:cli/terminal-input@0.2.9",
  "wasi:cli/terminal-output@0.2.9",
  "wasi:cli/terminal-stdin@0.2.9",
  "wasi:cli/terminal-stdout@0.2.9",
  "wasi:cli/terminal-stderr@0.2.9",
  "wasi:clocks/monotonic-clock@0.2.9",
  "wasi:clocks/wall-clock@0.2.9",
  "wasi:filesystem/preopens@0.2.9",
  "wasi:filesystem/types@0.2.9",
  "wasi:io/error@0.2.9",
  "wasi:io/poll@0.2.9",
  "wasi:io/streams@0.2.9",
  "wasi:random/random@0.2.9",
  "wasi:random/insecure-seed@0.2.9",
];

const polyfill = await bridge.createStandardPolyfill({
  filesystem: {
    preopens: [{ path: "/" }],
    mkdirs: ["/.duckdb"],
  },
});
const wasiImpls = await bridge.createWasiProviders({
  polyfill,
  interfaces: wasiInterfaces,
});
console.log(
  `[smoke] wasi impls: ${Object.keys(wasiImpls).length} interfaces`,
);

const duckdbStubImpls = {
  "duckdb:component/host-extension-loader": { requestLoad: () => false },
  "duckdb:component/extension-loader-hooks": {
    getPendingRegistrations: () => ({
      scalars: [],
      tables: [],
      aggregates: [],
      macros: [],
      replacementScans: [],
      logicalTypes: [],
      casts: [],
    }),
  },
  "duckdb:extension/types@5.0.0": {},
  "duckdb:extension/column-types@5.0.0": {},
  "duckdb:extension/callback-dispatch@5.0.0": {
    callScalarBatchCol: () => { throw new Error("callbacks unavailable"); },
    callAggregateCol: () => { throw new Error("callbacks unavailable"); },
    callCastCol: () => { throw new Error("callbacks unavailable"); },
    callScalar: () => { throw new Error("callbacks unavailable"); },
    callTable: () => { throw new Error("callbacks unavailable"); },
    callPragma: () => { throw new Error("callbacks unavailable"); },
  },
  "duckdb:extension/collation-host@5.0.0": {
    collationList: () => [],
  },
  "duckdb:extension/files-host@5.0.0": {
    fileOpen: () => ({ tag: "err", val: "files-host not wired" }),
    fileRead: () => ({ tag: "err", val: "files-host not wired" }),
    fileClose: () => ({ tag: "err", val: "files-host not wired" }),
  },
  "duckdb:extension/index-host@5.0.0": {
    indexTypeList: () => [],
    indexCreate: () => ({ tag: "err", val: { tag: "internal", val: "index-host not wired" } }),
    indexAppend: () => ({ tag: "err", val: { tag: "internal", val: "index-host not wired" } }),
    indexBuild: () => ({ tag: "err", val: { tag: "internal", val: "index-host not wired" } }),
    indexSearch: () => ({ tag: "err", val: { tag: "internal", val: "index-host not wired" } }),
    indexDrop: () => ({ tag: "err", val: { tag: "internal", val: "index-host not wired" } }),
  },
  "duckdb:extension/optimizer-host@5.0.0": {
    optimizerList: () => [],
    callOptimize: () => ({ tag: "err", val: { tag: "internal", val: "optimizer-host not wired" } }),
  },
  "duckdb:extension/parser-host@5.0.0": {
    parserList: () => [],
    callParse: () => ({ tag: "err", val: { tag: "internal", val: "parser-host not wired" } }),
  },
  "duckdb:extension/pragma-host@5.0.0": {
    pragmaList: () => [],
  },
  // `storageListTypes` is pulled lazily before every query so the
  // core can register a wasm StorageExtension for each ATTACH `TYPE`
  // name a component declared via `register-storage`. The smoke path
  // attaches no foreign catalogs, so the list is empty and no
  // downstream `storage*` routing fires. Those routers are
  // unreachable but need stubs to satisfy the emitter's missing-impl
  // guard.
  "duckdb:extension/storage-host@5.0.0": {
    storageListTypes: () => [],
    storageAttach: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
    storageListTables: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
    storageTableColumns: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
    storageScanOpen: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
    storageScanNext: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
    storageScanClose: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
    storageBeginTransaction: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
    storageCommitTransaction: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
    storageRollbackTransaction: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
    storageCreateTable: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
    storageInsertRows: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
    storageDeleteRows: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
    storageUpdateRows: () => ({ tag: "err", val: { tag: "internal", val: "storage-host not wired" } }),
  },
  // filterable-table-list is pulled lazily before every query so the
  // core can register streaming + filter-pushdown TableFunctions any
  // component declared. The smoke path declares none, so return an
  // empty list; open/next/close are unreachable but need stubs to
  // satisfy the emitter's missing-impl guard.
  "duckdb:extension/table-stream-host@5.0.0": {
    filterableTableList: () => [],
    tsOpenFiltered: () => ({ tag: "err", val: { tag: "internal", val: "table-stream-host not wired" } }),
    tsNext: () => ({ tag: "err", val: { tag: "internal", val: "table-stream-host not wired" } }),
    tsClose: () => ({ tag: "err", val: { tag: "internal", val: "table-stream-host not wired" } }),
  },
  "tvm:memory/types@0.1.0": {},
  "tvm:memory/bytes@0.1.0": {
    read: () => { throw new Error("tvm:memory/bytes not wired"); },
    write: () => { throw new Error("tvm:memory/bytes not wired"); },
  },
  "tvm:memory/manager@0.1.0": {
    createRegion: () => { throw new Error("tvm:memory/manager not wired"); },
    destroyRegion: () => { throw new Error("tvm:memory/manager not wired"); },
    alloc: () => { throw new Error("tvm:memory/manager not wired"); },
    dealloc: () => { throw new Error("tvm:memory/manager not wired"); },
    describeRegion: () => { throw new Error("tvm:memory/manager not wired"); },
  },
};

const impls = { ...wasiImpls, ...duckdbStubImpls };

console.log("[smoke] parseComponent…");
const componentHandle = driver.parseComponent(componentBytes);
console.log(`[smoke] componentHandle=${componentHandle}`);

console.log("[smoke] registerHostProviders…");
const providerHandles = bindings.registerHostProviders(driver, impls);
console.log(
  `[smoke] registered ${Object.keys(providerHandles).length} providers`,
);

// Historical note: this script used to hand-register empty-router
// shims for typedef- / resource-only interfaces the emitter skipped.
// The emitter now auto-registers every declared import (0-func
// interfaces get a bare `registerHostProvider(name, 0)`; interfaces
// whose only functions are resource-typed methods still get their
// full router installed), so `registerHostProviders` above already
// satisfies every declared import — nothing left to shim here.

console.log(
  `[smoke] instantiateWithImports (${Object.keys(providerHandles).length} providers)…`,
);
const importList = Object.entries(providerHandles).map(
  ([interfaceName, providerHandle]) => ({ interfaceName, providerHandle }),
);
let instanceHandle;
try {
  instanceHandle = await driver.instantiateWithImports(
    componentHandle,
    importList,
  );
} catch (err) {
  // F1 landing: name-side of instantiate is unblocked (every
  // declared import is now satisfied). The next wall is a
  // wasm-cm runtime-guest interpreter stack overflow while
  // interpreting ducklink's init sequence — a genuine
  // interpreter limitation with a 43 MB component. The dashboard
  // browser boot may or may not hit it (V8 stack ergonomics
  // differ), but the Node smoke path currently traps on
  // `wasm-function[3881]` recursion in `wasmcm_runtime_guest.wasm`.
  // Left as F2's problem — the assertion here surfaces the
  // handoff precisely.
  if (err && String(err.message).includes("Maximum call stack size")) {
    console.error(
      "[smoke] BLOCKED at instantiateWithImports — wasm-cm runtime-guest " +
        "interpreter overflowed the JS stack while interpreting ducklink init. " +
        "This is F2's problem: the interpreter's recursive dispatch loop " +
        "cannot handle a 43 MB component's deep init chain. Every declared " +
        "import IS satisfied (F1 done) — see the resolved provider list above.",
    );
    process.exit(2);
  }
  throw err;
}
console.log(`[smoke] instanceHandle=${instanceHandle}`);

console.log("[smoke] bindRuntimeGuest…");
const api = bindings.bindRuntimeGuest(driver, instanceHandle);
console.log(`[smoke] api keys:`, Object.keys(api));

const dbIface = api["duckdb:component/database"];
if (!dbIface || typeof dbIface.open !== "function") {
  throw new Error("no duckdb:component/database.open on the api");
}

// The emitted `duckdb:component/database` methods are async — every
// callExport() through the runtime-guest driver returns a Promise
// (JSPI or synchronous, both paths route through the same async
// binding). The emitted `.d.mts` currently under-declares the return
// type as bare `{tag, val}`, but the `.mjs` body is `async` and the
// resolved value is what carries the tag.
console.log("[smoke] db.open(':memory:')…");
const openResult = await dbIface.open(":memory:");
console.log(`[smoke] openResult tag=${openResult.tag}`);
if (openResult.tag === "err") {
  console.error("[smoke] open err:", openResult);
  process.exit(1);
}
const conn = openResult.val;

console.log("[smoke] db.execute('SELECT 1')…");
const execResult = await dbIface.execute(conn, "SELECT 1");
console.log(`[smoke] execResult tag=${execResult.tag}`);
if (execResult.tag === "err") {
  console.error("[smoke] execute err:", execResult);
  process.exit(1);
}
const qr = execResult.val;
const firstRow = qr.rows?.[0];
console.log(
  `[smoke] SELECT 1 -> row=${JSON.stringify(firstRow, (_k, v) =>
    typeof v === "bigint" ? `${v}n` : v,
  )}`,
);

console.log("[smoke] SELECT 1 -> ok");
console.log("[smoke] OK");
