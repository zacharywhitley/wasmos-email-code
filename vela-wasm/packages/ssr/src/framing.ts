// 4-byte big-endian u32 length-prefixed JSON frames.
//
// Wire format matches crates/wasmos-ui-ssr/src/protocol.rs exactly:
//
//   <4-byte big-endian u32 length><UTF-8 JSON body of `length` bytes>
//
// The length is body-only; it does NOT include itself. A frame body
// larger than MAX_FRAME_BYTES is treated as protocol corruption and
// the connection is torn down.

export const MAX_FRAME_BYTES = 16 * 1024 * 1024;

export function encodeFrame(payload: unknown): Uint8Array {
    const body = new TextEncoder().encode(JSON.stringify(payload));
    if (body.byteLength > MAX_FRAME_BYTES) {
        throw new Error(
            `@wasmos/ssr: outbound frame too large (${body.byteLength} > ${MAX_FRAME_BYTES})`,
        );
    }
    const header = new Uint8Array(4);
    new DataView(header.buffer).setUint32(0, body.byteLength, false);
    const out = new Uint8Array(4 + body.byteLength);
    out.set(header, 0);
    out.set(body, 4);
    return out;
}

/// Stateful decoder: accepts arbitrary chunks off stdio, yields
/// complete parsed frames. On corruption (oversize length header,
/// bad JSON) throws — the supervisor treats a throw as reason to
/// respawn the subprocess.
export class FrameDecoder {
    private buffer: Uint8Array = new Uint8Array(0);
    private readonly decoder = new TextDecoder("utf-8", { fatal: true });

    /// Feed one chunk; return every complete frame currently
    /// buffered. Partial frames stay in the buffer.
    push(chunk: Uint8Array): unknown[] {
        this.buffer = concat(this.buffer, chunk);
        const out: unknown[] = [];
        while (true) {
            if (this.buffer.byteLength < 4) return out;
            const len = new DataView(
                this.buffer.buffer,
                this.buffer.byteOffset,
                this.buffer.byteLength,
            ).getUint32(0, false);
            if (len > MAX_FRAME_BYTES) {
                throw new Error(
                    `@wasmos/ssr: inbound frame too large (${len} > ${MAX_FRAME_BYTES})`,
                );
            }
            if (this.buffer.byteLength < 4 + len) return out;
            const body = this.buffer.subarray(4, 4 + len);
            let parsed: unknown;
            try {
                parsed = JSON.parse(this.decoder.decode(body));
            } catch (e) {
                throw new Error(
                    `@wasmos/ssr: failed to parse inbound frame: ${(e as Error).message}`,
                );
            }
            out.push(parsed);
            this.buffer = this.buffer.subarray(4 + len);
        }
    }
}

function concat(a: Uint8Array, b: Uint8Array): Uint8Array {
    if (a.byteLength === 0) return b;
    if (b.byteLength === 0) return a;
    const out = new Uint8Array(a.byteLength + b.byteLength);
    out.set(a, 0);
    out.set(b, a.byteLength);
    return out;
}
