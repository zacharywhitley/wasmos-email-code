// @wasmos/rich-text-doc-loro — barrel.
//
// Browser-side Loro-backed provider of the wasmos:rich-text-doc WIT
// interface. Wraps loro-crdt (Loro's official JS wasm binding — the
// same Loro library the wasmos-crdt Rust registry's default provider
// wraps) as a satisfies-the-same-contract RichTextDocStore.
//
// See ./loro-store.ts for the design commentary + implementation
// notes.

export {
    LORO_SNAPSHOT_MAGIC,
    LORO_UPDATE_MAGIC,
    createLoroCrdtDocumentStore,
    detectPayloadKind,
} from "./loro-store.js";
export type {
    BroadcastChannelLike,
    LoroCrdtDocumentStore,
    LoroCrdtDocumentStoreOptions,
    LoroDocument,
    LoroPresenceEntry,
    LoroPresenceMirror,
    PayloadKind,
} from "./loro-store.js";
export {
    PEER_COLOR_COUNT,
    PEER_COLOR_PALETTE,
    createLoroEphemeralPresence,
    createLoroEphemeralPresenceSync,
    peerColor,
} from "./ephemeral.js";
export type {
    EphemeralPosition,
    EphemeralPresence,
    LoroEphemeralPresenceHandle,
    LoroEphemeralPresenceOptions,
} from "./ephemeral.js";
