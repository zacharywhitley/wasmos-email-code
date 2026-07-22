import { HostError, ExitTrap } from "./errors.mjs";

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

export function createPrimitives(browserImpls, memBox, descriptors) {
    const { crypto: cr, time, console: con, process: proc, fs, preopens } = browserImpls;

    const argsBytes = proc.args.map((a) => utf8.encode(a));
    const envEntries = Object.entries(proc.env);
    const envNames = envEntries.map(([k]) => utf8.encode(k));
    const envValues = envEntries.map(([, v]) => utf8.encode(String(v)));
    const preopenNames = preopens.map((p) => utf8.encode(p));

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

        env_count: () => envEntries.length >>> 0,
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
            const v = Object.prototype.hasOwnProperty.call(proc.env, name) ? proc.env[name] : undefined;
            if (v === undefined) return -1 | 0;
            return utf8.encode(String(v)).length | 0;
        },
        env_lookup_read: (namePtr, nameLen, outPtr, outCap) => {
            const name = readUtf8(memBox, namePtr, nameLen);
            const v = Object.prototype.hasOwnProperty.call(proc.env, name) ? proc.env[name] : undefined;
            if (v === undefined) return 0;
            return writeBytesInto(memBox, outPtr, outCap, utf8.encode(String(v)));
        },

        proc_exit: (status) => {
            proc.exit(status >>> 0);
            throw new ExitTrap(status);
        },

        clock_monotonic_now_ns: () => time.monotonicNowNs(),
        clock_wall_now_ns: () => time.wallNowNs(),
        clock_monotonic_resolution_ns: () => time.monotonicResolutionNs(),

        random_get_bytes: (outPtr, outLen) => {
            const bytes = cr.getRandomBytes(outLen >>> 0);
            memU8(memBox).set(bytes, outPtr);
        },

        stream_stdin_read: (outPtr, outCap) => {
            const bytes = proc.stdinRead(outCap >>> 0);
            if (!bytes) return HostError.IO;
            return writeBytesInto(memBox, outPtr, outCap, bytes);
        },
        stream_stdout_write: (bytesPtr, bytesLen) => {
            const bytes = readBytes(memBox, bytesPtr, bytesLen);
            try {
                return con.writeStdout(bytes) | 0;
            } catch {
                return HostError.IO;
            }
        },
        stream_stderr_write: (bytesPtr, bytesLen) => {
            const bytes = readBytes(memBox, bytesPtr, bytesLen);
            try {
                return con.writeStderr(bytes) | 0;
            } catch {
                return HostError.IO;
            }
        },

        fs_preopen_count: () => preopenNames.length >>> 0,
        fs_preopen_name_len: (index) => (preopenNames[index >>> 0]?.length ?? 0) >>> 0,
        fs_preopen_name_read: (index, outPtr, outCap) => {
            const b = preopenNames[index >>> 0];
            if (!b) return 0;
            return writeBytesInto(memBox, outPtr, outCap, b);
        },
        fs_open: (dir, pathPtr, pathLen, openFlags) => {
            const path = readUtf8(memBox, pathPtr, pathLen);
            const result = fs.open(dir >>> 0, path, openFlags >>> 0);
            if (result.err !== undefined) return result.err | 0;
            return descriptors.insert({ kind: "file", handle: result.handle, path }) | 0;
        },
        fs_read: (fd, outPtr, outCap) => {
            const entry = descriptors.get(fd >>> 0);
            if (!entry) return HostError.INVALID_ARGUMENT;
            const result = fs.read(entry.handle, outCap >>> 0);
            if (result.err !== undefined) return result.err | 0;
            return writeBytesInto(memBox, outPtr, outCap, result.bytes);
        },
        fs_write: (fd, bytesPtr, bytesLen) => {
            const entry = descriptors.get(fd >>> 0);
            if (!entry) return HostError.INVALID_ARGUMENT;
            const bytes = readBytes(memBox, bytesPtr, bytesLen);
            const result = fs.write(entry.handle, bytes);
            if (result.err !== undefined) return result.err | 0;
            return result.written | 0;
        },
        fs_close: (fd) => {
            const entry = descriptors.remove(fd >>> 0);
            if (!entry) return HostError.INVALID_ARGUMENT;
            const result = fs.close(entry.handle);
            if (result && result.err !== undefined) return result.err | 0;
            return 0;
        },
        fs_stat: (fd, outPtr) => {
            const entry = descriptors.get(fd >>> 0);
            if (!entry) return HostError.INVALID_ARGUMENT;
            const result = fs.stat(entry.handle);
            if (result.err !== undefined) return result.err | 0;
            const dv = memDV(memBox);
            dv.setUint32(outPtr, result.kind >>> 0, true);
            dv.setUint32(outPtr + 4, 0, true);
            dv.setBigUint64(outPtr + 8, BigInt(result.sizeBytes), true);
            dv.setBigUint64(outPtr + 16, BigInt(result.mtimeNs), true);
            return 0;
        },
    };
}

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
];
