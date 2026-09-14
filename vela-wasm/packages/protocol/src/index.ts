// Consumer-role bindings — JS calls a wasm module that exports the
// browser-ui world. Consumed by @wasmos/sdk.
export * from "./generated/browser-ui.mjs";

// D-008: ResumeDescriptor — the JSON envelope the SSR server emits
// and the browser hydrator consumes. Wire shape is defined here in
// TS and mirrored 1:1 in `crates/wasmos-ui-ssr/src/descriptor.rs`.
export {
    ENVELOPE_CURRENT,
    canonicalizeSnapshot,
    hashSnapshot,
    isResumeDescriptor,
    readResumeDescriptorFromDocument,
} from "./resume.js";
export type {
    CapsuleAddress,
    NodeIdEntry,
    ResumeDescriptor,
    ResumeDescriptorParameter,
    ViewDescriptor,
} from "./resume.js";
