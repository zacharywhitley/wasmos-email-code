//! Compact text renderer for the IR. Not a WIT printer — this is a
//! diagnostic view aimed at pass authors. Output is stable per IR
//! shape so it can back golden tests.

use std::fmt::Write as _;

use crate::ir::{
    Alias, ArenaId, Component, ComponentExportTarget, ComponentFunc, ComponentType,
    ComponentValType, CoreFunc, CoreInstance, PrimitiveValType,
};

pub fn render(c: &Component) -> String {
    let mut out = String::new();

    if !c.component_types.is_empty() {
        let _ = writeln!(out, "; component types");
        for (id, ty) in c.component_types.iter() {
            let _ = writeln!(out, "type ct{} = {}", id.index(), render_type(ty));
        }
    }
    if !c.imports.is_empty() {
        let _ = writeln!(out, "; imports");
        for (id, imp) in c.imports.iter() {
            let _ = writeln!(
                out,
                "import imp{} {:?}: {:?}",
                id.index(),
                imp.name,
                imp.type_ref
            );
        }
    }
    if !c.core_modules.is_empty() {
        let _ = writeln!(out, "; core modules");
        for (id, m) in c.core_modules.iter() {
            let _ = writeln!(out, "core-module cm{} ({} B)", id.index(), m.bytes.len());
        }
    }
    if !c.nested_components.is_empty() {
        let _ = writeln!(out, "; nested components (opaque)");
        for (id, nc) in c.nested_components.iter() {
            let _ = writeln!(
                out,
                "nested-component nc{} ({} B)",
                id.index(),
                nc.bytes.len()
            );
        }
    }
    if !c.core_instances.is_empty() {
        let _ = writeln!(out, "; core instances");
        for (id, inst) in c.core_instances.iter() {
            let s = match inst {
                CoreInstance::Instantiate { module, args } => {
                    let mut argstr = String::new();
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            argstr.push_str(", ");
                        }
                        let _ = write!(argstr, "{}: ci{}", a.name, a.instance.index());
                    }
                    format!(
                        "instantiate cm{} with [{argstr}]",
                        module.index()
                    )
                }
                CoreInstance::FromExports { items } => {
                    let mut s = String::from("from-exports [");
                    for (i, it) in items.iter().enumerate() {
                        if i > 0 {
                            s.push_str(", ");
                        }
                        let _ = write!(s, "{}:{:?}={}", it.name, it.kind, it.index);
                    }
                    s.push(']');
                    s
                }
            };
            let _ = writeln!(out, "core-instance ci{} = {s}", id.index());
        }
    }
    if !c.aliases.is_empty() {
        let _ = writeln!(out, "; aliases");
        for (id, a) in c.aliases.iter() {
            let s = match a {
                Alias::CoreInstanceExport {
                    instance,
                    kind,
                    name,
                } => format!(
                    "core-instance-export ci{} \"{name}\" as {kind:?}",
                    instance.index()
                ),
                Alias::InstanceExport {
                    instance_index,
                    kind,
                    name,
                } => format!(
                    "instance-export ci{} \"{name}\" as {kind:?}",
                    instance_index
                ),
                Alias::Outer { kind, count, index } => {
                    format!("outer {kind:?} count={count} index={index}")
                }
            };
            let _ = writeln!(out, "alias a{} = {s}", id.index());
        }
    }
    if !c.core_funcs.is_empty() {
        let _ = writeln!(out, "; core funcs");
        for (id, cf) in c.core_funcs.iter() {
            let s = match cf {
                CoreFunc::Alias(a) => format!("alias-of a{}", a.index()),
                CoreFunc::Lower(l) => format!(
                    "lower cf{} options={:?}",
                    l.func.index(),
                    l.options
                ),
                CoreFunc::ResourceNew(ty) => format!("resource.new ct{}", ty.index()),
                CoreFunc::ResourceDrop(ty) => format!("resource.drop ct{}", ty.index()),
                CoreFunc::ResourceRep(ty) => format!("resource.rep ct{}", ty.index()),
                CoreFunc::Canonical(op) => format!("canonical {op:?}"),
            };
            let _ = writeln!(out, "core-func corefn{} = {s}", id.index());
        }
    }
    if !c.component_funcs.is_empty() {
        let _ = writeln!(out, "; component funcs");
        for (id, cf) in c.component_funcs.iter() {
            let s = match cf {
                ComponentFunc::Lift(l) => format!(
                    "lift corefn{} : ct{} options={:?}",
                    l.core_func.index(),
                    l.ty.index(),
                    l.options
                ),
                ComponentFunc::Import(iid) => format!("import imp{}", iid.index()),
                ComponentFunc::Alias(a) => format!("alias-of a{}", a.index()),
            };
            let _ = writeln!(out, "component-func cf{} = {s}", id.index());
        }
    }
    if !c.exports.is_empty() {
        let _ = writeln!(out, "; exports");
        for (id, e) in c.exports.iter() {
            let target = match e.target {
                ComponentExportTarget::Func(cf) => format!("cf{}", cf.index()),
                ComponentExportTarget::Type(ct) => format!("ct{}", ct.index()),
                ComponentExportTarget::Module(m) => format!("cmod{}", m.index()),
                ComponentExportTarget::Instance(i) => format!("cinst{}", i.index()),
                ComponentExportTarget::Component(n) => format!("nested{}", n.index()),
                ComponentExportTarget::Raw { kind, index } => {
                    format!("raw({kind:?}, idx={index})")
                }
            };
            let _ = writeln!(
                out,
                "export e{} {:?} = {target} ({:?})",
                id.index(),
                e.name,
                e.kind
            );
        }
    }
    if !c.custom_sections.is_empty() {
        let _ = writeln!(out, "; custom sections");
        for cs in &c.custom_sections {
            let _ = writeln!(
                out,
                "custom \"{}\" ({} B)",
                cs.name,
                cs.data.len()
            );
        }
    }
    out
}

fn render_type(ty: &ComponentType) -> String {
    match ty {
        ComponentType::Func(ft) => {
            let mut s = String::from("func(");
            for (i, p) in ft.params.iter().enumerate() {
                if i > 0 {
                    s.push_str(", ");
                }
                let _ = write!(s, "{}: {}", p.name, render_val_type(&p.ty));
            }
            s.push(')');
            if let Some(r) = &ft.result {
                let _ = write!(s, " -> {}", render_val_type(r));
            }
            s
        }
        ComponentType::PassThrough(pt) => {
            format!("passthrough({:?}, {} bytes)", pt.kind, pt.encoded.len())
        }
        ComponentType::ImportSlot(iid) => {
            format!("import-slot(imp{})", iid.index())
        }
        ComponentType::ExportSlot(eid) => {
            format!("export-slot(e{})", eid.index())
        }
        ComponentType::AliasSlot(aid) => {
            format!("alias-slot(a{})", aid.index())
        }
        ComponentType::Instance(it) => {
            let mut s = String::from("instance(");
            for (i, e) in it.exports.iter().enumerate() {
                if i > 0 {
                    s.push_str(", ");
                }
                let kind = match e.kind {
                    crate::ir::ComponentExternKind::Module => "module",
                    crate::ir::ComponentExternKind::Func => "func",
                    crate::ir::ComponentExternKind::Value => "value",
                    crate::ir::ComponentExternKind::Type => "type",
                    crate::ir::ComponentExternKind::Instance => "instance",
                    crate::ir::ComponentExternKind::Component => "component",
                };
                let _ = write!(s, "{}: {kind}", e.name);
            }
            let (typed, opaque, none) = classify_instance_inner_coverage(&it.decls);
            let _ = write!(
                s,
                "; inner=[decomposed={typed}, opaque={opaque}, unset={none}]; outer_alias_refs={})",
                it.has_outer_alias_refs,
            );
            s
        }
        ComponentType::Defined(dt) => render_defined_type(dt),
        ComponentType::Resource(r) => match r.dtor {
            Some(idx) => format!("resource(rep={:?}, dtor=cf{idx})", r.rep),
            None => format!("resource(rep={:?})", r.rep),
        },
        ComponentType::Component(ct) => {
            let (typed, opaque, none) =
                classify_component_inner_coverage(&ct.decls);
            format!(
                "component(imports={}, exports={}, inner=[decomposed={typed}, opaque={opaque}, unset={none}]; outer_alias_refs={})",
                ct.imports.len(),
                ct.exports.len(),
                ct.has_outer_alias_refs,
            )
        }
    }
}

fn classify_instance_inner_coverage(
    decls: &[crate::ir::InstanceDecl],
) -> (usize, usize, usize) {
    use crate::ir::InstanceDecl as D;
    use crate::ir::InnerComponentType as I;
    let mut decomposed = 0;
    let mut opaque = 0;
    let mut unset = 0;
    for d in decls {
        if let D::Type { inner, .. } = d {
            match inner.as_deref() {
                Some(I::Func(_))
                | Some(I::Defined(_))
                | Some(I::Resource(_))
                | Some(I::Instance(_))
                | Some(I::Component(_)) => decomposed += 1,
                Some(I::RecursiveOpaque) => opaque += 1,
                None => unset += 1,
            }
        }
    }
    (decomposed, opaque, unset)
}

fn classify_component_inner_coverage(
    decls: &[crate::ir::ComponentTypeDecl],
) -> (usize, usize, usize) {
    use crate::ir::ComponentTypeDecl as D;
    use crate::ir::InnerComponentType as I;
    let mut decomposed = 0;
    let mut opaque = 0;
    let mut unset = 0;
    for d in decls {
        if let D::Type { inner, .. } = d {
            match inner.as_deref() {
                Some(I::Func(_))
                | Some(I::Defined(_))
                | Some(I::Resource(_))
                | Some(I::Instance(_))
                | Some(I::Component(_)) => decomposed += 1,
                Some(I::RecursiveOpaque) => opaque += 1,
                None => unset += 1,
            }
        }
    }
    (decomposed, opaque, unset)
}

fn render_defined_type(dt: &crate::ir::DefinedType) -> String {
    use crate::ir::DefinedType as D;
    match dt {
        D::Primitive(p) => format!("primitive({})", render_primitive(*p)),
        D::Record(fs) => {
            let inner: Vec<String> = fs
                .iter()
                .map(|f| format!("{}: {}", f.name, render_val_type(&f.ty)))
                .collect();
            format!("record({})", inner.join(", "))
        }
        D::Variant(cs) => {
            let inner: Vec<String> = cs
                .iter()
                .map(|c| match &c.ty {
                    Some(t) => format!("{}: {}", c.name, render_val_type(t)),
                    None => c.name.clone(),
                })
                .collect();
            format!("variant({})", inner.join(" | "))
        }
        D::List(t) => format!("list({})", render_val_type(t)),
        D::Map(k, v) => format!("map({}, {})", render_val_type(k), render_val_type(v)),
        D::FixedLengthList(t, n) => {
            format!("fixed-length-list({}, {n})", render_val_type(t))
        }
        D::Tuple(elems) => {
            let inner: Vec<String> = elems.iter().map(render_val_type).collect();
            format!("tuple({})", inner.join(", "))
        }
        D::Flags(names) => format!("flags({})", names.join(", ")),
        D::Enum(cases) => format!("enum({})", cases.join(" | ")),
        D::Option(t) => format!("option({})", render_val_type(t)),
        D::Result { ok, err } => {
            let ok = ok
                .as_ref()
                .map(render_val_type)
                .unwrap_or_else(|| "()".into());
            let er = err
                .as_ref()
                .map(render_val_type)
                .unwrap_or_else(|| "()".into());
            format!("result(ok={ok}, err={er})")
        }
        D::Own(ty) => format!("own(ct{})", ty.index()),
        D::Borrow(ty) => format!("borrow(ct{})", ty.index()),
        D::Stream(t) => format!(
            "stream({})",
            t.as_ref().map(render_val_type).unwrap_or_else(|| "()".into())
        ),
        D::Future(t) => format!(
            "future({})",
            t.as_ref().map(render_val_type).unwrap_or_else(|| "()".into())
        ),
    }
}

fn render_val_type(t: &ComponentValType) -> String {
    match t {
        ComponentValType::Primitive(p) => render_primitive(*p).to_string(),
        ComponentValType::Ref(id) => format!("ct{}", id.index()),
        ComponentValType::LocalRef(n) => format!("local{n}"),
    }
}

fn render_primitive(p: PrimitiveValType) -> &'static str {
    match p {
        PrimitiveValType::Bool => "bool",
        PrimitiveValType::S8 => "s8",
        PrimitiveValType::U8 => "u8",
        PrimitiveValType::S16 => "s16",
        PrimitiveValType::U16 => "u16",
        PrimitiveValType::S32 => "s32",
        PrimitiveValType::U32 => "u32",
        PrimitiveValType::S64 => "s64",
        PrimitiveValType::U64 => "u64",
        PrimitiveValType::F32 => "f32",
        PrimitiveValType::F64 => "f64",
        PrimitiveValType::Char => "char",
        PrimitiveValType::String => "string",
        PrimitiveValType::ErrorContext => "error-context",
    }
}
