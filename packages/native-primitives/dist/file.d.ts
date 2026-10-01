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
export interface FileInfo {
    readonly kind: 'regular-file' | 'directory';
    readonly size: bigint;
    /** Last-modified time in nanoseconds since Unix epoch, or 0n. */
    readonly mtimeNs: bigint;
}
export interface FileBackend {
    /** Return the preopen path labels in index order. */
    listPreopens(): string[];
    /** Open a file.  Rejects with a tagged error on failure. */
    open(preopenIndex: number, path: string, write: boolean): Promise<FileOpenedFile>;
}
export interface FileOpenedFile {
    read(offset: bigint, max: bigint): Promise<Uint8Array>;
    write(offset: bigint, bytes: Uint8Array): Promise<bigint>;
    stat(): Promise<FileInfo>;
    close(): Promise<void>;
}
/** Error thrown by backend ops; mapped to a WIT error-code variant. */
export declare class FileError extends Error {
    readonly kind: 'not-found' | 'permission-denied' | 'invalid-arg' | 'io-error' | 'bad-handle';
    constructor(kind: FileError['kind'], message: string);
}
/**
 * Real file-system backend using Node's `fs.promises`.  Each preopen
 * entry maps a label (e.g. "/models") to an absolute path on disk.
 * Writes auto-create parent directories.
 */
export declare function createFileNativeBackend(opts: {
    /** Label → absolute path on disk.  E.g. {"/models": "/var/cache/models"}. */
    preopens: Record<string, string>;
}): FileBackend;
/**
 * In-memory OPFS stand-in.  Each preopen is a map of relative path
 * → bytes.  Writes are visible to subsequent reads on the same
 * instance.  Does NOT persist.
 */
export declare function createFileMemoryBackend(opts: {
    preopens: {
        label: string;
        files: Record<string, Uint8Array>;
    }[];
}): FileBackend;
export interface FileOptions {
    backend: FileBackend;
}
export declare function createFileRegistration(opts: FileOptions): WasmcmRegistration;
//# sourceMappingURL=file.d.ts.map