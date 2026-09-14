// @wasmos/rich-text-doc — JS runtime for the wasmos:rich-text-doc
// WIT interface (`wasmos:rich-text-doc@0.1.0/rich-text-doc`).
//
// Barrel re-exports the public surface. The types re-export lives
// alongside the runtime so a caller can `import { RichTextDocStore,
// createInMemoryDocumentStore, DocumentMetadata } from
// "@wasmos/rich-text-doc"` without a second `@wasmos/protocol/rich-text-doc`
// import.

export {
  createInMemoryDocumentStore,
  MAX_TITLE_BYTES,
  subscribeWithCallbacks,
  toError,
} from "./rich-text-doc.js";
export type {
  Document,
  InMemoryDocumentStoreOptions,
  RichTextDocStore,
  SubscribeCallbacks,
  Subscription,
} from "./rich-text-doc.js";
export type {
  DocError,
  DocumentId,
  DocumentMetadata,
  Patch,
  SerializedState,
  Version,
  WasmosRichTextDocRichTextDoc,
} from "./types.js";
