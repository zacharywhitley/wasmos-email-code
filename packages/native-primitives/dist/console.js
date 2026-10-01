/**
 * `wasmos:browser-console` — stdout / stderr / stdin.
 *
 * Spec: wit/browser-primitives/console.wit.
 * Scope decision: byte-level writes, JS-side per-newline buffering
 * for display (design-decisions § 3).
 *
 * WIT:
 *   write-stdout: func(bytes: list<u8>)
 *   write-stderr: func(bytes: list<u8>)
 *   read-stdin:   func(max: u64) -> list<u8>
 */
import { decodeFrame, encodeFrame } from '@wasmos/codec';
const INTERFACE_NAME = 'wasmos:native/console@0.1.0';
const DECODER = new TextDecoder('utf-8', { fatal: false });
function makeLineBufferingSink(rawSink, lineSink, defaultLineHandler = console.log.bind(console)) {
    // Raw sink takes precedence; no buffering.
    if (rawSink)
        return rawSink;
    const lineHandler = lineSink ?? defaultLineHandler;
    let buffer = '';
    const MAX_BUFFER_BYTES = 8192;
    return (bytes) => {
        const text = DECODER.decode(bytes, { stream: true });
        buffer += text;
        let nl = buffer.indexOf('\n');
        while (nl !== -1) {
            lineHandler(buffer.slice(0, nl));
            buffer = buffer.slice(nl + 1);
            nl = buffer.indexOf('\n');
        }
        // Flush oversized buffer without newline to avoid unbounded growth.
        if (buffer.length > MAX_BUFFER_BYTES) {
            lineHandler(buffer);
            buffer = '';
        }
    };
}
function extractBytes(arg) {
    // ComponentValue list<u8> decodes to { tag: 'list', items: [{tag:'u8', val:n}, …] }
    // OR to a Uint8Array fast path depending on codec implementation.
    if (arg instanceof Uint8Array)
        return arg;
    if (arg && typeof arg === 'object' && 'items' in arg) {
        const items = arg.items;
        return new Uint8Array(items.map((it) => it.val & 0xff));
    }
    return new Uint8Array();
}
function extractU64(arg) {
    if (typeof arg === 'bigint')
        return arg;
    if (typeof arg === 'number')
        return BigInt(arg);
    if (arg && typeof arg === 'object' && 'val' in arg) {
        const v = arg.val;
        return typeof v === 'bigint' ? v : BigInt(v);
    }
    return 0n;
}
export function createConsoleRegistration(opts = {}) {
    // Node defaults route to process.stdout/stderr as raw bytes.
    // Callers can override with line-level sinks or raw byte sinks.
    const defaultStdoutRaw = (bytes) => {
        process.stdout.write(bytes);
    };
    const defaultStderrRaw = (bytes) => {
        process.stderr.write(bytes);
    };
    const writeStdout = opts.writeStdoutRaw
        ? opts.writeStdoutRaw
        : opts.onStdoutLine
            ? makeLineBufferingSink(undefined, opts.onStdoutLine, undefined)
            : defaultStdoutRaw;
    const writeStderr = opts.writeStderrRaw
        ? opts.writeStderrRaw
        : opts.onStderrLine
            ? makeLineBufferingSink(undefined, opts.onStderrLine, undefined)
            : defaultStderrRaw;
    const readStdin = opts.readStdin ?? ((_) => new Uint8Array());
    const router = (funcIdx, argsFrame) => {
        const args = decodeFrame(argsFrame);
        switch (funcIdx) {
            case 0: { // write-stdout(bytes: list<u8>)
                const bytes = extractBytes(args[0]);
                writeStdout(bytes);
                return encodeFrame([]);
            }
            case 1: { // write-stderr(bytes: list<u8>)
                const bytes = extractBytes(args[0]);
                writeStderr(bytes);
                return encodeFrame([]);
            }
            case 2: { // read-stdin(max: u64) -> list<u8>
                const max = Number(extractU64(args[0]));
                const got = readStdin(max);
                return encodeFrame([
                    {
                        tag: 'list',
                        items: Array.from(got, (b) => ({ tag: 'u8', val: b })),
                    },
                ]);
            }
            default:
                throw new Error(`${INTERFACE_NAME}: funcIdx ${funcIdx} out of range (3 slots)`);
        }
    };
    return {
        interfaceName: INTERFACE_NAME,
        numFuncs: 3,
        makeRouter: () => router,
    };
}
//# sourceMappingURL=console.js.map