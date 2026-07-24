//! Guest-dispatch callback protocol — STUB.
//!
//! The full protocol lets a CM adapter register a callback that the host
//! calls when a function-import binding fires: the host serializes args
//! into a caller-provided arena in guest memory, calls the export
//! `(callback-id: u64, arg-ptr: u32, arg-len: u32) -> (result-ptr: u32)`,
//! reads results back. This requires:
//!   1. Wiring an owning reference to the dispatcher's core-instance
//!      (`resource instance`) into the `guest-dispatch` resource.
//!   2. Locating and typing the `dispatch` export by name.
//!   3. Implementing the arg/result arena ABI which is currently
//!      spec-in-flight in wasmcm-runtime-guest.
//!
//! For this iteration, `guest-dispatch::constructor` succeeds (stores
//! the dispatcher-instance handle + export-name for later use) but
//! anything that would actually invoke the callback returns
//! `error::unsupported-feature`. That is enough for adapter-wasm-cm
//! to compose against the interface at the WIT level while we finish
//! wiring; the codepath will only trip once a caller actually supplies
//! a function-import binding.
