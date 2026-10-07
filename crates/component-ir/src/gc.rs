//! Arena GC — the foundation for every real-rewrite pass.
//!
//! Removing an entry from a CSIR arena would shift the IDs of every
//! entry after it, invalidating every reference. `GcPlan` solves this
//! by: (1) marking the set of IDs to keep, (2) building an ID
//! remapping table (old-id → new-id in a freshly-reindexed arena),
//! (3) walking the entire program and rewriting every reference.
//!
//! The GC is a pure transform: in → out, no mutation of the input.
//! The output is a `Program` whose arenas are compacted and whose
//! root (if any) has been remapped to the new ID.

use std::collections::{BTreeSet, HashMap};

use crate::arena::ArenaId;
use crate::component::{
    CanonicalOptions, Component, ComponentImplementation, Direction, EntityType, Port,
};
use crate::connection::{Connection, Endpoint};
use crate::ids::{
    BinaryComponentId, ComponentId, ConnectionId, FuncId, InstanceId, InterfaceId, PackageId, ResourceId, SourceId, TypeId, WorldId,
};
use crate::instance::{Binding, BindingSource, Instance, InstanceExport};
use crate::interface::{Function, Interface, Param, Resource, ResultValue};
use crate::program::{BinaryComponent, Package, Program};
use crate::types::{Case, Field, Type};
use crate::world::{World, WorldEntity, WorldItem};

/// What to keep. A missing arena in the plan is treated as "keep all"
/// — only arenas you explicitly populate are pruned.
#[derive(Debug, Default, Clone)]
pub struct GcPlan {
    pub keep_types: Option<BTreeSet<u32>>,
    pub keep_interfaces: Option<BTreeSet<u32>>,
    pub keep_worlds: Option<BTreeSet<u32>>,
    pub keep_components: Option<BTreeSet<u32>>,
    pub keep_instances: Option<BTreeSet<u32>>,
    pub keep_functions: Option<BTreeSet<u32>>,
    pub keep_resources: Option<BTreeSet<u32>>,
    pub keep_connections: Option<BTreeSet<u32>>,
    pub keep_binaries: Option<BTreeSet<u32>>,
    pub keep_packages: Option<BTreeSet<u32>>,
    /// Imports on a kept component to drop by port-id.
    pub drop_imports: HashMap<u32, BTreeSet<u32>>,
    /// Exports on a kept component to drop by port-id.
    pub drop_exports: HashMap<u32, BTreeSet<u32>>,
}

/// ID remap tables for each arena.
#[derive(Debug, Default, Clone)]
pub struct GcRemap {
    pub types: HashMap<u32, TypeId>,
    pub interfaces: HashMap<u32, InterfaceId>,
    pub worlds: HashMap<u32, WorldId>,
    pub components: HashMap<u32, ComponentId>,
    pub instances: HashMap<u32, InstanceId>,
    pub functions: HashMap<u32, FuncId>,
    pub resources: HashMap<u32, ResourceId>,
    pub connections: HashMap<u32, ConnectionId>,
    pub binaries: HashMap<u32, BinaryComponentId>,
    pub packages: HashMap<u32, PackageId>,
}

#[derive(Debug, thiserror::Error)]
pub enum GcError {
    #[error("gc plan references non-existent {kind} id {id}")]
    DanglingKeep { kind: &'static str, id: u32 },
}

/// Apply `plan` to `program`, returning a freshly-compacted
/// `(Program, GcRemap)` pair.
pub fn gc(program: &Program, plan: &GcPlan) -> Result<(Program, GcRemap), GcError> {
    let mut out = Program::new();
    let mut remap = GcRemap::default();

    // Pass 0: copy metadata.sources verbatim and build a source remap
    // (Source IDs don't shift since we copy all of them). We rebuild
    // the metadata store on the output so source IDs stay valid.
    let mut source_remap: HashMap<u32, SourceId> = HashMap::new();
    for (old_id, source) in program.metadata.sources() {
        let new_id = out
            .metadata
            .alloc_source(source.name.clone(), source.byte_len);
        source_remap.insert(old_id.as_u32(), new_id);
    }

    let kept_f = |keep: &Option<BTreeSet<u32>>, id: u32| match keep {
        None => true,
        Some(set) => set.contains(&id),
    };

    // Pass 1: resources (fresh new IDs; destructor relinked after
    // functions are built).
    for (old, r) in program.resources.iter() {
        if !kept_f(&plan.keep_resources, old.as_u32()) {
            continue;
        }
        let origin = translate_origin(&r.origin, &source_remap);
        let new = out.resources.alloc(Resource {
            name: r.name.clone(),
            representation: r.representation,
            destructor: None,
            origin,
        });
        remap.resources.insert(old.as_u32(), new);
    }

    // Pass 2: types. We need to translate payload references, so types
    // allocate in source order and reference TypeIds that are either
    // (a) already allocated above (never happens — types come first)
    // or (b) will be allocated later via a two-pass approach that
    // tolerates forward references through the shared remap.
    //
    // CSIR types never have cycles (the verifier catches them), so a
    // topo order over the ref graph works. For simplicity we iterate
    // in insertion order and fall back to the identity type for any
    // not-yet-remapped payload — then do a fixup pass.
    for (old, _) in program.types.iter() {
        if !kept_f(&plan.keep_types, old.as_u32()) {
            continue;
        }
        let placeholder = out.types.alloc(Type::Primitive(crate::types::PrimitiveType::U32));
        remap.types.insert(old.as_u32(), placeholder);
    }
    for (old, ty) in program.types.iter() {
        let Some(new_id) = remap.types.get(&old.as_u32()).copied() else {
            continue;
        };
        let translated = translate_type(ty, &remap);
        out.types[new_id] = translated;
    }

    // Pass 3: functions.
    for (old, f) in program.functions.iter() {
        if !kept_f(&plan.keep_functions, old.as_u32()) {
            continue;
        }
        let origin = translate_origin(&f.origin, &source_remap);
        let new = out.functions.alloc(Function {
            name: f.name.clone(),
            params: f
                .params
                .iter()
                .map(|p| Param {
                    name: p.name.clone(),
                    ty: remap.types.get(&p.ty.as_u32()).copied().unwrap_or(p.ty),
                })
                .collect(),
            results: f
                .results
                .iter()
                .map(|r| ResultValue {
                    name: r.name.clone(),
                    ty: remap.types.get(&r.ty.as_u32()).copied().unwrap_or(r.ty),
                })
                .collect(),
            is_async: f.is_async,
            canonical_abi: f.canonical_abi.clone(),
            origin,
        });
        remap.functions.insert(old.as_u32(), new);
    }

    // Fix resource.destructor refs now that functions have new ids.
    for (old, r) in program.resources.iter() {
        if let Some(dtor) = r.destructor {
            if let Some(new_r) = remap.resources.get(&old.as_u32()).copied() {
                let new_dtor = remap
                    .functions
                    .get(&dtor.as_u32())
                    .copied();
                out.resources[new_r].destructor = new_dtor;
            }
        }
    }

    // Pass 4: interfaces, worlds, packages, binaries (shells first,
    // relink after).
    for (old, iface) in program.interfaces.iter() {
        if !kept_f(&plan.keep_interfaces, old.as_u32()) {
            continue;
        }
        let origin = translate_origin(&iface.origin, &source_remap);
        let new = out.interfaces.alloc(Interface {
            name: iface.name.clone(),
            functions: iface
                .functions
                .iter()
                .filter_map(|f| remap.functions.get(&f.as_u32()).copied())
                .collect(),
            types: iface
                .types
                .iter()
                .filter_map(|t| remap.types.get(&t.as_u32()).copied())
                .collect(),
            resources: iface
                .resources
                .iter()
                .filter_map(|r| remap.resources.get(&r.as_u32()).copied())
                .collect(),
            origin,
        });
        remap.interfaces.insert(old.as_u32(), new);
    }
    for (old, world) in program.worlds.iter() {
        if !kept_f(&plan.keep_worlds, old.as_u32()) {
            continue;
        }
        let origin = translate_origin(&world.origin, &source_remap);
        let new = out.worlds.alloc(World {
            name: world.name.clone(),
            imports: world
                .imports
                .iter()
                .filter_map(|i| translate_world_item(i, &remap))
                .collect(),
            exports: world
                .exports
                .iter()
                .filter_map(|i| translate_world_item(i, &remap))
                .collect(),
            origin,
        });
        remap.worlds.insert(old.as_u32(), new);
    }
    for (old, pkg) in program.packages.iter() {
        if !kept_f(&plan.keep_packages, old.as_u32()) {
            continue;
        }
        let src = source_remap
            .get(&pkg.origin_source.as_u32())
            .copied()
            .unwrap_or(pkg.origin_source);
        let new = out.packages.alloc(Package {
            name: pkg.name.clone(),
            origin_source: src,
        });
        remap.packages.insert(old.as_u32(), new);
    }
    for (old, bin) in program.binaries.iter() {
        if !kept_f(&plan.keep_binaries, old.as_u32()) {
            continue;
        }
        let src = source_remap
            .get(&bin.source.as_u32())
            .copied()
            .unwrap_or(bin.source);
        let new = out.store_binary(BinaryComponent {
            source: src,
            bytes: bin.bytes.clone(),
            range: bin.range.clone(),
            parent: None, // relinked later
        });
        remap.binaries.insert(old.as_u32(), new);
    }

    // Pass 5: component shells (preserve order), without imports /
    // exports / nested — those relink after instances are allocated.
    for (old, c) in program.components.iter() {
        if !kept_f(&plan.keep_components, old.as_u32()) {
            continue;
        }
        let origin = translate_origin(&c.origin, &source_remap);
        let implementation = match c.implementation {
            ComponentImplementation::Binary(bid) => ComponentImplementation::Binary(
                remap.binaries.get(&bid.as_u32()).copied().unwrap_or(bid),
            ),
            ComponentImplementation::Synthetic => ComponentImplementation::Synthetic,
            ComponentImplementation::Adapter => ComponentImplementation::Adapter,
            ComponentImplementation::External => ComponentImplementation::External,
        };
        let new = out.components.alloc(Component {
            name: c.name.clone(),
            imports: Vec::new(),
            exports: Vec::new(),
            implementation,
            start: c.start,
            origin,
            features: c.features,
            unknown_sections: c.unknown_sections.clone(),
            nested: Vec::new(),
        });
        remap.components.insert(old.as_u32(), new);
    }
    // Pass 6: instances.
    for (old, inst) in program.instances.iter() {
        if !kept_f(&plan.keep_instances, old.as_u32()) {
            continue;
        }
        if !remap.components.contains_key(&inst.component.as_u32()) {
            continue;
        }
        let origin = translate_origin(&inst.origin, &source_remap);
        let component = remap.components[&inst.component.as_u32()];
        let new = out.instances.alloc(Instance {
            component,
            bindings: Vec::new(),
            origin,
            name: inst.name.clone(),
            exports: Vec::new(),
        });
        remap.instances.insert(old.as_u32(), new);
    }
    // Pass 7: fill ports, nested, bindings, exports, connections.
    let component_ids: Vec<_> = program.components.ids().collect();
    for old in component_ids {
        let Some(new_id) = remap.components.get(&old.as_u32()).copied() else {
            continue;
        };
        let c = &program.components[old];
        let drop_imports_set = plan.drop_imports.get(&old.as_u32()).cloned().unwrap_or_default();
        let drop_exports_set = plan.drop_exports.get(&old.as_u32()).cloned().unwrap_or_default();
        let imports: Vec<Port> = c
            .imports
            .iter()
            .filter(|p| !drop_imports_set.contains(&p.id.as_u32()))
            .map(|p| translate_port(p, &remap, &source_remap))
            .collect();
        let exports: Vec<Port> = c
            .exports
            .iter()
            .filter(|p| !drop_exports_set.contains(&p.id.as_u32()))
            .map(|p| translate_port(p, &remap, &source_remap))
            .collect();
        let nested: Vec<ComponentId> = c
            .nested
            .iter()
            .filter_map(|n| remap.components.get(&n.as_u32()).copied())
            .collect();
        let dst = &mut out.components[new_id];
        dst.imports = imports;
        dst.exports = exports;
        dst.nested = nested;
    }
    let instance_ids: Vec<_> = program.instances.ids().collect();
    for old in instance_ids {
        let Some(new_id) = remap.instances.get(&old.as_u32()).copied() else {
            continue;
        };
        let inst = &program.instances[old];
        let bindings: Vec<Binding> = inst
            .bindings
            .iter()
            .map(|b| Binding {
                import_port: b.import_port,
                supplier: match &b.supplier {
                    BindingSource::InstanceExport { instance, name } => {
                        BindingSource::InstanceExport {
                            instance: remap
                                .instances
                                .get(&instance.as_u32())
                                .copied()
                                .unwrap_or(*instance),
                            name: name.clone(),
                        }
                    }
                    BindingSource::Entity(e) => BindingSource::Entity(translate_entity(e, &remap)),
                },
                origin: translate_origin(&b.origin, &source_remap),
            })
            .collect();
        let exports: Vec<InstanceExport> = inst
            .exports
            .iter()
            .map(|e| InstanceExport {
                name: e.name.clone(),
                entity: translate_entity(&e.entity, &remap),
                origin: translate_origin(&e.origin, &source_remap),
            })
            .collect();
        let dst = &mut out.instances[new_id];
        dst.bindings = bindings;
        dst.exports = exports;
    }
    for (old, conn) in program.connections.iter() {
        if !kept_f(&plan.keep_connections, old.as_u32()) {
            continue;
        }
        let producer_inst = remap.instances.get(&conn.producer.instance.as_u32()).copied();
        let consumer_inst = remap.instances.get(&conn.consumer.instance.as_u32()).copied();
        let (Some(producer_inst), Some(consumer_inst)) = (producer_inst, consumer_inst) else {
            continue;
        };
        let origin = translate_origin(&conn.origin, &source_remap);
        let new = out.connections.alloc(Connection {
            producer: Endpoint {
                instance: producer_inst,
                port: conn.producer.port,
            },
            consumer: Endpoint {
                instance: consumer_inst,
                port: conn.consumer.port,
            },
            compatibility: conn.compatibility,
            origin,
        });
        remap.connections.insert(old.as_u32(), new);
    }
    // Pass 8: binary parent back-links.
    for (old, bin) in program.binaries.iter() {
        if let Some(new_bid) = remap.binaries.get(&old.as_u32()).copied() {
            if let Some(parent) = bin.parent {
                out.binaries[new_bid].parent =
                    remap.components.get(&parent.as_u32()).copied();
            }
        }
    }
    // Pass 9: root remap.
    if let Some(root) = program.root() {
        if let Some(new_root) = remap.components.get(&root.as_u32()).copied() {
            out.set_root(new_root);
        }
    }
    // GC is itself a mutating transformation — the output program is
    // post-edit by definition. Propagate the edited flag so emission
    // takes the encoder path.
    out.touch_root();
    // Suppress unused warnings on local helpers.
    let _ = CanonicalOptions::default();
    let _ = Direction::Import;
    Ok((out, remap))
}

fn translate_origin(
    origin: &crate::metadata::Origin,
    source_remap: &HashMap<u32, SourceId>,
) -> crate::metadata::Origin {
    crate::metadata::Origin {
        source: source_remap
            .get(&origin.source.as_u32())
            .copied()
            .unwrap_or(origin.source),
        binary_range: origin.binary_range.clone(),
        span: origin.span,
        original_name: origin.original_name.clone(),
    }
}

fn translate_type(ty: &Type, remap: &GcRemap) -> Type {
    let map_t = |t: TypeId| remap.types.get(&t.as_u32()).copied().unwrap_or(t);
    let map_r = |r: ResourceId| remap.resources.get(&r.as_u32()).copied().unwrap_or(r);
    match ty {
        Type::Primitive(p) => Type::Primitive(*p),
        Type::List(t) => Type::List(map_t(*t)),
        Type::FixedLengthList(t, n) => Type::FixedLengthList(map_t(*t), *n),
        Type::Map(k, v) => Type::Map(map_t(*k), map_t(*v)),
        Type::Tuple(ts) => Type::Tuple(ts.iter().map(|t| map_t(*t)).collect()),
        Type::Record(fs) => Type::Record(
            fs.iter()
                .map(|f| Field {
                    name: f.name.clone(),
                    ty: map_t(f.ty),
                })
                .collect(),
        ),
        Type::Variant(cs) => Type::Variant(
            cs.iter()
                .map(|c| Case {
                    name: c.name.clone(),
                    ty: c.ty.map(map_t),
                    refines: c.refines,
                })
                .collect(),
        ),
        Type::Enum(labels) => Type::Enum(labels.clone()),
        Type::Flags(labels) => Type::Flags(labels.clone()),
        Type::Option(t) => Type::Option(map_t(*t)),
        Type::Result { ok, err } => Type::Result {
            ok: ok.map(map_t),
            err: err.map(map_t),
        },
        Type::Own(r) => Type::Own(map_r(*r)),
        Type::Borrow(r) => Type::Borrow(map_r(*r)),
        Type::Future(t) => Type::Future(t.map(map_t)),
        Type::Stream(t) => Type::Stream(t.map(map_t)),
        Type::Alias(t) => Type::Alias(map_t(*t)),
    }
}

fn translate_entity(e: &EntityType, remap: &GcRemap) -> EntityType {
    match e {
        EntityType::Function(id) => EntityType::Function(
            remap.functions.get(&id.as_u32()).copied().unwrap_or(*id),
        ),
        EntityType::Interface(id) => EntityType::Interface(
            remap.interfaces.get(&id.as_u32()).copied().unwrap_or(*id),
        ),
        EntityType::Resource(id) => EntityType::Resource(
            remap.resources.get(&id.as_u32()).copied().unwrap_or(*id),
        ),
        EntityType::Component(id) => EntityType::Component(
            remap.components.get(&id.as_u32()).copied().unwrap_or(*id),
        ),
        EntityType::Instance(id) => EntityType::Instance(
            remap.instances.get(&id.as_u32()).copied().unwrap_or(*id),
        ),
        EntityType::Value(id) => EntityType::Value(
            remap.types.get(&id.as_u32()).copied().unwrap_or(*id),
        ),
        EntityType::Type(id) => EntityType::Type(
            remap.types.get(&id.as_u32()).copied().unwrap_or(*id),
        ),
        EntityType::CoreModule => EntityType::CoreModule,
    }
}

fn translate_port(
    p: &Port,
    remap: &GcRemap,
    source_remap: &HashMap<u32, SourceId>,
) -> Port {
    Port {
        id: p.id,
        direction: p.direction,
        name: p.name.clone(),
        entity: translate_entity(&p.entity, remap),
        origin: translate_origin(&p.origin, source_remap),
    }
}

fn translate_world_item(item: &WorldItem, remap: &GcRemap) -> Option<WorldItem> {
    let entity = match &item.entity {
        WorldEntity::Interface(id) => WorldEntity::Interface(
            remap.interfaces.get(&id.as_u32()).copied()?,
        ),
        WorldEntity::Function(id) => WorldEntity::Function(
            remap.functions.get(&id.as_u32()).copied()?,
        ),
        WorldEntity::Type(id) => WorldEntity::Type(remap.types.get(&id.as_u32()).copied()?),
        WorldEntity::ComponentType(id) => {
            WorldEntity::ComponentType(remap.types.get(&id.as_u32()).copied()?)
        }
    };
    Some(WorldItem {
        name: item.name.clone(),
        entity,
    })
}

/// Reachability-driven GC: starting from the program's root, mark every
/// transitively-reachable entity and return a `GcPlan` that drops the
/// rest. The returned plan preserves type / interface / function
/// entities that any kept component or instance references.
pub fn plan_reachable(program: &Program) -> GcPlan {
    let mut plan = GcPlan::default();
    let Some(root) = program.root() else {
        return plan;
    };
    let mut keep_components = BTreeSet::new();
    let mut stack = vec![root];
    while let Some(c) = stack.pop() {
        if !keep_components.insert(c.as_u32()) {
            continue;
        }
        for n in &program.components[c].nested {
            stack.push(*n);
        }
        for p in program.components[c]
            .imports
            .iter()
            .chain(program.components[c].exports.iter())
        {
            if let EntityType::Component(cid) = &p.entity {
                stack.push(*cid);
            }
        }
    }
    let mut keep_instances = BTreeSet::new();
    for (iid, inst) in program.instances.iter() {
        if keep_components.contains(&inst.component.as_u32()) {
            keep_instances.insert(iid.as_u32());
        }
    }
    let mut keep_connections = BTreeSet::new();
    for (cid, conn) in program.connections.iter() {
        if keep_instances.contains(&conn.producer.instance.as_u32())
            && keep_instances.contains(&conn.consumer.instance.as_u32())
        {
            keep_connections.insert(cid.as_u32());
        }
    }
    let mut keep_functions = BTreeSet::new();
    let mut keep_resources = BTreeSet::new();
    let mut keep_types = BTreeSet::new();
    for cid in &keep_components {
        let c = &program.components[<ComponentId as ArenaId>::from_index(*cid)];
        for p in c.imports.iter().chain(c.exports.iter()) {
            match &p.entity {
                EntityType::Function(id) => {
                    keep_functions.insert(id.as_u32());
                }
                EntityType::Resource(id) => {
                    keep_resources.insert(id.as_u32());
                }
                EntityType::Value(id) | EntityType::Type(id) => {
                    keep_types.insert(id.as_u32());
                }
                _ => {}
            }
        }
    }
    for id in &keep_functions {
        let f = &program.functions[<FuncId as ArenaId>::from_index(*id)];
        for p in &f.params {
            keep_types.insert(p.ty.as_u32());
        }
        for r in &f.results {
            keep_types.insert(r.ty.as_u32());
        }
    }
    // Transitively close types (list<T>, record { f: T }, ...).
    loop {
        let before = keep_types.len();
        let snapshot: Vec<_> = keep_types.iter().copied().collect();
        for tid in snapshot {
            if let Some(ty) = program.types.get(<TypeId as ArenaId>::from_index(tid)) {
                collect_type_refs(ty, &mut keep_types, &mut keep_resources);
            }
        }
        if keep_types.len() == before {
            break;
        }
    }
    plan.keep_components = Some(keep_components);
    plan.keep_instances = Some(keep_instances);
    plan.keep_connections = Some(keep_connections);
    plan.keep_functions = Some(keep_functions);
    plan.keep_resources = Some(keep_resources);
    plan.keep_types = Some(keep_types);
    plan
}

fn collect_type_refs(ty: &Type, types: &mut BTreeSet<u32>, resources: &mut BTreeSet<u32>) {
    match ty {
        Type::Primitive(_) | Type::Enum(_) | Type::Flags(_) => {}
        Type::List(t) | Type::FixedLengthList(t, _) | Type::Option(t) | Type::Alias(t) => {
            types.insert(t.as_u32());
        }
        Type::Map(k, v) => {
            types.insert(k.as_u32());
            types.insert(v.as_u32());
        }
        Type::Tuple(ts) => {
            for t in ts {
                types.insert(t.as_u32());
            }
        }
        Type::Record(fs) => {
            for f in fs {
                types.insert(f.ty.as_u32());
            }
        }
        Type::Variant(cs) => {
            for c in cs {
                if let Some(t) = c.ty {
                    types.insert(t.as_u32());
                }
            }
        }
        Type::Result { ok, err } => {
            if let Some(t) = ok {
                types.insert(t.as_u32());
            }
            if let Some(t) = err {
                types.insert(t.as_u32());
            }
        }
        Type::Own(r) | Type::Borrow(r) => {
            resources.insert(r.as_u32());
        }
        Type::Future(t) | Type::Stream(t) => {
            if let Some(t) = t {
                types.insert(t.as_u32());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::{Component, ComponentImplementation, Direction, EntityType, Port};
    use crate::features::TargetFeatures;
    use crate::ids::PortId;
    use crate::interface::Function;
    use crate::metadata::Origin;
    use crate::types::{PrimitiveType, Type};

    fn mk_origin(p: &mut Program) -> Origin {
        let s = p.metadata.alloc_source("test".into(), 0);
        Origin::from_source(s, 0..0)
    }

    #[test]
    fn gc_removes_dead_component_and_remaps_root() {
        let mut p = Program::new();
        let origin = mk_origin(&mut p);
        let live = p.components.alloc(Component {
            name: Some("live".into()),
            imports: Vec::new(),
            exports: Vec::new(),
            implementation: ComponentImplementation::Synthetic,
            start: None,
            origin: origin.clone(),
            features: TargetFeatures::empty(),
            unknown_sections: Vec::new(),
            nested: Vec::new(),
        });
        let _dead = p.components.alloc(Component {
            name: Some("dead".into()),
            imports: Vec::new(),
            exports: Vec::new(),
            implementation: ComponentImplementation::Synthetic,
            start: None,
            origin,
            features: TargetFeatures::empty(),
            unknown_sections: Vec::new(),
            nested: Vec::new(),
        });
        p.set_root(live);
        let plan = plan_reachable(&p);
        let (compacted, remap) = gc(&p, &plan).unwrap();
        assert_eq!(compacted.components.len(), 1);
        let new_root = compacted.root().unwrap();
        assert_eq!(new_root, remap.components[&live.as_u32()]);
    }

    #[test]
    fn gc_drops_import_port_via_plan() {
        let mut p = Program::new();
        let origin = mk_origin(&mut p);
        let ty = p.types.alloc(Type::Primitive(PrimitiveType::U32));
        let func = p.functions.alloc(Function {
            name: "f".into(),
            params: Vec::new(),
            results: Vec::new(),
            is_async: false,
            canonical_abi: None,
            origin: origin.clone(),
        });
        let cid = p.components.alloc(Component {
            name: Some("c".into()),
            imports: vec![Port {
                id: <PortId as ArenaId>::from_index(0),
                direction: Direction::Import,
                name: "drop-me".into(),
                entity: EntityType::Function(func),
                origin: origin.clone(),
            }],
            exports: Vec::new(),
            implementation: ComponentImplementation::Synthetic,
            start: None,
            origin,
            features: TargetFeatures::empty(),
            unknown_sections: Vec::new(),
            nested: Vec::new(),
        });
        p.set_root(cid);
        let mut plan = plan_reachable(&p);
        let mut drops = BTreeSet::new();
        drops.insert(0);
        plan.drop_imports.insert(cid.as_u32(), drops);
        let (compacted, _) = gc(&p, &plan).unwrap();
        let new_root = compacted.root().unwrap();
        assert_eq!(compacted.components[new_root].imports.len(), 0);
        let _ = ty;
    }
}
