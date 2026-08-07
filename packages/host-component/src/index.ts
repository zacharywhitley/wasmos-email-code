// Barrel export for `@wasmos/host-component`. Subpath exports
// (`./manifest`, `./adapter`, `./loader`, `./registry`) are still
// preferred for consumers that want to import a single symbol
// without pulling the whole surface — the barrel exists so a
// caller consuming multiple modules writes one import statement.

export type {
  ComponentImplementation,
  RemoteTransport,
  WasmosExtensionManifest,
} from "./types.js";

export {
  parseManifest,
  ManifestError,
  WASMOS_EXTENSION_MANIFEST_SCHEMA,
} from "./manifest.js";

export {
  createHostAdapter,
  AdapterError,
  registerWorldDescriptor,
  getWorldDescriptor,
  type FunctionSlot,
  type HostAdapter,
  type WorldDescriptor,
} from "./adapter.js";

export {
  fetchManifest,
  loadHostComponent,
  UnsupportedIsolationError,
  type HostComponent,
} from "./loader.js";

export {
  HostComponentRegistry,
  DuplicateRegistrationError,
  type RegistryHandle,
} from "./registry.js";
