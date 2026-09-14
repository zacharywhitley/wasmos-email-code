// @ts-nocheck — internal wasm-boundary code; public API shape is checked via generated/index.d.ts
import {
    HostError,
    ExitTrap,
    bitsToOpenFlags,
    fsErrorToHostError,
    ioErrorToHostError,
} from "./errors.mjs";

const utf8 = new TextEncoder();
const utf8Dec = new TextDecoder("utf-8", { fatal: false });

function memU8(memBox) {
    return new Uint8Array(memBox.get().buffer);
}

function memDV(memBox) {
    return new DataView(memBox.get().buffer);
}

function writeBytesInto(memBox, outPtr, outCap, bytes) {
    const n = Math.min(bytes.length, outCap >>> 0);
    if (n > 0) memU8(memBox).set(bytes.subarray(0, n), outPtr);
    return n;
}

function readBytes(memBox, ptr, len) {
    return memU8(memBox).slice(ptr, ptr + (len >>> 0));
}

function readUtf8(memBox, ptr, len) {
    return utf8Dec.decode(memU8(memBox).subarray(ptr, ptr + (len >>> 0)));
}

/**
 * @param {import("../generated").BrowserImpls} browserImpls
 * @param {{ get(): WebAssembly.Memory }} memBox
 * @param {ReturnType<typeof import("./descriptor-table.mjs").createDescriptorTable>} descriptors
 */
export function createPrimitives(browserImpls, memBox, descriptors) {
    const impls = browserImpls;

    const argsCount = impls.process.args.count() >>> 0;
    const argsBytes = new Array(argsCount);
    for (let i = 0; i < argsCount; i++) {
        argsBytes[i] = utf8.encode(impls.process.args.get(i));
    }

    const envCount = impls.process.env.count() >>> 0;
    const envNames = new Array(envCount);
    const envValues = new Array(envCount);
    for (let i = 0; i < envCount; i++) {
        const [n, v] = impls.process.env.getAt(i);
        envNames[i] = utf8.encode(n);
        envValues[i] = utf8.encode(v);
    }

    const preopenCount = impls.filesystem.preopens.count() >>> 0;
    const preopenNames = new Array(preopenCount);
    for (let i = 0; i < preopenCount; i++) {
        preopenNames[i] = utf8.encode(impls.filesystem.preopens.name(i));
    }

    return {
        args_count: () => argsBytes.length >>> 0,
        args_get_len: (index) => {
            const b = argsBytes[index >>> 0];
            if (!b) return 0;
            return b.length >>> 0;
        },
        args_get_read: (index, outPtr, outCap) => {
            const b = argsBytes[index >>> 0];
            if (!b) return 0;
            return writeBytesInto(memBox, outPtr, outCap, b);
        },

        env_count: () => envNames.length >>> 0,
        env_name_len: (index) => (envNames[index >>> 0]?.length ?? 0) >>> 0,
        env_name_read: (index, outPtr, outCap) => {
            const b = envNames[index >>> 0];
            if (!b) return 0;
            return writeBytesInto(memBox, outPtr, outCap, b);
        },
        env_value_len: (index) => (envValues[index >>> 0]?.length ?? 0) >>> 0,
        env_value_read: (index, outPtr, outCap) => {
            const b = envValues[index >>> 0];
            if (!b) return 0;
            return writeBytesInto(memBox, outPtr, outCap, b);
        },
        env_lookup_len: (namePtr, nameLen) => {
            const name = readUtf8(memBox, namePtr, nameLen);
            const v = impls.process.env.lookup(name);
            if (v === undefined) return -1 | 0;
            return utf8.encode(String(v)).length | 0;
        },
        env_lookup_read: (namePtr, nameLen, outPtr, outCap) => {
            const name = readUtf8(memBox, namePtr, nameLen);
            const v = impls.process.env.lookup(name);
            if (v === undefined) return 0;
            return writeBytesInto(memBox, outPtr, outCap, utf8.encode(String(v)));
        },

        proc_exit: (status) => {
            impls.process.exit.exit(status >>> 0);
            throw new ExitTrap(status);
        },

        clock_monotonic_now_ns: () => impls.time.monotonic.now(),
        clock_wall_now_ns: () => {
            const dt = impls.time.wall.now();
            return BigInt(dt.seconds) * 1_000_000_000n + BigInt(dt.nanoseconds);
        },
        clock_monotonic_resolution_ns: () => impls.time.monotonic.resolution(),

        random_get_bytes: (outPtr, outLen) => {
            const bytes = impls.crypto.getRandomBytes(outLen >>> 0);
            memU8(memBox).set(bytes, outPtr);
        },

        stream_stdin_read: (outPtr, outCap) => {
            let bytes;
            try {
                bytes = impls.stdio.stdin.read(outCap >>> 0);
            } catch (e) {
                return ioErrorToHostError(e);
            }
            return writeBytesInto(memBox, outPtr, outCap, bytes);
        },
        stream_stdout_write: (bytesPtr, bytesLen) => {
            const bytes = readBytes(memBox, bytesPtr, bytesLen);
            try {
                return impls.stdio.stdout.write(bytes) | 0;
            } catch (e) {
                return ioErrorToHostError(e);
            }
        },
        stream_stderr_write: (bytesPtr, bytesLen) => {
            const bytes = readBytes(memBox, bytesPtr, bytesLen);
            try {
                return impls.stdio.stderr.write(bytes) | 0;
            } catch (e) {
                return ioErrorToHostError(e);
            }
        },

        fs_preopen_count: () => preopenNames.length >>> 0,
        fs_preopen_name_len: (index) => (preopenNames[index >>> 0]?.length ?? 0) >>> 0,
        fs_preopen_name_read: (index, outPtr, outCap) => {
            const b = preopenNames[index >>> 0];
            if (!b) return 0;
            return writeBytesInto(memBox, outPtr, outCap, b);
        },
        fs_open: (dir, pathPtr, pathLen, openFlagsBits) => {
            const path = readUtf8(memBox, pathPtr, pathLen);
            const flags = bitsToOpenFlags(openFlagsBits >>> 0);
            let handle;
            try {
                handle = impls.filesystem.files.open(dir >>> 0, path, flags);
            } catch (e) {
                return fsErrorToHostError(e);
            }
            return descriptors.insert({ handle, path }) | 0;
        },
        fs_read: (fd, outPtr, outCap) => {
            const entry = descriptors.get(fd >>> 0);
            if (!entry) return HostError.INVALID_ARGUMENT;
            let bytes;
            try {
                bytes = impls.filesystem.files.read(entry.handle, outCap >>> 0);
            } catch (e) {
                return fsErrorToHostError(e);
            }
            return writeBytesInto(memBox, outPtr, outCap, bytes);
        },
        fs_write: (fd, bytesPtr, bytesLen) => {
            const entry = descriptors.get(fd >>> 0);
            if (!entry) return HostError.INVALID_ARGUMENT;
            const bytes = readBytes(memBox, bytesPtr, bytesLen);
            try {
                return impls.filesystem.files.write(entry.handle, bytes) | 0;
            } catch (e) {
                return fsErrorToHostError(e);
            }
        },
        fs_close: (fd) => {
            const entry = descriptors.remove(fd >>> 0);
            if (!entry) return HostError.INVALID_ARGUMENT;
            try {
                impls.filesystem.files.close(entry.handle);
            } catch (e) {
                return fsErrorToHostError(e);
            }
            return 0;
        },
        fs_stat: (fd, outPtr) => {
            const entry = descriptors.get(fd >>> 0);
            if (!entry) return HostError.INVALID_ARGUMENT;
            let stat;
            try {
                stat = impls.filesystem.files.stat(entry.handle);
            } catch (e) {
                return fsErrorToHostError(e);
            }
            const kindCode = STAT_KIND[stat.kind] ?? STAT_KIND.other;
            const dv = memDV(memBox);
            dv.setUint32(outPtr, kindCode >>> 0, true);
            dv.setUint32(outPtr + 4, 0, true);
            dv.setBigUint64(outPtr + 8, BigInt(stat.sizeBytes), true);
            dv.setBigUint64(outPtr + 16, BigInt(stat.mtimeNs), true);
            return 0;
        },

        // Step 1 of docs/host-primitives-fs-sockets.md — durability +
        // path ops. Delegated to the filesystem impl when it exposes
        // them; falls back to Ok (sync) or INVALID_ARGUMENT
        // (mutation ops) when the impl does not implement them yet.
        // Browser-native backings (in-memory, OPFS) can add real
        // support one op at a time.
        fs_sync: (fd) => {
            const entry = descriptors.get(fd >>> 0);
            if (!entry) return HostError.INVALID_ARGUMENT;
            const fn = impls.filesystem.files.sync;
            if (typeof fn !== "function") return 0;
            try { fn(entry.handle, true); return 0; }
            catch (e) { return fsErrorToHostError(e); }
        },
        fs_sync_data: (fd) => {
            const entry = descriptors.get(fd >>> 0);
            if (!entry) return HostError.INVALID_ARGUMENT;
            const fn = impls.filesystem.files.sync;
            if (typeof fn !== "function") return 0;
            try { fn(entry.handle, false); return 0; }
            catch (e) { return fsErrorToHostError(e); }
        },
        fs_truncate: (fd, size) => {
            const entry = descriptors.get(fd >>> 0);
            if (!entry) return HostError.INVALID_ARGUMENT;
            const fn = impls.filesystem.files.truncate;
            if (typeof fn !== "function") return HostError.INVALID_ARGUMENT;
            try { fn(entry.handle, BigInt(size)); return 0; }
            catch (e) { return fsErrorToHostError(e); }
        },
        fs_mkdir_at: (dir, pathPtr, pathLen) => {
            const path = readUtf8(memBox, pathPtr, pathLen);
            const fn = impls.filesystem.files.mkdirAt;
            if (typeof fn !== "function") return HostError.INVALID_ARGUMENT;
            try { fn(dir >>> 0, path); return 0; }
            catch (e) { return fsErrorToHostError(e); }
        },
        fs_unlink_at: (dir, pathPtr, pathLen) => {
            const path = readUtf8(memBox, pathPtr, pathLen);
            const fn = impls.filesystem.files.unlinkAt;
            if (typeof fn !== "function") return HostError.INVALID_ARGUMENT;
            try { fn(dir >>> 0, path); return 0; }
            catch (e) { return fsErrorToHostError(e); }
        },
        fs_rmdir_at: (dir, pathPtr, pathLen) => {
            const path = readUtf8(memBox, pathPtr, pathLen);
            const fn = impls.filesystem.files.rmdirAt;
            if (typeof fn !== "function") return HostError.INVALID_ARGUMENT;
            try { fn(dir >>> 0, path); return 0; }
            catch (e) { return fsErrorToHostError(e); }
        },
        fs_rename_at: (fromDir, fromPathPtr, fromPathLen, toDir, toPathPtr, toPathLen) => {
            const fromPath = readUtf8(memBox, fromPathPtr, fromPathLen);
            const toPath = readUtf8(memBox, toPathPtr, toPathLen);
            const fn = impls.filesystem.files.renameAt;
            if (typeof fn !== "function") return HostError.INVALID_ARGUMENT;
            try { fn(fromDir >>> 0, fromPath, toDir >>> 0, toPath); return 0; }
            catch (e) { return fsErrorToHostError(e); }
        },
    };
}

const STAT_KIND = Object.freeze({
    "regular-file": 0,
    directory: 1,
    symlink: 2,
    other: 3,
});

export const KNOWN_PRIMITIVES = [
    "args_count", "args_get_len", "args_get_read",
    "env_count", "env_name_len", "env_name_read", "env_value_len", "env_value_read",
    "env_lookup_len", "env_lookup_read",
    "proc_exit",
    "clock_monotonic_now_ns", "clock_wall_now_ns", "clock_monotonic_resolution_ns",
    "random_get_bytes",
    "stream_stdin_read", "stream_stdout_write", "stream_stderr_write",
    "fs_preopen_count", "fs_preopen_name_len", "fs_preopen_name_read",
    "fs_open", "fs_read", "fs_write", "fs_close", "fs_stat",
    "fs_sync", "fs_sync_data", "fs_truncate",
    "fs_mkdir_at", "fs_unlink_at", "fs_rmdir_at", "fs_rename_at",
];
