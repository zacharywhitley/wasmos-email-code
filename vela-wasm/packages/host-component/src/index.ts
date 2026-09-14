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
  DEFAULT_PORTABLE_TYPEDEF_ONLY_INTERFACES,
  DEFAULT_PORTABLE_WASI_INTERFACES,
  PortableWasmBootError,
  UnsupportedIsolationError,
  WorkerBootstrapTimeoutError,
  type HostComponent,
  type LoadHostComponentOptions,
  type PortableWasmBindingsModule,
  type PortableWasmDriver,
  type PortableWasmLoadOptions,
} from "./loader.js";

export {
  HostComponentRegistry,
  DuplicateRegistrationError,
  type RegistryHandle,
} from "./registry.js";

export {
  createJspiAdapter,
  isJspiAdapter,
  jspiAvailable,
  JspiUnavailableError,
  type JspiAdapter,
} from "./jspi/index.js";

export {
  BOOTSTRAP_KIND,
  ERROR_KIND,
  ERROR_PARENT_KIND,
  HANDSHAKE_KIND,
  INVOKE_KIND,
  INVOKE_PARENT_KIND,
  OK_KIND,
  OK_PARENT_KIND,
  createWorkerProxy,
  getWorkerCapabilities,
  installBootstrap,
  isWorkerBootstrap,
  isWorkerHandshake,
  isWorkerRequest,
  isWorkerResponse,
  isWorkerReverseRequest,
  isWorkerReverseResponse,
  runWorkerDispatcher,
  WorkerAdapterError,
  type CreateWorkerProxyOptions,
  type DispatcherHandle,
  type DispatcherOptions,
  type WorkerBootstrap,
  type WorkerCapabilityContext,
  type WorkerCapabilityDescriptor,
  type WorkerHandshake,
  type WorkerLike,
  type WorkerProxy,
  type WorkerRequest,
  type WorkerResponse,
  type WorkerReverseRequest,
  type WorkerReverseResponse,
  type WorkerSelfLike,
} from "./worker/index.js";
