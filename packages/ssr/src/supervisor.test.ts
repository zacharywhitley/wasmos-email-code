// Supervisor tests. Drive the SsrSupervisor against a mock
// "render-cli" — a Node subprocess spun via `node -e "..."` that
// implements the same 4-byte-BE-length + JSON frame protocol as the
// real wasmos-ui-ssr-render-cli. The mock doesn't run wasmtime; it
// synthesizes canned reply frames per request kind. This isolates
// the supervisor's wire behaviour from the Rust build, so the tests
// run on a fresh checkout with no Rust toolchain.

import { spawnSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, test } from "vitest";

import { SsrSupervisor } from "./supervisor.js";
import type { ResumeDescriptor } from "@wasmos/protocol";

/**
 * Mock render-cli source. Reads framed requests off stdin,
 * writes framed replies to stdout.
 *
 * - kind "render":       one reply, `{kind: "ok", html, descriptor}`.
 * - kind "render-stream": TWO chunk frames + one descriptor frame.
 * - kind "fail":         one reply, `{kind: "err", ...}`.
 *
 * Descriptor payload is a well-formed ResumeDescriptor stub — the
 * supervisor doesn't validate its shape (that's what @wasmos/protocol's
 * `isResumeDescriptor` does at the SDK's hydrate boundary), so a
 * minimal stub is enough for wire testing.
 */
const MOCK_SOURCE = `
'use strict';
const stub = {
    envelope: 'wasmos-ssr/1',
    component: 'mock',
    projection: 'mock',
    parameters: [],
    instanceName: 'mock-1',
    view: { id: 'v-1', applicationInstance: 'mock#1', version: '0', placement: 'server' },
    nodes: [],
    capsule: { kind: 'in-page' },
};

function encodeFrame(payload) {
    const body = Buffer.from(JSON.stringify(payload), 'utf8');
    const header = Buffer.alloc(4);
    header.writeUInt32BE(body.length, 0);
    return Buffer.concat([header, body]);
}

let buf = Buffer.alloc(0);
process.stdin.on('data', (chunk) => {
    buf = Buffer.concat([buf, chunk]);
    while (true) {
        if (buf.length < 4) return;
        const len = buf.readUInt32BE(0);
        if (buf.length < 4 + len) return;
        const body = buf.subarray(4, 4 + len).toString('utf8');
        buf = buf.subarray(4 + len);
        const req = JSON.parse(body);
        handle(req);
    }
});
process.stdin.on('end', () => process.exit(0));

function handle(req) {
    const rid = req.requestId;
    if (req.kind === 'render') {
        process.stdout.write(encodeFrame({
            requestId: rid,
            result: { kind: 'ok', html: '<div data-wnid="r"></div>', descriptor: stub },
        }));
        return;
    }
    if (req.kind === 'render-stream') {
        process.stdout.write(encodeFrame({
            requestId: rid,
            result: { kind: 'chunk', html: '<div data-wnid="r">' },
        }));
        process.stdout.write(encodeFrame({
            requestId: rid,
            result: { kind: 'chunk', html: 'hello</div>' },
        }));
        process.stdout.write(encodeFrame({
            requestId: rid,
            result: { kind: 'descriptor', descriptor: stub },
        }));
        return;
    }
    if (req.kind === 'fail') {
        process.stdout.write(encodeFrame({
            requestId: rid,
            result: { kind: 'err', code: 'internal', message: 'synthetic failure' },
        }));
        return;
    }
    process.stdout.write(encodeFrame({
        requestId: rid,
        result: { kind: 'err', code: 'bad-request', message: 'unknown kind ' + req.kind },
    }));
}
`;

function makeMockBinary(): string {
    // Materialize the mock source to a temp file and return a
    // "binary path" wrapping `node <file>`. Since SsrSupervisor
    // spawns opts.binaryPath directly (with no args), the practical
    // way to run node is: point binaryPath at a tiny shell script
    // that execs node with the source file, OR point directly at
    // `node` and add args. The supervisor doesn't accept args, so
    // wrap in a shell script for portability.
    const dir = mkdtempSync(join(tmpdir(), "wasmos-ssr-test-"));
    const srcPath = join(dir, "mock-cli.mjs");
    writeFileSync(srcPath, MOCK_SOURCE, "utf8");
    const shPath = join(dir, "mock-cli.sh");
    // Use the same node executable that's running the tests so we
    // avoid $PATH differences.
    writeFileSync(
        shPath,
        `#!/bin/sh\nexec ${JSON.stringify(process.execPath)} ${JSON.stringify(srcPath)} "$@"\n`,
        "utf8",
    );
    // chmod +x
    spawnSync("chmod", ["+x", shPath]);
    return shPath;
}

describe("SsrSupervisor.renderToStream", () => {
    let supervisor: SsrSupervisor | null = null;

    afterEach(async () => {
        if (supervisor) {
            await supervisor.shutdown();
            supervisor = null;
        }
    });

    test("consumes streamed chunks and resolves the descriptor", async () => {
        const binary = makeMockBinary();
        supervisor = new SsrSupervisor({ binaryPath: binary });

        const { stream, descriptor } = supervisor.renderToStream({
            component: "mock",
            projection: "mock",
        });

        // Consume the stream fully.
        const reader = stream.getReader();
        const decoder = new TextDecoder();
        let out = "";
        for (;;) {
            const { value, done } = await reader.read();
            if (done) break;
            out += decoder.decode(value, { stream: true });
        }
        out += decoder.decode();
        expect(out).toBe('<div data-wnid="r">hello</div>');

        // Descriptor eventually resolves.
        const desc: ResumeDescriptor = await descriptor;
        expect(desc.envelope).toBe("wasmos-ssr/1");
        expect(desc.instanceName).toBe("mock-1");
    });

    test("renderToString still works after a streaming request", async () => {
        // Regression guard: the streaming path shares the pending
        // map + stdout writer with the one-shot path. A stream
        // followed by a one-shot must dispatch correctly.
        const binary = makeMockBinary();
        supervisor = new SsrSupervisor({ binaryPath: binary });

        // Fire and consume the streaming render first.
        const { stream, descriptor } = supervisor.renderToStream({
            component: "mock",
            projection: "mock",
        });
        const reader = stream.getReader();
        for (;;) {
            const { done } = await reader.read();
            if (done) break;
        }
        await descriptor;

        // Then a one-shot render.
        const oneShot = await supervisor.renderToString({
            component: "mock",
            projection: "mock",
        });
        expect(oneShot.html).toBe('<div data-wnid="r"></div>');
        expect(oneShot.resumeDescriptor.envelope).toBe("wasmos-ssr/1");
    });
});
