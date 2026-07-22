export { createShim, ExitTrap, HOST_MODULE, KNOWN_PRIMITIVES } from "./shim.mjs";
export { HostError } from "./errors.mjs";
export { createDescriptorTable } from "./descriptor-table.mjs";
export {
    defaultCrypto,
    defaultTime,
    defaultConsole,
    defaultProcess,
    defaultFs,
} from "./default-impls.mjs";
