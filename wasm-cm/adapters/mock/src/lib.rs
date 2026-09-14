//! Mock core engine (plan §21).
//!
//! Implements [`wasmcm_host_api::HostEngine`] in pure Rust with no
//! underlying Wasm runtime. Sufficient to exercise:
//!
//! - instantiation planning
//! - import resolution
//! - export lookup
//! - calls
//! - resource lifetime
//! - memory reads / writes
//! - canonical ABI operations (via [`dispatcher`])
//! - failure propagation
//!
//! Not a Wasm engine. "Modules" are hand-authored
//! [`ModuleDescriptor`] values whose "compilation" is a no-op lookup
//! keyed off the byte contents supplied to
//! [`MockEngine::register_module`]. Function bodies are Rust closures.
//!
//! # Quickstart
//!
//! ```
//! use wasmcm_adapter_mock::{MockEngine, ModuleDescriptor};
//! use wasmcm_host_api::{HostEngine, Value};
//! use wasmcm_host_api::value::{FuncType, ValType};
//!
//! let engine = MockEngine::new();
//! let descriptor = ModuleDescriptor::builder()
//!     .export_func(
//!         "add",
//!         FuncType {
//!             params: vec![ValType::I32, ValType::I32],
//!             results: vec![ValType::I32],
//!         },
//!         |_ctx, args| {
//!             let Value::I32(a) = args[0] else { unreachable!() };
//!             let Value::I32(b) = args[1] else { unreachable!() };
//!             Ok(vec![Value::I32(a + b)])
//!         },
//!     )
//!     .build();
//!
//! engine.register_module(b"add.wasm".to_vec(), descriptor);
//! let module = engine.compile(b"add.wasm").unwrap();
//! let inst = engine.instantiate(module, &[]).unwrap();
//! let f = engine.instance_export_func(inst, "add").unwrap().unwrap();
//! let out = engine.call(f, &[Value::I32(2), Value::I32(3)]).unwrap();
//! assert_eq!(out, vec![Value::I32(5)]);
//! ```
//!
//! # Why `std`, not `no_std`
//!
//! The mock is a test substrate: it needs [`std::sync::Mutex`] to
//! implement [`wasmcm_host_api::HostEngine`]'s `&self` methods with thread-safe
//! interior mutability, plus [`std::collections::HashMap`] for the
//! module / callback registries. Both are `std`-only in the crate
//! ecosystem this workspace targets. A `no_std` variant would need
//! an extra dep (`hashbrown`, `spin`) for zero user-visible benefit
//! — mocks always run on a full host.

pub mod dispatcher;
pub mod engine;
pub mod instance;
pub mod module;
pub mod storage;

pub use engine::{CallbackFn, DispatcherFn, MockCallCtx, MockEngine};
pub use instance::{FuncEntry, ResolvedImport};
pub use module::{
    ExportDecl, ExportSpec, MockFnBody, MockFunc, ModuleDescriptor, ModuleDescriptorBuilder,
};
pub use storage::{default_value, GlobalStore, MemoryStore, TableStore, PAGE_SIZE};
