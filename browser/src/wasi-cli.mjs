// wasi:cli/* stubs — the wstd runtime imports the whole cli family
// even though a Wasm HTTP server never actually reads stdin, writes to
// stdout, or exits the process. We satisfy every method with the
// smallest possible behavior so linking succeeds:
//
//   environment.get-environment  → []
//   exit.exit(status)            → throw (wstd only calls this on a panic)
//   stdout / stderr              → OutputStream that discards writes
//   stdin                        → InputStream that reports EOF immediately
//   terminal-*                   → None (no attached TTY)
//
// The stdout/stderr sinks share the always-ready Pollable from
// wasi-io.mjs so wstd never actually blocks on a write.

import { Pollable } from "./wasi-io.mjs";

// A stdout/stderr sink — the guest calls checkWrite / write /
// blockingFlush / subscribe and we silently drop the bytes.
class CliSinkStream {
  checkWrite() {
    return { tag: "ok", val: 65536n };
  }
  write(_bytes) {
    return { tag: "ok" };
  }
  blockingFlush() {
    return { tag: "ok" };
  }
  subscribe() {
    return new Pollable();
  }
  splice(_src, _len) {
    return { tag: "ok", val: 0n };
  }
}

// A stdin source — always returns "closed" (EOF).
class CliEofStream {
  read(_len) {
    return { tag: "err", val: { tag: "closed" } };
  }
  subscribe() {
    return new Pollable();
  }
}

// Reuse the same sink/stream instances across calls — no state, so
// there's no reason to allocate a new object per call. The generated
// bindings insert them into their handle tables; the resource-drop
// handlers then remove the handle without disturbing the shared
// instance.

const STDOUT = new CliSinkStream();
const STDERR = new CliSinkStream();
const STDIN = new CliEofStream();

export const environment = {
  "get-environment": () => [],
};

export const exit = {
  exit: (status) => {
    // status is a `result<_, _>`; { tag: "err" } means abnormal.
    // We surface it as an exception so a Rust panic doesn't get
    // swallowed silently.
    const kind = status?.tag === "err" ? "err" : "ok";
    throw new Error(`wasi:cli/exit invoked (${kind})`);
  },
};

export const stdout = {
  "get-stdout": () => STDOUT,
};

export const stderr = {
  "get-stderr": () => STDERR,
};

export const stdin = {
  "get-stdin": () => STDIN,
};

export const terminalInput = {
  // Resource type with no methods — just needs to exist so the
  // resource-drop handler in the bindings resolves.
};

export const terminalOutput = {};

export const terminalStdin = {
  "get-terminal-stdin": () => undefined,
};

export const terminalStdout = {
  "get-terminal-stdout": () => undefined,
};

export const terminalStderr = {
  "get-terminal-stderr": () => undefined,
};
