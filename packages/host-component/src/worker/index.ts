// D-019 Phase-2 worker-harness barrel export.
//
// Public surface for consumers that want a single import statement
// to reach every worker-side symbol. Subpath imports
// (`./envelope`, `./dispatcher`, `./proxy`, `./bootstrap`) remain
// the preferred style for callers that only need one — the barrel
// exists so a Node example wiring a factory + a browser bootstrap
// script don't need three separate import lines.

export {
  BOOTSTRAP_KIND,
  ERROR_KIND,
  HANDSHAKE_KIND,
  INVOKE_KIND,
  OK_KIND,
  isWorkerBootstrap,
  isWorkerHandshake,
  isWorkerRequest,
  isWorkerResponse,
  type WorkerBootstrap,
  type WorkerHandshake,
  type WorkerRequest,
  type WorkerResponse,
} from "./envelope.js";

export {
  runWorkerDispatcher,
  type DispatcherHandle,
  type DispatcherOptions,
  type WorkerSelfLike,
} from "./dispatcher.js";

export { installBootstrap } from "./bootstrap.js";

export {
  createWorkerProxy,
  WorkerAdapterError,
  type CreateWorkerProxyOptions,
  type WorkerLike,
  type WorkerProxy,
} from "./proxy.js";
