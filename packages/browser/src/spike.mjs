// End-to-end spike: init(), mountView, metadata, snapshot,
// command(increment), snapshot again. Run:
//
//   node packages/browser/src/spike.mjs
//
// Streams (subscribe-patches) are skipped — see the followup TODO on
// `ViewConnectionImpl.subscribePatches`.

import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

import { init } from "../dist/index.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..", "..");
const RUNTIME_GUEST_PATH = resolve(
  REPO_ROOT,
  "..",
  "wit-js-bindgen",
  "examples",
  "wasmos-browser",
  "runtime-guest",
  "wasmcm_runtime_guest.wasm",
);
const COUNTER_PATH = resolve(
  REPO_ROOT,
  "target",
  "wasm32-unknown-unknown",
  "release",
  "counter.component.wasm",
);

const log = (...a) => console.log("[spike]", ...a);

async function main() {
  const runtimeGuestBytes = new Uint8Array(await readFile(RUNTIME_GUEST_PATH));
  log(`runtime-guest bytes: ${runtimeGuestBytes.byteLength}`);

  // Custom componentFetcher — the spike lives outside a public
  // /components/ URL space, so we hand back the counter bytes for any
  // ident.
  const counterBytes = new Uint8Array(await readFile(COUNTER_PATH));
  log(`counter bytes: ${counterBytes.byteLength}`);

  const handle = await init({
    runtimeGuestBytes,
    componentFetcher: async (_ident) => counterBytes,
  });
  log("handle initialised");

  const dumpTrace = async (why) => {
    try {
      const bytes = await handle._dumpTrace("counter");
      log(`--- TRACE DUMP (${why}, ${bytes.length} bytes) ---`);
      const entriesLen = 256 * 32;
      const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
      const cursor = bytes.length >= entriesLen + 4 ? dv.getUint32(entriesLen, true) : bytes.length / 32;
      log(`cursor (monotonic writes): ${cursor}`);
      const start = cursor > 256 ? cursor - 256 : 0;
      const opNames = [
        "?",
        "SET     ",     // 1: context.set in-store
        "GET     ",     // 2: context.get in-store
        "BEGIN   ",     // 3: begin_task
        "END     ",     // 4: end_task
        "SET-en  ",     // 5: context.set trampoline entry (before try_lock)
        "SET-w27 ",     // 6: context.set wall-27 fail
        "GET-en  ",     // 7: context.get trampoline entry
        "GET-w27 ",     // 8: context.get wall-27 fail
        "GET-ret ",     // 9: context.get post-fetch, about to return
        "WSET-new",     //10: waitable-set.new entry
        "WSET-h  ",     //11: waitable-set.new return (handle in value)
        "WJOIN   ",     //12: waitable.join (task_id=set, slot=waitable)
        "WSET-pol",     //13: waitable-set.poll (task_id=set)
        "WSET-wai",     //14: waitable-set.wait (task_id=set)
        "WSET-drp",     //15: waitable-set.drop (task_id=handle)
        "STRM-new",     //16: stream.new entry
        "STRM-h  ",     //17: stream.new return (task_id=write_h, value=read_h)
        "RES-new ",     //18: resource.new entry (task=type_idx, value=rep guest passed)
        "RES-h   ",     //19: resource.new return (task=type_idx, slot=handle, value=rep stored)
        "RES-rep ",     //20: resource.rep entry (task=type_idx, slot=handle)
        "RES-repr",     //21: resource.rep return (task=type_idx, slot=handle, value=rep returned)
        "RES-drop",     //22: resource.drop entry (task=type_idx, slot=handle)
        "WIRE-of ",     //23: wire_of returning (task=type_idx, slot=handle_in, value=rep_out)
        "WIRE-byid",    //24: wire_of_by_id returning (task=id.slot, slot=handle_in, value=rep_out)
        "WIRE-imp ",    //25: wire_of_by_id imported pass-through (value=0xFFFFFFFE)
        "WIRE-esc ",    //26: wire_of_by_id "no local table" pass-through (value=0xFFFFFFFF)
        "CALL-a0 ",     //27: call_export_core entry; task=kind (21=Own/22=Borrow/1=S32/2=U32/99=other), slot=argc, value=handle
        "WIRE-imp2",    //28: wire_of imported early-return (value=0xFFFFFFFE)
        "WIRE-esc2",    //29: wire_of "no local table" escape (value=0xFFFFFFFF)
        "WIRE-fnd ",    //30: wire_of imported-scope FOUND rep via table search
        "WIRE-scan",    //31: wire_of imported-scope entering table scan (value=n_tables)
        "WIRE-miss",    //32: wire_of imported-scope per-table miss (slot=id.slot)
        "TBL-live",     //33: table has live entry (task=id.slot, slot=candidate handle, value=rep)
      ];
      for (let i = start; i < cursor; i++) {
        const base = (i % 256) * 32;
        const op = dv.getUint8(base);
        const taskId = dv.getUint32(base + 4, true);
        const slot = dv.getUint32(base + 8, true);
        const valueLo = dv.getBigUint64(base + 16, true);
        const opName = opNames[op] ?? `op=${op}`;
        log(`  [#${i}] ${opName} task=${taskId} slot=${slot} value=0x${valueLo.toString(16)}`);
      }
      log(`--- END TRACE ---`);
    } catch (dumpErr) {
      log(`trace dump failed: ${dumpErr && dumpErr.message ? dumpErr.message : dumpErr}`);
    }
  };

  let conn;
  try {
    conn = await handle.mountView({
      component: "counter",
      projection: "counter",
      parameters: [{ name: "initial", value: "42" }],
      continuation: undefined,
    });
  } catch (mountError) {
    await dumpTrace("mount failed");
    throw mountError;
  }
  log(`mountView OK — viewId=${conn.viewId}`);

  const meta = await conn.metadata();
  log(`metadata: id=${meta.id} applicationInstance=${meta.applicationInstance} version=${meta.version} placement=${meta.placement}`);

  const snap = await conn.snapshot();
  log(`snapshot: version=${snap.version} rootId=${snap.tree.root} nodeCount=${snap.tree.nodes.length}`);
  const displayText = snap.tree.nodes.find(
    (n) => n.tag === "text" && n.val.id === "counter:display:text",
  );
  if (displayText && displayText.tag === "text") {
    log(`initial counter value: '${displayText.val.value}'`);
  }

  let cmdResult;
  try {
    cmdResult = await conn.command({
      view: conn.viewId,
      name: "increment",
      target: undefined,
      payload: [{ name: "by", value: { tag: "integer", val: 3n } }],
      expectedVersion: undefined,
      idempotencyKey: "spike-increment-1",
    });
  } catch (cmdError) {
    await dumpTrace("command failed");
    throw cmdError;
  }
  if (cmdResult.tag === "accepted") {
    log(`command(increment by 3) accepted — commandId=${cmdResult.val.commandId}`);
  } else {
    log(`command result: ${JSON.stringify(cmdResult)}`);
  }

  const snap2 = await conn.snapshot();
  const displayText2 = snap2.tree.nodes.find(
    (n) => n.tag === "text" && n.val.id === "counter:display:text",
  );
  if (displayText2 && displayText2.tag === "text") {
    log(`counter value after increment: '${displayText2.val.value}' (version ${snap2.version})`);
  }

  await conn.detach();
  log("detach OK");

  await handle.shutdown();
  log("shutdown OK");
}

main().catch((e) => {
  console.error("[spike] unhandled:", e);
  process.exit(1);
});
