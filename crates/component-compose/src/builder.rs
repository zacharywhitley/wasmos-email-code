//! `ComposeBuilder` — the programmatic composition API.

use std::collections::HashMap;

use component_ir::{
    component::{Component, ComponentImplementation, Direction, EntityType, Port},
    connection::{Compatibility, Connection, Endpoint},
    metadata::Origin,
    ComponentId, InstanceId, PortId, Program, SourceId, TargetFeatures,
};

#[derive(Debug, thiserror::Error)]
pub enum ComposeError {
    #[error("decoding participant {name}: {source}")]
    Decode {
        name: String,
        source: component_frontend::DecodeError,
    },
    #[error("participant {name} does not export port {port}")]
    UnknownExport { name: String, port: String },
    #[error("participant {name} does not import port {port}")]
    UnknownImport { name: String, port: String },
    #[error("verifier rejected composed program: {errors:?}")]
    Verify { errors: Vec<component_ir::VerifyError> },
    #[error("no participants added")]
    NoParticipants,
}

/// Handle to a participant inside a `ComposeBuilder`. Opaque newtype so
/// callers never pass raw indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ParticipantHandle(usize);

struct Participant {
    name: String,
    root_component: ComponentId,
    instance: InstanceId,
}

#[derive(Default)]
pub struct ComposeBuilder {
    program: Program,
    participants: Vec<Participant>,
    pending_connections: Vec<PendingConnection>,
    composed_source: Option<SourceId>,
}

struct PendingConnection {
    producer: ParticipantHandle,
    producer_port: String,
    consumer: ParticipantHandle,
    consumer_port: String,
}

impl ComposeBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    fn ensure_composed_source(&mut self) -> SourceId {
        if let Some(s) = self.composed_source {
            return s;
        }
        let s = self.program.metadata.alloc_source("<composed>".into(), 0);
        self.composed_source = Some(s);
        s
    }

    /// Decode a participant binary and keep it alongside its instance.
    pub fn add_component(
        &mut self,
        name: impl Into<String>,
        bytes: &[u8],
    ) -> Result<ParticipantHandle, ComposeError> {
        let name = name.into();
        let decoded = component_frontend::decode_component(bytes, &name)
            .map_err(|e| ComposeError::Decode {
                name: name.clone(),
                source: e,
            })?;
        self.ensure_composed_source();
        let (root_component, instance) = merge_program(&mut self.program, decoded);
        let handle = ParticipantHandle(self.participants.len());
        self.participants.push(Participant {
            name,
            root_component,
            instance,
        });
        Ok(handle)
    }

    /// Declare a connection between a producer's export and a consumer's
    /// import. Checked at `finish()` time.
    pub fn connect(
        &mut self,
        producer: ParticipantHandle,
        producer_port: impl Into<String>,
        consumer: ParticipantHandle,
        consumer_port: impl Into<String>,
    ) {
        self.pending_connections.push(PendingConnection {
            producer,
            producer_port: producer_port.into(),
            consumer,
            consumer_port: consumer_port.into(),
        });
    }

    /// Build a synthetic root `Component`, materialize connections,
    /// verify, and return the composed program.
    pub fn finish(mut self) -> Result<Program, ComposeError> {
        if self.participants.is_empty() {
            return Err(ComposeError::NoParticipants);
        }
        let source = self.ensure_composed_source();
        let origin = Origin::from_source(source, 0..0);

        // Materialize connections first (needs participant lookup).
        let pending = std::mem::take(&mut self.pending_connections);
        for pc in pending {
            self.materialize_connection(pc, &origin)?;
        }

        // Build the synthetic root component. It has no imports or
        // exports of its own in this slice; a later slice lifts
        // participant exports as root-level exports.
        let nested: Vec<ComponentId> =
            self.participants.iter().map(|p| p.root_component).collect();
        let root = self.program.components.alloc(Component {
            name: Some("composed".into()),
            imports: Vec::new(),
            exports: Vec::new(),
            implementation: ComponentImplementation::Synthetic,
            start: None,
            origin,
            features: TargetFeatures::empty(),
            unknown_sections: Vec::new(),
            nested,
        });
        self.program.set_root(root);

        if let Err(errors) = component_ir::verify(&self.program) {
            return Err(ComposeError::Verify { errors });
        }
        Ok(self.program)
    }

    fn materialize_connection(
        &mut self,
        pc: PendingConnection,
        origin: &Origin,
    ) -> Result<(), ComposeError> {
        let producer = &self.participants[pc.producer.0];
        let consumer = &self.participants[pc.consumer.0];
        let producer_component = &self.program.components[producer.root_component];
        let consumer_component = &self.program.components[consumer.root_component];
        let producer_port = producer_component
            .exports
            .iter()
            .find(|p| p.name == pc.producer_port)
            .map(|p| p.id)
            .ok_or_else(|| ComposeError::UnknownExport {
                name: producer.name.clone(),
                port: pc.producer_port.clone(),
            })?;
        let consumer_port = consumer_component
            .imports
            .iter()
            .find(|p| p.name == pc.consumer_port)
            .map(|p| p.id)
            .ok_or_else(|| ComposeError::UnknownImport {
                name: consumer.name.clone(),
                port: pc.consumer_port.clone(),
            })?;
        self.program.connections.alloc(Connection {
            producer: Endpoint {
                instance: producer.instance,
                port: producer_port,
            },
            consumer: Endpoint {
                instance: consumer.instance,
                port: consumer_port,
            },
            compatibility: Compatibility::Exact,
            origin: origin.clone(),
        });
        Ok(())
    }
}

/// Fold a freshly-decoded participant `Program` into the compose
/// builder's accumulator. Returns the participant's root ComponentId
/// and the newly-allocated Instance representing its materialized form.
///
/// The implementation is deliberately conservative in Phase 3.2: it
/// re-decodes each participant into its own `Program` and then
/// *re-allocates* every arena entry into the shared one, remapping IDs.
fn merge_program(dst: &mut Program, src: Program) -> (ComponentId, InstanceId) {
    use component_ir::{
        connection::{Connection as SrcConn, Endpoint as SrcEndpoint},
        instance::{Binding, BindingSource, Instance as SrcInstance, InstanceExport},
        interface::{Function, Interface, Resource},
        program::BinaryComponent,
        world::{World, WorldItem},
    };

    let mut type_map: HashMap<u32, component_ir::TypeId> = HashMap::new();
    let mut resource_map: HashMap<u32, component_ir::ResourceId> = HashMap::new();
    let mut func_map: HashMap<u32, component_ir::FuncId> = HashMap::new();
    let mut interface_map: HashMap<u32, component_ir::InterfaceId> = HashMap::new();
    let mut world_map: HashMap<u32, component_ir::WorldId> = HashMap::new();
    let mut component_map: HashMap<u32, component_ir::ComponentId> = HashMap::new();
    let mut instance_map: HashMap<u32, component_ir::InstanceId> = HashMap::new();
    let mut binary_map: HashMap<u32, component_ir::BinaryComponentId> = HashMap::new();
    let mut source_map: HashMap<u32, SourceId> = HashMap::new();

    let translate_source = |src_src: &Program,
                            dst: &mut Program,
                            source_map: &mut HashMap<u32, SourceId>,
                            id: SourceId|
     -> SourceId {
        if let Some(mapped) = source_map.get(&id.as_u32()) {
            return *mapped;
        }
        let name = src_src
            .metadata
            .source(id)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| format!("<src#{}>", id.as_u32()));
        let byte_len = src_src.metadata.source(id).map(|s| s.byte_len).unwrap_or(0);
        let new_id = dst.metadata.alloc_source(name, byte_len);
        source_map.insert(id.as_u32(), new_id);
        new_id
    };

    let translate_origin = |src_src: &Program,
                            dst: &mut Program,
                            source_map: &mut HashMap<u32, SourceId>,
                            origin: &Origin|
     -> Origin {
        let s = translate_source(src_src, dst, source_map, origin.source);
        Origin {
            source: s,
            binary_range: origin.binary_range.clone(),
            span: origin.span,
            original_name: origin.original_name.clone(),
        }
    };

    for (old_id, resource) in src.resources.iter() {
        let origin = translate_origin(&src, dst, &mut source_map, &resource.origin);
        let new_id = dst.resources.alloc(Resource {
            name: resource.name.clone(),
            representation: resource.representation,
            destructor: None, // re-link below
            origin,
        });
        resource_map.insert(old_id.as_u32(), new_id);
    }

    for (old_id, ty) in src.types.iter() {
        let translated = translate_type(ty, &type_map, &resource_map);
        let new_id = dst.types.alloc(translated);
        type_map.insert(old_id.as_u32(), new_id);
    }

    for (old_id, func) in src.functions.iter() {
        let origin = translate_origin(&src, dst, &mut source_map, &func.origin);
        let new_id = dst.functions.alloc(Function {
            name: func.name.clone(),
            params: func
                .params
                .iter()
                .map(|p| component_ir::Param {
                    name: p.name.clone(),
                    ty: *type_map.get(&p.ty.as_u32()).unwrap_or(&p.ty),
                })
                .collect(),
            results: func
                .results
                .iter()
                .map(|r| component_ir::ResultValue {
                    name: r.name.clone(),
                    ty: *type_map.get(&r.ty.as_u32()).unwrap_or(&r.ty),
                })
                .collect(),
            is_async: func.is_async,
            canonical_abi: func.canonical_abi.clone(),
            origin,
        });
        func_map.insert(old_id.as_u32(), new_id);
    }

    for (old_id, iface) in src.interfaces.iter() {
        let origin = translate_origin(&src, dst, &mut source_map, &iface.origin);
        let new_id = dst.interfaces.alloc(Interface {
            name: iface.name.clone(),
            functions: iface
                .functions
                .iter()
                .map(|f| *func_map.get(&f.as_u32()).unwrap_or(f))
                .collect(),
            types: iface
                .types
                .iter()
                .map(|t| *type_map.get(&t.as_u32()).unwrap_or(t))
                .collect(),
            resources: iface
                .resources
                .iter()
                .map(|r| *resource_map.get(&r.as_u32()).unwrap_or(r))
                .collect(),
            origin,
        });
        interface_map.insert(old_id.as_u32(), new_id);
    }

    for (old_id, world) in src.worlds.iter() {
        let origin = translate_origin(&src, dst, &mut source_map, &world.origin);
        let translate_item = |item: &WorldItem| WorldItem {
            name: item.name.clone(),
            entity: match &item.entity {
                component_ir::world::WorldEntity::Interface(id) => {
                    component_ir::world::WorldEntity::Interface(
                        *interface_map.get(&id.as_u32()).unwrap_or(id),
                    )
                }
                component_ir::world::WorldEntity::Function(id) => {
                    component_ir::world::WorldEntity::Function(
                        *func_map.get(&id.as_u32()).unwrap_or(id),
                    )
                }
                component_ir::world::WorldEntity::Type(id) => {
                    component_ir::world::WorldEntity::Type(
                        *type_map.get(&id.as_u32()).unwrap_or(id),
                    )
                }
                component_ir::world::WorldEntity::ComponentType(id) => {
                    component_ir::world::WorldEntity::ComponentType(
                        *type_map.get(&id.as_u32()).unwrap_or(id),
                    )
                }
            },
        };
        let new_id = dst.worlds.alloc(World {
            name: world.name.clone(),
            imports: world.imports.iter().map(translate_item).collect(),
            exports: world.exports.iter().map(translate_item).collect(),
            origin,
        });
        world_map.insert(old_id.as_u32(), new_id);
    }

    for (old_id, binary) in src.binaries.iter() {
        let source = translate_source(&src, dst, &mut source_map, binary.source);
        let new_id = dst.binaries.alloc(BinaryComponent {
            source,
            bytes: binary.bytes.clone(),
            range: binary.range.clone(),
            parent: None, // relinked in a subsequent pass
        });
        binary_map.insert(old_id.as_u32(), new_id);
    }

    // Components in two passes (first allocate, then fill nested + binary refs that may be forward).
    let component_shells: Vec<(u32, Component)> = src
        .components
        .iter()
        .map(|(id, c)| {
            let origin = translate_origin(&src, dst, &mut source_map, &c.origin);
            (
                id.as_u32(),
                Component {
                    name: c.name.clone(),
                    imports: Vec::new(),
                    exports: Vec::new(),
                    implementation: match c.implementation {
                        ComponentImplementation::Binary(b) => ComponentImplementation::Binary(
                            *binary_map.get(&b.as_u32()).unwrap_or(&b),
                        ),
                        ComponentImplementation::Synthetic => ComponentImplementation::Synthetic,
                        ComponentImplementation::Adapter => ComponentImplementation::Adapter,
                        ComponentImplementation::External => ComponentImplementation::External,
                    },
                    start: c.start,
                    origin,
                    features: c.features,
                    unknown_sections: c.unknown_sections.clone(),
                    nested: Vec::new(),
                },
            )
        })
        .collect();
    for (old_id, shell) in component_shells {
        let new_id = dst.components.alloc(shell);
        component_map.insert(old_id, new_id);
    }
    for (old_id, orig) in src.components.iter() {
        let new_id = *component_map.get(&old_id.as_u32()).unwrap();
        let translated_imports: Vec<Port> = orig
            .imports
            .iter()
            .map(|p| translate_port(p, &type_map, &func_map, &resource_map, &component_map, &HashMap::new(), &src, dst, &mut source_map))
            .collect();
        let translated_exports: Vec<Port> = orig
            .exports
            .iter()
            .map(|p| translate_port(p, &type_map, &func_map, &resource_map, &component_map, &HashMap::new(), &src, dst, &mut source_map))
            .collect();
        let translated_nested: Vec<ComponentId> = orig
            .nested
            .iter()
            .map(|n| *component_map.get(&n.as_u32()).unwrap_or(n))
            .collect();
        let dst_c = &mut dst.components[new_id];
        dst_c.imports = translated_imports;
        dst_c.exports = translated_exports;
        dst_c.nested = translated_nested;
    }

    // Fix resource.destructor forward refs.
    let dst_resource_ids: Vec<component_ir::ResourceId> =
        dst.resources.ids().collect();
    for ((old_id, orig_res), new_id) in src.resources.iter().zip(dst_resource_ids) {
        if let Some(dtor) = orig_res.destructor {
            let mapped = *func_map.get(&dtor.as_u32()).unwrap_or(&dtor);
            dst.resources[new_id].destructor = Some(mapped);
        }
        let _ = old_id;
    }

    // Instances last so component_map is fully populated.
    for (old_id, instance) in src.instances.iter() {
        let origin = translate_origin(&src, dst, &mut source_map, &instance.origin);
        let component =
            *component_map.get(&instance.component.as_u32()).unwrap_or(&instance.component);
        let bindings = instance
            .bindings
            .iter()
            .map(|b| Binding {
                import_port: b.import_port,
                supplier: match &b.supplier {
                    BindingSource::InstanceExport { instance, name } => {
                        BindingSource::InstanceExport {
                            instance: *instance_map
                                .get(&instance.as_u32())
                                .unwrap_or(instance),
                            name: name.clone(),
                        }
                    }
                    BindingSource::Entity(e) => BindingSource::Entity(translate_entity(
                        e,
                        &type_map,
                        &func_map,
                        &resource_map,
                        &component_map,
                        &HashMap::new(),
                    )),
                },
                origin: translate_origin(&src, dst, &mut HashMap::new(), &b.origin),
            })
            .collect();
        let exports: Vec<InstanceExport> = instance
            .exports
            .iter()
            .map(|e| InstanceExport {
                name: e.name.clone(),
                entity: translate_entity(
                    &e.entity,
                    &type_map,
                    &func_map,
                    &resource_map,
                    &component_map,
                    &HashMap::new(),
                ),
                origin: translate_origin(&src, dst, &mut HashMap::new(), &e.origin),
            })
            .collect();
        let new_id = dst.instances.alloc(SrcInstance {
            component,
            bindings,
            origin,
            name: instance.name.clone(),
            exports,
        });
        instance_map.insert(old_id.as_u32(), new_id);
    }

    // Translate existing connections (if any) so the composed program
    // keeps them.
    for (_old, conn) in src.connections.iter() {
        let origin = translate_origin(&src, dst, &mut source_map, &conn.origin);
        dst.connections.alloc(SrcConn {
            producer: SrcEndpoint {
                instance: *instance_map
                    .get(&conn.producer.instance.as_u32())
                    .unwrap_or(&conn.producer.instance),
                port: conn.producer.port,
            },
            consumer: SrcEndpoint {
                instance: *instance_map
                    .get(&conn.consumer.instance.as_u32())
                    .unwrap_or(&conn.consumer.instance),
                port: conn.consumer.port,
            },
            compatibility: conn.compatibility,
            origin,
        });
    }

    // Root instance of this participant: construct one wrapping the
    // participant's root component (even if the participant also had
    // its own instances — we create a top-level handle here).
    let root_old = src.root().expect("participant has a root component");
    let root_new = *component_map.get(&root_old.as_u32()).unwrap();
    let participant_origin = dst.components[root_new].origin.clone();
    let instance = dst.instances.alloc(SrcInstance {
        component: root_new,
        bindings: Vec::new(),
        origin: participant_origin,
        name: None,
        exports: Vec::new(),
    });
    let _ = (func_map, world_map); // reserved for later slices
    (root_new, instance)
}

fn translate_type(
    ty: &component_ir::Type,
    type_map: &HashMap<u32, component_ir::TypeId>,
    resource_map: &HashMap<u32, component_ir::ResourceId>,
) -> component_ir::Type {
    use component_ir::types::{Case, Field, Type};
    let map_t = |t: component_ir::TypeId| *type_map.get(&t.as_u32()).unwrap_or(&t);
    let map_r = |r: component_ir::ResourceId| *resource_map.get(&r.as_u32()).unwrap_or(&r);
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

fn translate_entity(
    e: &EntityType,
    type_map: &HashMap<u32, component_ir::TypeId>,
    func_map: &HashMap<u32, component_ir::FuncId>,
    resource_map: &HashMap<u32, component_ir::ResourceId>,
    component_map: &HashMap<u32, component_ir::ComponentId>,
    instance_map: &HashMap<u32, component_ir::InstanceId>,
) -> EntityType {
    match e {
        EntityType::Function(id) => {
            EntityType::Function(*func_map.get(&id.as_u32()).unwrap_or(id))
        }
        EntityType::Interface(id) => EntityType::Interface(*id),
        EntityType::Resource(id) => {
            EntityType::Resource(*resource_map.get(&id.as_u32()).unwrap_or(id))
        }
        EntityType::Component(id) => {
            EntityType::Component(*component_map.get(&id.as_u32()).unwrap_or(id))
        }
        EntityType::Instance(id) => {
            EntityType::Instance(*instance_map.get(&id.as_u32()).unwrap_or(id))
        }
        EntityType::Value(id) => EntityType::Value(*type_map.get(&id.as_u32()).unwrap_or(id)),
        EntityType::Type(id) => EntityType::Type(*type_map.get(&id.as_u32()).unwrap_or(id)),
        EntityType::CoreModule => EntityType::CoreModule,
    }
}

#[allow(clippy::too_many_arguments)]
fn translate_port(
    p: &Port,
    type_map: &HashMap<u32, component_ir::TypeId>,
    func_map: &HashMap<u32, component_ir::FuncId>,
    resource_map: &HashMap<u32, component_ir::ResourceId>,
    component_map: &HashMap<u32, component_ir::ComponentId>,
    instance_map: &HashMap<u32, component_ir::InstanceId>,
    src: &Program,
    dst: &mut Program,
    source_map: &mut HashMap<u32, SourceId>,
) -> Port {
    let origin_src = &p.origin.source;
    let translated_source = {
        if let Some(mapped) = source_map.get(&origin_src.as_u32()) {
            *mapped
        } else {
            let name = src
                .metadata
                .source(*origin_src)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| format!("<src#{}>", origin_src.as_u32()));
            let byte_len = src
                .metadata
                .source(*origin_src)
                .map(|s| s.byte_len)
                .unwrap_or(0);
            let new_id = dst.metadata.alloc_source(name, byte_len);
            source_map.insert(origin_src.as_u32(), new_id);
            new_id
        }
    };
    Port {
        id: p.id,
        direction: p.direction,
        name: p.name.clone(),
        entity: translate_entity(&p.entity, type_map, func_map, resource_map, component_map, instance_map),
        origin: Origin {
            source: translated_source,
            binary_range: p.origin.binary_range.clone(),
            span: p.origin.span,
            original_name: p.origin.original_name.clone(),
        },
    }
}

// Reconcile unused warnings: direction is referenced via Port fields.
#[allow(dead_code)]
fn _direction_marker(_: Direction) {}
#[allow(dead_code)]
fn _port_id_marker(_: PortId) {}
