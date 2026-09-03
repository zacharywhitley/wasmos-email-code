// Stress test — hammers `wasmos http gateway` with concurrent requests
// carrying random session cookies, then re-hits the same sessions to
// verify per-session /counter values are monotonic and independent.
// Also validates session-count bookkeeping.
//
// The tail of the file adds three chaos scenarios that each spawn a
// fresh gateway on its own port so they don't interfere with the main
// stress gateway (which shuts down before they run).

import { spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import net from "node:net";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { dirname, resolve as pathResolve } from "node:path";
import { test } from "node:test";
import assert from "node:assert/strict";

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
const PORT = 8901;
const HOST = `http://127.0.0.1:${PORT}`;

async function ensureBinaries() {
  for (const p of [WASMOS, COMPONENT]) {
    try { await readFile(p); }
    catch { throw new Error(`missing artifact: ${p}\nBuild first.`); }
  }
}

async function bootGateway(port = PORT, extraArgs = []) {
  const host = `http://127.0.0.1:${port}`;
  const child = spawn(
    WASMOS,
    ["http", "gateway", COMPONENT, "--listen", `127.0.0.1:${port}`, ...extraArgs],
    { stdio: ["ignore", "ignore", "pipe"] },
  );
  const deadline = Date.now() + 5000;
  while (Date.now() < deadline) {
    try {
      const r = await fetch(`${host}/health`);
      if (r.ok) return child;
    } catch {}
    await sleep(80);
  }
  child.kill();
  throw new Error(`gateway on port ${port} didn't come up within 5s`);
}

async function shutdownGateway(child) {
  if (!child) return;
  child.kill("SIGTERM");
  await new Promise((resolve) => child.once("exit", resolve));
}

let child;

test("boot the gateway", async () => {
  await ensureBinaries();
  child = await bootGateway();
});

test("50 concurrent requests to 5 sessions each hit their own /counter", async () => {
  const N_SESSIONS = 5;
  const HITS_PER_SESSION = 10;
  const sessions = Array.from({ length: N_SESSIONS }, (_, i) => `stress-${i}`);

  // Launch all HITS_PER_SESSION * N_SESSIONS requests in parallel.
  const jobs = [];
  for (const s of sessions) {
    for (let k = 0; k < HITS_PER_SESSION; k++) {
      jobs.push(
        fetch(`${HOST}/counter`, { headers: { Cookie: `wasmos-session=${s}` } })
          .then((r) => r.text())
          .then((t) => ({ session: s, value: parseInt(t.trim(), 10) })),
      );
    }
  }
  const results = await Promise.all(jobs);

  // Bucket per session; each should have all integers 1..HITS_PER_SESSION exactly once.
  const perSession = new Map();
  for (const s of sessions) perSession.set(s, []);
  for (const { session, value } of results) perSession.get(session).push(value);

  for (const s of sessions) {
    const vs = perSession.get(s).sort((a, b) => a - b);
    assert.deepEqual(
      vs,
      Array.from({ length: HITS_PER_SESSION }, (_, i) => i + 1),
      `session ${s} did not see 1..${HITS_PER_SESSION}: got ${vs.join(",")}`,
    );
  }
});

test("follow-up hit on an existing session sees N+1", async () => {
  // After the previous test, stress-0 has counter=10; the next call
  // should return 11 (proving state persists across test boundaries
  // within the same gateway process).
  const r = await fetch(`${HOST}/counter`, {
    headers: { Cookie: "wasmos-session=stress-0" },
  });
  assert.equal(await r.text(), "11\n");
});

test("brand new session starts fresh at 1", async () => {
  const r = await fetch(`${HOST}/counter`, {
    headers: { Cookie: "wasmos-session=stress-fresh" },
  });
  assert.equal(await r.text(), "1\n");
});

test("axum routes work under load, mixed with counter", async () => {
  // Interleave /hello (stateless) with /counter (stateful) on the
  // same session — proves the store's resource table doesn't leak
  // across requests.
  const results = await Promise.all([
    fetch(`${HOST}/hello/alice`, { headers: { Cookie: "wasmos-session=mixed" } }),
    fetch(`${HOST}/counter`, { headers: { Cookie: "wasmos-session=mixed" } }),
    fetch(`${HOST}/hello/alice`, { headers: { Cookie: "wasmos-session=mixed" } }),
    fetch(`${HOST}/counter`, { headers: { Cookie: "wasmos-session=mixed" } }),
    fetch(`${HOST}/hello/alice`, { headers: { Cookie: "wasmos-session=mixed" } }),
  ]);
  const texts = await Promise.all(results.map((r) => r.text()));
  // Three /hello responses:
  assert.deepEqual(
    texts.filter((t) => t.startsWith("hello,")).sort(),
    ["hello, alice\n", "hello, alice\n", "hello, alice\n"],
  );
  // Two /counter values, monotonic starting at 1:
  const counters = texts
    .filter((t) => /^\d+\n$/.test(t))
    .map((t) => parseInt(t.trim(), 10))
    .sort((a, b) => a - b);
  assert.deepEqual(counters, [1, 2]);
});

test("shutdown", async () => {
  await shutdownGateway(child);
  child = undefined;
});

// ---------------------------------------------------------------------
// Chaos scenarios — each spawns and tears down its own gateway process
// on a distinct port so they don't collide with each other or the main
// stress gateway above.
// ---------------------------------------------------------------------

test("chaos 1 — LRU eviction cycle with --max-sessions 3", async () => {
  const port = 8902;
  const host = `http://127.0.0.1:${port}`;
  const gw = await bootGateway(port, ["--max-sessions", "3"]);
  try {
    // Create 5 sessions serially so LRU order is deterministic. Each
    // hits /counter exactly once, so all should return "1\n".
    for (let i = 0; i < 5; i++) {
      const r = await fetch(`${host}/counter`, {
        headers: { Cookie: `wasmos-session=lru-${i}` },
      });
      assert.equal(await r.text(), "1\n", `initial hit for lru-${i}`);
    }
    // After that walk, the live set is {lru-2, lru-3, lru-4} and
    // {lru-0, lru-1} have been LRU-evicted.

    // Probe the two NEWEST first — they must still be warm and see
    // counter == 2. Doing them first refreshes their last_used_ms so
    // they aren't the LRU victims when we probe the evicted ids below.
    for (const idx of [4, 3]) {
      const r = await fetch(`${host}/counter`, {
        headers: { Cookie: `wasmos-session=lru-${idx}` },
      });
      assert.equal(await r.text(), "2\n", `newest lru-${idx} should have persisted state`);
    }

    // Probe the two OLDEST — they were evicted, so a brand-new instance
    // gets built and the counter starts at 1 again.
    for (const idx of [0, 1]) {
      const r = await fetch(`${host}/counter`, {
        headers: { Cookie: `wasmos-session=lru-${idx}` },
      });
      assert.equal(await r.text(), "1\n", `evicted lru-${idx} should come back fresh`);
    }
  } finally {
    await shutdownGateway(gw);
  }
});

test("chaos 2 — 200 concurrent requests across 50 sessions, 0 failures", async () => {
  const port = 8903;
  const host = `http://127.0.0.1:${port}`;
  const gw = await bootGateway(port);
  try {
    const N_SESSIONS = 50;
    const N_REQUESTS = 200;
    const jobs = [];
    for (let i = 0; i < N_REQUESTS; i++) {
      const cookie = `mass-${i % N_SESSIONS}`;
      jobs.push(
        fetch(`${host}/counter`, {
          headers: { Cookie: `wasmos-session=${cookie}` },
        })
          .then(async (r) => {
            const body = await r.text();
            if (!r.ok) return `status-${r.status}:${body.slice(0, 40)}`;
            if (!/^\d+\n$/.test(body)) return `bad-body:${JSON.stringify(body).slice(0, 40)}`;
            return "ok";
          })
          .catch((e) => `error:${e.message}`),
      );
    }
    const results = await Promise.all(jobs);
    const failures = results.filter((r) => r !== "ok");
    assert.equal(
      failures.length,
      0,
      `expected 0 failures across ${N_REQUESTS} requests, got ${failures.length}: ${failures.slice(0, 5).join(" | ")}`,
    );

    // Gateway is still healthy: a brand-new cookie starts at 1.
    const r = await fetch(`${host}/counter`, {
      headers: { Cookie: "wasmos-session=mass-freshly-minted" },
    });
    assert.equal(await r.text(), "1\n", "post-storm health probe");
  } finally {
    await shutdownGateway(gw);
  }
});

test("chaos 3 — cookie re-parsed per-request on a single keep-alive connection", async () => {
  const port = 8904;
  const gw = await bootGateway(port);
  try {
    const sock = await new Promise((resolve, reject) => {
      const s = net.createConnection({ host: "127.0.0.1", port });
      s.once("connect", () => resolve(s));
      s.once("error", reject);
    });

    // Buffered reader for the shared connection. Each readOne() call
    // consumes exactly one HTTP/1.1 response (headers + Content-Length
    // body) from the socket, leaving any leftover bytes buffered for
    // the next call.
    let buf = Buffer.alloc(0);
    let notify = null;
    let socketError = null;
    sock.on("data", (chunk) => {
      buf = Buffer.concat([buf, chunk]);
      if (notify) { const n = notify; notify = null; n(); }
    });
    sock.on("error", (err) => {
      socketError = err;
      if (notify) { const n = notify; notify = null; n(err); }
    });

    async function readOne(timeoutMs = 5000) {
      const start = Date.now();
      while (true) {
        if (socketError) throw socketError;
        const idx = buf.indexOf("\r\n\r\n");
        if (idx >= 0) {
          const headerText = buf.slice(0, idx).toString("ascii");
          const m = /content-length:\s*(\d+)/i.exec(headerText);
          if (!m) {
            throw new Error(`response missing content-length: ${headerText}`);
          }
          const bodyLen = parseInt(m[1], 10);
          const bodyStart = idx + 4;
          if (buf.length >= bodyStart + bodyLen) {
            const body = buf.slice(bodyStart, bodyStart + bodyLen).toString("utf-8");
            buf = buf.slice(bodyStart + bodyLen);
            return { headers: headerText, body };
          }
        }
        const elapsed = Date.now() - start;
        if (elapsed >= timeoutMs) {
          throw new Error(
            `readOne timed out after ${elapsed}ms; buf.len=${buf.length}, ` +
            `head=${JSON.stringify(buf.toString("utf-8").slice(0, 120))}`,
          );
        }
        await new Promise((res, rej) => {
          const t = setTimeout(res, timeoutMs - elapsed);
          notify = (err) => { clearTimeout(t); if (err) rej(err); else res(); };
        });
      }
    }

    const mkReq = (cookie) =>
      `GET /counter HTTP/1.1\r\n` +
      `Host: 127.0.0.1:${port}\r\n` +
      `Cookie: wasmos-session=${cookie}\r\n` +
      `Connection: keep-alive\r\n` +
      `\r\n`;

    try {
      // First request: session=raw-a on a fresh gateway → 1.
      sock.write(mkReq("raw-a"));
      const r1 = await readOne();
      assert.equal(
        r1.body,
        "1\n",
        `first request on the keep-alive should hit fresh session raw-a; got ${JSON.stringify(r1.body)}`,
      );

      // Second request on the SAME open TCP connection but with a
      // different Cookie. If the gateway parsed Cookie once per
      // connection this would land on session raw-a and return "2\n";
      // because Cookie is parsed per-request it lands on the fresh
      // session raw-b and returns "1\n".
      sock.write(mkReq("raw-b"));
      const r2 = await readOne();
      assert.equal(
        r2.body,
        "1\n",
        `second request on the same keep-alive should hit a different fresh session raw-b; got ${JSON.stringify(r2.body)}`,
      );
    } finally {
      sock.destroy();
    }
  } finally {
    await shutdownGateway(gw);
  }
});
