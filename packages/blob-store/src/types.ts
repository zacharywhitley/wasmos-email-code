// Re-export the WIT-derived type surface from @wasmos/protocol/blob-store
// so downstream code depends on `@wasmos/blob-store` for both the
// runtime AND the types, without a second @wasmos/protocol import.
//
// Every type here is a proper wire-type mirror of the WIT records in
// wit/deps/wasmos-blob-store/blob-store.wit. When a wasm-hosted
// provider lands (a componentised backend that satisfies the
// blob-store-implementer world), the same types flow through both
// paths.

export type {
  BlobMetadata,
  BlobStoreError,
  Key,
  PutRequest,
  WasmosBlobStoreBlobStore,
} from "@wasmos/protocol/blob-store";
