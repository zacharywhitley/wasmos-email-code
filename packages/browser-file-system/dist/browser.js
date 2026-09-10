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
import { ok, err, } from './types.js';
function mapDomError(e) {
    const domErr = e;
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
export class BrowserFileSystemBackend {
    _nextHandle = 1n;
    _files = new Map();
    _dirs = new Map();
    _writers = new Map();
    // Writers implicitly seek to a cursor position; track it ourselves
    // for write-chunk semantics.
    _writerCursors = new Map();
    _mintFile(h) {
        const id = this._nextHandle++;
        this._files.set(id, h);
        return id;
    }
    _mintDir(h) {
        const id = this._nextHandle++;
        this._dirs.set(id, h);
        return id;
    }
    _mintWriter(w) {
        const id = this._nextHandle++;
        this._writers.set(id, w);
        this._writerCursors.set(id, 0);
        return id;
    }
    async showOpenFilePicker(options) {
        const win = globalThis;
        if (typeof win.showOpenFilePicker !== 'function') {
            return err('not-allowed', 'showOpenFilePicker not available in this environment');
        }
        try {
            const handles = await win.showOpenFilePicker(options);
            return ok(handles.map((h) => this._mintFile(h)));
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async showSaveFilePicker(options) {
        const win = globalThis;
        if (typeof win.showSaveFilePicker !== 'function') {
            return err('not-allowed', 'showSaveFilePicker not available in this environment');
        }
        try {
            const h = await win.showSaveFilePicker(options);
            return ok(this._mintFile(h));
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async showDirectoryPicker(options) {
        const win = globalThis;
        if (typeof win.showDirectoryPicker !== 'function') {
            return err('not-allowed', 'showDirectoryPicker not available in this environment');
        }
        try {
            const h = await win.showDirectoryPicker(options);
            return ok(this._mintDir(h));
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async getOriginPrivateDirectory() {
        const nav = globalThis;
        const getDir = nav.navigator?.storage?.getDirectory;
        if (typeof getDir !== 'function') {
            return err('not-allowed', 'navigator.storage.getDirectory not available');
        }
        try {
            const root = await getDir.call(nav.navigator.storage);
            return ok(this._mintDir(root));
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async listEntries(dir) {
        const dh = this._dirs.get(dir);
        if (!dh)
            return err('not-found', `unknown directory handle ${dir}`);
        try {
            const out = [];
            for await (const [name, entry] of dh.entries()) {
                const info = { name };
                out.push(entry.kind === 'file'
                    ? { kind: 'file', info }
                    : { kind: 'directory', info });
            }
            return ok(out);
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async getFileHandle(dir, name, create) {
        const dh = this._dirs.get(dir);
        if (!dh)
            return err('not-found', `unknown directory handle ${dir}`);
        try {
            const fh = await dh.getFileHandle(name, { create });
            return ok(this._mintFile(fh));
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async getDirectoryHandle(dir, name, create) {
        const dh = this._dirs.get(dir);
        if (!dh)
            return err('not-found', `unknown directory handle ${dir}`);
        try {
            const child = await dh.getDirectoryHandle(name, { create });
            return ok(this._mintDir(child));
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async removeEntry(dir, name, recursive) {
        const dh = this._dirs.get(dir);
        if (!dh)
            return err('not-found', `unknown directory handle ${dir}`);
        try {
            await dh.removeEntry(name, { recursive });
            return ok(undefined);
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async getFileInfo(handle) {
        const fh = this._files.get(handle);
        if (!fh)
            return err('not-found', `unknown file handle ${handle}`);
        try {
            const file = await fh.getFile();
            return ok({
                name: file.name,
                size: BigInt(file.size),
                lastModifiedMs: BigInt(file.lastModified),
                type: file.type,
            });
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async read(handle) {
        const fh = this._files.get(handle);
        if (!fh)
            return err('not-found', `unknown file handle ${handle}`);
        try {
            const file = await fh.getFile();
            return ok(new Uint8Array(await file.arrayBuffer()));
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async readRange(handle, offset, length) {
        const fh = this._files.get(handle);
        if (!fh)
            return err('not-found', `unknown file handle ${handle}`);
        try {
            const file = await fh.getFile();
            const off = Number(offset);
            const len = Number(length);
            if (off < 0 || len < 0 || off + len > file.size) {
                return err('resource-exhausted', `read-range: offset=${off} length=${len} exceeds file size ${file.size}`);
            }
            const slice = file.slice(off, off + len);
            return ok(new Uint8Array(await slice.arrayBuffer()));
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async openWriter(handle, keepExistingData) {
        const fh = this._files.get(handle);
        if (!fh)
            return err('not-found', `unknown file handle ${handle}`);
        try {
            const w = await fh.createWritable({ keepExistingData });
            return ok(this._mintWriter(w));
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async writeChunk(writer, data) {
        const w = this._writers.get(writer);
        if (!w)
            return err('not-found', `unknown writer handle ${writer}`);
        try {
            await w.write(data);
            const cur = this._writerCursors.get(writer) ?? 0;
            this._writerCursors.set(writer, cur + data.byteLength);
            return ok(undefined);
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async writeRange(writer, offset, data) {
        const w = this._writers.get(writer);
        if (!w)
            return err('not-found', `unknown writer handle ${writer}`);
        try {
            await w.write({ type: 'write', position: Number(offset), data: data });
            return ok(undefined);
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async truncateWriter(writer, size) {
        const w = this._writers.get(writer);
        if (!w)
            return err('not-found', `unknown writer handle ${writer}`);
        try {
            await w.truncate(Number(size));
            return ok(undefined);
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async closeWriter(writer) {
        const w = this._writers.get(writer);
        if (!w)
            return err('not-found', `unknown writer handle ${writer}`);
        try {
            await w.close();
            this._writers.delete(writer);
            this._writerCursors.delete(writer);
            return ok(undefined);
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async abortWriter(writer) {
        const w = this._writers.get(writer);
        if (!w)
            return err('not-found', `unknown writer handle ${writer}`);
        try {
            await w.abort();
            this._writers.delete(writer);
            this._writerCursors.delete(writer);
            return ok(undefined);
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async queryPermission(handle, readWrite) {
        const fh = this._files.get(handle);
        if (!fh)
            return err('not-found', `unknown file handle ${handle}`);
        const mode = readWrite ? 'readwrite' : 'read';
        if (typeof fh.queryPermission !== 'function') {
            // OPFS handles don't have per-handle permissions; treat as granted.
            return ok('granted');
        }
        try {
            return ok(await fh.queryPermission({ mode }));
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    async requestPermission(handle, readWrite) {
        const fh = this._files.get(handle);
        if (!fh)
            return err('not-found', `unknown file handle ${handle}`);
        const mode = readWrite ? 'readwrite' : 'read';
        if (typeof fh.requestPermission !== 'function') {
            return ok('granted');
        }
        try {
            return ok(await fh.requestPermission({ mode }));
        }
        catch (e) {
            return mapDomError(e);
        }
    }
    releaseFile(handle) {
        this._files.delete(handle);
    }
    releaseDirectory(handle) {
        this._dirs.delete(handle);
    }
}
/** Convenience constructor — matches the Impls pattern from other
 *  wasmos JS packages. */
export function createBrowserFileSystem() {
    return new BrowserFileSystemBackend();
}
