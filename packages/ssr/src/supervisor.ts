// Long-lived subprocess supervisor for wasmos-ui-ssr-render-cli.
//
// Per D-008 §4 (option d): Node spawns the render-cli binary once
// per Node process, exchanges length-prefixed JSON frames over
// stdio. One process, one engine, one component cache; per-request
// cost is deserialize + render + serialize.
//
// The supervisor:
//   - lazily spawns the subprocess on first render() call,
//   - dispatches requests concurrently (each with its own
//     request_id; replies get routed back by matching id),
//   - respawns on subprocess exit, restarting all pending requests,
//   - times out individual requests after `requestTimeoutMs`,
//   - forwards stderr to Node stderr for diagnostic visibility.

import { spawn } from "node:child_process";
import type { ChildProcessByStdio } from "node:child_process";
import type { Readable, Writable } from "node:stream";
import type { ResumeDescriptor } from "@wasmos/protocol";
import { encodeFrame, FrameDecoder } from "./framing.js";

export interface SupervisorOptions {
    /// Absolute path to the wasmos-ui-ssr-render-cli binary.
    /// Typically `<repo>/target/release/wasmos-ui-ssr-render-cli`
    /// (or debug during dev).
    binaryPath: string;
    /// Extra env vars to pass to the subprocess (WASMTIME_LOG,
    /// RUST_LOG, ...). Merged over process.env.
    env?: Record<string, string>;
    /// Optional working directory for the subprocess. Defaults to
    /// the caller's cwd.
    cwd?: string;
    /// Per-request timeout. Default 60s — SSR should be fast; if a
    /// render takes longer than this it's probably a bug worth
    /// surfacing.
    requestTimeoutMs?: number;
}

export interface RenderCliRequest {
    component: string;
    projection: string;
    parameters?: { name: string; value: string }[];
    continuation?: string;
    instanceName?: string;
}

export interface RenderCliOkResult {
    kind: "ok";
    html: string;
    descriptor: ResumeDescriptor;
}

export interface RenderCliErrResult {
    kind: "err";
    code: string;
    message: string;
}

export type RenderCliResult = RenderCliOkResult | RenderCliErrResult;

interface Pending {
    resolve: (r: RenderCliResult) => void;
    reject: (e: Error) => void;
    timer: NodeJS.Timeout;
}

interface WireReply {
    requestId: number;
    result: RenderCliResult;
}

export class SsrSupervisor {
    private child: ChildProcessByStdio<Writable, Readable, Readable> | null =
        null;
    private nextRequestId = 1;
    private readonly pending = new Map<number, Pending>();
    private decoder = new FrameDecoder();
    private readonly requestTimeoutMs: number;
    private shuttingDown = false;

    constructor(private readonly opts: SupervisorOptions) {
        this.requestTimeoutMs = opts.requestTimeoutMs ?? 60_000;
    }

    async render(req: RenderCliRequest): Promise<RenderCliResult> {
        if (this.shuttingDown) {
            throw new Error("@wasmos/ssr: render() called after shutdown");
        }
        const child = this.ensureChild();
        const requestId = this.nextRequestId++;
        const payload = {
            requestId,
            kind: "render",
            req: {
                component: req.component,
                projection: req.projection,
                parameters: req.parameters ?? [],
                ...(req.continuation !== undefined ? { continuation: req.continuation } : {}),
                ...(req.instanceName !== undefined ? { instanceName: req.instanceName } : {}),
            },
        };
        const encoded = encodeFrame(payload);
        return await new Promise<RenderCliResult>((resolve, reject) => {
            const timer = setTimeout(() => {
                if (this.pending.delete(requestId)) {
                    reject(
                        new Error(
                            `@wasmos/ssr: render timed out after ${this.requestTimeoutMs}ms`,
                        ),
                    );
                }
            }, this.requestTimeoutMs);
            this.pending.set(requestId, { resolve, reject, timer });
            child.stdin.write(encoded, (err) => {
                if (err) {
                    clearTimeout(timer);
                    if (this.pending.delete(requestId)) reject(err);
                }
            });
        });
    }

    /// Convenience — same as render() but throws on err results and
    /// returns just {html, resumeDescriptor}. What most callers want.
    async renderToString(req: RenderCliRequest): Promise<{
        html: string;
        resumeDescriptor: ResumeDescriptor;
    }> {
        const r = await this.render(req);
        if (r.kind === "err") {
            throw new Error(
                `@wasmos/ssr: render failed [${r.code}]: ${r.message}`,
            );
        }
        return { html: r.html, resumeDescriptor: r.descriptor };
    }

    async shutdown(): Promise<void> {
        if (this.shuttingDown) return;
        this.shuttingDown = true;
        // Fail every pending request.
        for (const [, p] of this.pending) {
            clearTimeout(p.timer);
            p.reject(new Error("@wasmos/ssr: shutdown"));
        }
        this.pending.clear();
        const child = this.child;
        if (child) {
            child.stdin.end();
            // Give the subprocess 500ms to exit gracefully, then SIGKILL.
            const exited = await new Promise<boolean>((resolve) => {
                const t = setTimeout(() => resolve(false), 500);
                child.once("exit", () => {
                    clearTimeout(t);
                    resolve(true);
                });
            });
            if (!exited) {
                try {
                    child.kill("SIGKILL");
                } catch {
                    // best-effort
                }
            }
        }
        this.child = null;
    }

    private ensureChild(): ChildProcessByStdio<
        Writable,
        Readable,
        Readable
    > {
        if (this.child !== null) return this.child;
        const child = spawn(this.opts.binaryPath, [], {
            cwd: this.opts.cwd,
            env: { ...process.env, ...(this.opts.env ?? {}) },
            stdio: ["pipe", "pipe", "pipe"],
        }) as ChildProcessByStdio<
            Writable,
            Readable,
            Readable
        >;
        this.child = child;
        this.decoder = new FrameDecoder();
        child.stdout.on("data", (chunk: Buffer) => {
            try {
                const frames = this.decoder.push(new Uint8Array(chunk));
                for (const f of frames) {
                    this.dispatchReply(f as WireReply);
                }
            } catch (e) {
                // Decoder corruption — subprocess is unhealthy. Kill
                // it, respawn on next request.
                this.forceRespawn(new Error(`decoder: ${(e as Error).message}`));
            }
        });
        child.stderr.on("data", (chunk: Buffer) => {
            // Forward subprocess diagnostics so they show up in
            // logs; prefix so operators can tell them apart.
            process.stderr.write("[ssr-render-cli] " + chunk.toString());
        });
        child.on("exit", (code, signal) => {
            const err = new Error(
                `@wasmos/ssr: render-cli exited (code=${code}, signal=${signal})`,
            );
            this.child = null;
            for (const [, p] of this.pending) {
                clearTimeout(p.timer);
                p.reject(err);
            }
            this.pending.clear();
        });
        child.on("error", (err) => {
            this.forceRespawn(err);
        });
        return child;
    }

    private dispatchReply(reply: WireReply): void {
        const p = this.pending.get(reply.requestId);
        if (!p) return; // stale / already timed out
        this.pending.delete(reply.requestId);
        clearTimeout(p.timer);
        p.resolve(reply.result);
    }

    private forceRespawn(err: Error): void {
        const child = this.child;
        this.child = null;
        if (child) {
            try {
                child.kill("SIGKILL");
            } catch {
                // best-effort
            }
        }
        for (const [, p] of this.pending) {
            clearTimeout(p.timer);
            p.reject(err);
        }
        this.pending.clear();
    }
}
