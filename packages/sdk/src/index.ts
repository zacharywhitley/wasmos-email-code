// @wasmos/sdk — browser bootstrap + host bridge for wasmos:ui.
//
// Boots wasm-cm's runtime-guest in-page, loads wasmos:ui components,
// exposes typed handles to mounted view sessions. Framework-neutral;
// @wasmos/elena consumes this to power its custom-element mixin.

export type {
  ResumeViewRequest,
  WasmOSHandle,
  WasmOSInitOptions,
} from "./handle.js";
export { init, shared } from "./handle.js";

export type { CancelOptions, ViewConnection } from "./connection.js";

export { WasmOSError } from "./errors.js";

// D-004 (Reactive integration): framework-neutral Projection<T>
// primitive. Adapters (@wasmos/react, @wasmos/elena, future
// @wasmos/vue, @wasmos/svelte) wrap this into their own reactive
// idiom; they don't reimplement the stream-to-state transform.
export { createProjection } from "./projection.js";
export type { Projection } from "./projection.js";

// D-006 cross-tab clause (Phase-1 stand-in): bridge two tabs' local
// capsules by broadcasting user commands via an SSE relay. See
// `cross-tab.ts` for the rationale — long-term this goes away when
// the capsule lives out-of-tab.
export { bridgeSessionAcrossTabs } from "./cross-tab.js";
export type {
  CrossTabBridge,
  CrossTabBridgeOptions,
} from "./cross-tab.js";

// PLAN.md §14.1 — the CapsuleTransport interface behind
// `WasmOSHandle`. Callers plug in `SharedWorkerTransport` (or a
// remote-capsule transport) via `init({ transport })` when they
// want the wire behind mountView to leave the tab. The default
// `InPageTransport` ships in this module too so tests and
// integrations that need to build a handle from an explicit
// transport can do so without touching internals.
export { InPageTransport } from "./transport.js";
export type {
  CapsuleTransport,
  InPageTransportOptions,
} from "./transport.js";

// SharedWorker capsule transport (PLAN.md §14.1 host). Runs the
// runtime-guest OUT of tab — every browser tab pointing at the same
// host script URL shares ONE capsule, closing D-006's cross-tab
// clause structurally. The paired host installer lives at
// `@wasmos/sdk/shared-worker-host` (import ONLY inside the
// SharedWorker's own script).
export { SharedWorkerTransport } from "./shared-worker-transport.js";
export type {
  SharedWorkerTransportOptions,
} from "./shared-worker-transport.js";

// Low-level surface for non-reactive-view WIT interfaces. Example:
// `bootAndLoad({ ..., interfaceName: "wasmos:terminal/terminal@0.1.0" })`
// returns a LiveInstance the caller drives via callTopLevel /
// callMethod / streamRead / streamIsClosed with hand-authored value
// frames. This is what an "SDK for any WIT interface" looks like
// pre-D-003-typed-clients — for now it's a raw pipe.
export { bootAndLoad, classifyExport, LiveInstance } from "./instantiate.js";
export type {
  CallExportOptions,
  ComponentFetcher,
  PreemptClass,
} from "./instantiate.js";

// Value-frame codec primitives — required to build/read frames
// against arbitrary WIT interfaces via the raw LiveInstance path.
export {
  decodeFrame,
  encodeFrame,
  TAG_STREAM,
  TAG_FUTURE,
  TAG_OWN,
  TAG_BORROW,
} from "@wasmos/codec";
export type { ComponentValue } from "@wasmos/codec";

// D-008: ResumeDescriptor types + validator for the SSR/hydrate wire.
export {
  ENVELOPE_CURRENT,
  isResumeDescriptor,
  readResumeDescriptorFromDocument,
} from "@wasmos/protocol";
export type {
  CapsuleAddress,
  NodeIdEntry,
  ResumeDescriptor,
  ResumeDescriptorParameter,
  ViewDescriptor,
} from "@wasmos/protocol";

// Re-export the WIT wire types so callers get one import for both
// the transport handle and the shapes they'll build/consume.
export type {
  Attribute,
  CommandAcceptedResult,
  CommandRejectedResult,
  CommandResult,
  ElementNode,
  LeafValue,
  MountRequest,
  PatchGapInfo,
  PatchOperation,
  PatchSet,
  PayloadField,
  PropertyValue,
  Subtree,
  TextNode,
  UiCommand,
  Version,
  ViewError,
  ViewId,
  ViewMetadata,
  ViewNode,
  ViewParameter,
  ViewSnapshot,
  NodeId,
} from "@wasmos/protocol";
