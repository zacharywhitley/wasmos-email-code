/**
 * `wasmos:browser-opfs` — file system over OPFS.
 *
 * Spec: wit/browser-primitives/opfs.wit.
 * Scope decision: preopens-by-index, flat paths within (design-decisions § 1).
 *
 * Implements the 5-func surface (list-preopens, open, read, write,
 * stat) + an implicit file-handle resource table.  Resource drop
 * is handled via a 6th slot the WIT does not emit explicitly —
 * wasmcm's resource-drop trampoline fires it when the guest drops
 * the handle.
 *
 * Primary backing: real OPFS (`navigator.storage.getDirectory`).
 * Tests + Node consumers inject an in-memory provider via `opts.
 * provider`.
 */
import type { WasmcmRegistration } from './types.js';
export interface OpfsFileInfo {
    readonly kind: 'regular-file' | 'directory';
    readonly size: bigint;
    /** Last-modified time in nanoseconds since Unix epoch, or 0n. */
    readonly mtimeNs: bigint;
}
export interface OpfsBackend {
    /** Return the preopen path labels in index order. */
    listPreopens(): string[];
    /** Open a file.  Rejects with a tagged error on failure. */
    open(preopenIndex: number, path: string, write: boolean): Promise<OpfsOpenedFile>;
}
export interface OpfsOpenedFile {
    read(offset: bigint, max: bigint): Promise<Uint8Array>;
    write(offset: bigint, bytes: Uint8Array): Promise<bigint>;
    stat(): Promise<OpfsFileInfo>;
    close(): Promise<void>;
}
/** Error thrown by backend ops; mapped to a WIT error-code variant. */
export declare class OpfsError extends Error {
    readonly kind: 'not-found' | 'permission-denied' | 'invalid-arg' | 'io-error' | 'bad-handle';
    constructor(kind: OpfsError['kind'], message: string);
}
/**
 * Real OPFS backend using the browser's `navigator.storage.getDirectory()`.
 * Each preopen entry maps a label (e.g. "/models") to a directory
 * handle under the OPFS root.  Preopens are shallow — nested
 * preopens are not currently supported.
 */
export declare function createOpfsBrowserBackend(opts: {
    /** Label → relative path from OPFS root.  E.g. {"/models": "models"}. */
    preopens: Record<string, string>;
}): OpfsBackend;
/**
 * In-memory OPFS stand-in.  Each preopen is a map of relative path
 * → bytes.  Writes are visible to subsequent reads on the same
 * instance.  Does NOT persist.
 */
export declare function createOpfsMemoryBackend(opts: {
    preopens: {
        label: string;
        files: Record<string, Uint8Array>;
    }[];
}): OpfsBackend;
export interface OpfsOptions {
    backend: OpfsBackend;
}
export declare function createOpfsRegistration(opts: OpfsOptions): WasmcmRegistration;
//# sourceMappingURL=opfs.d.ts.map