//! Deterministic textual CSIR printer (design-doc §46).
//!
//! Walks every arena in insertion order and emits a stable textual
//! form. The output is intended to be diffable (for snapshot tests),
//! human-readable, and complete enough that losing the binary wouldn't
//! change what the printer could tell you about the program's shape.
//!
//! No `HashMap` iteration, no sorting that depends on `Debug` output —
//! determinism is a load-bearing property.

use std::fmt::Write;

use crate::arena::ArenaId;
use crate::component::{
    CanonicalOptions, Component, ComponentImplementation, Direction, EntityType, OpaqueKind,
    OpaqueSection, Port, StartMarker, StringEncoding,
};
use crate::ids::ComponentId;
use crate::instance::{Binding, BindingSource, Instance, InstanceExport};
use crate::interface::{Function, Resource};
use crate::metadata::Origin;
use crate::program::Program;
use crate::types::{PrimitiveType, Type};
use crate::world::{WorldEntity, WorldItem};

#[derive(Debug, Clone, Copy, Default)]
pub struct PrintOptions {
    /// When true, every entity renders its [`Origin`] on an attached
    /// line. Default off — snapshot tests opt in explicitly.
    pub origins: bool,
}

pub struct Printer<'p> {
    program: &'p Program,
    opts: PrintOptions,
}

impl<'p> Printer<'p> {
    pub fn new(program: &'p Program) -> Self {
        Self {
            program,
            opts: PrintOptions::default(),
        }
    }

    pub fn with_options(mut self, opts: PrintOptions) -> Self {
        self.opts = opts;
        self
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        self.render_header(&mut out);
        self.render_sources(&mut out);
        self.render_binaries(&mut out);
        self.render_types(&mut out);
        self.render_resources(&mut out);
        self.render_functions(&mut out);
        self.render_interfaces(&mut out);
        self.render_worlds(&mut out);
        self.render_components(&mut out);
        self.render_instances(&mut out);
        self.render_connections(&mut out);
        if let Some(root) = self.program.root() {
            let _ = writeln!(out, "root: $c{}", root.as_u32());
        }
        out
    }

    fn render_header(&self, out: &mut String) {
        let _ = writeln!(out, "; CSIR program");
        let _ = writeln!(
            out,
            ";   types={} resources={} functions={} interfaces={} worlds={}",
            self.program.types.len(),
            self.program.resources.len(),
            self.program.functions.len(),
            self.program.interfaces.len(),
            self.program.worlds.len(),
        );
        let _ = writeln!(
            out,
            ";   components={} instances={} connections={} binaries={} sources={}",
            self.program.components.len(),
            self.program.instances.len(),
            self.program.connections.len(),
            self.program.binaries.len(),
            self.program.metadata.sources().count(),
        );
        out.push('\n');
    }

    fn render_sources(&self, out: &mut String) {
        if self.program.metadata.sources().next().is_none() {
            return;
        }
        let _ = writeln!(out, "sources:");
        for (id, source) in self.program.metadata.sources() {
            let _ = writeln!(
                out,
                "  src#{}  {:?}  bytes={}",
                id.as_u32(),
                source.name,
                source.byte_len
            );
        }
        out.push('\n');
    }

    fn render_binaries(&self, out: &mut String) {
        if self.program.binaries.is_empty() {
            return;
        }
        let _ = writeln!(out, "binaries:");
        for (id, bin) in self.program.binaries.iter() {
            let parent = bin
                .parent
                .map(|p| format!(" parent=$c{}", p.as_u32()))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "  bin#{}  src#{}  len={}  range={}..{}{}",
                id.as_u32(),
                bin.source.as_u32(),
                bin.bytes.len(),
                bin.range.start,
                bin.range.end,
                parent,
            );
        }
        out.push('\n');
    }

    fn render_types(&self, out: &mut String) {
        if self.program.types.is_empty() {
            return;
        }
        let _ = writeln!(out, "types:");
        for (id, ty) in self.program.types.iter() {
            let rendered = render_type(self.program, ty);
            let _ = writeln!(out, "  %t{} = {}", id.as_u32(), rendered);
        }
        out.push('\n');
    }

    fn render_resources(&self, out: &mut String) {
        if self.program.resources.is_empty() {
            return;
        }
        let _ = writeln!(out, "resources:");
        for (id, resource) in self.program.resources.iter() {
            let name = resource
                .name
                .as_deref()
                .map(|n| format!(" @{}", n))
                .unwrap_or_default();
            let repr = resource
                .representation
                .map(|r| format!(" rep={}", r.as_str()))
                .unwrap_or_default();
            let dtor = resource
                .destructor
                .map(|f| format!(" dtor=%f{}", f.as_u32()))
                .unwrap_or_default();
            let _ = writeln!(out, "  #r{}{}{}{}", id.as_u32(), name, repr, dtor);
            self.render_origin(out, &resource.origin);
            let _ = resource; // keep clippy quiet when origins are off
        }
        out.push('\n');
    }

    fn render_functions(&self, out: &mut String) {
        if self.program.functions.is_empty() {
            return;
        }
        let _ = writeln!(out, "functions:");
        for (id, func) in self.program.functions.iter() {
            let _ = writeln!(
                out,
                "  %f{} = {}",
                id.as_u32(),
                render_function(func)
            );
            if let Some(opts) = &func.canonical_abi {
                let _ = writeln!(out, "    abi: {}", render_canonical(opts));
            }
            self.render_origin(out, &func.origin);
        }
        out.push('\n');
    }

    fn render_interfaces(&self, out: &mut String) {
        if self.program.interfaces.is_empty() {
            return;
        }
        let _ = writeln!(out, "interfaces:");
        for (id, iface) in self.program.interfaces.iter() {
            let _ = writeln!(
                out,
                "  @i{}{}",
                id.as_u32(),
                iface
                    .name
                    .as_deref()
                    .map(|n| format!(" {:?}", n))
                    .unwrap_or_default()
            );
            for f in &iface.functions {
                let _ = writeln!(out, "    func %f{}", f.as_u32());
            }
            for t in &iface.types {
                let _ = writeln!(out, "    type %t{}", t.as_u32());
            }
            for r in &iface.resources {
                let _ = writeln!(out, "    resource #r{}", r.as_u32());
            }
            self.render_origin(out, &iface.origin);
            let _ = iface;
        }
        out.push('\n');
    }

    fn render_worlds(&self, out: &mut String) {
        if self.program.worlds.is_empty() {
            return;
        }
        let _ = writeln!(out, "worlds:");
        for (id, world) in self.program.worlds.iter() {
            let _ = writeln!(
                out,
                "  @w{}{}",
                id.as_u32(),
                world
                    .name
                    .as_deref()
                    .map(|n| format!(" {:?}", n))
                    .unwrap_or_default()
            );
            for item in &world.imports {
                let _ = writeln!(out, "    import {}", render_world_item(item));
            }
            for item in &world.exports {
                let _ = writeln!(out, "    export {}", render_world_item(item));
            }
            self.render_origin(out, &world.origin);
            let _ = world;
        }
        out.push('\n');
    }

    fn render_components(&self, out: &mut String) {
        if self.program.components.is_empty() {
            return;
        }
        let _ = writeln!(out, "components:");
        for (id, comp) in self.program.components.iter() {
            self.render_component(out, id, comp);
        }
        out.push('\n');
    }

    fn render_component(&self, out: &mut String, id: ComponentId, comp: &Component) {
        let name = comp
            .name
            .as_deref()
            .map(|n| format!(" {:?}", n))
            .unwrap_or_default();
        let _ = writeln!(out, "  $c{}{}", id.as_u32(), name);
        let _ = writeln!(
            out,
            "    implementation: {}",
            render_implementation(&comp.implementation)
        );
        if !comp.features.render().is_empty() {
            let _ = writeln!(out, "    features: {}", comp.features.render());
        }
        for port in &comp.imports {
            let _ = writeln!(out, "    {}", render_port(port));
        }
        for port in &comp.exports {
            let _ = writeln!(out, "    {}", render_port(port));
        }
        for section in &comp.unknown_sections {
            let _ = writeln!(out, "    section {}", render_section(section));
        }
        if let Some(start) = &comp.start {
            let _ = writeln!(out, "    {}", render_start(start));
        }
        for nested in &comp.nested {
            let _ = writeln!(out, "    nested $c{}", nested.as_u32());
        }
        self.render_origin(out, &comp.origin);
    }

    fn render_instances(&self, out: &mut String) {
        if self.program.instances.is_empty() {
            return;
        }
        let _ = writeln!(out, "instances:");
        for (id, instance) in self.program.instances.iter() {
            self.render_instance(out, id, instance);
        }
        out.push('\n');
    }

    fn render_instance(
        &self,
        out: &mut String,
        id: crate::ids::InstanceId,
        instance: &Instance,
    ) {
        let name = instance
            .name
            .as_deref()
            .map(|n| format!(" {:?}", n))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "  %i{} = instantiate $c{}{}",
            id.as_u32(),
            instance.component.as_u32(),
            name,
        );
        for b in &instance.bindings {
            let _ = writeln!(out, "    bind {}", render_binding(b));
        }
        for e in &instance.exports {
            let _ = writeln!(out, "    export {}", render_instance_export(e));
        }
        self.render_origin(out, &instance.origin);
    }

    fn render_connections(&self, out: &mut String) {
        if self.program.connections.is_empty() {
            return;
        }
        let _ = writeln!(out, "connections:");
        for (id, c) in self.program.connections.iter() {
            let _ = writeln!(
                out,
                "  conn#{} %i{}.{} -> %i{}.{} ({:?})",
                id.as_u32(),
                c.producer.instance.as_u32(),
                c.producer.port.as_u32(),
                c.consumer.instance.as_u32(),
                c.consumer.port.as_u32(),
                c.compatibility,
            );
        }
        out.push('\n');
    }

    fn render_origin(&self, out: &mut String, origin: &Origin) {
        if !self.opts.origins {
            return;
        }
        let range = origin
            .binary_range
            .as_ref()
            .map(|r| format!("{}..{}", r.start, r.end))
            .unwrap_or_else(|| "-".to_string());
        let name = origin
            .original_name
            .as_deref()
            .map(|n| format!(" name={:?}", n))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "    ; origin src#{} range={}{}",
            origin.source.as_u32(),
            range,
            name
        );
    }
}

fn render_type(_program: &Program, ty: &Type) -> String {
    match ty {
        Type::Primitive(p) => p.as_str().to_string(),
        Type::List(t) => format!("list %t{}", t.as_u32()),
        Type::FixedLengthList(t, len) => format!("list[{}] %t{}", len, t.as_u32()),
        Type::Map(k, v) => format!("map<%t{}, %t{}>", k.as_u32(), v.as_u32()),
        Type::Tuple(elems) => {
            let parts: Vec<String> = elems.iter().map(|t| format!("%t{}", t.as_u32())).collect();
            format!("tuple({})", parts.join(", "))
        }
        Type::Record(fields) => {
            let parts: Vec<String> = fields
                .iter()
                .map(|f| format!("{}: %t{}", f.name, f.ty.as_u32()))
                .collect();
            format!("record {{ {} }}", parts.join(", "))
        }
        Type::Variant(cases) => {
            let parts: Vec<String> = cases
                .iter()
                .map(|c| match c.ty {
                    Some(t) => format!("{}(%t{})", c.name, t.as_u32()),
                    None => c.name.clone(),
                })
                .collect();
            format!("variant {{ {} }}", parts.join(" | "))
        }
        Type::Enum(names) => format!("enum {{ {} }}", names.join(", ")),
        Type::Flags(names) => format!("flags {{ {} }}", names.join(", ")),
        Type::Option(t) => format!("option %t{}", t.as_u32()),
        Type::Result { ok, err } => {
            let ok_s = ok
                .map(|t| format!("%t{}", t.as_u32()))
                .unwrap_or_else(|| "_".into());
            let err_s = err
                .map(|t| format!("%t{}", t.as_u32()))
                .unwrap_or_else(|| "_".into());
            format!("result<{}, {}>", ok_s, err_s)
        }
        Type::Own(r) => format!("own #r{}", r.as_u32()),
        Type::Borrow(r) => format!("borrow #r{}", r.as_u32()),
        Type::Future(inner) => match inner {
            Some(t) => format!("future %t{}", t.as_u32()),
            None => "future".to_string(),
        },
        Type::Stream(inner) => match inner {
            Some(t) => format!("stream %t{}", t.as_u32()),
            None => "stream".to_string(),
        },
        Type::Alias(target) => format!("alias %t{}", target.as_u32()),
    }
    .trim_end()
    .to_string()
}

#[allow(dead_code)]
fn primitive_name(p: PrimitiveType) -> &'static str {
    p.as_str()
}

fn render_function(func: &Function) -> String {
    let params: Vec<String> = func
        .params
        .iter()
        .map(|p| format!("{}: %t{}", p.name, p.ty.as_u32()))
        .collect();
    let results: Vec<String> = func
        .results
        .iter()
        .map(|r| match &r.name {
            Some(n) => format!("{}: %t{}", n, r.ty.as_u32()),
            None => format!("%t{}", r.ty.as_u32()),
        })
        .collect();
    let kind = if func.is_async { "async-func" } else { "func" };
    let prefix = format!("{} @{}", kind, func.name);
    if results.is_empty() {
        format!("{}({})", prefix, params.join(", "))
    } else {
        format!(
            "{}({}) -> ({})",
            prefix,
            params.join(", "),
            results.join(", ")
        )
    }
}

fn render_canonical(opts: &CanonicalOptions) -> String {
    let mut parts = Vec::new();
    parts.push(format!("string={}", opts.string_encoding.as_str()));
    if let Some(m) = opts.memory_core_index {
        parts.push(format!("memory=core#{}", m));
    }
    if let Some(r) = opts.realloc_core_index {
        parts.push(format!("realloc=core#{}", r));
    }
    if let Some(p) = opts.post_return_core_index {
        parts.push(format!("post-return=core#{}", p));
    }
    if let Some(c) = opts.callback_core_index {
        parts.push(format!("callback=core#{}", c));
    }
    if opts.is_async {
        parts.push("async".into());
    }
    if opts.gc {
        parts.push("gc".into());
    }
    if let Some(c) = opts.core_type_index {
        parts.push(format!("core-type=#{}", c));
    }
    parts.join(" ")
}

#[allow(dead_code)]
fn render_resource(resource: &Resource) -> String {
    let mut s = String::new();
    if let Some(n) = &resource.name {
        let _ = write!(s, " @{}", n);
    }
    if let Some(r) = resource.representation {
        let _ = write!(s, " rep={}", r.as_str());
    }
    if let Some(f) = resource.destructor {
        let _ = write!(s, " dtor=%f{}", f.as_u32());
    }
    s
}

fn render_world_item(item: &WorldItem) -> String {
    let entity = match &item.entity {
        WorldEntity::Interface(id) => format!("interface @i{}", id.as_u32()),
        WorldEntity::Function(id) => format!("func %f{}", id.as_u32()),
        WorldEntity::Type(id) => format!("type %t{}", id.as_u32()),
        WorldEntity::ComponentType(id) => format!("component-type %t{}", id.as_u32()),
    };
    format!("{:?} = {}", item.name, entity)
}

fn render_implementation(impl_: &ComponentImplementation) -> String {
    match impl_ {
        ComponentImplementation::Binary(id) => format!("binary bin#{}", id.as_u32()),
        ComponentImplementation::Synthetic => "synthetic".to_string(),
        ComponentImplementation::Adapter => "adapter".to_string(),
        ComponentImplementation::External => "external".to_string(),
    }
}

fn render_port(port: &Port) -> String {
    let dir = match port.direction {
        Direction::Import => "import",
        Direction::Export => "export",
    };
    format!(
        "{} port#{} {:?} = {}",
        dir,
        port.id.as_u32(),
        port.name,
        render_entity(&port.entity)
    )
}

fn render_entity(entity: &EntityType) -> String {
    match entity {
        EntityType::Function(id) => format!("func %f{}", id.as_u32()),
        EntityType::Interface(id) => format!("interface @i{}", id.as_u32()),
        EntityType::Resource(id) => format!("resource #r{}", id.as_u32()),
        EntityType::Component(id) => format!("component $c{}", id.as_u32()),
        EntityType::Instance(id) => format!("instance %i{}", id.as_u32()),
        EntityType::Value(id) => format!("value %t{}", id.as_u32()),
        EntityType::Type(id) => format!("type %t{}", id.as_u32()),
        EntityType::CoreModule => "core-module".to_string(),
    }
}

fn render_binding(b: &Binding) -> String {
    let supplier = match &b.supplier {
        BindingSource::InstanceExport { instance, name } => {
            format!("%i{}.{:?}", instance.as_u32(), name)
        }
        BindingSource::Entity(e) => render_entity(e),
    };
    format!("port#{} <- {}", b.import_port.as_u32(), supplier)
}

fn render_instance_export(e: &InstanceExport) -> String {
    format!("{:?} = {}", e.name, render_entity(&e.entity))
}

fn render_section(s: &OpaqueSection) -> String {
    let kind = match s.kind {
        OpaqueKind::Custom => "custom".to_string(),
        OpaqueKind::CoreModule => "core-module".to_string(),
        OpaqueKind::Unknown(id) => format!("unknown(id={})", id),
    };
    match &s.label {
        Some(l) => format!("{} {:?} range={}..{}", kind, l, s.range.start, s.range.end),
        None => format!("{} range={}..{}", kind, s.range.start, s.range.end),
    }
}

fn render_start(s: &StartMarker) -> String {
    format!(
        "start func-index={} args={} results={}",
        s.func_index, s.argument_count, s.result_count
    )
}

#[allow(dead_code)]
fn string_encoding_label(e: StringEncoding) -> &'static str {
    e.as_str()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::{Component, ComponentImplementation};
    use crate::features::TargetFeatures;
    use crate::interface::Resource;
    use crate::metadata::Origin;
    use crate::program::Program;
    use crate::types::{PrimitiveType, Type};

    #[test]
    fn empty_program_renders_header() {
        let p = Program::new();
        let out = Printer::new(&p).render();
        assert!(out.contains("CSIR program"));
    }

    #[test]
    fn tiny_program_prints_deterministically() {
        let mut p = Program::new();
        let s = p.metadata.alloc_source("hand.wasm".into(), 0);
        let origin = Origin::from_source(s, 0..0);
        let rid = p.resources.alloc(Resource {
            name: Some("handle".into()),
            representation: None,
            destructor: None,
            origin: origin.clone(),
        });
        p.types.alloc(Type::Primitive(PrimitiveType::U32));
        p.types.alloc(Type::Own(rid));
        let _ = p.components.alloc(Component {
            name: Some("example".into()),
            imports: Vec::new(),
            exports: Vec::new(),
            implementation: ComponentImplementation::Synthetic,
            start: None,
            origin: origin.clone(),
            features: TargetFeatures::empty(),
            unknown_sections: Vec::new(),
            nested: Vec::new(),
        });
        let a = Printer::new(&p).render();
        let b = Printer::new(&p).render();
        assert_eq!(a, b, "printer must be deterministic across repeated runs");
        assert!(a.contains("%t0 = u32"));
        assert!(a.contains("%t1 = own #r0"));
        assert!(a.contains("$c0 \"example\""));
    }

    #[test]
    fn json_output_is_deterministic_and_parseable() {
        let mut p = Program::new();
        let _ = p.types.alloc(Type::Primitive(PrimitiveType::U32));
        let a = to_json(&p);
        let b = to_json(&p);
        assert_eq!(a, b);
        assert!(a.starts_with("{"));
        assert!(a.ends_with("}"));
        // Shape probe: counts are keys.
        assert!(a.contains("\"types\""));
        assert!(a.contains("\"components\""));
    }
}

/// Deterministic JSON representation of a program's shape — a flat
/// per-arena snapshot with insertion-order IDs. Intended for diffing
/// and tooling; the textual `Printer` remains the authoritative
/// human-facing form. No HashMap iteration anywhere in this path.
pub fn to_json(program: &Program) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(1024);
    out.push_str("{\n");
    writeln!(out, "  \"root\": {},", json_opt_u32(program.root().map(|r| r.index()))).unwrap();
    writeln!(out, "  \"types\": {},", program.types.len()).unwrap();
    writeln!(out, "  \"packages\": {},", program.packages.len()).unwrap();
    writeln!(out, "  \"interfaces\": {},", program.interfaces.len()).unwrap();
    writeln!(out, "  \"worlds\": {},", program.worlds.len()).unwrap();
    writeln!(out, "  \"functions\": {},", program.functions.len()).unwrap();
    writeln!(out, "  \"resources\": {},", program.resources.len()).unwrap();
    writeln!(out, "  \"instances\": {},", program.instances.len()).unwrap();
    writeln!(out, "  \"connections\": {},", program.connections.len()).unwrap();
    writeln!(out, "  \"binaries\": {},", program.binaries.len()).unwrap();
    out.push_str("  \"components\": [\n");
    let component_entries: Vec<String> = program
        .components
        .iter()
        .map(|(id, c)| {
            format!(
                "    {{ \"id\": {}, \"name\": {}, \"imports\": {}, \"exports\": {}, \"nested\": {} }}",
                id.index(),
                json_opt_str(c.name.as_deref()),
                c.imports.len(),
                c.exports.len(),
                c.nested.len(),
            )
        })
        .collect();
    out.push_str(&component_entries.join(",\n"));
    if !component_entries.is_empty() {
        out.push('\n');
    }
    out.push_str("  ]\n");
    out.push('}');
    out
}

fn json_opt_u32(x: Option<u32>) -> String {
    match x {
        Some(v) => v.to_string(),
        None => "null".to_string(),
    }
}

fn json_opt_str(x: Option<&str>) -> String {
    match x {
        Some(s) => {
            let mut out = String::from("\"");
            for ch in s.chars() {
                match ch {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if (c as u32) < 0x20 => {
                        write!(out, "\\u{:04x}", c as u32).unwrap();
                    }
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        }
        None => "null".to_string(),
    }
}
