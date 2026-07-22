export function defaultCrypto() {
    return {
        getRandomBytes(len) {
            const out = new Uint8Array(len);
            if (len > 0) globalThis.crypto.getRandomValues(out);
            return out;
        },
    };
}

export function defaultTime() {
    return {
        monotonicNowNs() {
            return BigInt(Math.round(globalThis.performance.now() * 1e6));
        },
        wallNowNs() {
            return BigInt(Date.now()) * 1_000_000n;
        },
        monotonicResolutionNs() {
            return 1_000n;
        },
    };
}

export function defaultConsole() {
    const out = [];
    const err = [];
    const drain = (buf, sink) => {
        if (buf.length === 0) return;
        sink(buf.join(""));
        buf.length = 0;
    };
    const push = (buf, bytes) => {
        const s = new TextDecoder("utf-8").decode(bytes);
        buf.push(s);
        let idx = buf.length - 1;
        while ((idx = buf[idx].indexOf("\n")) >= 0) {
            const joined = buf.join("");
            const nl = joined.indexOf("\n");
            const line = joined.slice(0, nl);
            const rest = joined.slice(nl + 1);
            buf.length = 0;
            if (rest.length > 0) buf.push(rest);
            return line;
        }
        return null;
    };
    return {
        writeStdout(bytes) {
            const line = push(out, bytes);
            if (line !== null) globalThis.console.log(line);
            return bytes.length;
        },
        writeStderr(bytes) {
            const line = push(err, bytes);
            if (line !== null) globalThis.console.error(line);
            return bytes.length;
        },
        flush() {
            drain(out, (s) => globalThis.console.log(s));
            drain(err, (s) => globalThis.console.error(s));
        },
    };
}

export function defaultProcess() {
    return {
        args: [],
        env: Object.create(null),
        stdinRead: (_maxLen) => new Uint8Array(0),
        exit: (_status) => {},
        preopens: [],
    };
}

export function defaultFs() {
    return {
        open(_dir, _path, _flags) {
            return { err: -1 };
        },
        read(_fd, _maxLen) {
            return { err: -3 };
        },
        write(_fd, _bytes) {
            return { err: -3 };
        },
        close(_fd) {
            return { err: -3 };
        },
        stat(_fd) {
            return { err: -3 };
        },
    };
}
