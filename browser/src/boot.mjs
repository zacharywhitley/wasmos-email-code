// Boot the `wasmos-app-axum.wasm` component in a JS host.
//
// Loads bindings-axum/root.mjs (generated via
// `wit-js-bindgen --auto-alias-wasi`) and satisfies the twenty-odd
// WASI 0.2.12 interfaces the axum guest imports. Every I/O sink is
// in-memory and every Pollable reports ready synchronously, so wstd's
// async runtime unwinds a request in a single JS turn.
//
// See ../modules-axum/main.wasm for the primary core module (also
// unbundled from the same component via `wasm-tools component
// unbundle`).

import { instantiate } from "../bindings-axum/root.mjs";

import {
  Fields,
  IncomingBody,
  IncomingRequest,
  IoError,
  OutgoingBody,
  OutgoingResponse,
  ResponseOutparam,
} from "./wasi-http.mjs";
import { Pollable, Poll } from "./wasi-io.mjs";
import {
  environment,
  exit,
  stdout,
  stderr,
  stdin,
  terminalStdin,
  terminalStdout,
  terminalStderr,
} from "./wasi-cli.mjs";
import { monotonicClock } from "./wasi-clocks.mjs";
import { insecureSeed } from "./wasi-random.mjs";

// The interfaces below match what `wasm-tools component wit` prints
// for wasmos-app-axum.wasm: everything is at the WIT-declared version
// (0.2.12). The `--auto-alias-wasi` flag emits `_wasmImports[..0.2.N]
// ??= _wasmImports[..0.2.12]` clones for the older core-module
// imports, so a single implementation per interface covers every
// caller.
function buildHostImports() {
  return {
    // ---- wasi:http ------------------------------------------------
    "wasi:http/types@0.2.12": {
      Fields,
      IncomingRequest,
      IncomingBody,
      OutgoingResponse,
      OutgoingBody,
      ResponseOutparam,
    },

    // ---- wasi:io --------------------------------------------------
    "wasi:io/poll@0.2.12": {
      Pollable,
      poll: Poll.poll,
    },
    "wasi:io/error@0.2.12": {
      Error: IoError,
    },
    // wasi:io/streams is entirely method-driven — every method call is
    // dispatched through the host resource table maintained by the
    // bindings, so no top-level entry is required here.

    // ---- wasi:clocks ---------------------------------------------
    "wasi:clocks/monotonic-clock@0.2.12": monotonicClock,

    // ---- wasi:random ---------------------------------------------
    "wasi:random/insecure-seed@0.2.12": insecureSeed,

    // ---- wasi:cli ------------------------------------------------
    "wasi:cli/environment@0.2.12": environment,
    "wasi:cli/exit@0.2.12": exit,
    "wasi:cli/stdout@0.2.12": stdout,
    "wasi:cli/stderr@0.2.12": stderr,
    "wasi:cli/stdin@0.2.12": stdin,
    "wasi:cli/terminal-input@0.2.12": {},
    "wasi:cli/terminal-output@0.2.12": {},
    "wasi:cli/terminal-stdin@0.2.12": terminalStdin,
    "wasi:cli/terminal-stdout@0.2.12": terminalStdout,
    "wasi:cli/terminal-stderr@0.2.12": terminalStderr,
  };
}

/**
 * Load and instantiate the axum component.
 * @param {Uint8Array | WebAssembly.Module} moduleOrBytes
 * @returns {Promise<{ handle(req: IncomingRequest, out: ResponseOutparam): void }>}
 */
export async function boot(moduleOrBytes) {
  const module =
    moduleOrBytes instanceof WebAssembly.Module
      ? moduleOrBytes
      : await WebAssembly.compile(moduleOrBytes);

  // The axum component is a native wasip2 build — no
  // `wasi_snapshot_preview1` linkage — so we don't need the
  // `extraImports` stub table the M1 http-core path used.
  const exports = await instantiate(module, buildHostImports());

  const handle = exports["wasi:http/incoming-handler@0.2.12"].handle;

  return {
    handle(req, out) {
      handle(req, out);
    },
    // Kept so consumers with a hot-reload cycle can peek at the raw
    // exports if they need to.
    _exports: exports,
  };
}
