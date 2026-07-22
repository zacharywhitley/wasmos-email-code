import { FsError } from "./errors.mjs";

/** @typedef {import("../generated").BrowserImpls} BrowserImpls */

/** @returns {BrowserImpls["crypto"]} */
export function defaultCrypto() {
    return {
        getRandomBytes(len) {
            const out = new Uint8Array(len);
            if (len > 0) globalThis.crypto.getRandomValues(out);
            return out;
        },
        getRandomU64() {
            const buf = new Uint8Array(8);
            globalThis.crypto.getRandomValues(buf);
            return new DataView(buf.buffer).getBigUint64(0, true);
        },
    };
}

/** @returns {BrowserImpls["time"]} */
export function defaultTime() {
    return {
        monotonic: {
            now() {
                return BigInt(Math.round(globalThis.performance.now() * 1e6));
            },
            resolution() {
                return 1_000n;
            },
        },
        wall: {
            now() {
                const ms = Date.now();
                return {
                    seconds: BigInt(Math.floor(ms / 1000)),
                    nanoseconds: (ms % 1000) * 1_000_000,
                };
            },
        },
    };
}

/** @returns {BrowserImpls["console"]} */
export function defaultConsole() {
    return {
        write(level, message) {
            const sink = globalThis.console[level] ?? globalThis.console.log;
            sink.call(globalThis.console, message);
        },
    };
}

/** @returns {BrowserImpls["process"]} */
export function defaultProcess() {
    return {
        args: {
            count() { return 0; },
            get(_i) { throw new Error("browser:process/args.get: out of range"); },
        },
        env: {
            count() { return 0; },
            getAt(_i) { throw new Error("browser:process/env.getAt: out of range"); },
            lookup(_name) { return undefined; },
        },
        exit: {
            exit(_status) {},
        },
    };
}

/** @returns {BrowserImpls["stdio"]} */
export function defaultStdio() {
    /** @type {{ out: string[]; err: string[] }} */
    const bufs = { out: [], err: [] };
    /**
     * @param {string[]} buf
     * @param {(line: string) => void} sink
     */
    const flushLines = (buf, sink) => {
        const joined = buf.join("");
        buf.length = 0;
        let idx = joined.indexOf("\n");
        if (idx < 0) {
            if (joined.length > 0) buf.push(joined);
            return;
        }
        let rest = joined;
        while ((idx = rest.indexOf("\n")) >= 0) {
            sink(rest.slice(0, idx));
            rest = rest.slice(idx + 1);
        }
        if (rest.length > 0) buf.push(rest);
    };
    const decoder = new TextDecoder("utf-8");
    /**
     * @param {"out"|"err"} bufKey
     * @param {Uint8Array} bytes
     * @param {(line: string) => void} sink
     */
    const write = (bufKey, bytes, sink) => {
        bufs[bufKey].push(decoder.decode(bytes));
        flushLines(bufs[bufKey], sink);
        return bytes.length;
    };
    return {
        stdin: {
            read(_maxLen) { return new Uint8Array(0); },
        },
        stdout: {
            write(bytes) { return write("out", bytes, (line) => globalThis.console.log(line)); },
        },
        stderr: {
            write(bytes) { return write("err", bytes, (line) => globalThis.console.error(line)); },
        },
    };
}

/** @returns {BrowserImpls["filesystem"]} */
export function defaultFilesystem() {
    return {
        preopens: {
            count() { return 0; },
            name(_i) { throw new Error("browser:filesystem/preopens.name: out of range"); },
        },
        files: {
            open(_dir, _path, _flags) { throw new FsError("not-found"); },
            read(_fd, _maxLen) { throw new FsError("invalid-argument"); },
            write(_fd, _bytes) { throw new FsError("invalid-argument"); },
            close(_fd) { throw new FsError("invalid-argument"); },
            stat(_fd) { throw new FsError("invalid-argument"); },
        },
    };
}

/** @returns {BrowserImpls} */
export function defaultBrowserImpls() {
    return {
        crypto: defaultCrypto(),
        time: defaultTime(),
        console: defaultConsole(),
        process: defaultProcess(),
        stdio: defaultStdio(),
        filesystem: defaultFilesystem(),
    };
}
