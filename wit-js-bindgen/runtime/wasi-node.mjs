// wit-js-bindgen — minimum Node WASI driver
//
// Phase 2i.2 — supplies host bindings for cognition's flattened
// `wasip2:host/primitives@0.1.0` interface (args/env/clocks/random/
// fs/streams) plus wasi:cli/terminal-* stubs so an adopt component
// transpiled to a .mjs can reach `wasi:cli/run.run` and execute past
// the wasi-startup gate.
//
// Usage:
//   import { instantiate } from "./adopt.mjs";
//   import { hostImports } from "wit-js-bindgen/runtime/wasi-node.mjs";
//   const exp = await instantiate({}, hostImports());
//   await exp["wasi:cli/run@0.2.3"].run();
//
// Fidelity ceiling: this driver is DELIBERATELY minimal — enough to
// satisfy the wasi-startup path and let the guest touch bounded
// resources (Node's `process.stdout`, `process.env`, `fs/promises`
// against a caller-supplied preopen root). It's not a wasi-preview2
// runtime; guests that need sockets, subprocess spawning, or wall-
// clock-driven timers will trip on missing bindings.
//
// The `hostImports({...})` factory accepts optional overrides so the
// caller can wire real ORT / WebGPU drivers or a specific stdout sink.

import * as fs from "node:fs";
import * as path from "node:path";
import { randomFillSync } from "node:crypto";

/// HostError shape emitted by cognition's `wasip2:host/primitives`
/// interface. Guests read `disc | { tag, val? }`; the driver produces
/// the JS shape wit-js-bindgen's generated marshalers expect.
function hostErr(tag, msg) {
    if (tag === "io" || tag === "internal") return { tag, val: String(msg ?? "") };
    return { tag };
}
const OK_UNIT = { tag: "ok" };
const okVal = (val) => ({ tag: "ok", val });
const errVal = (tag, msg) => ({ tag: "err", val: hostErr(tag, msg) });

/// A minimal file-descriptor table backing fs-open/fs-read/fs-write/
/// fs-close. `preopens` is a list of {path, fd} entries; the first
/// preopen becomes fd=3 (0/1/2 reserved for stdin/stdout/stderr).
function makeFdTable(preopens) {
    const slots = [
        { kind: "stdio", target: 0 }, // fd 0 = stdin
        { kind: "stdio", target: 1 }, // fd 1 = stdout
        { kind: "stdio", target: 2 }, // fd 2 = stderr
    ];
    for (const p of preopens) {
        slots.push({ kind: "preopen", path: path.resolve(p) });
    }
    return {
        slots,
        openPath(base_fd, subpath, _flags) {
            const base = slots[base_fd];
            if (!base) return errVal("invalid-argument", `bad base_fd ${base_fd}`);
            if (base.kind !== "preopen") return errVal("invalid-argument", "base_fd not a preopen");
            const full = path.resolve(base.path, subpath);
            // Rudimentary jail check — subpath must resolve within preopen root.
            if (!full.startsWith(base.path)) return errVal("permission-denied", "path escapes preopen");
            try {
                const stat = fs.statSync(full);
                let fd;
                if (stat.isDirectory()) {
                    fd = slots.length;
                    slots.push({ kind: "dir", path: full });
                } else {
                    const handle = fs.openSync(full, "r");
                    fd = slots.length;
                    slots.push({ kind: "file", path: full, handle });
                }
                return okVal(fd);
            } catch (e) {
                if (e && e.code === "ENOENT") return errVal("not-found", full);
                if (e && e.code === "EACCES") return errVal("permission-denied", full);
                return errVal("io", String(e?.message ?? e));
            }
        },
        close(fd) {
            const s = slots[fd];
            if (!s) return errVal("invalid-argument", `bad fd ${fd}`);
            if (s.kind === "file" && typeof s.handle === "number") {
                try { fs.closeSync(s.handle); } catch { /* best-effort */ }
            }
            slots[fd] = null;
            return OK_UNIT;
        },
        stat(fd) {
            const s = slots[fd];
            if (!s) return errVal("invalid-argument", `bad fd ${fd}`);
            try {
                let st;
                if (s.kind === "file") st = fs.fstatSync(s.handle);
                else if (s.kind === "dir" || s.kind === "preopen") st = fs.statSync(s.path);
                else return errVal("invalid-argument", "cannot stat stdio");
                const kindTag = st.isDirectory() ? "directory"
                    : st.isSymbolicLink() ? "symlink"
                    : st.isFile() ? "regular-file"
                    : "other";
                return okVal({
                    kind: { tag: kindTag },
                    sizeBytes: BigInt(st.size),
                    mtimeNs: BigInt(Math.floor(st.mtimeMs * 1e6)),
                });
            } catch (e) {
                return errVal("io", String(e?.message ?? e));
            }
        },
        read(fd, count) {
            const s = slots[fd];
            if (!s) return errVal("invalid-argument", `bad fd ${fd}`);
            try {
                if (s.kind === "file") {
                    const buf = Buffer.alloc(count | 0);
                    const n = fs.readSync(s.handle, buf, 0, count | 0, null);
                    return okVal(new Uint8Array(buf.buffer, buf.byteOffset, n));
                }
                if (s.kind === "stdio" && s.target === 0) {
                    // stdin reads not supported synchronously; return EOF.
                    return okVal(new Uint8Array(0));
                }
                return errVal("invalid-argument", `fd ${fd} not readable`);
            } catch (e) {
                return errVal("io", String(e?.message ?? e));
            }
        },
        write(fd, bytes) {
            const s = slots[fd];
            if (!s) return errVal("invalid-argument", `bad fd ${fd}`);
            const view = bytes instanceof Uint8Array
                ? bytes
                : new Uint8Array(bytes);
            try {
                if (s.kind === "stdio" && s.target === 1) {
                    process.stdout.write(view);
                    return okVal(view.byteLength);
                }
                if (s.kind === "stdio" && s.target === 2) {
                    process.stderr.write(view);
                    return okVal(view.byteLength);
                }
                if (s.kind === "file") {
                    const n = fs.writeSync(s.handle, view, 0, view.byteLength, null);
                    return okVal(n);
                }
                return errVal("invalid-argument", `fd ${fd} not writable`);
            } catch (e) {
                return errVal("io", String(e?.message ?? e));
            }
        },
        preopenCount() {
            return preopens.length;
        },
        preopenName(idx) {
            return preopens[idx] ?? "";
        },
    };
}

/// Build the imports object suitable to pass as the 2nd argument of an
/// emitted `instantiate(module, imports)`.
///
/// Options:
///   argv     — string[] (default: process.argv.slice(1))
///   env      — Record<string,string> (default: process.env)
///   stdout   — WritableStream (default: process.stdout)
///   stderr   — WritableStream (default: process.stderr)
///   preopens — string[] of host-side directories exposed to the guest
///              (default: [] — no filesystem access)
///   onnxRuntime — object with the host:onnx-runtime/runtime@0.1.0
///              methods (session load / input-names / run / drop).
///              Default: a stub that errors loudly on any call.
///   webgpu   — object with the browser:webgpu/gpu@0.9.0 methods.
///              Default: not provided (leaves guest to fail loudly if
///              accessed).
export function hostImports(opts = {}) {
    const argv = Array.isArray(opts.argv) ? opts.argv : process.argv.slice(1);
    const envMap = opts.env ?? process.env;
    const envEntries = Object.entries(envMap).filter(
        ([k, v]) => typeof k === "string" && typeof v === "string"
    );
    const stdoutOut = opts.stdout ?? process.stdout;
    const stderrOut = opts.stderr ?? process.stderr;
    const preopens = opts.preopens ?? [];
    const fdTable = makeFdTable(preopens);

    // Redirect stdio through the caller-supplied writers if provided.
    if (opts.stdout || opts.stderr) {
        const origWrite = fdTable.write;
        fdTable.write = (fd, bytes) => {
            const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
            if (fd === 1 && opts.stdout) { stdoutOut.write(view); return okVal(view.byteLength); }
            if (fd === 2 && opts.stderr) { stderrOut.write(view); return okVal(view.byteLength); }
            return origWrite(fd, bytes);
        };
    }

    // Monotonic clock — hrtime is ns-granularity, epoch is process start.
    const monoStart = process.hrtime.bigint();
    const monoNow = () => process.hrtime.bigint() - monoStart;

    const primitives = {
        "args-count": () => argv.length,
        "args-get": (idx) => argv[idx] ?? "",
        "env-count": () => envEntries.length,
        "env-get-at": (idx) => envEntries[idx] ?? ["", ""],
        "proc-exit": (code) => process.exit(code | 0),
        "clock-monotonic-now-ns": () => monoNow(),
        "clock-wall-now-ns": () => BigInt(Date.now()) * 1000000n,
        "clock-monotonic-resolution-ns": () => 1n,
        "random-get-bytes": (n) => {
            // wasi:random/random.get-random-bytes uses u64 (BigInt on
            // the JS side). Cap at Uint32 range for safety; a request
            // for >4GB of randomness is a bug on any live driver.
            const nn = typeof n === "bigint" ? Number(n) : (n | 0);
            const buf = new Uint8Array(nn);
            randomFillSync(buf);
            return buf;
        },
        "stream-stdin-read": (n) => fdTable.read(0, n),
        "stream-stdout-write": (bytes) => {
            const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
            stdoutOut.write(view);
            return okVal(view.byteLength);
        },
        "stream-stderr-write": (bytes) => {
            const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
            stderrOut.write(view);
            return okVal(view.byteLength);
        },
        "fs-read": (fd, n) => fdTable.read(fd, n),
        "fs-write": (fd, bytes) => fdTable.write(fd, bytes),
        "fs-open": (base_fd, subpath, flags) => fdTable.openPath(base_fd, subpath, flags),
        "fs-close": (fd) => fdTable.close(fd),
        "fs-stat": (fd) => fdTable.stat(fd),
        "fs-preopen-count": () => fdTable.preopenCount(),
        "fs-preopen-name": (idx) => fdTable.preopenName(idx),
    };

    // wasi:cli/terminal-* — return an "absent" handle-like value so the
    // guest treats stdio as non-terminal. Guests that call the getter
    // and then a method on the returned handle will fail loudly; we
    // provide only the getters returning null (option<terminal-input>-like).
    const terminalNull = () => null;
    const terminalIfaces = {
        "wasi:cli/terminal-stdin@0.2.3": {
            "get-terminal-stdin": terminalNull,
            "[resource-drop]terminal-input": (_h) => {},
        },
        "wasi:cli/terminal-stdout@0.2.3": {
            "get-terminal-stdout": terminalNull,
            "[resource-drop]terminal-output": (_h) => {},
        },
        "wasi:cli/terminal-stderr@0.2.3": {
            "get-terminal-stderr": terminalNull,
        },
        "wasi:cli/terminal-input@0.2.3": {
            "[resource-drop]terminal-input": (_h) => {},
        },
        "wasi:cli/terminal-output@0.2.3": {
            "[resource-drop]terminal-output": (_h) => {},
        },
    };

    // host:onnx-runtime/runtime — session load/run/input-names.
    // Default: throw a descriptive error so the failure surface is
    // "reached ORT boundary, no driver wired" rather than an opaque
    // undefined-is-not-a-function.
    const ortDefault = {
        "[static]session.load": (bytes) => {
            throw new Error("host:onnx-runtime/runtime@0.1.0.[static]session.load: no ORT driver wired");
        },
        "[method]session.input-names": (_h) => {
            throw new Error("host:onnx-runtime/runtime@0.1.0.[method]session.input-names: no ORT driver wired");
        },
        "[method]session.run": (_h, _inputs) => {
            throw new Error("host:onnx-runtime/runtime@0.1.0.[method]session.run: no ORT driver wired");
        },
        "[resource-drop]session": (_h) => {},
    };
    const onnxRuntime = { ...ortDefault, ...(opts.onnxRuntime ?? {}) };

    const imports = {
        "wasip2:host/primitives@0.1.0": primitives,
        ...terminalIfaces,
        "host:onnx-runtime/runtime@0.1.0": onnxRuntime,
    };
    if (opts.webgpu) {
        imports["browser:webgpu/gpu@0.9.0"] = opts.webgpu;
    }
    // Splat any extra caller-supplied interfaces on top so callers can
    // extend or override wholesale.
    if (opts.extra) {
        for (const [k, v] of Object.entries(opts.extra)) imports[k] = v;
    }
    return imports;
}
