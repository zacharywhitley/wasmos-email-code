// Shared type shapes for the JS backends of browser:file-system.
// These mirror the WIT `record` and `variant` shapes in
// wit/deps/browser-file-system/file-system.wit.

/** Handle types — opaque u64 identifiers the guest holds. */
export type FileHandle = bigint;
export type DirectoryHandle = bigint;
export type WriterHandle = bigint;

export interface PickerType {
    description: string;
    accept: ReadonlyArray<[string, ReadonlyArray<string>]>;
}

export interface OpenPickerOptions {
    multiple?: boolean;
    excludeAcceptAll?: boolean;
    types?: ReadonlyArray<PickerType>;
    startIn?: string;
    id?: string;
}

export interface SavePickerOptions {
    excludeAcceptAll?: boolean;
    types?: ReadonlyArray<PickerType>;
    suggestedName?: string;
    startIn?: string;
    id?: string;
}

export interface DirectoryPickerOptions {
    mode?: 'read' | 'readwrite';
    startIn?: string;
    id?: string;
}

/** Discriminated union for one `list-entries` result. */
export type DirectoryEntry =
    | { kind: 'file'; info: DirectoryEntryInfo }
    | { kind: 'directory'; info: DirectoryEntryInfo };

export interface DirectoryEntryInfo {
    name: string;
}

export interface FileInfo {
    name: string;
    size: bigint;
    lastModifiedMs: bigint;
    type: string;
}

/** WIT `browser-error` variant — matches browser:types/errors.  Callers
 *  build these with `err(kind, message)`. */
export type BrowserError =
    | { tag: 'security'; val: string }
    | { tag: 'not-found'; val: string }
    | { tag: 'not-allowed'; val: string }
    | { tag: 'invalid-state'; val: string }
    | { tag: 'quota-exceeded'; val: string }
    | { tag: 'resource-exhausted'; val: string }
    | { tag: 'network-error'; val: string }
    | { tag: 'internal-error'; val: string };

export type PermissionState = 'granted' | 'denied' | 'prompt';

export type FsResult<T> = { tag: 'ok'; val: T } | { tag: 'err'; val: BrowserError };

export function ok<T>(val: T): { tag: 'ok'; val: T } {
    return { tag: 'ok', val };
}

export function err(kind: BrowserError['tag'], message: string): { tag: 'err'; val: BrowserError } {
    return { tag: 'err', val: { tag: kind, val: message } as BrowserError };
}

/**
 * Contract every backend implements — matches the 21-function WIT
 * (pickers optional; backends may throw / return `not-allowed` for
 * environments that don't support them).
 */
export interface FileSystemBackend {
    // Pickers (browser-only; Node returns not-allowed).
    showOpenFilePicker(options?: OpenPickerOptions): Promise<FsResult<ReadonlyArray<FileHandle>>>;
    showSaveFilePicker(options?: SavePickerOptions): Promise<FsResult<FileHandle>>;
    showDirectoryPicker(options?: DirectoryPickerOptions): Promise<FsResult<DirectoryHandle>>;

    // OPFS root.
    getOriginPrivateDirectory(): Promise<FsResult<DirectoryHandle>>;

    // Directory ops.
    listEntries(dir: DirectoryHandle): Promise<FsResult<ReadonlyArray<DirectoryEntry>>>;
    getFileHandle(dir: DirectoryHandle, name: string, create: boolean): Promise<FsResult<FileHandle>>;
    getDirectoryHandle(dir: DirectoryHandle, name: string, create: boolean): Promise<FsResult<DirectoryHandle>>;
    removeEntry(dir: DirectoryHandle, name: string, recursive: boolean): Promise<FsResult<void>>;

    // File ops.
    getFileInfo(handle: FileHandle): Promise<FsResult<FileInfo>>;
    read(handle: FileHandle): Promise<FsResult<Uint8Array>>;
    readRange(handle: FileHandle, offset: bigint, length: bigint): Promise<FsResult<Uint8Array>>;

    // Writer.
    openWriter(handle: FileHandle, keepExistingData: boolean): Promise<FsResult<WriterHandle>>;
    writeChunk(writer: WriterHandle, data: Uint8Array): Promise<FsResult<void>>;
    writeRange(writer: WriterHandle, offset: bigint, data: Uint8Array): Promise<FsResult<void>>;
    truncateWriter(writer: WriterHandle, size: bigint): Promise<FsResult<void>>;
    closeWriter(writer: WriterHandle): Promise<FsResult<void>>;
    abortWriter(writer: WriterHandle): Promise<FsResult<void>>;

    // Permissions (browser-only; Node returns granted for all handles).
    queryPermission(handle: FileHandle, readWrite: boolean): Promise<FsResult<PermissionState>>;
    requestPermission(handle: FileHandle, readWrite: boolean): Promise<FsResult<PermissionState>>;

    // Cleanup — synchronous release.  Idempotent.
    releaseFile(handle: FileHandle): void;
    releaseDirectory(handle: DirectoryHandle): void;
}
