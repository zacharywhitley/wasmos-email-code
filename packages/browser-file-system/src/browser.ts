// Browser backend for browser:file-system — real OPFS + user-picker
// integration via the File System Access API.
//
// Backing browser APIs:
//   - navigator.storage.getDirectory()               → OPFS root
//   - FileSystemDirectoryHandle.getFileHandle(name, {create})
//   - FileSystemDirectoryHandle.getDirectoryHandle(name, {create})
//   - FileSystemDirectoryHandle.entries()            → async iterator
//   - FileSystemDirectoryHandle.removeEntry(name, {recursive})
//   - FileSystemFileHandle.getFile()                 → File snapshot
//   - FileSystemFileHandle.createWritable({keepExistingData})
//   - FileSystemWritableFileStream.write / seek / truncate / close
//   - window.showOpenFilePicker / showSaveFilePicker /
//     showDirectoryPicker
//
// # Handle table
//
// The WIT declares handles as u64; the JS backend stores them as
// `bigint`.  Each backend instance owns its own handle table so
// tests can create multiple isolated instances.  Handles are
// monotonically increasing per instance.

import {
    type FileSystemBackend,
    type FileHandle,
    type DirectoryHandle,
    type WriterHandle,
    type OpenPickerOptions,
    type SavePickerOptions,
    type DirectoryPickerOptions,
    type DirectoryEntry,
    type FileInfo,
    type FsResult,
    type PermissionState,
    ok,
    err,
} from './types.js';

/** Web-platform types — kept minimal to avoid pulling in @types/dom-file-system-access. */
interface FSHandleBase {
    kind: 'file' | 'directory';
    name: string;
    queryPermission?: (descriptor: { mode: 'read' | 'readwrite' }) => Promise<PermissionState>;
    requestPermission?: (descriptor: { mode: 'read' | 'readwrite' }) => Promise<PermissionState>;
}

interface FSFileHandle extends FSHandleBase {
    kind: 'file';
    getFile(): Promise<File>;
    createWritable(opts?: { keepExistingData?: boolean }): Promise<FSWritableStream>;
}

interface FSDirectoryHandle extends FSHandleBase {
    kind: 'directory';
    entries(): AsyncIterableIterator<[string, FSFileHandle | FSDirectoryHandle]>;
    getFileHandle(name: string, opts?: { create?: boolean }): Promise<FSFileHandle>;
    getDirectoryHandle(name: string, opts?: { create?: boolean }): Promise<FSDirectoryHandle>;
    removeEntry(name: string, opts?: { recursive?: boolean }): Promise<void>;
}

interface FSWritableStream {
    write(data: BufferSource | { type: 'write' | 'seek' | 'truncate'; position?: number; size?: number; data?: BufferSource }): Promise<void>;
    seek(position: number): Promise<void>;
    truncate(size: number): Promise<void>;
    close(): Promise<void>;
    abort(): Promise<void>;
}

function mapDomError(e: unknown): ReturnType<typeof err> {
    const domErr = e as { name?: string; message?: string };
    const name = domErr?.name ?? '';
    const message = domErr?.message ?? String(e);
    switch (name) {
        case 'NotFoundError':
            return err('not-found', message);
        case 'SecurityError':
            return err('security', message);
        case 'NotAllowedError':
            return err('not-allowed', message);
        case 'InvalidStateError':
            return err('invalid-state', message);
        case 'QuotaExceededError':
            return err('quota-exceeded', message);
        case 'NetworkError':
            return err('network-error', message);
        default:
            return err('internal-error', message);
    }
}

export class BrowserFileSystemBackend implements FileSystemBackend {
    private _nextHandle = 1n;
    private readonly _files = new Map<bigint, FSFileHandle>();
    private readonly _dirs = new Map<bigint, FSDirectoryHandle>();
    private readonly _writers = new Map<bigint, FSWritableStream>();
    // Writers implicitly seek to a cursor position; track it ourselves
    // for write-chunk semantics.
    private readonly _writerCursors = new Map<bigint, number>();

    private _mintFile(h: FSFileHandle): FileHandle {
        const id = this._nextHandle++;
        this._files.set(id, h);
        return id;
    }
    private _mintDir(h: FSDirectoryHandle): DirectoryHandle {
        const id = this._nextHandle++;
        this._dirs.set(id, h);
        return id;
    }
    private _mintWriter(w: FSWritableStream): WriterHandle {
        const id = this._nextHandle++;
        this._writers.set(id, w);
        this._writerCursors.set(id, 0);
        return id;
    }

    async showOpenFilePicker(options?: OpenPickerOptions): Promise<FsResult<ReadonlyArray<FileHandle>>> {
        const win = globalThis as unknown as {
            showOpenFilePicker?: (opts?: unknown) => Promise<FSFileHandle[]>;
        };
        if (typeof win.showOpenFilePicker !== 'function') {
            return err('not-allowed', 'showOpenFilePicker not available in this environment');
        }
        try {
            const handles = await win.showOpenFilePicker(options);
            return ok(handles.map((h) => this._mintFile(h)));
        } catch (e) {
            return mapDomError(e);
        }
    }

    async showSaveFilePicker(options?: SavePickerOptions): Promise<FsResult<FileHandle>> {
        const win = globalThis as unknown as {
            showSaveFilePicker?: (opts?: unknown) => Promise<FSFileHandle>;
        };
        if (typeof win.showSaveFilePicker !== 'function') {
            return err('not-allowed', 'showSaveFilePicker not available in this environment');
        }
        try {
            const h = await win.showSaveFilePicker(options);
            return ok(this._mintFile(h));
        } catch (e) {
            return mapDomError(e);
        }
    }

    async showDirectoryPicker(options?: DirectoryPickerOptions): Promise<FsResult<DirectoryHandle>> {
        const win = globalThis as unknown as {
            showDirectoryPicker?: (opts?: unknown) => Promise<FSDirectoryHandle>;
        };
        if (typeof win.showDirectoryPicker !== 'function') {
            return err('not-allowed', 'showDirectoryPicker not available in this environment');
        }
        try {
            const h = await win.showDirectoryPicker(options);
            return ok(this._mintDir(h));
        } catch (e) {
            return mapDomError(e);
        }
    }

    async getOriginPrivateDirectory(): Promise<FsResult<DirectoryHandle>> {
        const nav = globalThis as unknown as {
            navigator?: { storage?: { getDirectory?: () => Promise<FSDirectoryHandle> } };
        };
        const getDir = nav.navigator?.storage?.getDirectory;
        if (typeof getDir !== 'function') {
            return err('not-allowed', 'navigator.storage.getDirectory not available');
        }
        try {
            const root = await getDir.call(nav.navigator!.storage!);
            return ok(this._mintDir(root));
        } catch (e) {
            return mapDomError(e);
        }
    }

    async listEntries(dir: DirectoryHandle): Promise<FsResult<ReadonlyArray<DirectoryEntry>>> {
        const dh = this._dirs.get(dir);
        if (!dh) return err('not-found', `unknown directory handle ${dir}`);
        try {
            const out: DirectoryEntry[] = [];
            for await (const [name, entry] of dh.entries()) {
                const info = { name };
                out.push(entry.kind === 'file'
                    ? { kind: 'file', info }
                    : { kind: 'directory', info });
            }
            return ok(out);
        } catch (e) {
            return mapDomError(e);
        }
    }

    async getFileHandle(dir: DirectoryHandle, name: string, create: boolean): Promise<FsResult<FileHandle>> {
        const dh = this._dirs.get(dir);
        if (!dh) return err('not-found', `unknown directory handle ${dir}`);
        try {
            const fh = await dh.getFileHandle(name, { create });
            return ok(this._mintFile(fh));
        } catch (e) {
            return mapDomError(e);
        }
    }

    async getDirectoryHandle(dir: DirectoryHandle, name: string, create: boolean): Promise<FsResult<DirectoryHandle>> {
        const dh = this._dirs.get(dir);
        if (!dh) return err('not-found', `unknown directory handle ${dir}`);
        try {
            const child = await dh.getDirectoryHandle(name, { create });
            return ok(this._mintDir(child));
        } catch (e) {
            return mapDomError(e);
        }
    }

    async removeEntry(dir: DirectoryHandle, name: string, recursive: boolean): Promise<FsResult<void>> {
        const dh = this._dirs.get(dir);
        if (!dh) return err('not-found', `unknown directory handle ${dir}`);
        try {
            await dh.removeEntry(name, { recursive });
            return ok(undefined);
        } catch (e) {
            return mapDomError(e);
        }
    }

    async getFileInfo(handle: FileHandle): Promise<FsResult<FileInfo>> {
        const fh = this._files.get(handle);
        if (!fh) return err('not-found', `unknown file handle ${handle}`);
        try {
            const file = await fh.getFile();
            return ok({
                name: file.name,
                size: BigInt(file.size),
                lastModifiedMs: BigInt(file.lastModified),
                type: file.type,
            });
        } catch (e) {
            return mapDomError(e);
        }
    }

    async read(handle: FileHandle): Promise<FsResult<Uint8Array>> {
        const fh = this._files.get(handle);
        if (!fh) return err('not-found', `unknown file handle ${handle}`);
        try {
            const file = await fh.getFile();
            return ok(new Uint8Array(await file.arrayBuffer()));
        } catch (e) {
            return mapDomError(e);
        }
    }

    async readRange(handle: FileHandle, offset: bigint, length: bigint): Promise<FsResult<Uint8Array>> {
        const fh = this._files.get(handle);
        if (!fh) return err('not-found', `unknown file handle ${handle}`);
        try {
            const file = await fh.getFile();
            const off = Number(offset);
            const len = Number(length);
            if (off < 0 || len < 0 || off + len > file.size) {
                return err('resource-exhausted', `read-range: offset=${off} length=${len} exceeds file size ${file.size}`);
            }
            const slice = file.slice(off, off + len);
            return ok(new Uint8Array(await slice.arrayBuffer()));
        } catch (e) {
            return mapDomError(e);
        }
    }

    async openWriter(handle: FileHandle, keepExistingData: boolean): Promise<FsResult<WriterHandle>> {
        const fh = this._files.get(handle);
        if (!fh) return err('not-found', `unknown file handle ${handle}`);
        try {
            const w = await fh.createWritable({ keepExistingData });
            return ok(this._mintWriter(w));
        } catch (e) {
            return mapDomError(e);
        }
    }

    async writeChunk(writer: WriterHandle, data: Uint8Array): Promise<FsResult<void>> {
        const w = this._writers.get(writer);
        if (!w) return err('not-found', `unknown writer handle ${writer}`);
        try {
            await w.write(data as unknown as BufferSource);
            const cur = this._writerCursors.get(writer) ?? 0;
            this._writerCursors.set(writer, cur + data.byteLength);
            return ok(undefined);
        } catch (e) {
            return mapDomError(e);
        }
    }

    async writeRange(writer: WriterHandle, offset: bigint, data: Uint8Array): Promise<FsResult<void>> {
        const w = this._writers.get(writer);
        if (!w) return err('not-found', `unknown writer handle ${writer}`);
        try {
            await w.write({ type: 'write', position: Number(offset), data: data as unknown as BufferSource });
            return ok(undefined);
        } catch (e) {
            return mapDomError(e);
        }
    }

    async truncateWriter(writer: WriterHandle, size: bigint): Promise<FsResult<void>> {
        const w = this._writers.get(writer);
        if (!w) return err('not-found', `unknown writer handle ${writer}`);
        try {
            await w.truncate(Number(size));
            return ok(undefined);
        } catch (e) {
            return mapDomError(e);
        }
    }

    async closeWriter(writer: WriterHandle): Promise<FsResult<void>> {
        const w = this._writers.get(writer);
        if (!w) return err('not-found', `unknown writer handle ${writer}`);
        try {
            await w.close();
            this._writers.delete(writer);
            this._writerCursors.delete(writer);
            return ok(undefined);
        } catch (e) {
            return mapDomError(e);
        }
    }

    async abortWriter(writer: WriterHandle): Promise<FsResult<void>> {
        const w = this._writers.get(writer);
        if (!w) return err('not-found', `unknown writer handle ${writer}`);
        try {
            await w.abort();
            this._writers.delete(writer);
            this._writerCursors.delete(writer);
            return ok(undefined);
        } catch (e) {
            return mapDomError(e);
        }
    }

    async queryPermission(handle: FileHandle, readWrite: boolean): Promise<FsResult<PermissionState>> {
        const fh = this._files.get(handle);
        if (!fh) return err('not-found', `unknown file handle ${handle}`);
        const mode = readWrite ? 'readwrite' : 'read';
        if (typeof fh.queryPermission !== 'function') {
            // OPFS handles don't have per-handle permissions; treat as granted.
            return ok('granted' as PermissionState);
        }
        try {
            return ok(await fh.queryPermission({ mode }));
        } catch (e) {
            return mapDomError(e);
        }
    }

    async requestPermission(handle: FileHandle, readWrite: boolean): Promise<FsResult<PermissionState>> {
        const fh = this._files.get(handle);
        if (!fh) return err('not-found', `unknown file handle ${handle}`);
        const mode = readWrite ? 'readwrite' : 'read';
        if (typeof fh.requestPermission !== 'function') {
            return ok('granted' as PermissionState);
        }
        try {
            return ok(await fh.requestPermission({ mode }));
        } catch (e) {
            return mapDomError(e);
        }
    }

    releaseFile(handle: FileHandle): void {
        this._files.delete(handle);
    }

    releaseDirectory(handle: DirectoryHandle): void {
        this._dirs.delete(handle);
    }
}

/** Convenience constructor — matches the Impls pattern from other
 *  wasmos JS packages. */
export function createBrowserFileSystem(): FileSystemBackend {
    return new BrowserFileSystemBackend();
}
