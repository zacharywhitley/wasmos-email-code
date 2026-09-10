// Node backend for browser:file-system — in-memory implementation
// used by unit tests + Node smoke drivers.  Pickers return
// `not-allowed` (no user gesture equivalent in Node); permissions
// always return `granted`.
//
// The OPFS root is the single in-memory tree owned by this backend
// instance.  Multiple instances get independent trees.
import { ok, err, } from './types.js';
export class NodeFileSystemBackend {
    _nextHandle = 1n;
    _root = { kind: 'directory', entries: new Map(), name: '' };
    _files = new Map();
    _dirs = new Map();
    _writers = new Map();
    _mintFile(f) {
        const id = this._nextHandle++;
        this._files.set(id, f);
        return id;
    }
    _mintDir(d) {
        const id = this._nextHandle++;
        this._dirs.set(id, d);
        return id;
    }
    _mintWriter(state) {
        const id = this._nextHandle++;
        this._writers.set(id, state);
        return id;
    }
    async showOpenFilePicker(_options) {
        return err('not-allowed', 'pickers not available in Node backend');
    }
    async showSaveFilePicker(_options) {
        return err('not-allowed', 'pickers not available in Node backend');
    }
    async showDirectoryPicker(_options) {
        return err('not-allowed', 'pickers not available in Node backend');
    }
    async getOriginPrivateDirectory() {
        return ok(this._mintDir(this._root));
    }
    async listEntries(dir) {
        const dh = this._dirs.get(dir);
        if (!dh)
            return err('not-found', `unknown directory handle ${dir}`);
        const out = [];
        for (const child of dh.entries.values()) {
            out.push(child.kind === 'file'
                ? { kind: 'file', info: { name: child.name } }
                : { kind: 'directory', info: { name: child.name } });
        }
        return ok(out);
    }
    async getFileHandle(dir, name, create) {
        const dh = this._dirs.get(dir);
        if (!dh)
            return err('not-found', `unknown directory handle ${dir}`);
        let entry = dh.entries.get(name);
        if (!entry) {
            if (!create)
                return err('not-found', `no such file: ${name}`);
            const node = {
                kind: 'file',
                name,
                data: new Uint8Array(),
                lastModifiedMs: Date.now(),
                type: '',
            };
            dh.entries.set(name, node);
            entry = node;
        }
        if (entry.kind !== 'file')
            return err('invalid-state', `${name} is a directory`);
        return ok(this._mintFile(entry));
    }
    async getDirectoryHandle(dir, name, create) {
        const dh = this._dirs.get(dir);
        if (!dh)
            return err('not-found', `unknown directory handle ${dir}`);
        let entry = dh.entries.get(name);
        if (!entry) {
            if (!create)
                return err('not-found', `no such directory: ${name}`);
            const node = { kind: 'directory', entries: new Map(), name };
            dh.entries.set(name, node);
            entry = node;
        }
        if (entry.kind !== 'directory')
            return err('invalid-state', `${name} is a file`);
        return ok(this._mintDir(entry));
    }
    async removeEntry(dir, name, recursive) {
        const dh = this._dirs.get(dir);
        if (!dh)
            return err('not-found', `unknown directory handle ${dir}`);
        const entry = dh.entries.get(name);
        if (!entry)
            return err('not-found', `no such entry: ${name}`);
        if (entry.kind === 'directory' && entry.entries.size > 0 && !recursive) {
            return err('invalid-state', `directory ${name} is not empty (pass recursive=true)`);
        }
        dh.entries.delete(name);
        return ok(undefined);
    }
    async getFileInfo(handle) {
        const f = this._files.get(handle);
        if (!f)
            return err('not-found', `unknown file handle ${handle}`);
        return ok({
            name: f.name,
            size: BigInt(f.data.length),
            lastModifiedMs: BigInt(f.lastModifiedMs),
            type: f.type,
        });
    }
    async read(handle) {
        const f = this._files.get(handle);
        if (!f)
            return err('not-found', `unknown file handle ${handle}`);
        return ok(new Uint8Array(f.data));
    }
    async readRange(handle, offset, length) {
        const f = this._files.get(handle);
        if (!f)
            return err('not-found', `unknown file handle ${handle}`);
        const off = Number(offset);
        const len = Number(length);
        if (off < 0 || len < 0 || off + len > f.data.length) {
            return err('resource-exhausted', `read-range: offset=${off} length=${len} exceeds file size ${f.data.length}`);
        }
        return ok(f.data.slice(off, off + len));
    }
    async openWriter(handle, keepExistingData) {
        const f = this._files.get(handle);
        if (!f)
            return err('not-found', `unknown file handle ${handle}`);
        const initial = keepExistingData ? new Uint8Array(f.data) : new Uint8Array();
        return ok(this._mintWriter({
            fileNode: f,
            buffer: initial,
            cursor: 0,
            aborted: false,
        }));
    }
    async writeChunk(writer, data) {
        const w = this._writers.get(writer);
        if (!w)
            return err('not-found', `unknown writer handle ${writer}`);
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
    async writeRange(writer, offset, data) {
        const w = this._writers.get(writer);
        if (!w)
            return err('not-found', `unknown writer handle ${writer}`);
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
    async truncateWriter(writer, size) {
        const w = this._writers.get(writer);
        if (!w)
            return err('not-found', `unknown writer handle ${writer}`);
        const newSize = Number(size);
        if (newSize < w.buffer.length) {
            w.buffer = w.buffer.slice(0, newSize);
        }
        else if (newSize > w.buffer.length) {
            const grown = new Uint8Array(newSize);
            grown.set(w.buffer);
            w.buffer = grown;
        }
        if (w.cursor > newSize)
            w.cursor = newSize;
        return ok(undefined);
    }
    async closeWriter(writer) {
        const w = this._writers.get(writer);
        if (!w)
            return err('not-found', `unknown writer handle ${writer}`);
        if (!w.aborted) {
            w.fileNode.data = w.buffer;
            w.fileNode.lastModifiedMs = Date.now();
        }
        this._writers.delete(writer);
        return ok(undefined);
    }
    async abortWriter(writer) {
        const w = this._writers.get(writer);
        if (!w)
            return err('not-found', `unknown writer handle ${writer}`);
        w.aborted = true;
        this._writers.delete(writer);
        return ok(undefined);
    }
    async queryPermission(handle, _readWrite) {
        const f = this._files.get(handle);
        if (!f)
            return err('not-found', `unknown file handle ${handle}`);
        return ok('granted');
    }
    async requestPermission(handle, _readWrite) {
        const f = this._files.get(handle);
        if (!f)
            return err('not-found', `unknown file handle ${handle}`);
        return ok('granted');
    }
    releaseFile(handle) {
        this._files.delete(handle);
    }
    releaseDirectory(handle) {
        this._dirs.delete(handle);
    }
}
export function createNodeFileSystem() {
    return new NodeFileSystemBackend();
}
