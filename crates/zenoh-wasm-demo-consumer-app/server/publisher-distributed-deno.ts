// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 18-deno — distributed presence publisher, Deno-side.
//
// Line-for-line port of server/publisher-distributed.mjs (Node) with
// the Node-specific glue swapped for Deno equivalents:
//
//   * `process.argv`/`process.env`/`process.exit` → Deno.args / Deno.env
//     / Deno.exit. The wrapper itself is untouched — same
//     `@tegmentum/zenoh-wasm` import, same `Session.open({ pump: true,
//     reconnect: ... })` config, same `sess.put` heartbeat loop.
//   * `setInterval` / `setTimeout` — web-standard on Deno; no
//     Node-shim in play. The wake dispatcher inside the wrapper uses
//     setInterval too; both fire from Deno's event loop identically to
//     Node's libuv timer wheel.
//   * `ZenohSessionError` — same class, same `.tag === 'other'` guard
//     the Node publisher uses to shrug off transient disconnects.
//
// Runs alongside publisher-distributed.mjs from the same orchestrator
// (`server/orchestrator-distributed.mjs` with DENO_PUBLISHERS=N). Each
// heartbeat payload carries `runtime: 'deno'` so the browser (or a
// probe subscriber) can tell publisher runtimes apart in its tile
// panel and per-runtime rate counter.
//
// Usage (invoked by orchestrator; direct-invoke is:
//   deno run --config crates/zenoh-wasm-demo-consumer-app/deno.json \
//     --allow-env --allow-read --allow-sys \
//     --allow-net=127.0.0.1:<port> \
//     crates/zenoh-wasm-demo-consumer-app/server/publisher-distributed-deno.ts \
//     --user dave --display-name Dave --router ws://127.0.0.1:7455/ \
//     --rate 8 --duration-ms 65000
//
// Env fallbacks: ZENOH_WS_URL, M18_DURATION_MS, M18_RATE_HZ.

import { Session, ZenohSessionError } from "@tegmentum/zenoh-wasm";

function argv(name: string, fallback: string): string {
    const flag = `--${name}`;
    const args = Deno.args;
    for (let i = 0; i < args.length - 1; i++) {
        if (args[i] === flag) return args[i + 1];
    }
    return fallback;
}

const USER_ID = argv("user", "anon");
const DISPLAY_NAME = argv("display-name", USER_ID);
const ROUTER = argv(
    "router",
    Deno.env.get("ZENOH_WS_URL") ?? "ws://127.0.0.1:7455/",
);
const RATE_HZ = Number(argv("rate", Deno.env.get("M18_RATE_HZ") ?? "8"));
const DURATION_MS = Number(
    argv("duration-ms", Deno.env.get("M18_DURATION_MS") ?? "65000"),
);
const HEARTBEAT_MS = Math.max(20, Math.round(1000 / RATE_HZ));
const RUNTIME_TAG = "deno";

const KEY_BEAT = `presence/${USER_ID}/beat`;
const KEY_STATUS = `presence/${USER_ID}/status`;

function log(msg: string): void {
    console.log(
        `[${new Date().toISOString().slice(11, 23)}] dpub-deno[${USER_ID}] ${msg}`,
    );
}

let sess: Awaited<ReturnType<typeof Session.open>> | undefined;
let heartbeat: number | undefined;
let sequence = 0;
let published = 0;
let putErrors = 0;
let putDisconnected = 0;
let closing = false;
const startMs = Date.now();

async function main(): Promise<void> {
    log(
        `deno=${Deno.version.deno} v8=${Deno.version.v8} — opening session to ${ROUTER} (rate=${RATE_HZ}Hz, duration=${DURATION_MS}ms)`,
    );
    sess = await Session.open(
        {
            mode: "client",
            connect: { endpoints: [`ext/${ROUTER}`] },
        },
        {
            reconnect: {
                enabled: true,
                maxRetries: 60,
                backoffMs: 500,
                maxBackoffMs: 5000,
            },
            // Same M15 requirement as the Node publisher — cross-session
            // pub/sub only works with the pump enabled.
            pump: true,
        },
    );
    log("session opened");

    sess.onDisconnect((info: unknown) =>
        log(`onDisconnect ${JSON.stringify(info)}`)
    );
    sess.onReconnect((info: { attempt: number }) =>
        log(`onReconnect attempt=${info.attempt}`)
    );

    try {
        await sess.put(KEY_STATUS, "online");
    } catch { /* ignore */ }

    heartbeat = setInterval(() => {
        void publishBeat();
    }, HEARTBEAT_MS);
    log(`heartbeat scheduled every ${HEARTBEAT_MS} ms`);
    await publishBeat();

    setTimeout(() => {
        void shutdown("duration");
    }, DURATION_MS);
}

async function publishBeat(): Promise<void> {
    if (closing || !sess) return;
    const seq = sequence++;
    const payload = JSON.stringify({
        userId: USER_ID,
        displayName: DISPLAY_NAME,
        sequence: seq,
        tsMs: Date.now(),
        runtime: RUNTIME_TAG,
    });
    try {
        await sess.put(KEY_BEAT, payload);
        published++;
        if (published === 1 || published % 50 === 0) {
            log(
                `sent ${published} beats (seq ${seq}) putErr=${putErrors} disc=${putDisconnected}`,
            );
        }
    } catch (e) {
        if (e instanceof ZenohSessionError && e.tag === "other") {
            putDisconnected++;
            return;
        }
        putErrors++;
        const msg = e instanceof Error ? e.message : String(e);
        log(`put err on seq=${seq}: ${msg}`);
    }
}

async function shutdown(reason: string): Promise<void> {
    if (closing) return;
    closing = true;
    log(`shutdown (${reason})`);
    if (heartbeat !== undefined) clearInterval(heartbeat);
    log(
        `SUMMARY: elapsedMs=${
            Date.now() - startMs
        } sent=${published} putErr=${putErrors} disconnected=${putDisconnected} runtime=${RUNTIME_TAG}`,
    );
    try {
        if (sess && !sess.isClosed) {
            try {
                await sess.put(KEY_STATUS, "offline");
            } catch { /* ignore */ }
            await sess.closeAsync(3000);
        }
    } catch { /* ignore */ }
    log("closed");
    Deno.exit(0);
}

// SIGTERM/SIGINT — Deno's process signal API is web-standard.
Deno.addSignalListener("SIGTERM", () => {
    void shutdown("SIGTERM");
});
try {
    Deno.addSignalListener("SIGINT", () => {
        void shutdown("SIGINT");
    });
} catch {
    // Windows only supports SIGINT via a limited path; ignore if unsupported.
}

try {
    await main();
} catch (err) {
    const detail = err instanceof Error && err.stack ? err.stack : String(err);
    log(`FATAL: ${detail}`);
    Deno.exit(1);
}
