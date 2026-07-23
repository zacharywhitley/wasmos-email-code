// Re-exports from the wit-js-bindgen output under each browser-wit world.
// The BrowserImpls type below is the shape the adapter runtime consumes;
// see the BrowserImplsWit alias for the strict WIT-conforming shape.

import type { BrowserCryptoRandom } from "./crypto/crypto-host";
import type { BrowserTimeMonotonic, BrowserTimeWall, Datetime } from "./time/time-host";
import type { BrowserConsoleConsole, Level as ConsoleLevel } from "./console/console-host";
import type {
    BrowserProcessArgs,
    BrowserProcessEnv,
    BrowserProcessExit,
} from "./process/process-host";
import type {
    BrowserStdioStdin,
    BrowserStdioStdout,
    BrowserStdioStderr,
    IoError,
} from "./stdio/stdio-host";
import type {
    BrowserFilesystemPreopens,
    BrowserFilesystemFiles,
    FsError,
    Kind,
    FileStat,
    Oflags,
} from "./filesystem/filesystem-host";
import type { BrowserFetchFetch } from "./fetch/fetch-host";

// Strict, WIT-conforming shape. Methods returning `result<T, E>` are
// `{tag:"ok",val:T} | {tag:"err",val:E}` here. A wasm component
// satisfying browser-wit exposes exactly this.
export interface BrowserImplsWit {
    crypto: BrowserCryptoRandom;
    time: { monotonic: BrowserTimeMonotonic; wall: BrowserTimeWall };
    console: BrowserConsoleConsole;
    process: {
        args: BrowserProcessArgs;
        env: BrowserProcessEnv;
        exit: BrowserProcessExit;
    };
    stdio: {
        stdin: BrowserStdioStdin;
        stdout: BrowserStdioStdout;
        stderr: BrowserStdioStderr;
    };
    filesystem: {
        preopens: BrowserFilesystemPreopens;
        files: BrowserFilesystemFiles;
    };
    fetch?: BrowserFetchFetch;
}

// Adapter-side shape. Methods that would return `result<T, E>` throw
// instead — idiomatic JS. See src/errors.mjs for the FsError/IoError
// classes the adapter throws + maps to host-error at the wasm
// boundary. Anyone shipping a wasm-component impl of browser-wit
// satisfies BrowserImplsWit; the adapter wraps that to BrowserImpls
// if the runtime CM path is ever wired (future work).
export interface BrowserImpls {
    crypto: {
        getRandomBytes: (len: number) => number[] | Uint8Array;
        getRandomU64: () => bigint;
    };
    time: {
        monotonic: { now: () => bigint; resolution: () => bigint };
        wall: { now: () => Datetime };
    };
    console: { write: (level: ConsoleLevel, message: string) => void };
    process: {
        args: { count: () => number; get: (index: number) => string };
        env: {
            count: () => number;
            getAt: (index: number) => [string, string];
            lookup: (name: string) => string | undefined;
        };
        exit: { exit: (status: number) => void };
    };
    stdio: {
        stdin: { read: (maxLen: number) => number[] | Uint8Array };
        stdout: { write: (bytes: Uint8Array) => number };
        stderr: { write: (bytes: Uint8Array) => number };
    };
    filesystem: {
        preopens: { count: () => number; name: (index: number) => string };
        files: {
            open: (dir: number, path: string, mode: Oflags) => number;
            read: (fd: number, maxLen: number) => number[] | Uint8Array;
            write: (fd: number, bytes: Uint8Array) => number;
            close: (fd: number) => void;
            stat: (fd: number) => FileStat;
        };
    };
    fetch?: BrowserFetchFetch;
}

export type {
    BrowserCryptoRandom,
    BrowserTimeMonotonic,
    BrowserTimeWall,
    Datetime,
    BrowserConsoleConsole,
    ConsoleLevel,
    BrowserProcessArgs,
    BrowserProcessEnv,
    BrowserProcessExit,
    BrowserStdioStdin,
    BrowserStdioStdout,
    BrowserStdioStderr,
    IoError,
    BrowserFilesystemPreopens,
    BrowserFilesystemFiles,
    FsError,
    Kind,
    FileStat,
    Oflags,
    BrowserFetchFetch,
};

// Implementer-side CM bindings — createImportBag(impls, memoryProvider)
// produces a WebAssembly.Imports bag that satisfies the wasm-side
// canonical-ABI-lowered imports of a component importing browser-wit.
// Not consumed at runtime today (the adapter binds bare-core
// wasip2_host.* extern "C" imports, not CM imports). Ready for the
// -cm crate path when wasi-p2-rs wires it.
export type {
    Impls as CryptoHostCmImpls,
    createImportBag as createCryptoHostImportBag,
} from "./crypto/crypto-host.impl";
export type {
    Impls as TimeHostCmImpls,
    createImportBag as createTimeHostImportBag,
} from "./time/time-host.impl";
export type {
    Impls as ConsoleHostCmImpls,
    createImportBag as createConsoleHostImportBag,
} from "./console/console-host.impl";
export type {
    Impls as FetchHostCmImpls,
    createImportBag as createFetchHostImportBag,
} from "./fetch/fetch-host.impl";
export type {
    Impls as ProcessHostCmImpls,
    createImportBag as createProcessHostImportBag,
} from "./process/process-host.impl";
export type {
    Impls as StdioHostCmImpls,
    createImportBag as createStdioHostImportBag,
} from "./stdio/stdio-host.impl";
export type {
    Impls as FilesystemHostCmImpls,
    createImportBag as createFilesystemHostImportBag,
} from "./filesystem/filesystem-host.impl";
