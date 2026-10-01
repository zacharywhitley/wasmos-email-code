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
import type { WasmcmRegistration } from './types.js';
export interface ConsoleOptions {
    /** Called with each full line written to stdout; defaults to
     *  `console.log(line)`.  Mutually exclusive with `writeStdoutRaw`. */
    onStdoutLine?: (line: string) => void;
    /** Called with each full line written to stderr; defaults to
     *  `console.error(line)`. */
    onStderrLine?: (line: string) => void;
    /** Byte-level stdout sink.  Bypasses line buffering.  Use for
     *  xterm.js-style providers that need raw byte stream. */
    writeStdoutRaw?: (bytes: Uint8Array) => void;
    /** Byte-level stderr sink; same semantics as writeStdoutRaw. */
    writeStderrRaw?: (bytes: Uint8Array) => void;
    /** Optional stdin provider.  Default: always EOF.  Must be
     *  non-blocking — return an empty buffer to signal no data. */
    readStdin?: (max: number) => Uint8Array;
}
export declare function createConsoleRegistration(opts?: ConsoleOptions): WasmcmRegistration;
//# sourceMappingURL=console.d.ts.map