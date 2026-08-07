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
  WorkerBootstrapTimeoutError,
  type HostComponent,
  type LoadHostComponentOptions,
} from "./loader.js";

export {
  HostComponentRegistry,
  DuplicateRegistrationError,
  type RegistryHandle,
} from "./registry.js";

export {
  BOOTSTRAP_KIND,
  ERROR_KIND,
  HANDSHAKE_KIND,
  INVOKE_KIND,
  OK_KIND,
  createWorkerProxy,
  installBootstrap,
  isWorkerBootstrap,
  isWorkerHandshake,
  isWorkerRequest,
  isWorkerResponse,
  runWorkerDispatcher,
  WorkerAdapterError,
  type CreateWorkerProxyOptions,
  type DispatcherHandle,
  type DispatcherOptions,
  type WorkerBootstrap,
  type WorkerHandshake,
  type WorkerLike,
  type WorkerProxy,
  type WorkerRequest,
  type WorkerResponse,
  type WorkerSelfLike,
} from "./worker/index.js";
