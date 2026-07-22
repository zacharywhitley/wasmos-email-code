export { createShim, ExitTrap, HOST_MODULE, KNOWN_PRIMITIVES } from "./shim.mjs";
export {
    HostError,
    FsError,
    IoError,
    fsErrorToHostError,
    ioErrorToHostError,
    errFromException,
    bitsToOpenFlags,
} from "./errors.mjs";
export { createDescriptorTable } from "./descriptor-table.mjs";
export {
    defaultCrypto,
    defaultTime,
    defaultConsole,
    defaultProcess,
    defaultStdio,
    defaultFilesystem,
    defaultBrowserImpls,
} from "./default-impls.mjs";
