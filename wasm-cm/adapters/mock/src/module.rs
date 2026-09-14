//! Hand-authored building blocks for mock modules.
//!
//! Real engines compile Wasm bytes into a compiled module; the mock
//! substitutes a [`ModuleDescriptor`] — a hand-authored data structure
//! that names the module's imports and exports, and (for function
//! exports) supplies a Rust closure as the body.
//!
//! Tests register descriptors via
//! [`crate::MockEngine::register_module`] before calling
//! [`wasmcm_host_api::HostEngine::compile`]. Compilation is a lookup;
//! the mock never inspects the bytes themselves.

use std::fmt;
use std::sync::Arc;

use wasmcm_host_api::error::TrapCode;
use wasmcm_host_api::value::{
    ExternalType, FuncType, GlobalType, ImportKey, MemoryType, TableType, Value,
};

use crate::engine::MockCallCtx;

/// Signature of a mock function body.
///
/// The body receives a [`MockCallCtx`] granting access back to the
/// owning engine + instance handles (so it can look up other exports
/// / call imports / touch memory) and the argument list. It returns
/// results or a canonical [`TrapCode`].
pub type MockFnBody =
    Arc<dyn Fn(&MockCallCtx<'_>, &[Value]) -> Result<Vec<Value>, TrapCode> + Send + Sync + 'static>;

/// A single hand-authored function definition.
#[derive(Clone)]
pub struct MockFunc {
    /// The advertised signature.
    pub ty: FuncType,
    /// The Rust closure that runs when the function is called.
    pub body: MockFnBody,
}

impl fmt::Debug for MockFunc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockFunc")
            .field("ty", &self.ty)
            .field("body", &"<closure>")
            .finish()
    }
}

/// Specification of one exported item.
#[derive(Clone, Debug)]
pub enum ExportSpec {
    /// A function with a Rust body.
    Func(MockFunc),
    /// A linear memory. The mock allocates `ty.min_pages` zeroed pages.
    Memory(MemoryType),
    /// A table pre-filled with `init` up to `ty.min` slots.
    Table {
        /// Declared table type.
        ty: TableType,
        /// Initial value written to every slot up to `ty.min`.
        init: Value,
    },
    /// A global with initial value.
    Global {
        /// Declared global type.
        ty: GlobalType,
        /// Initial value.
        init: Value,
    },
}

impl ExportSpec {
    /// Project this spec into the WIT `external-type` variant the host
    /// API exposes.
    #[must_use]
    pub fn external_type(&self) -> ExternalType {
        match self {
            Self::Func(f) => ExternalType::Func(f.ty.clone()),
            Self::Memory(ty) => ExternalType::Memory(*ty),
            Self::Table { ty, .. } => ExternalType::Table(*ty),
            Self::Global { ty, .. } => ExternalType::Global(*ty),
        }
    }
}

/// One (name, spec) export entry.
#[derive(Clone, Debug)]
pub struct ExportDecl {
    /// Export name as it would appear in the Wasm module.
    pub name: String,
    /// What the export refers to.
    pub spec: ExportSpec,
}

/// Everything the mock needs to instantiate a "module".
///
/// Constructed either directly or through the builder API on
/// [`ModuleDescriptor::builder`].
#[derive(Clone, Debug, Default)]
pub struct ModuleDescriptor {
    /// Declared imports, in decoded order.
    pub imports: Vec<(ImportKey, ExternalType)>,
    /// Declared exports, in decoded order. The mock preserves order
    /// so tests can assert deterministic enumeration.
    pub exports: Vec<ExportDecl>,
    /// Optional start function name — must resolve to an exported
    /// function with signature `() -> ()`.
    pub start: Option<String>,
}

impl ModuleDescriptor {
    /// Empty descriptor. Prefer the builder for anything non-trivial.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a chainable builder.
    #[must_use]
    pub fn builder() -> ModuleDescriptorBuilder {
        ModuleDescriptorBuilder::default()
    }
}

/// Ergonomic builder for hand-authored descriptors. All setters take
/// owned values so tests can compose a descriptor in a single
/// expression.
#[derive(Default)]
pub struct ModuleDescriptorBuilder {
    inner: ModuleDescriptor,
}

impl ModuleDescriptorBuilder {
    /// Add one import.
    #[must_use]
    pub fn import(
        mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        ty: ExternalType,
    ) -> Self {
        self.inner.imports.push((
            ImportKey {
                module: module.into(),
                name: name.into(),
            },
            ty,
        ));
        self
    }

    /// Add a function export with a Rust body.
    #[must_use]
    pub fn export_func<F>(mut self, name: impl Into<String>, ty: FuncType, body: F) -> Self
    where
        F: Fn(&MockCallCtx<'_>, &[Value]) -> Result<Vec<Value>, TrapCode> + Send + Sync + 'static,
    {
        self.inner.exports.push(ExportDecl {
            name: name.into(),
            spec: ExportSpec::Func(MockFunc {
                ty,
                body: Arc::new(body),
            }),
        });
        self
    }

    /// Add a memory export.
    #[must_use]
    pub fn export_memory(mut self, name: impl Into<String>, ty: MemoryType) -> Self {
        self.inner.exports.push(ExportDecl {
            name: name.into(),
            spec: ExportSpec::Memory(ty),
        });
        self
    }

    /// Add a table export.
    #[must_use]
    pub fn export_table(mut self, name: impl Into<String>, ty: TableType, init: Value) -> Self {
        self.inner.exports.push(ExportDecl {
            name: name.into(),
            spec: ExportSpec::Table { ty, init },
        });
        self
    }

    /// Add a global export.
    #[must_use]
    pub fn export_global(mut self, name: impl Into<String>, ty: GlobalType, init: Value) -> Self {
        self.inner.exports.push(ExportDecl {
            name: name.into(),
            spec: ExportSpec::Global { ty, init },
        });
        self
    }

    /// Set the optional start function name.
    #[must_use]
    pub fn start(mut self, name: impl Into<String>) -> Self {
        self.inner.start = Some(name.into());
        self
    }

    /// Finalise the descriptor.
    #[must_use]
    pub fn build(self) -> ModuleDescriptor {
        self.inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmcm_host_api::value::ValType;

    #[test]
    fn builder_composes_imports_and_exports() {
        let d = ModuleDescriptor::builder()
            .import(
                "env",
                "log",
                ExternalType::Func(FuncType {
                    params: vec![ValType::I32],
                    results: vec![],
                }),
            )
            .export_func(
                "id",
                FuncType {
                    params: vec![ValType::I32],
                    results: vec![ValType::I32],
                },
                |_ctx, args| Ok(vec![args[0]]),
            )
            .export_memory(
                "memory",
                MemoryType {
                    min_pages: 1,
                    max_pages: None,
                    shared: false,
                    is64: false,
                },
            )
            .start("id")
            .build();

        assert_eq!(d.imports.len(), 1);
        assert_eq!(d.exports.len(), 2);
        assert_eq!(d.start.as_deref(), Some("id"));
        match &d.exports[0].spec {
            ExportSpec::Func(_) => {}
            other => panic!("expected function export, got {other:?}"),
        }
    }
}
