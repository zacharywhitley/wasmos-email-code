//! Shared native implementations of the ADR-0004 Layer-1 primitives
//! `host:onnx-runtime/runtime@0.1.0` and `host:tvm-runtime/runtime@0.1.0`,
//! for the wasmtime 47.0.2 (`-wasmos-linked`) family of embedders.
//!
//! ## Design
//!
//! Consumer crates (three today: `inflect-component-wasmos-linked`,
//! `detect-component-wasmos-linked`, `embed-component-wasmos-linked`)
//! target different WIT worlds (`inflect-composed`, `detect-composed`,
//! `embedder-composed`, plus the TVM sibling `inflect-composed-tvm`),
//! but each of those worlds carries the same
//! `import host:onnx-runtime/runtime@0.1.0` (and, for the TVM sibling,
//! `host:tvm-runtime/runtime@0.1.0`). Every consumer used to hand-roll
//! ~250 LOC of the same `bindgen! + Host + HostSession + tensor
//! conversion + add_to_linker` slab; this crate is that slab, once.
//!
//! ## Wiring
//!
//! Two bindgen! invocations live inside the crate — one per Layer-1
//! primitive — each in `interfaces:` mode so we get just the interface
//! traits + `add_to_linker` fn without a world-type wrapper. Trait impls
//! target [`wasmtime::component::ResourceTable`] directly, so any
//! consumer that owns a `ResourceTable` can satisfy the primitive by
//! handing us a `&mut ResourceTable` getter — no wrapper struct
//! required.
//!
//! Consumer crates keep their own bindgen! for their world, using
//! `with:` to substitute this crate's interface module in place of a
//! freshly-generated copy. Concretely:
//!
//! ```ignore
//! wasmtime::component::bindgen!({
//!     path: "../../wit",
//!     world: "inflect-composed",
//!     with: {
//!         "host:onnx-runtime/runtime":
//!             wasmos_host_primitives::onnx::runtime,
//!     },
//!     imports: { default: trappable },
//!     exports: { default: async },
//! });
//! ```
//!
//! With that substitution, the world type still exists (bindgen still
//! produces `InflectComposed::instantiate`) and its exports are still
//! generated — but the imported `host:onnx-runtime` interface is our
//! copy, so calling this crate's [`add_onnx_runtime_to_linker`]
//! satisfies the world's only non-wasi import.
//!
//! ## Version-pin history
//!
//! A sibling crate `wasmos-host-primitives-w34` used to carry the same
//! shape against wasmtime 34 for `inflect-component-wasmos-host` (on
//! the M5 wasmtime pin). Both were retired in the Q3 dep-discipline
//! revisit; this crate now stands alone on the wasmtime bindgen path.
//! The version-pin split was forced by wasmtime major incompatibility
//! (distinct `Linker<T>` types across majors, cargo can't resolve two
//! majors in a single build) — a constraint that no longer bites now
//! that only the wasmtime 48 side remains.

pub mod onnx;
pub mod tvm;

pub use onnx::{add_onnx_runtime_to_linker, OrtSession};
pub use tvm::{TvmHostSession, TvmRuntimeHost, INTERFACE_NAME as TVM_RUNTIME_IFACE};
