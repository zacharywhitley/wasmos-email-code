//! CSIR structural verifier (design-doc §22).
//!
//! Phase 1 checks referential integrity, resource integrity, instance
//! integrity, and export integrity. Feature integrity is advisory — we
//! record which features appear but don't reject.
//!
//! The verifier is pure: `&Program` in, list of errors out. It does
//! not early-exit, so one run surfaces as many problems as possible.

use thiserror::Error;

use crate::component::{Component, Direction, EntityType, Port};
use crate::connection::{Compatibility, Connection, Endpoint};
use crate::ids::{
    ComponentId, ConnectionId, InstanceId, InterfaceId, PortId, SourceId, TypeId, WorldId,
};
use crate::instance::{Binding, BindingSource, Instance};
use crate::interface::Interface;
use crate::program::Program;
use crate::types::Type;
use crate::world::{World, WorldEntity};

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum VerifyError {
    #[error("component {component:?} references {kind} id {id} which does not exist")]
    DanglingComponentRef {
        component: ComponentId,
        kind: &'static str,
        id: u32,
    },
    #[error("type {ty:?} references dangling type id {id}")]
    DanglingTypeRef { ty: TypeId, id: u32 },
    #[error("type {ty:?} uses resource id {resource} which has not been declared")]
    DanglingResource { ty: TypeId, resource: u32 },
    #[error("interface {interface:?} references {kind} id {id} which does not exist")]
    DanglingInterfaceRef {
        interface: InterfaceId,
        kind: &'static str,
        id: u32,
    },
    #[error("world {world:?} references {kind} id {id} which does not exist")]
    DanglingWorldRef {
        world: WorldId,
        kind: &'static str,
        id: u32,
    },
    #[error("instance {instance:?} binds port {port} on component {component:?} which has no such import")]
    UnknownImportPort {
        instance: InstanceId,
        component: ComponentId,
        port: u32,
    },
    #[error("instance {instance:?} supplies instance {supplied:?} which does not exist")]
    DanglingBindingInstance {
        instance: InstanceId,
        supplied: InstanceId,
    },
    #[error("instance {instance:?} references component id {component} which does not exist")]
    DanglingInstanceComponent { instance: InstanceId, component: u32 },
    #[error("component {component:?} nested child id {id} does not exist")]
    DanglingNestedComponent { component: ComponentId, id: u32 },
    #[error("origin references source id {id} which has not been registered")]
    DanglingOrigin { id: u32 },
    #[error("port {port:?} on component {component:?} is {direction}")]
    PortDirectionMismatch {
        component: ComponentId,
        port: PortId,
        direction: &'static str,
    },
    #[error("connection {connection:?} references instance id {id} which does not exist")]
    DanglingConnectionInstance { connection: ConnectionId, id: u32 },
    #[error("connection {connection:?} endpoint port {port} not on instance's component")]
    ConnectionPortNotOnComponent {
        connection: ConnectionId,
        port: u32,
    },
    #[error("connection {connection:?} producer must be an export; port {port} is {direction}")]
    ConnectionProducerNotExport {
        connection: ConnectionId,
        port: u32,
        direction: &'static str,
    },
    #[error("connection {connection:?} consumer must be an import; port {port} is {direction}")]
    ConnectionConsumerNotImport {
        connection: ConnectionId,
        port: u32,
        direction: &'static str,
    },
    #[error(
        "connection {connection:?} type-incompatible: producer {producer_kind} vs consumer {consumer_kind}"
    )]
    ConnectionTypeMismatch {
        connection: ConnectionId,
        producer_kind: &'static str,
        consumer_kind: &'static str,
    },
    #[error("connection {connection:?} resource-identity mismatch: producer resource {producer} ≠ consumer resource {consumer}")]
    ConnectionResourceIdentityMismatch {
        connection: ConnectionId,
        producer: u32,
        consumer: u32,
    },
}

pub fn verify(program: &Program) -> Result<(), Vec<VerifyError>> {
    let mut errors = Vec::new();
    verify_types(program, &mut errors);
    verify_interfaces(program, &mut errors);
    verify_worlds(program, &mut errors);
    verify_components(program, &mut errors);
    verify_instances(program, &mut errors);
    verify_connections(program, &mut errors);
    verify_origins(program, &mut errors);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn verify_connections(program: &Program, errors: &mut Vec<VerifyError>) {
    for (conn_id, conn) in program.connections.iter() {
        verify_connection(program, conn_id, conn, errors);
    }
}

fn verify_connection(
    program: &Program,
    conn_id: ConnectionId,
    conn: &Connection,
    errors: &mut Vec<VerifyError>,
) {
    let producer_port =
        resolve_endpoint_port(program, conn_id, &conn.producer, errors);
    let consumer_port =
        resolve_endpoint_port(program, conn_id, &conn.consumer, errors);
    let (Some(producer_port), Some(consumer_port)) = (producer_port, consumer_port) else {
        return;
    };
    if producer_port.direction != Direction::Export {
        errors.push(VerifyError::ConnectionProducerNotExport {
            connection: conn_id,
            port: producer_port.id.as_u32(),
            direction: producer_port.direction.as_str(),
        });
    }
    if consumer_port.direction != Direction::Import {
        errors.push(VerifyError::ConnectionConsumerNotImport {
            connection: conn_id,
            port: consumer_port.id.as_u32(),
            direction: consumer_port.direction.as_str(),
        });
    }
    check_endpoint_compatibility(program, conn_id, producer_port, consumer_port, conn, errors);
}

fn resolve_endpoint_port<'p>(
    program: &'p Program,
    conn_id: ConnectionId,
    endpoint: &Endpoint,
    errors: &mut Vec<VerifyError>,
) -> Option<&'p Port> {
    if !program.instances.contains(endpoint.instance) {
        errors.push(VerifyError::DanglingConnectionInstance {
            connection: conn_id,
            id: endpoint.instance.as_u32(),
        });
        return None;
    }
    let instance = &program.instances[endpoint.instance];
    let component = &program.components[instance.component];
    let port = component
        .imports
        .iter()
        .chain(component.exports.iter())
        .find(|p| p.id == endpoint.port);
    if port.is_none() {
        errors.push(VerifyError::ConnectionPortNotOnComponent {
            connection: conn_id,
            port: endpoint.port.as_u32(),
        });
    }
    port
}

fn check_endpoint_compatibility(
    program: &Program,
    conn_id: ConnectionId,
    producer: &Port,
    consumer: &Port,
    conn: &Connection,
    errors: &mut Vec<VerifyError>,
) {
    let p_kind = entity_kind(&producer.entity);
    let c_kind = entity_kind(&consumer.entity);
    if p_kind != c_kind {
        if matches!(conn.compatibility, Compatibility::Exact) {
            errors.push(VerifyError::ConnectionTypeMismatch {
                connection: conn_id,
                producer_kind: p_kind,
                consumer_kind: c_kind,
            });
        }
        return;
    }
    // Nominal resource identity preservation (design §13 + §61).
    if let (EntityType::Resource(p), EntityType::Resource(c)) =
        (&producer.entity, &consumer.entity)
    {
        if p != c {
            errors.push(VerifyError::ConnectionResourceIdentityMismatch {
                connection: conn_id,
                producer: p.as_u32(),
                consumer: c.as_u32(),
            });
        }
    }
    // Function signatures must share a FuncId; adapter-mediated edges
    // are handled by Compatibility::AdaptedViaAdapter.
    if let (EntityType::Function(p), EntityType::Function(c)) =
        (&producer.entity, &consumer.entity)
    {
        if p != c && matches!(conn.compatibility, Compatibility::Exact) {
            // Only flag if both functions exist and have divergent
            // shapes; alias-canonicalization (Phase 4.3) will shrink
            // the "same signature, different IDs" case.
            if program.functions.contains(*p) && program.functions.contains(*c) {
                let pf = &program.functions[*p];
                let cf = &program.functions[*c];
                if pf.params.len() != cf.params.len() || pf.results.len() != cf.results.len() {
                    errors.push(VerifyError::ConnectionTypeMismatch {
                        connection: conn_id,
                        producer_kind: "function",
                        consumer_kind: "function",
                    });
                }
            }
        }
    }
    let _ = program;
}

fn entity_kind(e: &EntityType) -> &'static str {
    match e {
        EntityType::Function(_) => "function",
        EntityType::Interface(_) => "interface",
        EntityType::Resource(_) => "resource",
        EntityType::Component(_) => "component",
        EntityType::Instance(_) => "instance",
        EntityType::Value(_) => "value",
        EntityType::Type(_) => "type",
        EntityType::CoreModule => "core-module",
    }
}

fn verify_types(program: &Program, errors: &mut Vec<VerifyError>) {
    for (ty_id, ty) in program.types.iter() {
        let mut check_t = |t: TypeId| {
            if !program.types.contains(t) {
                errors.push(VerifyError::DanglingTypeRef {
                    ty: ty_id,
                    id: t.as_u32(),
                });
            }
        };
        match ty {
            Type::Primitive(_) | Type::Enum(_) | Type::Flags(_) => {}
            Type::List(inner) | Type::FixedLengthList(inner, _) | Type::Option(inner) => {
                check_t(*inner);
            }
            Type::Map(k, v) => {
                check_t(*k);
                check_t(*v);
            }
            Type::Tuple(elems) => {
                for e in elems {
                    check_t(*e);
                }
            }
            Type::Record(fields) => {
                for f in fields {
                    check_t(f.ty);
                }
            }
            Type::Variant(cases) => {
                for c in cases {
                    if let Some(t) = c.ty {
                        check_t(t);
                    }
                }
            }
            Type::Result { ok, err } => {
                if let Some(t) = ok {
                    check_t(*t);
                }
                if let Some(t) = err {
                    check_t(*t);
                }
            }
            Type::Own(r) | Type::Borrow(r) => {
                if !program.resources.contains(*r) {
                    errors.push(VerifyError::DanglingResource {
                        ty: ty_id,
                        resource: r.as_u32(),
                    });
                }
            }
            Type::Future(inner) | Type::Stream(inner) => {
                if let Some(t) = inner {
                    check_t(*t);
                }
            }
            Type::Alias(target) => check_t(*target),
        }
    }
}

fn verify_interfaces(program: &Program, errors: &mut Vec<VerifyError>) {
    for (iface_id, iface) in program.interfaces.iter() {
        verify_interface(program, iface_id, iface, errors);
    }
}

fn verify_interface(
    program: &Program,
    iface_id: InterfaceId,
    iface: &Interface,
    errors: &mut Vec<VerifyError>,
) {
    for f in &iface.functions {
        if !program.functions.contains(*f) {
            errors.push(VerifyError::DanglingInterfaceRef {
                interface: iface_id,
                kind: "func",
                id: f.as_u32(),
            });
        }
    }
    for t in &iface.types {
        if !program.types.contains(*t) {
            errors.push(VerifyError::DanglingInterfaceRef {
                interface: iface_id,
                kind: "type",
                id: t.as_u32(),
            });
        }
    }
    for r in &iface.resources {
        if !program.resources.contains(*r) {
            errors.push(VerifyError::DanglingInterfaceRef {
                interface: iface_id,
                kind: "resource",
                id: r.as_u32(),
            });
        }
    }
}

fn verify_worlds(program: &Program, errors: &mut Vec<VerifyError>) {
    for (world_id, world) in program.worlds.iter() {
        verify_world(program, world_id, world, errors);
    }
}

fn verify_world(
    program: &Program,
    world_id: WorldId,
    world: &World,
    errors: &mut Vec<VerifyError>,
) {
    for item in world.imports.iter().chain(world.exports.iter()) {
        match &item.entity {
            WorldEntity::Interface(id) => {
                if !program.interfaces.contains(*id) {
                    errors.push(VerifyError::DanglingWorldRef {
                        world: world_id,
                        kind: "interface",
                        id: id.as_u32(),
                    });
                }
            }
            WorldEntity::Function(id) => {
                if !program.functions.contains(*id) {
                    errors.push(VerifyError::DanglingWorldRef {
                        world: world_id,
                        kind: "func",
                        id: id.as_u32(),
                    });
                }
            }
            WorldEntity::Type(id) | WorldEntity::ComponentType(id) => {
                if !program.types.contains(*id) {
                    errors.push(VerifyError::DanglingWorldRef {
                        world: world_id,
                        kind: "type",
                        id: id.as_u32(),
                    });
                }
            }
        }
    }
}

fn verify_components(program: &Program, errors: &mut Vec<VerifyError>) {
    for (component_id, component) in program.components.iter() {
        verify_component(program, component_id, component, errors);
    }
}

fn verify_component(
    program: &Program,
    component_id: ComponentId,
    component: &Component,
    errors: &mut Vec<VerifyError>,
) {
    for nested in &component.nested {
        if !program.components.contains(*nested) {
            errors.push(VerifyError::DanglingNestedComponent {
                component: component_id,
                id: nested.as_u32(),
            });
        }
    }
    for port in component.imports.iter().chain(component.exports.iter()) {
        verify_port(program, component_id, port, errors);
    }
}

fn verify_port(
    program: &Program,
    component_id: ComponentId,
    port: &Port,
    errors: &mut Vec<VerifyError>,
) {
    let (what, id, ok) = match &port.entity {
        EntityType::Function(id) => ("func", id.as_u32(), program.functions.contains(*id)),
        EntityType::Interface(id) => ("interface", id.as_u32(), program.interfaces.contains(*id)),
        EntityType::Resource(id) => ("resource", id.as_u32(), program.resources.contains(*id)),
        EntityType::Component(id) => ("component", id.as_u32(), program.components.contains(*id)),
        EntityType::Instance(id) => ("instance", id.as_u32(), program.instances.contains(*id)),
        EntityType::Value(id) | EntityType::Type(id) => {
            ("type", id.as_u32(), program.types.contains(*id))
        }
        EntityType::CoreModule => ("core-module", 0, true),
    };
    if !ok {
        errors.push(VerifyError::DanglingComponentRef {
            component: component_id,
            kind: what,
            id,
        });
    }
}

fn verify_instances(program: &Program, errors: &mut Vec<VerifyError>) {
    for (instance_id, instance) in program.instances.iter() {
        verify_instance(program, instance_id, instance, errors);
    }
}

fn verify_instance(
    program: &Program,
    instance_id: InstanceId,
    instance: &Instance,
    errors: &mut Vec<VerifyError>,
) {
    if !program.components.contains(instance.component) {
        errors.push(VerifyError::DanglingInstanceComponent {
            instance: instance_id,
            component: instance.component.as_u32(),
        });
        return;
    }
    let component = &program.components[instance.component];
    for binding in &instance.bindings {
        verify_binding(program, instance_id, instance, component, binding, errors);
    }
}

fn verify_binding(
    program: &Program,
    instance_id: InstanceId,
    instance: &Instance,
    component: &Component,
    binding: &Binding,
    errors: &mut Vec<VerifyError>,
) {
    if !component.imports.iter().any(|p| p.id == binding.import_port) {
        errors.push(VerifyError::UnknownImportPort {
            instance: instance_id,
            component: instance.component,
            port: binding.import_port.as_u32(),
        });
    }
    if let BindingSource::InstanceExport { instance: id, .. } = &binding.supplier {
        if !program.instances.contains(*id) {
            errors.push(VerifyError::DanglingBindingInstance {
                instance: instance_id,
                supplied: *id,
            });
        }
    }
}

fn verify_origins(program: &Program, errors: &mut Vec<VerifyError>) {
    let mut seen = std::collections::BTreeSet::<u32>::new();
    let mut check = |source: SourceId, seen: &mut std::collections::BTreeSet<u32>| {
        if seen.insert(source.as_u32()) && !program.metadata.contains_source(source) {
            errors.push(VerifyError::DanglingOrigin {
                id: source.as_u32(),
            });
        }
    };
    for (_, c) in program.components.iter() {
        check(c.origin.source, &mut seen);
    }
    for (_, i) in program.instances.iter() {
        check(i.origin.source, &mut seen);
    }
    for (_, i) in program.interfaces.iter() {
        check(i.origin.source, &mut seen);
    }
    for (_, w) in program.worlds.iter() {
        check(w.origin.source, &mut seen);
    }
    for (_, f) in program.functions.iter() {
        check(f.origin.source, &mut seen);
    }
    for (_, r) in program.resources.iter() {
        check(r.origin.source, &mut seen);
    }
    for (_, c) in program.connections.iter() {
        check(c.origin.source, &mut seen);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arena::ArenaId;
    use crate::component::{Component, ComponentImplementation, EntityType};
    use crate::features::TargetFeatures;
    use crate::ids::{PortId, ResourceId};
    use crate::instance::{Binding, BindingSource, Instance};
    use crate::interface::Resource;
    use crate::metadata::Origin;
    use crate::program::Program;
    use crate::types::{PrimitiveType, Type};

    fn seed_origin(p: &mut Program) -> Origin {
        let s = p.metadata.alloc_source("test".into(), 0);
        Origin::from_source(s, 0..0)
    }

    #[test]
    fn empty_program_verifies() {
        let p = Program::new();
        assert_eq!(verify(&p), Ok(()));
    }

    #[test]
    fn own_of_nonexistent_resource_is_rejected() {
        let mut p = Program::new();
        let bogus = <ResourceId as ArenaId>::from_index(99);
        let _ty = p.types.alloc(Type::Own(bogus));
        let errs = verify(&p).unwrap_err();
        assert!(errs.iter().any(|e| matches!(e, VerifyError::DanglingResource { .. })));
    }

    #[test]
    fn component_with_valid_resource_verifies() {
        let mut p = Program::new();
        let origin = seed_origin(&mut p);
        let rid = p.resources.alloc(Resource {
            name: None,
            representation: None,
            destructor: None,
            origin: origin.clone(),
        });
        p.types.alloc(Type::Own(rid));
        p.types.alloc(Type::Borrow(rid));
        p.types.alloc(Type::Primitive(PrimitiveType::U32));
        verify(&p).expect("hand-built program should verify");
    }

    #[test]
    fn instance_binding_to_missing_port_is_rejected() {
        let mut p = Program::new();
        let origin = seed_origin(&mut p);
        let component = p.components.alloc(Component {
            name: None,
            imports: Vec::new(),
            exports: Vec::new(),
            implementation: ComponentImplementation::Synthetic,
            start: None,
            origin: origin.clone(),
            features: TargetFeatures::empty(),
            unknown_sections: Vec::new(),
            nested: Vec::new(),
        });
        let bogus_port = <PortId as ArenaId>::from_index(999);
        let ty = p.types.alloc(Type::Primitive(PrimitiveType::U32));
        let _ = p.instances.alloc(Instance {
            component,
            bindings: vec![Binding {
                import_port: bogus_port,
                supplier: BindingSource::Entity(EntityType::Value(ty)),
                origin: origin.clone(),
            }],
            origin: origin.clone(),
            name: None,
            exports: Vec::new(),
        });
        let errs = verify(&p).unwrap_err();
        assert!(errs
            .iter()
            .any(|e| matches!(e, VerifyError::UnknownImportPort { .. })));
    }

    fn mk_connected_pair(p: &mut Program) -> (ConnectionId, InstanceId, InstanceId, PortId, PortId) {
        use crate::connection::{Connection, Endpoint};
        let origin = seed_origin(p);
        let func = p.functions.alloc(crate::interface::Function {
            name: "f".into(),
            params: Vec::new(),
            results: Vec::new(),
            is_async: false,
            canonical_abi: None,
            origin: origin.clone(),
        });
        let producer_port_id = <PortId as ArenaId>::from_index(0);
        let consumer_port_id = <PortId as ArenaId>::from_index(0);
        let producer_component = p.components.alloc(Component {
            name: None,
            imports: Vec::new(),
            exports: vec![Port {
                id: producer_port_id,
                direction: Direction::Export,
                name: "f".into(),
                entity: EntityType::Function(func),
                origin: origin.clone(),
            }],
            implementation: ComponentImplementation::Synthetic,
            start: None,
            origin: origin.clone(),
            features: TargetFeatures::empty(),
            unknown_sections: Vec::new(),
            nested: Vec::new(),
        });
        let consumer_component = p.components.alloc(Component {
            name: None,
            imports: vec![Port {
                id: consumer_port_id,
                direction: Direction::Import,
                name: "f".into(),
                entity: EntityType::Function(func),
                origin: origin.clone(),
            }],
            exports: Vec::new(),
            implementation: ComponentImplementation::Synthetic,
            start: None,
            origin: origin.clone(),
            features: TargetFeatures::empty(),
            unknown_sections: Vec::new(),
            nested: Vec::new(),
        });
        let producer_instance = p.instances.alloc(Instance {
            component: producer_component,
            bindings: Vec::new(),
            origin: origin.clone(),
            name: None,
            exports: Vec::new(),
        });
        let consumer_instance = p.instances.alloc(Instance {
            component: consumer_component,
            bindings: Vec::new(),
            origin: origin.clone(),
            name: None,
            exports: Vec::new(),
        });
        let conn = p.connections.alloc(Connection {
            producer: Endpoint {
                instance: producer_instance,
                port: producer_port_id,
            },
            consumer: Endpoint {
                instance: consumer_instance,
                port: consumer_port_id,
            },
            compatibility: Compatibility::Exact,
            origin,
        });
        (
            conn,
            producer_instance,
            consumer_instance,
            producer_port_id,
            consumer_port_id,
        )
    }

    #[test]
    fn valid_function_connection_verifies() {
        let mut p = Program::new();
        mk_connected_pair(&mut p);
        verify(&p).expect("well-formed connection verifies");
    }

    #[test]
    fn connection_with_swapped_direction_is_rejected() {
        use crate::connection::{Connection, Endpoint};
        let mut p = Program::new();
        let (_old_conn, prod_inst, cons_inst, prod_port, cons_port) =
            mk_connected_pair(&mut p);
        // delete the good one by rebuilding fresh program and installing
        // a swapped-direction connection instead.
        let mut p2 = Program::new();
        let (_c, pi, ci, pp, cp) = mk_connected_pair(&mut p2);
        let origin = seed_origin(&mut p2);
        p2.connections.alloc(Connection {
            producer: Endpoint {
                instance: ci,
                port: cp,
            },
            consumer: Endpoint {
                instance: pi,
                port: pp,
            },
            compatibility: Compatibility::Exact,
            origin,
        });
        let errs = verify(&p2).unwrap_err();
        assert!(errs.iter().any(|e| matches!(
            e,
            VerifyError::ConnectionProducerNotExport { .. }
                | VerifyError::ConnectionConsumerNotImport { .. }
        )));
        let _ = (prod_inst, cons_inst, prod_port, cons_port);
    }

    #[test]
    fn connection_to_missing_instance_is_rejected() {
        use crate::connection::{Connection, Endpoint};
        let mut p = Program::new();
        let origin = seed_origin(&mut p);
        p.connections.alloc(Connection {
            producer: Endpoint {
                instance: <InstanceId as ArenaId>::from_index(99),
                port: <PortId as ArenaId>::from_index(0),
            },
            consumer: Endpoint {
                instance: <InstanceId as ArenaId>::from_index(100),
                port: <PortId as ArenaId>::from_index(0),
            },
            compatibility: Compatibility::Exact,
            origin,
        });
        let errs = verify(&p).unwrap_err();
        assert!(errs
            .iter()
            .any(|e| matches!(e, VerifyError::DanglingConnectionInstance { .. })));
    }

    #[test]
    fn dangling_origin_source_is_rejected() {
        let mut p = Program::new();
        let bogus_source = <SourceId as ArenaId>::from_index(42);
        let origin = Origin::from_source(bogus_source, 0..0);
        p.components.alloc(Component {
            name: None,
            imports: Vec::new(),
            exports: Vec::new(),
            implementation: ComponentImplementation::Synthetic,
            start: None,
            origin,
            features: TargetFeatures::empty(),
            unknown_sections: Vec::new(),
            nested: Vec::new(),
        });
        let errs = verify(&p).unwrap_err();
        assert!(errs
            .iter()
            .any(|e| matches!(e, VerifyError::DanglingOrigin { .. })));
    }
}
