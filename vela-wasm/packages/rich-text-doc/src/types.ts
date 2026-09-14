// Re-export the WIT-derived type surface from @wasmos/protocol/rich-text-doc
// so downstream code depends on `@wasmos/rich-text-doc` for both the
// runtime AND the types, without a second @wasmos/protocol import.
//
// Every type here is a proper wire-type mirror of the WIT records in
// wit/deps/wasmos-rich-text-doc/rich-text-doc.wit. When a wasm-hosted
// provider lands (a componentised backend that satisfies the
// rich-text-doc-implementer world), the same types flow through both
// paths.

export type {
  DocError,
  DocumentId,
  DocumentMetadata,
  Patch,
  SerializedState,
  Version,
  WasmosRichTextDocRichTextDoc,
} from "@wasmos/protocol/rich-text-doc";
