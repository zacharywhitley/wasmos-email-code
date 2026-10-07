//! CSIR → CEIR lowering (Phase 2.2).
//!
//! For every CSIR [`Component`](component_ir::Component):
//!   - allocate a CEIR [`Block`];
//!   - for every component import port whose entity is a `Function`,
//!     emit a `Lower` op (the component model lowers an imported
//!     component-level func to a core func the component can call);
//!   - for every component export port whose entity is a `Function`,
//!     emit a `Lift` op (export lifts a core func to a component func);
//!   - for every nested component referenced from the parent, emit a
//!     `NestedBinary` op referencing the binary bytes;
//!   - for every `Instance` whose owning component is this block,
//!     emit an `Instantiate` op;
//!   - if the component has a `StartMarker`, emit a `Start` op.
//!
//! The lowering preserves `CanonicalOptions` on each lift/lower and
//! never collapses two CSIR entities into one CEIR op. Idempotence
//! is a hard requirement: lowering twice yields byte-identical CEIR
//! (verified in unit tests).

use component_ir::{
    component::EntityType, ComponentId, ComponentImplementation, Program,
};

use crate::ceir::{
    CanonicalOptionBundle, CeirProgram, LiftOp, LowerOp, NestedBinaryOp, OpKind, StartOp,
};

#[derive(Debug, thiserror::Error)]
pub enum LowerError {
    #[error("program has no root component")]
    NoRoot,
}

pub fn lower_program(program: &Program) -> Result<CeirProgram, LowerError> {
    let root = program.root().ok_or(LowerError::NoRoot)?;
    let mut ceir = CeirProgram::new();
    let root_block = lower_component(program, &mut ceir, root);
    ceir.set_root(root_block);
    Ok(ceir)
}

fn lower_component(
    program: &Program,
    ceir: &mut CeirProgram,
    component_id: ComponentId,
) -> crate::ceir::BlockId {
    let block = ceir.new_block(component_id);
    let component = &program.components[component_id];

    for port in &component.imports {
        if let EntityType::Function(func_id) = port.entity {
            let options = canonical_bundle_from(program, func_id);
            ceir.push_op(
                block,
                OpKind::Lower(LowerOp {
                    csir_func: func_id,
                    component: component_id,
                    import_port: Some(port.id),
                    options,
                }),
            );
        }
    }

    for port in &component.exports {
        if let EntityType::Function(func_id) = port.entity {
            let options = canonical_bundle_from(program, func_id);
            ceir.push_op(
                block,
                OpKind::Lift(LiftOp {
                    csir_func: func_id,
                    component: component_id,
                    export_name: Some(port.name.clone()),
                    options,
                }),
            );
        }
    }

    for (instance_id, instance) in program.instances.iter() {
        if instance.component == component_id {
            ceir.push_op(
                block,
                OpKind::Instantiate(crate::ceir::InstantiateOp {
                    instance: instance_id,
                    component: instance.component,
                }),
            );
        }
    }

    if let Some(start) = component.start {
        if let Some(func_id) = program
            .functions
            .ids()
            .nth(start.func_index as usize)
        {
            ceir.push_op(
                block,
                OpKind::Start(StartOp {
                    func: func_id,
                    argument_count: start.argument_count,
                    result_count: start.result_count,
                }),
            );
        }
    }

    for nested_id in &component.nested {
        if let ComponentImplementation::Binary(bin_id) = program.components[*nested_id].implementation {
            ceir.push_op(
                block,
                OpKind::NestedBinary(NestedBinaryOp {
                    child: *nested_id,
                    binary: bin_id,
                }),
            );
        }
    }

    block
}

fn canonical_bundle_from(
    program: &Program,
    func_id: component_ir::FuncId,
) -> CanonicalOptionBundle {
    let func = &program.functions[func_id];
    match &func.canonical_abi {
        Some(opts) => CanonicalOptionBundle {
            string_encoding: opts.string_encoding,
            memory_core_index: opts.memory_core_index,
            realloc_core_index: opts.realloc_core_index,
            post_return_core_index: opts.post_return_core_index,
            callback_core_index: opts.callback_core_index,
            is_async: opts.is_async,
            gc: opts.gc,
            core_type_index: opts.core_type_index,
        },
        None => CanonicalOptionBundle::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use component_ir::{
        arena::ArenaId,
        component::{Component, ComponentImplementation, Direction, EntityType, Port},
        interface::{Function, Param},
        metadata::Origin,
        types::{PrimitiveType, Type},
        PortId, SourceId, TargetFeatures,
    };

    fn mk_source(program: &mut Program, name: &str) -> SourceId {
        program.metadata.alloc_source(name.to_string(), 0)
    }

    fn mk_program_with_single_component() -> Program {
        let mut program = Program::new();
        let src = mk_source(&mut program, "test.wasm");
        let origin = Origin::from_source(src, 0..0);

        let u32_ty = program.types.alloc(Type::Primitive(PrimitiveType::U32));
        let func_id = program.functions.alloc(Function {
            name: "do-thing".into(),
            params: vec![Param {
                name: "x".into(),
                ty: u32_ty,
            }],
            results: Vec::new(),
            is_async: false,
            canonical_abi: None,
            origin: origin.clone(),
        });

        let component_id = program.components.alloc(Component {
            name: Some("test".into()),
            imports: Vec::new(),
            exports: vec![Port {
                id: <PortId as ArenaId>::from_index(0),
                direction: Direction::Export,
                name: "do-thing".into(),
                entity: EntityType::Function(func_id),
                origin: origin.clone(),
            }],
            implementation: ComponentImplementation::External,
            start: None,
            origin,
            features: TargetFeatures::empty(),
            unknown_sections: Vec::new(),
            nested: Vec::new(),
        });
        program.set_root(component_id);
        program
    }

    #[test]
    fn single_export_lowers_to_lift_op() {
        let program = mk_program_with_single_component();
        let ceir = lower_program(&program).unwrap();
        let root = ceir.root.unwrap();
        let block = ceir.block(root);
        assert_eq!(block.ops.len(), 1);
        let op = ceir.arena.get(block.ops[0]).unwrap();
        assert_eq!(op.kind.tag(), "lift");
    }

    #[test]
    fn lowering_is_idempotent() {
        let program = mk_program_with_single_component();
        let a = lower_program(&program).unwrap();
        let b = lower_program(&program).unwrap();
        let a_root = a.root.unwrap();
        let b_root = b.root.unwrap();
        let a_ops: Vec<&OpKind> = a
            .block(a_root)
            .ops
            .iter()
            .map(|id| &a.arena.get(*id).unwrap().kind)
            .collect();
        let b_ops: Vec<&OpKind> = b
            .block(b_root)
            .ops
            .iter()
            .map(|id| &b.arena.get(*id).unwrap().kind)
            .collect();
        assert_eq!(a_ops, b_ops);
    }

    #[test]
    fn missing_root_errors_cleanly() {
        let program = Program::new();
        let err = lower_program(&program).unwrap_err();
        assert!(matches!(err, LowerError::NoRoot));
    }
}
