// Shared Rust-bridge RPC client.
//
// Spawns ./target/release/mohabi-sqlite-bridge, writes newline-
// delimited JSON requests to stdin, reads newline-delimited JSON
// responses from stdout. One pending request at a time (serialized
// by awaiting each response before issuing the next), which matches
// the single-threaded nature of a Mohabi guest JS call stack.
//
// Exposes a `driver` object matching the generated runtime-guest
// expected shape:
//   driver.parseComponent / registerHostProvider / registerRouter /
//   instantiateWithImports / callExport / disposeInstance.
//
// callExport takes argFrame as a Uint8Array; converts to base64 for
// transport; decodes the base64 response back to Uint8Array. The
// generated runtime-guest.mjs code works unchanged against this
// driver shape.

import { spawn } from "node:child_process";
import { resolve } from "node:path";

const BRIDGE_BIN = resolve(
  import.meta.dirname,
  "../mohabi-sqlite-bridge/target/release/mohabi-sqlite-bridge",
);

function u8ToB64(u8) {
  return Buffer.from(u8).toString("base64");
}
function b64ToU8(b64) {
  return new Uint8Array(Buffer.from(b64, "base64"));
}

export function startBridge(bridgeArgs = []) {
  const child = spawn(BRIDGE_BIN, bridgeArgs, {
    stdio: ["pipe", "pipe", "inherit"],
  });

  let nextId = 1;
  const pending = new Map();
  let buf = "";

  child.stdout.setEncoding("utf8");
  child.stdout.on("data", (chunk) => {
    buf += chunk;
    for (;;) {
      const nl = buf.indexOf("\n");
      if (nl < 0) return;
      const line = buf.slice(0, nl);
      buf = buf.slice(nl + 1);
      if (!line) continue;
      let obj;
      try {
        obj = JSON.parse(line);
      } catch (e) {
        console.error("bridge: non-JSON output:", line);
        continue;
      }
      const p = pending.get(obj.id);
      if (!p) {
        console.error("bridge: unknown response id:", obj.id);
        continue;
      }
      pending.delete(obj.id);
      if (obj.error) {
        p.reject(Object.assign(new Error(obj.error.message), { code: obj.error.code }));
      } else {
        p.resolve(obj.result);
      }
    }
  });

  function call(method, params) {
    return new Promise((resolve, reject) => {
      const id = nextId++;
      pending.set(id, { resolve, reject });
      child.stdin.write(JSON.stringify({ id, method, params }) + "\n");
    });
  }

  const driver = {
    async parseComponent(iface) {
      const { handle } = await call("parse_component", { iface });
      return handle;
    },
    async registerHostProvider(iface, funcCount) {
      const { handle } = await call("register_host_provider", {
        iface,
        func_count: funcCount,
      });
      return handle;
    },
    async registerRouter(providerHandle /* , router */) {
      // Router callback is a JS function; the Rust-side bridge
      // dispatches by name string, not funcIdx, so we don't forward
      // the callback. Still recognize the shape so the generated
      // registerHostProviders() can call this method without failing.
      await call("register_router", { provider_handle: providerHandle });
    },
    async instantiateWithImports(componentHandle, imports) {
      const { handle } = await call("instantiate_with_imports", {
        component: componentHandle,
        imports: imports.map((i) => ({
          iface: i.interfaceName,
          provider: i.providerHandle,
        })),
      });
      return handle;
    },
    async callExport(instanceHandle, exportName, argFrame) {
      const { result_frame_b64 } = await call("call_export", {
        instance: instanceHandle,
        name: exportName,
        args_frame_b64: u8ToB64(argFrame),
      });
      return b64ToU8(result_frame_b64);
    },
    async disposeInstance(instanceHandle) {
      await call("dispose_instance", { instance: instanceHandle });
    },
    _shutdown() {
      child.stdin.end();
      return new Promise((r) => child.on("exit", r));
    },
  };

  return { driver, child };
}
