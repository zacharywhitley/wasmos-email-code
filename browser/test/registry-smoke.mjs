// Registry-shim smoke test — spawns `wasmos registry serve` from a fresh
// child, drives it via the JS shim, hits the spawned listener (an
// axum-in-Wasm component), verifies lifecycle.

import { spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { dirname, resolve as pathResolve } from "node:path";
import { test } from "node:test";
import assert from "node:assert/strict";

import { wasmosHttp } from "../src/registry-client.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = pathResolve(HERE, "..", "..");
const WASMOS = pathResolve(REPO, "target", "release", "wasmos");
const COMPONENT = pathResolve(
  REPO,
  "target",
  "wasm32-wasip2",
  "release",
  "wasmos-app-axum.wasm",
);
const CONTROL_PORT = 9010;

async function bootRegistry() {
  const child = spawn(
    WASMOS,
    ["registry", "serve", COMPONENT, "--control", `127.0.0.1:${CONTROL_PORT}`],
    { stdio: ["ignore", "ignore", "ignore"] },
  );
  const deadline = Date.now() + 5000;
  while (Date.now() < deadline) {
    try {
      const r = await fetch(`http://127.0.0.1:${CONTROL_PORT}/`);
      if (r.ok) return child;
    } catch {}
    await sleep(80);
  }
  child.kill();
  throw new Error("registry did not come up within 5s");
}

async function ensureBinaries() {
  for (const p of [WASMOS, COMPONENT]) {
    try {
      await readFile(p);
    } catch {
      throw new Error(
        `missing artifact: ${p}\n` +
          "Build first:\n" +
          "  cargo build --release -p wasmos-cli\n" +
          "  cargo build --release -p wasmos-app-axum --target wasm32-wasip2",
      );
    }
  }
}

let child;

test("boot the registry", async () => {
  await ensureBinaries();
  child = await bootRegistry();
});

test("wasmosHttp.services lists http-server", async () => {
  const client = wasmosHttp({ registry: `http://127.0.0.1:${CONTROL_PORT}` });
  const services = await client.services();
  assert.equal(services.length, 1);
  assert.equal(services[0].name, "http-server");
  assert.deepEqual(services[0].listeners, []);
});

test("spawned listener serves axum routes", async () => {
  const client = wasmosHttp({ registry: `http://127.0.0.1:${CONTROL_PORT}` });
  const listener = await client.serve({ port: 8195 });
  assert.equal(listener.port, 8195);
  assert.match(listener.id, /^l\d+$/);

  const deadline = Date.now() + 3000;
  let last;
  while (Date.now() < deadline) {
    try {
      last = await fetch("http://127.0.0.1:8195/health");
      if (last.ok) break;
    } catch (e) { last = e; }
    await sleep(50);
  }
  assert.ok(last?.ok, `spawned listener never became ready: ${last?.status ?? last}`);
  assert.equal(await last.text(), "ok\n");

  // Exercise a couple axum extractors round-tripped through the registry-spawned listener.
  const hello = await fetch("http://127.0.0.1:8195/hello/wasmos");
  assert.equal(await hello.text(), "hello, wasmos\n");

  const echo = await fetch("http://127.0.0.1:8195/echo", {
    method: "POST", body: "wasmos-registry-round-trip",
  });
  assert.equal(await echo.text(), "wasmos-registry-round-trip");

  await listener.stop();
});

test("stopped listener refuses NEW connections", async () => {
  const client = wasmosHttp({ registry: `http://127.0.0.1:${CONTROL_PORT}` });
  const listener = await client.serve({ port: 8196 });
  await listener.stop();
  await sleep(200);
  let served = false;
  try {
    const r = await fetch("http://127.0.0.1:8196/health", {
      signal: AbortSignal.timeout(500),
    });
    served = r.ok;
  } catch {
    served = false;
  }
  assert.equal(served, false, "new connections to stopped port must fail");
});

test("two concurrent listeners are independent", async () => {
  const client = wasmosHttp({ registry: `http://127.0.0.1:${CONTROL_PORT}` });
  const [a, b] = await Promise.all([
    client.serve({ port: 8197 }),
    client.serve({ port: 8198 }),
  ]);
  await sleep(150);
  const [ra, rb] = await Promise.all([
    fetch("http://127.0.0.1:8197/health").then((r) => r.text()),
    fetch("http://127.0.0.1:8198/health").then((r) => r.text()),
  ]);
  assert.equal(ra, "ok\n");
  assert.equal(rb, "ok\n");
  const listeners = await client.listeners();
  assert.ok(listeners.some((l) => l.id === a.id));
  assert.ok(listeners.some((l) => l.id === b.id));
  await a.stop();
  await b.stop();
});

test("shutdown", async () => {
  child?.kill("SIGTERM");
  await new Promise((resolve) => child?.once("exit", resolve));
});
