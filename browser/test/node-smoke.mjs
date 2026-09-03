// Node smoke test — proves the `wasmos-app-axum` component runs in a
// pure JS host (no wasmtime, no jco) via wit-js-bindgen bindings
// generated with `--auto-alias-wasi`.
//
// Fabricates browser-style Request objects, drives them through the
// component, and asserts each axum route produces the response
// wstd-axum would emit natively.

import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, resolve as pathResolve } from "node:path";
import { test } from "node:test";
import assert from "node:assert/strict";

import { boot } from "../src/boot.mjs";
import { serve } from "../src/request-bridge.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const MAIN_WASM = pathResolve(HERE, "..", "modules-axum", "main.wasm");

let handler;
async function loadHandler() {
  if (handler) return handler;
  const bytes = await readFile(MAIN_WASM);
  handler = await boot(bytes);
  return handler;
}

async function request(method, path, { headers = {}, body } = {}) {
  const h = await loadHandler();
  const url = `http://smoke.example${path}`;
  const init = { method, headers };
  if (body !== undefined) init.body = body;
  const req = new Request(url, init);
  return serve(h, req);
}

test("GET / returns the axum HTML landing page", async () => {
  const r = await request("GET", "/");
  assert.equal(r.status, 200);
  const body = await r.text();
  assert.match(body, /wasmos-app-axum/);
  assert.match(body, /\/counter/);
});

test("GET /health returns ok", async () => {
  const r = await request("GET", "/health");
  assert.equal(r.status, 200);
  const body = await r.text();
  assert.equal(body.trim(), "ok");
});

test("GET /hello returns hello, world", async () => {
  const r = await request("GET", "/hello");
  assert.equal(r.status, 200);
  const body = await r.text();
  assert.equal(body.trim(), "hello, world");
});

test("GET /hello/{name} interpolates the Path extractor", async () => {
  const r = await request("GET", "/hello/wasmos");
  assert.equal(r.status, 200);
  const body = await r.text();
  assert.equal(body.trim(), "hello, wasmos");
});

test("GET /whoami reflects request headers as JSON", async () => {
  const r = await request("GET", "/whoami", {
    headers: { host: "smoke.example", "user-agent": "node-smoke/1.0" },
  });
  assert.equal(r.status, 200);
  const doc = JSON.parse(await r.text());
  assert.equal(doc.host, "smoke.example");
  assert.equal(doc.user_agent, "node-smoke/1.0");
});

test("GET /counter increments across calls within the same boot", async () => {
  // Static AtomicU64 in the guest — a single boot() shares state
  // across requests, so successive hits produce n, n+1, n+2, ….
  const first = await (await request("GET", "/counter")).text();
  const second = await (await request("GET", "/counter")).text();
  const third = await (await request("GET", "/counter")).text();
  const [a, b, c] = [first, second, third].map((t) => parseInt(t.trim(), 10));
  assert.ok(Number.isInteger(a) && a >= 1, `first counter should be >=1, got ${first}`);
  assert.equal(b, a + 1, `second counter should be first+1, got ${second}`);
  assert.equal(c, b + 1, `third counter should be second+1, got ${third}`);
});

test("POST /echo returns request body verbatim", async () => {
  const payload = "wasmos-echo-round-trip";
  const r = await request("POST", "/echo", { body: payload });
  assert.equal(r.status, 200);
  const body = await r.text();
  assert.equal(body, payload);
});
