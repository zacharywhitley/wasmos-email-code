#!/usr/bin/env node
// bench.mjs — throughput / latency benchmark for wasmos-httpd
//
// Compares three ways to serve `wasmos-app-axum.wasm`:
//   1. `wasmtime serve`        (reference)
//   2. `wasmos http serve`     (fresh Store per request)
//   3. `wasmos http gateway`   (warm per-session Store)
//
// Two workloads:
//   /hello   — stateless, concurrency 50
//   /counter — per-session state; fixed cookie so gateway keeps ONE warm
//              store, otherwise all three lanes look identical.
//
// Load generation prefers `wrk`, `oha`, `hey`, or `bombardier` if any are
// installed. Otherwise falls back to a self-contained Node driver that
// uses only built-in modules.

import { spawn, execSync } from "node:child_process";
import { setTimeout as sleep } from "node:timers/promises";
import { existsSync, mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { performance } from "node:perf_hooks";
import http from "node:http";
import { URL, fileURLToPath } from "node:url";
import net from "node:net";
import path from "node:path";
import os from "node:os";

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "..");
const WASMOS_BIN = path.join(REPO_ROOT, "target/release/wasmos");
const WASM_APP = path.join(
  REPO_ROOT,
  "target/wasm32-wasip2/release/wasmos-app-axum.wasm",
);

const DURATION_MS = Number(process.env.BENCH_DURATION_MS ?? 10_000);
const WARMUP_REQUESTS = Number(process.env.BENCH_WARMUP ?? 200);
const HELLO_CONCURRENCY = Number(process.env.BENCH_HELLO_C ?? 50);
const COUNTER_CONCURRENCY = Number(process.env.BENCH_COUNTER_C ?? 20);
const SESSION_COOKIE = "wasmos_session=bench";
const START_TIMEOUT_MS = 15_000;

const COLOR = process.stdout.isTTY;
const dim = (s) => (COLOR ? `\x1b[2m${s}\x1b[0m` : s);
const bold = (s) => (COLOR ? `\x1b[1m${s}\x1b[0m` : s);

function log(...args) {
  process.stderr.write(args.join(" ") + "\n");
}

// ---------------------------------------------------------------------------
// Tool detection
// ---------------------------------------------------------------------------

function which(cmd) {
  try {
    return execSync(`command -v ${cmd}`, {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    }).trim();
  } catch {
    return null;
  }
}

function detectTool() {
  for (const name of ["wrk", "oha", "hey", "bombardier"]) {
    const p = which(name);
    if (p) return { name, path: p };
  }
  return { name: "node", path: process.execPath };
}

// ---------------------------------------------------------------------------
// Port + health helpers
// ---------------------------------------------------------------------------

function pickFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const port = srv.address().port;
      srv.close(() => resolve(port));
    });
  });
}

async function waitForHealth(port, timeoutMs = START_TIMEOUT_MS) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const ok = await new Promise((resolve) => {
        const req = http.request(
          {
            host: "127.0.0.1",
            port,
            path: "/health",
            method: "GET",
            timeout: 500,
          },
          (res) => {
            res.resume();
            resolve(res.statusCode >= 200 && res.statusCode < 500);
          },
        );
        req.on("error", () => resolve(false));
        req.on("timeout", () => {
          req.destroy();
          resolve(false);
        });
        req.end();
      });
      if (ok) return true;
    } catch {}
    await sleep(100);
  }
  return false;
}

// ---------------------------------------------------------------------------
// Server lifecycle
// ---------------------------------------------------------------------------

/**
 * Spawn a server, wait for /health, return a handle with a stop() method.
 */
async function startServer({ label, cmd, args, env }) {
  log(dim(`  starting ${label}: ${cmd} ${args.join(" ")}`));
  const child = spawn(cmd, args, {
    env: { ...process.env, ...(env || {}) },
    stdio: ["ignore", "pipe", "pipe"],
    detached: false,
  });
  const stderrBuf = [];
  child.stderr.on("data", (d) => stderrBuf.push(d.toString()));
  child.stdout.on("data", () => {});
  let exited = false;
  child.on("exit", () => {
    exited = true;
  });

  // Parse port from args; every lane sets --addr / --listen 127.0.0.1:PORT
  let port = null;
  for (let i = 0; i < args.length - 1; i++) {
    if (args[i] === "--addr" || args[i] === "--listen") {
      const m = args[i + 1].match(/:(\d+)$/);
      if (m) port = Number(m[1]);
    }
  }
  if (port == null) throw new Error("could not determine bind port from args");

  const healthy = await waitForHealth(port);
  if (!healthy) {
    child.kill("SIGKILL");
    throw new Error(
      `${label} never became healthy on :${port}\n--- stderr ---\n${stderrBuf.join("")}`,
    );
  }

  return {
    port,
    async stop() {
      if (exited) return;
      child.kill("SIGTERM");
      const gone = await Promise.race([
        new Promise((r) => child.once("exit", () => r(true))),
        sleep(3_000).then(() => false),
      ]);
      if (!gone) child.kill("SIGKILL");
      // Wait for real exit so the port is released before next lane binds
      if (!exited) await new Promise((r) => child.once("exit", () => r()));
    },
    stderr: () => stderrBuf.join(""),
  };
}

// ---------------------------------------------------------------------------
// Warmup + benchmarking
// ---------------------------------------------------------------------------

async function warmup(url, headers, count) {
  const u = new URL(url);
  const agent = new http.Agent({ keepAlive: true, maxSockets: 8 });
  let done = 0;
  await Promise.all(
    Array.from({ length: 8 }, async () => {
      while (done < count) {
        done++;
        await new Promise((resolve) => {
          const req = http.request(
            {
              host: u.hostname,
              port: u.port,
              path: u.pathname + u.search,
              method: "GET",
              agent,
              headers,
              timeout: 2_000,
            },
            (res) => {
              res.on("data", () => {});
              res.on("end", resolve);
              res.on("error", resolve);
            },
          );
          req.on("error", resolve);
          req.on("timeout", () => {
            req.destroy();
            resolve();
          });
          req.end();
        });
      }
    }),
  );
  agent.destroy();
}

/**
 * Node-only load generator. Runs `concurrency` persistent workers that fire
 * sequential keep-alive requests until the deadline, recording latency for
 * every response. Returns { rps, p50, p95, p99, total, errors, elapsedMs }.
 */
async function benchNode(url, concurrency, durationMs, headers) {
  const u = new URL(url);
  const agent = new http.Agent({
    keepAlive: true,
    maxSockets: concurrency,
    keepAliveMsecs: 60_000,
  });

  // Preallocate; workers push individually — we don't need exact count upfront.
  const latencies = [];
  let errors = 0;
  const start = performance.now();
  const deadline = start + durationMs;

  async function worker() {
    while (performance.now() < deadline) {
      const t0 = performance.now();
      await new Promise((resolve) => {
        const req = http.request(
          {
            host: u.hostname,
            port: u.port,
            path: u.pathname + u.search,
            method: "GET",
            agent,
            headers,
          },
          (res) => {
            res.on("data", () => {});
            res.on("end", () => {
              if (res.statusCode >= 200 && res.statusCode < 400) {
                latencies.push(performance.now() - t0);
              } else {
                errors++;
              }
              resolve();
            });
            res.on("error", () => {
              errors++;
              resolve();
            });
          },
        );
        req.on("error", () => {
          errors++;
          resolve();
        });
        req.end();
      });
    }
  }

  await Promise.all(Array.from({ length: concurrency }, () => worker()));
  const elapsedMs = performance.now() - start;
  agent.destroy();

  latencies.sort((a, b) => a - b);
  const pct = (p) => {
    if (latencies.length === 0) return NaN;
    const idx = Math.min(
      latencies.length - 1,
      Math.floor((latencies.length * p) / 100),
    );
    return latencies[idx];
  };
  return {
    rps: (latencies.length / elapsedMs) * 1000,
    p50: pct(50),
    p95: pct(95),
    p99: pct(99),
    total: latencies.length,
    errors,
    elapsedMs,
  };
}

// ---------------------------------------------------------------------------
// External-tool adapters. Each returns the same shape as benchNode().
// ---------------------------------------------------------------------------

function runCmd(cmd, args, opts = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(cmd, args, {
      stdio: ["ignore", "pipe", "pipe"],
      ...opts,
    });
    const out = [],
      err = [];
    child.stdout.on("data", (d) => out.push(d));
    child.stderr.on("data", (d) => err.push(d));
    child.on("error", reject);
    child.on("exit", (code) =>
      resolve({
        code,
        stdout: Buffer.concat(out).toString("utf8"),
        stderr: Buffer.concat(err).toString("utf8"),
      }),
    );
  });
}

async function benchWrk(url, concurrency, durationMs, headers) {
  // Use a Lua script so we get p50/p95/p99 exactly (wrk's --latency only
  // exposes 50/75/90/99 in its default text output).
  const tmp = mkdtempSync(path.join(os.tmpdir(), "wasmos-bench-"));
  const script = path.join(tmp, "pct.lua");
  writeFileSync(
    script,
    `done = function(summary, latency, requests)
       io.write(string.format(
         "BENCH_P50=%f\\nBENCH_P95=%f\\nBENCH_P99=%f\\nBENCH_RPS=%f\\nBENCH_TOTAL=%d\\nBENCH_ERRS=%d\\n",
         latency:percentile(50), latency:percentile(95), latency:percentile(99),
         summary.requests / (summary.duration / 1e6),
         summary.requests,
         (summary.errors.connect + summary.errors.read + summary.errors.write + summary.errors.status + summary.errors.timeout)))
     end`,
  );
  const args = [
    "-t",
    "2",
    "-c",
    String(concurrency),
    "-d",
    `${Math.round(durationMs / 1000)}s`,
    "-s",
    script,
  ];
  for (const [k, v] of Object.entries(headers || {}))
    args.push("-H", `${k}: ${v}`);
  args.push(url);
  const { stdout, stderr, code } = await runCmd("wrk", args);
  rmSync(tmp, { recursive: true, force: true });
  if (code !== 0) throw new Error(`wrk exit ${code}\n${stderr}`);
  const grab = (k) => {
    const m = stdout.match(new RegExp(`${k}=([\\d.]+)`));
    return m ? Number(m[1]) : NaN;
  };
  // wrk's Lua percentile is in microseconds
  return {
    rps: grab("BENCH_RPS"),
    p50: grab("BENCH_P50") / 1000,
    p95: grab("BENCH_P95") / 1000,
    p99: grab("BENCH_P99") / 1000,
    total: grab("BENCH_TOTAL"),
    errors: grab("BENCH_ERRS"),
    elapsedMs: durationMs,
  };
}

async function benchOha(url, concurrency, durationMs, headers) {
  const args = [
    "-c",
    String(concurrency),
    "-z",
    `${Math.round(durationMs / 1000)}s`,
    "--no-tui",
    "-j",
  ];
  for (const [k, v] of Object.entries(headers || {}))
    args.push("-H", `${k}: ${v}`);
  args.push(url);
  const { stdout, code, stderr } = await runCmd("oha", args);
  if (code !== 0) throw new Error(`oha exit ${code}\n${stderr}`);
  const j = JSON.parse(stdout);
  // oha's JSON: summary.requestsPerSec (or summary.requestsPerSec), latencyPercentiles.p50 (secs)
  const rps = j.summary?.requestsPerSec ?? j.summary?.RPS ?? NaN;
  const lp = j.latencyPercentiles ?? j.latency_percentiles ?? {};
  const total = j.summary?.successful ?? j.summary?.total ?? NaN;
  const errors =
    (j.summary?.total ?? total) - (j.summary?.successful ?? total) || 0;
  return {
    rps,
    p50: (lp.p50 ?? 0) * 1000,
    p95: (lp.p95 ?? 0) * 1000,
    p99: (lp.p99 ?? 0) * 1000,
    total,
    errors,
    elapsedMs: durationMs,
  };
}

async function benchHey(url, concurrency, durationMs, headers) {
  const args = [
    "-c",
    String(concurrency),
    "-z",
    `${Math.round(durationMs / 1000)}s`,
  ];
  for (const [k, v] of Object.entries(headers || {}))
    args.push("-H", `${k}: ${v}`);
  args.push(url);
  const { stdout, code, stderr } = await runCmd("hey", args);
  if (code !== 0) throw new Error(`hey exit ${code}\n${stderr}`);
  const rpsM = stdout.match(/Requests\/sec:\s+([\d.]+)/);
  const p50M = stdout.match(/50% in ([\d.]+) secs/);
  const p95M = stdout.match(/95% in ([\d.]+) secs/);
  const p99M = stdout.match(/99% in ([\d.]+) secs/);
  const totM = stdout.match(/Total data:.*|Total:\s+([\d.]+) secs/); // hey doesn't print total request count directly
  const respM = stdout.match(/\[(\d+)\]\s+\d+ responses/);
  return {
    rps: rpsM ? Number(rpsM[1]) : NaN,
    p50: p50M ? Number(p50M[1]) * 1000 : NaN,
    p95: p95M ? Number(p95M[1]) * 1000 : NaN,
    p99: p99M ? Number(p99M[1]) * 1000 : NaN,
    total: respM ? Number(respM[1]) : NaN,
    errors: 0,
    elapsedMs: durationMs,
  };
}

async function benchBombardier(url, concurrency, durationMs, headers) {
  const args = [
    "-c",
    String(concurrency),
    "-d",
    `${Math.round(durationMs / 1000)}s`,
    "-p",
    "r",
    "--format=json",
  ];
  for (const [k, v] of Object.entries(headers || {}))
    args.push("-H", `${k}: ${v}`);
  args.push(url);
  const { stdout, code, stderr } = await runCmd("bombardier", args);
  if (code !== 0) throw new Error(`bombardier exit ${code}\n${stderr}`);
  const j = JSON.parse(stdout);
  const res = j.result ?? j;
  const lat = res.latency ?? {};
  const pct = lat.percentiles ?? {};
  const rps = res.rps?.mean ?? NaN;
  const req2xx = Object.keys(res)
    .filter((k) => /^req2xx$/i.test(k))
    .reduce((s, k) => s + res[k], 0);
  const errs = ["req4xx", "req5xx", "others"]
    .map((k) => res[k] ?? 0)
    .reduce((a, b) => a + b, 0);
  // bombardier latency values are in microseconds
  return {
    rps,
    p50: (pct["50"] ?? lat.mean ?? 0) / 1000,
    p95: (pct["95"] ?? 0) / 1000,
    p99: (pct["99"] ?? 0) / 1000,
    total: req2xx || NaN,
    errors: errs,
    elapsedMs: durationMs,
  };
}

async function bench(tool, url, concurrency, durationMs, headers) {
  switch (tool.name) {
    case "wrk":
      return benchWrk(url, concurrency, durationMs, headers);
    case "oha":
      return benchOha(url, concurrency, durationMs, headers);
    case "hey":
      return benchHey(url, concurrency, durationMs, headers);
    case "bombardier":
      return benchBombardier(url, concurrency, durationMs, headers);
    default:
      return benchNode(url, concurrency, durationMs, headers);
  }
}

// ---------------------------------------------------------------------------
// Lane orchestration
// ---------------------------------------------------------------------------

async function runLane(tool, lane) {
  const port = await pickFreePort();
  const server = await startServer({ ...lane.spawn(port) });
  try {
    const base = `http://127.0.0.1:${port}`;
    // Warmup for both endpoints
    await warmup(`${base}/hello`, {}, WARMUP_REQUESTS);
    await warmup(
      `${base}/counter`,
      { Cookie: SESSION_COOKIE },
      WARMUP_REQUESTS,
    );

    log(dim(`  measuring ${lane.label} /hello …`));
    const hello = await bench(tool, `${base}/hello`, HELLO_CONCURRENCY, DURATION_MS, {});

    log(dim(`  measuring ${lane.label} /counter …`));
    const counter = await bench(
      tool,
      `${base}/counter`,
      COUNTER_CONCURRENCY,
      DURATION_MS,
      { Cookie: SESSION_COOKIE },
    );

    return { hello, counter };
  } finally {
    await server.stop();
    // small gap so the OS releases the port before the next lane grabs one
    await sleep(300);
  }
}

// ---------------------------------------------------------------------------
// Verification + main
// ---------------------------------------------------------------------------

function verifyArtifacts() {
  const missing = [];
  if (!existsSync(WASMOS_BIN)) missing.push(WASMOS_BIN);
  if (!existsSync(WASM_APP)) missing.push(WASM_APP);
  if (missing.length === 0) return;
  console.error("Required build artifacts are missing:");
  for (const p of missing) console.error("  - " + p);
  console.error("\nBuild them first:");
  console.error("  cargo build --release -p wasmos-cli");
  console.error(
    "  cargo build --release -p wasmos-app-axum --target wasm32-wasip2",
  );
  process.exit(2);
}

function fmt(n, digits = 2) {
  if (!Number.isFinite(n)) return "—";
  if (n >= 1000) return n.toFixed(0);
  return n.toFixed(digits);
}

function renderMarkdown(results, tool, skipped) {
  const cols = [
    "Server",
    "hello rps",
    "hello p50 (ms)",
    "hello p95 (ms)",
    "hello p99 (ms)",
    "counter rps",
    "counter p50 (ms)",
    "counter p95 (ms)",
    "counter p99 (ms)",
  ];
  const rows = [];
  for (const [label, r] of results) {
    rows.push([
      label,
      fmt(r.hello.rps),
      fmt(r.hello.p50),
      fmt(r.hello.p95),
      fmt(r.hello.p99),
      fmt(r.counter.rps),
      fmt(r.counter.p50),
      fmt(r.counter.p95),
      fmt(r.counter.p99),
    ]);
  }
  const lines = [];
  lines.push(`| ${cols.join(" | ")} |`);
  lines.push(`| ${cols.map(() => "---").join(" | ")} |`);
  for (const row of rows) lines.push(`| ${row.join(" | ")} |`);
  lines.push("");
  lines.push(
    `_load generator: **${tool.name}**${tool.path ? ` (${tool.path})` : ""}; duration: ${DURATION_MS / 1000}s each; ` +
      `/hello c=${HELLO_CONCURRENCY}, /counter c=${COUNTER_CONCURRENCY}, cookie=\`${SESSION_COOKIE}\`_`,
  );
  if (skipped.length) {
    lines.push("");
    for (const s of skipped) lines.push(`> skipped **${s.label}**: ${s.reason}`);
  }
  return lines.join("\n");
}

async function main() {
  verifyArtifacts();

  const tool = detectTool();
  log(bold(`load generator: ${tool.name}${tool.path ? " (" + tool.path + ")" : ""}`));
  log(
    dim(
      `duration=${DURATION_MS / 1000}s hello_c=${HELLO_CONCURRENCY} counter_c=${COUNTER_CONCURRENCY} warmup=${WARMUP_REQUESTS}`,
    ),
  );

  const lanes = [];
  const wasmtimePath = which("wasmtime");
  if (wasmtimePath) {
    lanes.push({
      label: "wasmtime serve",
      // -Scli=y exposes wasi:cli/* to the guest — the axum app pulls those
      // in transitively via tokio/tracing; without it wasmtime refuses to
      // instantiate the component.
      spawn: (port) => ({
        label: "wasmtime serve",
        cmd: wasmtimePath,
        args: [
          "serve",
          "-Scli=y",
          "--addr",
          `127.0.0.1:${port}`,
          WASM_APP,
        ],
      }),
    });
  }
  lanes.push({
    label: "wasmos http serve",
    spawn: (port) => ({
      label: "wasmos http serve",
      cmd: WASMOS_BIN,
      args: ["http", "serve", "--listen", `127.0.0.1:${port}`, WASM_APP],
    }),
  });
  lanes.push({
    label: "wasmos http gateway",
    spawn: (port) => ({
      label: "wasmos http gateway",
      cmd: WASMOS_BIN,
      args: ["http", "gateway", "--listen", `127.0.0.1:${port}`, WASM_APP],
    }),
  });

  const results = [];
  const skipped = [];
  if (!wasmtimePath) {
    skipped.push({
      label: "wasmtime serve",
      reason: "`wasmtime` not on PATH",
    });
  }

  for (const lane of lanes) {
    log(bold(`\n=== ${lane.label} ===`));
    try {
      const r = await runLane(tool, lane);
      results.push([lane.label, r]);
      log(
        `  ${lane.label}: hello ${fmt(r.hello.rps)} rps  ` +
          `p50=${fmt(r.hello.p50)}ms p95=${fmt(r.hello.p95)}ms p99=${fmt(r.hello.p99)}ms | ` +
          `counter ${fmt(r.counter.rps)} rps  ` +
          `p50=${fmt(r.counter.p50)}ms p95=${fmt(r.counter.p95)}ms p99=${fmt(r.counter.p99)}ms`,
      );
    } catch (e) {
      log(`  ${lane.label} FAILED: ${e.message}`);
      skipped.push({ label: lane.label, reason: e.message.split("\n")[0] });
    }
  }

  process.stdout.write("\n" + renderMarkdown(results, tool, skipped) + "\n");
}

// Route SIGINT so the child procs die with us.
process.on("SIGINT", () => process.exit(130));
process.on("SIGTERM", () => process.exit(143));

main().catch((e) => {
  console.error(e.stack || String(e));
  process.exit(1);
});
