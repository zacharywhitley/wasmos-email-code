//! Core-instance + component-instance section decoders — sections 2 & 5.

use alloc::boxed::Box;
use alloc::vec::Vec;

use wasmcm_ir::{
    ComponentIdx, ComponentInlineExport, ComponentInstance, ComponentInstantiateArg,
    CoreInlineExport, CoreInstance, CoreInstanceIdx, CoreInstantiateArg, CoreModuleIdx,
};
use wasmparser::{ComponentInstance as WpCompInstance, Instance as WpCoreInstance};

use crate::decoder::ComponentBuilder;
use crate::imports_exports::{component_extern_to_sortidx, core_extern_to_sortidx};

/// Translate a core-instance definition. Populates the enclosing
/// component's `core_instances` producer vector and the
/// `core_instances_by_idx` resolution table (with `Origin::Definition`).
pub(crate) fn translate_core_instance(
    inst: &WpCoreInstance<'_>,
    builder: &mut ComponentBuilder,
) -> CoreInstance {
    match inst {
        WpCoreInstance::Instantiate { module_index, args } => {
            let args_out: Vec<CoreInstantiateArg> = args
                .iter()
                .map(|a| CoreInstantiateArg {
                    name: builder.strings.intern(a.name),
                    instance: CoreInstanceIdx(a.index),
                })
                .collect();
            CoreInstance::Instantiate {
                module: CoreModuleIdx(*module_index),
                args: args_out.into_boxed_slice(),
            }
        }
        WpCoreInstance::FromExports(exports) => {
            let out: Vec<CoreInlineExport> = exports
                .iter()
                .map(|e| CoreInlineExport {
                    name: builder.strings.intern(e.name),
                    target: core_extern_to_sortidx(e.kind, e.index),
                })
                .collect();
            CoreInstance::InlineExports(out.into_boxed_slice())
        }
    }
}

/// Translate a component-instance definition.
///
/// `_builder` is unused here — component-instance argument and export
/// names carry attribute structure and are owned as `Box<str>` rather
/// than interned into the label vocabulary (see
/// `wasmcm_ir::imports` module docs). The parameter is kept for
/// signature symmetry with [`translate_core_instance`].
pub(crate) fn translate_component_instance(
    inst: &WpCompInstance<'_>,
    _builder: &mut ComponentBuilder,
) -> ComponentInstance {
    match inst {
        WpCompInstance::Instantiate {
            component_index,
            args,
        } => {
            let args_out: Vec<ComponentInstantiateArg> = args
                .iter()
                .map(|a| ComponentInstantiateArg {
                    name: wasmcm_ir::ExternName {
                        name: Box::from(a.name),
                        attrs: Box::from([]),
                    },
                    target: component_extern_to_sortidx(a.kind, a.index),
                })
                .collect();
            ComponentInstance::Instantiate {
                component: ComponentIdx(*component_index),
                args: args_out.into_boxed_slice(),
            }
        }
        WpCompInstance::FromExports(exports) => {
            let out: Vec<ComponentInlineExport> = exports
                .iter()
                .map(|e| ComponentInlineExport {
                    name: wasmcm_ir::ExternName {
                        name: Box::from(e.name.name),
                        attrs: Box::from([]),
                    },
                    target: component_extern_to_sortidx(e.kind, e.index),
                })
                .collect();
            ComponentInstance::InlineExports(out.into_boxed_slice())
        }
    }
}
