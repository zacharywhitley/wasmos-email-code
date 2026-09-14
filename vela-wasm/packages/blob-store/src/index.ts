// @wasmos/blob-store — JS runtime for the wasmos:blob-store WIT
// interface (`wasmos:blob-store@0.1.0/blob-store`).
//
// Barrel re-exports the public surface. The types re-export lives
// alongside the runtime so a caller can `import { BlobStore,
// createInMemoryBlobStore, BlobMetadata } from "@wasmos/blob-store"`
// without a second `@wasmos/protocol/blob-store` import.

export {
  createInMemoryBlobStore,
  MAX_KEY_BYTES,
  toError,
} from "./blob-store.js";
export type {
  BlobStore,
  InMemoryBlobStoreOptions,
} from "./blob-store.js";
export type {
  BlobMetadata,
  BlobStoreError,
  Key,
  PutRequest,
  WasmosBlobStoreBlobStore,
} from "./types.js";
