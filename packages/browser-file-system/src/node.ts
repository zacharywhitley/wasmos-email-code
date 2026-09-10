// Node backend for browser:file-system — in-memory implementation
// used by unit tests + Node smoke drivers.  Pickers return
// `not-allowed` (no user gesture equivalent in Node); permissions
// always return `granted`.
//
// The OPFS root is the single in-memory tree owned by this backend
// instance.  Multiple instances get independent trees.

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

interface DirNode {
    kind: 'directory';
    entries: Map<string, DirNode | FileNode>;
    name: string;
}

interface FileNode {
    kind: 'file';
    name: string;
    data: Uint8Array;
    lastModifiedMs: number;
    type: string;
}

interface WriterState {
    fileNode: FileNode;
    buffer: Uint8Array;
    cursor: number;
    aborted: boolean;
}

export class NodeFileSystemBackend implements FileSystemBackend {
    private _nextHandle = 1n;
    private readonly _root: DirNode = { kind: 'directory', entries: new Map(), name: '' };
    private readonly _files = new Map<bigint, FileNode>();
    private readonly _dirs = new Map<bigint, DirNode>();
    private readonly _writers = new Map<bigint, WriterState>();

    private _mintFile(f: FileNode): FileHandle {
        const id = this._nextHandle++;
        this._files.set(id, f);
        return id;
    }
    private _mintDir(d: DirNode): DirectoryHandle {
        const id = this._nextHandle++;
        this._dirs.set(id, d);
        return id;
    }
    private _mintWriter(state: WriterState): WriterHandle {
        const id = this._nextHandle++;
        this._writers.set(id, state);
        return id;
    }

    async showOpenFilePicker(_options?: OpenPickerOptions): Promise<FsResult<ReadonlyArray<FileHandle>>> {
        return err('not-allowed', 'pickers not available in Node backend');
    }
    async showSaveFilePicker(_options?: SavePickerOptions): Promise<FsResult<FileHandle>> {
        return err('not-allowed', 'pickers not available in Node backend');
    }
    async showDirectoryPicker(_options?: DirectoryPickerOptions): Promise<FsResult<DirectoryHandle>> {
        return err('not-allowed', 'pickers not available in Node backend');
    }

    async getOriginPrivateDirectory(): Promise<FsResult<DirectoryHandle>> {
        return ok(this._mintDir(this._root));
    }

    async listEntries(dir: DirectoryHandle): Promise<FsResult<ReadonlyArray<DirectoryEntry>>> {
        const dh = this._dirs.get(dir);
        if (!dh) return err('not-found', `unknown directory handle ${dir}`);
        const out: DirectoryEntry[] = [];
        for (const child of dh.entries.values()) {
            out.push(child.kind === 'file'
                ? { kind: 'file', info: { name: child.name } }
                : { kind: 'directory', info: { name: child.name } });
        }
        return ok(out);
    }

    async getFileHandle(dir: DirectoryHandle, name: string, create: boolean): Promise<FsResult<FileHandle>> {
        const dh = this._dirs.get(dir);
        if (!dh) return err('not-found', `unknown directory handle ${dir}`);
        let entry = dh.entries.get(name);
        if (!entry) {
            if (!create) return err('not-found', `no such file: ${name}`);
            const node: FileNode = {
                kind: 'file',
                name,
                data: new Uint8Array(),
                lastModifiedMs: Date.now(),
                type: '',
            };
            dh.entries.set(name, node);
            entry = node;
        }
        if (entry.kind !== 'file') return err('invalid-state', `${name} is a directory`);
        return ok(this._mintFile(entry));
    }

    async getDirectoryHandle(dir: DirectoryHandle, name: string, create: boolean): Promise<FsResult<DirectoryHandle>> {
        const dh = this._dirs.get(dir);
        if (!dh) return err('not-found', `unknown directory handle ${dir}`);
        let entry = dh.entries.get(name);
        if (!entry) {
            if (!create) return err('not-found', `no such directory: ${name}`);
            const node: DirNode = { kind: 'directory', entries: new Map(), name };
            dh.entries.set(name, node);
            entry = node;
        }
        if (entry.kind !== 'directory') return err('invalid-state', `${name} is a file`);
        return ok(this._mintDir(entry));
    }

    async removeEntry(dir: DirectoryHandle, name: string, recursive: boolean): Promise<FsResult<void>> {
        const dh = this._dirs.get(dir);
        if (!dh) return err('not-found', `unknown directory handle ${dir}`);
        const entry = dh.entries.get(name);
        if (!entry) return err('not-found', `no such entry: ${name}`);
        if (entry.kind === 'directory' && entry.entries.size > 0 && !recursive) {
            return err('invalid-state', `directory ${name} is not empty (pass recursive=true)`);
        }
        dh.entries.delete(name);
        return ok(undefined);
    }

    async getFileInfo(handle: FileHandle): Promise<FsResult<FileInfo>> {
        const f = this._files.get(handle);
        if (!f) return err('not-found', `unknown file handle ${handle}`);
        return ok({
            name: f.name,
            size: BigInt(f.data.length),
            lastModifiedMs: BigInt(f.lastModifiedMs),
            type: f.type,
        });
    }

    async read(handle: FileHandle): Promise<FsResult<Uint8Array>> {
        const f = this._files.get(handle);
        if (!f) return err('not-found', `unknown file handle ${handle}`);
        return ok(new Uint8Array(f.data));
    }

    async readRange(handle: FileHandle, offset: bigint, length: bigint): Promise<FsResult<Uint8Array>> {
        const f = this._files.get(handle);
        if (!f) return err('not-found', `unknown file handle ${handle}`);
        const off = Number(offset);
        const len = Number(length);
        if (off < 0 || len < 0 || off + len > f.data.length) {
            return err('resource-exhausted', `read-range: offset=${off} length=${len} exceeds file size ${f.data.length}`);
        }
        return ok(f.data.slice(off, off + len));
    }

    async openWriter(handle: FileHandle, keepExistingData: boolean): Promise<FsResult<WriterHandle>> {
        const f = this._files.get(handle);
        if (!f) return err('not-found', `unknown file handle ${handle}`);
        const initial = keepExistingData ? new Uint8Array(f.data) : new Uint8Array();
        return ok(this._mintWriter({
            fileNode: f,
            buffer: initial,
            cursor: 0,
            aborted: false,
        }));
    }

    async writeChunk(writer: WriterHandle, data: Uint8Array): Promise<FsResult<void>> {
        const w = this._writers.get(writer);
        if (!w) return err('not-found', `unknown writer handle ${writer}`);
        const end = w.cursor + data.byteLength;
        if (end > w.buffer.length) {
            const grown = new Uint8Array(end);
            grown.set(w.buffer);
            w.buffer = grown;
        }
        w.buffer.set(data, w.cursor);
        w.cursor = end;
        return ok(undefined);
    }

    async writeRange(writer: WriterHandle, offset: bigint, data: Uint8Array): Promise<FsResult<void>> {
        const w = this._writers.get(writer);
        if (!w) return err('not-found', `unknown writer handle ${writer}`);
        const off = Number(offset);
        const end = off + data.byteLength;
        if (end > w.buffer.length) {
            const grown = new Uint8Array(end);
            grown.set(w.buffer);
            w.buffer = grown;
        }
        w.buffer.set(data, off);
        return ok(undefined);
    }

    async truncateWriter(writer: WriterHandle, size: bigint): Promise<FsResult<void>> {
        const w = this._writers.get(writer);
        if (!w) return err('not-found', `unknown writer handle ${writer}`);
        const newSize = Number(size);
        if (newSize < w.buffer.length) {
            w.buffer = w.buffer.slice(0, newSize);
        } else if (newSize > w.buffer.length) {
            const grown = new Uint8Array(newSize);
            grown.set(w.buffer);
            w.buffer = grown;
        }
        if (w.cursor > newSize) w.cursor = newSize;
        return ok(undefined);
    }

    async closeWriter(writer: WriterHandle): Promise<FsResult<void>> {
        const w = this._writers.get(writer);
        if (!w) return err('not-found', `unknown writer handle ${writer}`);
        if (!w.aborted) {
            w.fileNode.data = w.buffer;
            w.fileNode.lastModifiedMs = Date.now();
        }
        this._writers.delete(writer);
        return ok(undefined);
    }

    async abortWriter(writer: WriterHandle): Promise<FsResult<void>> {
        const w = this._writers.get(writer);
        if (!w) return err('not-found', `unknown writer handle ${writer}`);
        w.aborted = true;
        this._writers.delete(writer);
        return ok(undefined);
    }

    async queryPermission(handle: FileHandle, _readWrite: boolean): Promise<FsResult<PermissionState>> {
        const f = this._files.get(handle);
        if (!f) return err('not-found', `unknown file handle ${handle}`);
        return ok('granted' as PermissionState);
    }
    async requestPermission(handle: FileHandle, _readWrite: boolean): Promise<FsResult<PermissionState>> {
        const f = this._files.get(handle);
        if (!f) return err('not-found', `unknown file handle ${handle}`);
        return ok('granted' as PermissionState);
    }

    releaseFile(handle: FileHandle): void {
        this._files.delete(handle);
    }
    releaseDirectory(handle: DirectoryHandle): void {
        this._dirs.delete(handle);
    }
}

export function createNodeFileSystem(): FileSystemBackend {
    return new NodeFileSystemBackend();
}
