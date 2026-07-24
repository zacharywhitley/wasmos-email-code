export { createCoreEngineShim } from "./shim.mjs";
export { createPrimitives, KNOWN_HOST_IMPORTS } from "./primitives.mjs";
export { makeHandleTable } from "./handle-tables.mjs";
export { defaultCapabilities } from "./capabilities.mjs";
export {
    HostProvider,
    createProviderRegistry,
    defaultEmbedderCallbacks,
} from "./host-providers.mjs";
export * as errors from "./errors.mjs";
