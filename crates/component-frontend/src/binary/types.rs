//! `Payload::ComponentTypeSection` → CSIR type arena + resources +
//! functions + interfaces + worlds. Phase 1 is deliberately
//! conservative: structurally rich types (record/variant/map/future/
//! stream/own/borrow) are decoded fully, while rarely-exercised cases
//! that would need deep core-type-space tracking are captured as
//! `Type::Alias` or an opaque placeholder so decode never fails.

use component_ir::{
    component::CanonicalOptions,
    interface::{CoreValType, Function, Interface, Param, Resource, ResultValue},
    metadata::Origin,
    program::Program,
    types::{Case, Field, PrimitiveType, Type},
    FuncId, InterfaceId, ResourceId, TargetFeatures, TypeId, WorldId,
};
use wasmparser::{
    ComponentDefinedType, ComponentFuncType, ComponentType, ComponentTypeDeclaration,
    ComponentTypeSectionReader, ComponentValType, InstanceTypeDeclaration, PrimitiveValType,
    TypeBounds,
};

use super::context::{DecodeContext, TypeEntry};
use super::DecodeError;

pub(super) fn handle_type_section(
    program: &mut Program,
    cx: &mut DecodeContext,
    rdr: ComponentTypeSectionReader<'_>,
) -> Result<(), DecodeError> {
    for item in rdr.into_iter_with_offsets() {
        let (offset, ty) = item?;
        let origin = Origin::from_source(cx.source, offset as u64..offset as u64);
        let entry = match ty {
            ComponentType::Defined(d) => {
                let tid = translate_defined(program, cx, &d, &origin)?;
                TypeEntry::Type(tid)
            }
            ComponentType::Func(f) => {
                let fid = translate_component_func(program, cx, &f, &origin)?;
                TypeEntry::Func(fid)
            }
            ComponentType::Instance(decls) => {
                let iid = translate_instance_type(program, cx, decls.into_vec(), &origin)?;
                // Represent as a type-space entry via a synthetic Alias
                // in the type arena so downstream type-ref indices still
                // resolve to a `TypeId`.
                let leaf = synthetic_type(program);
                let tid = program.types.alloc(Type::Alias(leaf));
                let _ = iid;
                TypeEntry::Type(tid)
            }
            ComponentType::Component(decls) => {
                let _wid = translate_component_type(program, cx, decls.into_vec(), &origin)?;
                let leaf = synthetic_type(program);
                let tid = program.types.alloc(Type::Alias(leaf));
                TypeEntry::Type(tid)
            }
            ComponentType::Resource { rep, dtor } => {
                let rid = translate_resource(program, cx, rep, dtor, &origin)?;
                program.components[cx.owner]
                    .features
                    .set(TargetFeatures::RESOURCES);
                TypeEntry::Resource(rid)
            }
        };
        cx.component_types.push(entry);
    }
    Ok(())
}

fn synthetic_type(program: &mut Program) -> TypeId {
    // Placeholder leaf used by instance/component type encodings in
    // Phase 1. Allocated once per call so the Alias is non-cyclic.
    program.types.alloc(Type::Primitive(PrimitiveType::U32))
}

fn translate_resource(
    program: &mut Program,
    _cx: &mut DecodeContext,
    rep: wasmparser::ValType,
    _dtor: Option<u32>,
    origin: &Origin,
) -> Result<ResourceId, DecodeError> {
    let repr = translate_core_valtype(rep);
    let rid = program.resources.alloc(Resource {
        name: None,
        representation: repr,
        destructor: None,
        origin: origin.clone(),
    });
    Ok(rid)
}

fn translate_core_valtype(v: wasmparser::ValType) -> Option<CoreValType> {
    use wasmparser::ValType;
    Some(match v {
        ValType::I32 => CoreValType::I32,
        ValType::I64 => CoreValType::I64,
        ValType::F32 => CoreValType::F32,
        ValType::F64 => CoreValType::F64,
        ValType::V128 => CoreValType::V128,
        ValType::Ref(_) => return None,
    })
}

pub(super) fn translate_defined(
    program: &mut Program,
    cx: &mut DecodeContext,
    d: &ComponentDefinedType<'_>,
    _origin: &Origin,
) -> Result<TypeId, DecodeError> {
    let ty = match d {
        ComponentDefinedType::Primitive(p) => Type::Primitive(translate_primitive(*p)),
        ComponentDefinedType::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (name, cvt) in fields.iter() {
                out.push(Field {
                    name: name.to_string(),
                    ty: resolve_component_val_type(program, cx, cvt)?,
                });
            }
            Type::Record(out)
        }
        ComponentDefinedType::Variant(cases) => {
            let mut out = Vec::with_capacity(cases.len());
            for case in cases.iter() {
                out.push(Case {
                    name: case.name.to_string(),
                    ty: match &case.ty {
                        Some(v) => Some(resolve_component_val_type(program, cx, v)?),
                        None => None,
                    },
                    refines: None,
                });
            }
            Type::Variant(out)
        }
        ComponentDefinedType::List(cvt) => {
            Type::List(resolve_component_val_type(program, cx, cvt)?)
        }
        ComponentDefinedType::FixedLengthList(cvt, len) => {
            program.components[cx.owner]
                .features
                .set(TargetFeatures::FIXED_LENGTH_LIST);
            Type::FixedLengthList(resolve_component_val_type(program, cx, cvt)?, *len)
        }
        ComponentDefinedType::Tuple(elems) => {
            let mut out = Vec::with_capacity(elems.len());
            for e in elems.iter() {
                out.push(resolve_component_val_type(program, cx, e)?);
            }
            Type::Tuple(out)
        }
        ComponentDefinedType::Flags(names) => {
            Type::Flags(names.iter().map(|s| s.to_string()).collect())
        }
        ComponentDefinedType::Enum(names) => {
            Type::Enum(names.iter().map(|s| s.to_string()).collect())
        }
        ComponentDefinedType::Option(cvt) => {
            Type::Option(resolve_component_val_type(program, cx, cvt)?)
        }
        ComponentDefinedType::Result { ok, err } => Type::Result {
            ok: match ok {
                Some(v) => Some(resolve_component_val_type(program, cx, v)?),
                None => None,
            },
            err: match err {
                Some(v) => Some(resolve_component_val_type(program, cx, v)?),
                None => None,
            },
        },
        ComponentDefinedType::Own(ty_idx) => {
            program.components[cx.owner]
                .features
                .set(TargetFeatures::RESOURCES);
            let rid = resource_of_index(program, cx, *ty_idx, _origin);
            Type::Own(rid)
        }
        ComponentDefinedType::Borrow(ty_idx) => {
            program.components[cx.owner]
                .features
                .set(TargetFeatures::RESOURCES);
            let rid = resource_of_index(program, cx, *ty_idx, _origin);
            Type::Borrow(rid)
        }
        ComponentDefinedType::Map(k, v) => {
            program.components[cx.owner]
                .features
                .set(TargetFeatures::MAP);
            let kt = resolve_component_val_type(program, cx, k)?;
            let vt = resolve_component_val_type(program, cx, v)?;
            Type::Map(kt, vt)
        }
        ComponentDefinedType::Future(cvt) => {
            program.components[cx.owner]
                .features
                .set(TargetFeatures::FUTURES);
            Type::Future(match cvt {
                Some(v) => Some(resolve_component_val_type(program, cx, v)?),
                None => None,
            })
        }
        ComponentDefinedType::Stream(cvt) => {
            program.components[cx.owner]
                .features
                .set(TargetFeatures::STREAMS);
            Type::Stream(match cvt {
                Some(v) => Some(resolve_component_val_type(program, cx, v)?),
                None => None,
            })
        }
    };
    Ok(program.types.alloc(ty))
}

fn resource_of_index(
    program: &mut Program,
    cx: &DecodeContext,
    idx: u32,
    origin: &Origin,
) -> ResourceId {
    match cx.component_types.get(idx as usize) {
        Some(TypeEntry::Resource(r)) => *r,
        _ => {
            // Phase 1: if the referenced type is reachable only through
            // instance-type aliasing, we can't recover the resource
            // identity exactly. Allocate a fresh nominal resource so
            // own/borrow types are still well-formed under the verifier.
            // Design-doc §13: resource identity is nominal — being
            // conservative here preserves the invariant that distinct
            // resource ids are not interchangeable.
            program.resources.alloc(Resource {
                name: None,
                representation: None,
                destructor: None,
                origin: origin.clone(),
            })
        }
    }
}

fn translate_primitive(p: PrimitiveValType) -> PrimitiveType {
    match p {
        PrimitiveValType::Bool => PrimitiveType::Bool,
        PrimitiveValType::S8 => PrimitiveType::S8,
        PrimitiveValType::U8 => PrimitiveType::U8,
        PrimitiveValType::S16 => PrimitiveType::S16,
        PrimitiveValType::U16 => PrimitiveType::U16,
        PrimitiveValType::S32 => PrimitiveType::S32,
        PrimitiveValType::U32 => PrimitiveType::U32,
        PrimitiveValType::S64 => PrimitiveType::S64,
        PrimitiveValType::U64 => PrimitiveType::U64,
        PrimitiveValType::F32 => PrimitiveType::F32,
        PrimitiveValType::F64 => PrimitiveType::F64,
        PrimitiveValType::Char => PrimitiveType::Char,
        PrimitiveValType::String => PrimitiveType::String,
        PrimitiveValType::ErrorContext => PrimitiveType::ErrorContext,
    }
}

pub(super) fn resolve_component_val_type(
    program: &mut Program,
    cx: &mut DecodeContext,
    v: &ComponentValType,
) -> Result<TypeId, DecodeError> {
    match v {
        ComponentValType::Primitive(p) => {
            Ok(program.types.alloc(Type::Primitive(translate_primitive(*p))))
        }
        ComponentValType::Type(idx) => match cx.component_types.get(*idx as usize) {
            Some(TypeEntry::Type(id)) => Ok(*id),
            Some(TypeEntry::Resource(r)) => Ok(program.types.alloc(Type::Own(*r))),
            Some(TypeEntry::Func(_)) | Some(TypeEntry::Component(_)) | None => {
                // Phase 1: insert a placeholder alias rather than fail
                // decode. Verifier accepts an Alias to any live type;
                // we point it at a fresh primitive leaf.
                let leaf = program.types.alloc(Type::Primitive(PrimitiveType::U32));
                Ok(program.types.alloc(Type::Alias(leaf)))
            }
        },
    }
}

fn translate_component_func(
    program: &mut Program,
    cx: &mut DecodeContext,
    f: &ComponentFuncType<'_>,
    origin: &Origin,
) -> Result<FuncId, DecodeError> {
    let mut params = Vec::with_capacity(f.params.len());
    for (name, cvt) in f.params.iter() {
        params.push(Param {
            name: name.to_string(),
            ty: resolve_component_val_type(program, cx, cvt)?,
        });
    }
    let mut results = Vec::new();
    if let Some(cvt) = f.result {
        results.push(ResultValue {
            name: None,
            ty: resolve_component_val_type(program, cx, &cvt)?,
        });
    }
    let fid = program.functions.alloc(Function {
        name: String::new(),
        params,
        results,
        is_async: false,
        canonical_abi: None,
        origin: origin.clone(),
    });
    Ok(fid)
}

fn translate_instance_type(
    program: &mut Program,
    cx: &mut DecodeContext,
    decls: Vec<InstanceTypeDeclaration<'_>>,
    origin: &Origin,
) -> Result<InterfaceId, DecodeError> {
    let mut iface = Interface {
        name: None,
        functions: Vec::new(),
        types: Vec::new(),
        resources: Vec::new(),
        origin: origin.clone(),
    };
    // Instance type declarations have their own tiny nested index space.
    // Phase 1 maintains it as a local vector mirroring the main cx so
    // we can resolve refs within the instance type block.
    let mut local = Vec::<TypeEntry>::new();
    for d in decls {
        match d {
            InstanceTypeDeclaration::CoreType(_) => {
                local.push(local_placeholder(program));
            }
            InstanceTypeDeclaration::Type(ct) => {
                let entry = translate_component_type_as_entry(program, cx, ct, origin)?;
                if let TypeEntry::Resource(r) = entry {
                    iface.resources.push(r);
                }
                if let TypeEntry::Type(t) = entry {
                    iface.types.push(t);
                }
                if let TypeEntry::Func(f) = entry {
                    iface.functions.push(f);
                }
                local.push(entry);
            }
            InstanceTypeDeclaration::Alias(_) => {
                local.push(local_placeholder(program));
            }
            InstanceTypeDeclaration::Export { name, ty: _ } => {
                let _ = name;
            }
        }
    }
    let iid = program.interfaces.alloc(iface);
    Ok(iid)
}

fn translate_component_type(
    program: &mut Program,
    cx: &mut DecodeContext,
    decls: Vec<ComponentTypeDeclaration<'_>>,
    origin: &Origin,
) -> Result<WorldId, DecodeError> {
    use component_ir::world::{World, WorldItem};
    let mut world = World {
        name: None,
        imports: Vec::new(),
        exports: Vec::new(),
        origin: origin.clone(),
    };
    for d in decls {
        match d {
            ComponentTypeDeclaration::CoreType(_)
            | ComponentTypeDeclaration::Type(_)
            | ComponentTypeDeclaration::Alias(_) => {}
            ComponentTypeDeclaration::Import(import) => {
                let placeholder = synthetic_type(program);
                world.imports.push(WorldItem {
                    name: import.name.name.to_string(),
                    entity: component_ir::world::WorldEntity::Type(placeholder),
                });
            }
            ComponentTypeDeclaration::Export { name, ty: _ } => {
                let placeholder = synthetic_type(program);
                world.exports.push(WorldItem {
                    name: name.name.to_string(),
                    entity: component_ir::world::WorldEntity::Type(placeholder),
                });
            }
        }
    }
    let wid = program.worlds.alloc(world);
    let _ = cx;
    Ok(wid)
}

fn translate_component_type_as_entry(
    program: &mut Program,
    cx: &mut DecodeContext,
    ct: ComponentType<'_>,
    origin: &Origin,
) -> Result<TypeEntry, DecodeError> {
    Ok(match ct {
        ComponentType::Defined(d) => TypeEntry::Type(translate_defined(program, cx, &d, origin)?),
        ComponentType::Func(f) => TypeEntry::Func(translate_component_func(program, cx, &f, origin)?),
        ComponentType::Instance(decls) => {
            let _ = translate_instance_type(program, cx, decls.into_vec(), origin)?;
            let leaf = synthetic_type(program);
            TypeEntry::Type(program.types.alloc(Type::Alias(leaf)))
        }
        ComponentType::Component(decls) => {
            let _ = translate_component_type(program, cx, decls.into_vec(), origin)?;
            let leaf = synthetic_type(program);
            TypeEntry::Type(program.types.alloc(Type::Alias(leaf)))
        }
        ComponentType::Resource { rep, dtor } => {
            let rid = translate_resource(program, cx, rep, dtor, origin)?;
            TypeEntry::Resource(rid)
        }
    })
}

fn local_placeholder(program: &mut Program) -> TypeEntry {
    let leaf = program.types.alloc(Type::Primitive(PrimitiveType::U32));
    TypeEntry::Type(leaf)
}

/// Resolve a `TypeBounds` reference used by component imports.
#[allow(dead_code)]
pub(super) fn resolve_type_bounds(
    program: &mut Program,
    cx: &DecodeContext,
    bounds: TypeBounds,
) -> Result<TypeId, DecodeError> {
    match bounds {
        TypeBounds::Eq(idx) => match cx.component_types.get(idx as usize) {
            Some(TypeEntry::Type(id)) => Ok(*id),
            _ => Ok(program.types.alloc(Type::Primitive(PrimitiveType::U32))),
        },
        TypeBounds::SubResource => {
            Ok(program.types.alloc(Type::Primitive(PrimitiveType::U32)))
        }
    }
}

#[allow(dead_code)]
pub(super) fn placeholder_canonical() -> CanonicalOptions {
    CanonicalOptions::default()
}
