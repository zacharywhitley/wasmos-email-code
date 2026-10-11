// Per-panel persistence for user-uploaded models.  Flow (RAFT),
// SAM-2 (encoder+decoder), and Track (YOLOv8n) all take .onnx uploads
// — this cache stashes those bytes in OPFS so returning users don't
// re-upload every page load.  Separate from the Xet cache (which
// handles content-addressed HF fetches) because user uploads have no
// canonical repo.
//
//   const cache = userUploadCache('sam2.encoder');
//   await cache.put(bytes, 'encoder.onnx');
//   const hit = await cache.get();  // { bytes, name } | null
//   await cache.clear();
//
// Storage lives under `OPFS://user-uploads/<slot>/model.onnx` plus a
// sibling `.meta.json` with the original filename + upload timestamp.
// All methods are best-effort; a browser that refuses OPFS (Safari
// private mode, blocked site data) falls through to "no cache", not
// an error, so the panel keeps working.

const ROOT_DIR = 'user-uploads';

async function _getSlotDir(slot, { create = false } = {}) {
    if (typeof navigator === 'undefined' || !navigator.storage?.getDirectory) {
        return null;
    }
    try {
        const root = await navigator.storage.getDirectory();
        const uploadsDir = await root.getDirectoryHandle(ROOT_DIR, { create });
        return await uploadsDir.getDirectoryHandle(slot, { create });
    } catch (e) {
        if (!create && e?.name === 'NotFoundError') return null;
        if (create) throw e;
        return null;
    }
}

export function userUploadCache(slot) {
    if (!slot || typeof slot !== 'string' || slot.includes('/')) {
        throw new TypeError(`userUploadCache: slot must be a simple identifier, got ${JSON.stringify(slot)}`);
    }

    async function put(bytes, name = 'model.onnx') {
        if (!(bytes instanceof Uint8Array)) {
            throw new TypeError('userUploadCache.put: bytes must be a Uint8Array');
        }
        const dir = await _getSlotDir(slot, { create: true });
        if (!dir) return false;
        try {
            const fileHandle = await dir.getFileHandle('model.bin', { create: true });
            const writable = await fileHandle.createWritable();
            await writable.write(bytes);
            await writable.close();
            const metaHandle = await dir.getFileHandle('.meta.json', { create: true });
            const metaWritable = await metaHandle.createWritable();
            await metaWritable.write(new TextEncoder().encode(JSON.stringify({
                name,
                size: bytes.length,
                storedAt: Date.now(),
            })));
            await metaWritable.close();
            return true;
        } catch (e) {
            console.warn(`[userUploadCache:${slot}] put failed`, e);
            return false;
        }
    }

    async function get() {
        const dir = await _getSlotDir(slot);
        if (!dir) return null;
        try {
            const fileHandle = await dir.getFileHandle('model.bin');
            const file = await fileHandle.getFile();
            const bytes = new Uint8Array(await file.arrayBuffer());
            let meta = { name: 'model.onnx', size: bytes.length, storedAt: null };
            try {
                const metaHandle = await dir.getFileHandle('.meta.json');
                const metaFile = await metaHandle.getFile();
                meta = { ...meta, ...JSON.parse(await metaFile.text()) };
            } catch { /* no meta, use defaults */ }
            return { bytes, ...meta };
        } catch (e) {
            if (e?.name === 'NotFoundError') return null;
            console.warn(`[userUploadCache:${slot}] get failed`, e);
            return null;
        }
    }

    async function clear() {
        if (typeof navigator === 'undefined' || !navigator.storage?.getDirectory) return false;
        try {
            const root = await navigator.storage.getDirectory();
            const uploadsDir = await root.getDirectoryHandle(ROOT_DIR);
            await uploadsDir.removeEntry(slot, { recursive: true });
            return true;
        } catch (e) {
            if (e?.name === 'NotFoundError') return true;
            console.warn(`[userUploadCache:${slot}] clear failed`, e);
            return false;
        }
    }

    return { put, get, clear };
}
