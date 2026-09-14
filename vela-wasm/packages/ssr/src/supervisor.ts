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
//
// Two request paths are exposed:
//   - render() / renderToString() — one-shot; wire kind = "render",
//     one reply frame.
//   - renderToStream() — streaming; wire kind = "render-stream",
//     zero or more "chunk" frames followed by one "descriptor" (or
//     terminal "err") frame. Returns a ReadableStream + a descriptor
//     Promise so consumers can .pipeThrough() into an HTTP response
//     while awaiting the descriptor separately.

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

export interface RenderCliChunkResult {
    kind: "chunk";
    html: string;
}

export interface RenderCliDescriptorResult {
    kind: "descriptor";
    descriptor: ResumeDescriptor;
}

export type RenderCliResult = RenderCliOkResult | RenderCliErrResult;
export type RenderCliStreamFrame =
    | RenderCliChunkResult
    | RenderCliDescriptorResult
    | RenderCliErrResult;

interface PendingOneShot {
    type: "one-shot";
    resolve: (r: RenderCliResult) => void;
    reject: (e: Error) => void;
    timer: NodeJS.Timeout;
}

interface PendingStream {
    type: "stream";
    onChunk: (chunk: RenderCliChunkResult) => void;
    onDescriptor: (d: ResumeDescriptor) => void;
    onErr: (e: Error) => void;
    timer: NodeJS.Timeout;
    /// Whether a terminator (descriptor or err) has been observed
    /// — subsequent frames are ignored, protecting against a rogue
    /// subprocess.
    ended: boolean;
}

type Pending = PendingOneShot | PendingStream;

interface WireReply {
    requestId: number;
    result:
        | RenderCliOkResult
        | RenderCliErrResult
        | RenderCliChunkResult
        | RenderCliDescriptorResult;
}

export interface RenderToStreamResult {
    /// UTF-8 encoded HTML chunks, in emission order. The stream
    /// closes cleanly after the last chunk (and after the descriptor
    /// Promise resolves).
    stream: ReadableStream<Uint8Array>;
    /// Resolves with the final ResumeDescriptor once the subprocess
    /// signals end-of-render. Rejects if the render fails or the
    /// subprocess exits mid-stream.
    descriptor: Promise<ResumeDescriptor>;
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
        const encoded = encodeFrame(this.buildRequestFrame(requestId, "render", req));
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
            this.pending.set(requestId, {
                type: "one-shot",
                resolve,
                reject,
                timer,
            });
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

    /// Streaming variant per D-008 §3 Phase-2b. Emits HTML chunks over
    /// a ReadableStream as they arrive from the subprocess, with the
    /// final ResumeDescriptor resolved on a separate Promise. Ideal
    /// for large pages the caller wants to .pipeTo() into an HTTP
    /// response body while the render is still in flight.
    ///
    /// The stream is closed either after the descriptor frame arrives
    /// (success) or with an error (subprocess failure, timeout). The
    /// descriptor Promise resolves in lockstep with the stream close.
    renderToStream(req: RenderCliRequest): RenderToStreamResult {
        if (this.shuttingDown) {
            throw new Error(
                "@wasmos/ssr: renderToStream() called after shutdown",
            );
        }
        const child = this.ensureChild();
        const requestId = this.nextRequestId++;
        const encoded = encodeFrame(
            this.buildRequestFrame(requestId, "render-stream", req),
        );

        let streamController!: ReadableStreamDefaultController<Uint8Array>;
        const stream = new ReadableStream<Uint8Array>({
            start: (controller) => {
                streamController = controller;
            },
        });
        const textEncoder = new TextEncoder();

        let descriptorResolve!: (d: ResumeDescriptor) => void;
        let descriptorReject!: (e: Error) => void;
        const descriptor = new Promise<ResumeDescriptor>((resolve, reject) => {
            descriptorResolve = resolve;
            descriptorReject = reject;
        });

        const timer = setTimeout(() => {
            const pending = this.pending.get(requestId);
            if (pending && !(pending as PendingStream).ended) {
                (pending as PendingStream).ended = true;
                this.pending.delete(requestId);
                const err = new Error(
                    `@wasmos/ssr: renderToStream timed out after ${this.requestTimeoutMs}ms`,
                );
                streamController.error(err);
                descriptorReject(err);
            }
        }, this.requestTimeoutMs);

        this.pending.set(requestId, {
            type: "stream",
            timer,
            ended: false,
            onChunk: (chunk) => {
                streamController.enqueue(textEncoder.encode(chunk.html));
            },
            onDescriptor: (d) => {
                streamController.close();
                descriptorResolve(d);
            },
            onErr: (e) => {
                streamController.error(e);
                descriptorReject(e);
            },
        });

        child.stdin.write(encoded, (err) => {
            if (err) {
                const pending = this.pending.get(requestId);
                if (pending && pending.type === "stream" && !pending.ended) {
                    pending.ended = true;
                    clearTimeout(pending.timer);
                    this.pending.delete(requestId);
                    streamController.error(err);
                    descriptorReject(err);
                }
            }
        });

        return { stream, descriptor };
    }

    async shutdown(): Promise<void> {
        if (this.shuttingDown) return;
        this.shuttingDown = true;
        // Fail every pending request.
        const shutdownErr = new Error("@wasmos/ssr: shutdown");
        for (const [, p] of this.pending) {
            clearTimeout(p.timer);
            if (p.type === "one-shot") {
                p.reject(shutdownErr);
            } else if (!p.ended) {
                p.ended = true;
                p.onErr(shutdownErr);
            }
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

    private buildRequestFrame(
        requestId: number,
        kind: string,
        req: RenderCliRequest,
    ): unknown {
        return {
            requestId,
            kind,
            req: {
                component: req.component,
                projection: req.projection,
                parameters: req.parameters ?? [],
                ...(req.continuation !== undefined
                    ? { continuation: req.continuation }
                    : {}),
                ...(req.instanceName !== undefined
                    ? { instanceName: req.instanceName }
                    : {}),
            },
        };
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
                if (p.type === "one-shot") {
                    p.reject(err);
                } else if (!p.ended) {
                    p.ended = true;
                    p.onErr(err);
                }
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
        const result = reply.result;
        if (p.type === "one-shot") {
            // Subprocess sent a streaming frame in reply to a one-shot
            // request — protocol violation; kill the connection.
            if (result.kind === "chunk" || result.kind === "descriptor") {
                this.pending.delete(reply.requestId);
                clearTimeout(p.timer);
                p.reject(
                    new Error(
                        `@wasmos/ssr: subprocess sent stream frame for one-shot request (kind=${result.kind})`,
                    ),
                );
                return;
            }
            this.pending.delete(reply.requestId);
            clearTimeout(p.timer);
            p.resolve(result);
            return;
        }
        // Streaming request. Ignore late frames after termination.
        if (p.ended) return;
        if (result.kind === "chunk") {
            p.onChunk(result);
            return;
        }
        if (result.kind === "descriptor") {
            p.ended = true;
            this.pending.delete(reply.requestId);
            clearTimeout(p.timer);
            p.onDescriptor(result.descriptor);
            return;
        }
        if (result.kind === "err") {
            p.ended = true;
            this.pending.delete(reply.requestId);
            clearTimeout(p.timer);
            p.onErr(
                new Error(
                    `@wasmos/ssr: render-stream failed [${result.code}]: ${result.message}`,
                ),
            );
            return;
        }
        if (result.kind === "ok") {
            // One-shot result for a streaming request — subprocess
            // violated the protocol. Fail loudly.
            p.ended = true;
            this.pending.delete(reply.requestId);
            clearTimeout(p.timer);
            p.onErr(
                new Error(
                    "@wasmos/ssr: subprocess sent one-shot frame for render-stream request",
                ),
            );
        }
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
            if (p.type === "one-shot") {
                p.reject(err);
            } else if (!p.ended) {
                p.ended = true;
                p.onErr(err);
            }
        }
        this.pending.clear();
    }
}
