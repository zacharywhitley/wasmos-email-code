// @wasmos/browser — browser bootstrap + host bridge for wasmos:ui.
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

export type { ViewConnection } from "./connection.js";

export { WasmOSError } from "./errors.js";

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
