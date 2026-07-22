//! Shared emission scaffolding.
//!
//! Walks the world's imports/exports (including interface-typed ones)
//! to build a type closure and a per-interface function inventory.

use anyhow::{anyhow, Result};
use indexmap::{IndexMap, IndexSet};
use wit_parser::{
    Function, InterfaceId, Resolve, Type, TypeDef, TypeDefKind, TypeId, TypeOwner, WorldId,
    WorldItem, WorldKey,
};

pub mod js;
pub mod ts;

pub struct Ctx<'a> {
    pub resolve: &'a Resolve,
    pub world: WorldId,
    pub type_closure: Vec<TypeId>,
    pub import_ifaces: Vec<IfaceGroup<'a>>,
    pub export_ifaces: Vec<IfaceGroup<'a>>,
    pub import_funcs: Vec<(String, &'a Function)>,
    pub export_funcs: Vec<(String, &'a Function)>,
}

pub struct IfaceGroup<'a> {
    pub ns: String,
    pub iface_id: InterfaceId,
    pub funcs: Vec<(String, &'a Function)>,
    pub ts_name: String,
}

impl<'a> Ctx<'a> {
    pub fn build(resolve: &'a Resolve, world: WorldId) -> Result<Self> {
        let world_ref = &resolve.worlds[world];
        let mut visited = IndexSet::new();

        let (import_ifaces, import_funcs) = collect_side(resolve, &world_ref.imports)?;
        let (export_ifaces, export_funcs) = collect_side(resolve, &world_ref.exports)?;

        for (_, f) in import_funcs.iter().chain(export_funcs.iter()) {
            walk_func(resolve, f, &mut visited);
        }
        for g in import_ifaces.iter().chain(export_ifaces.iter()) {
            let iface = &resolve.interfaces[g.iface_id];
            for id in iface.types.values() {
                walk_typedef(resolve, *id, &mut visited);
            }
            for (_, f) in &g.funcs {
                walk_func(resolve, f, &mut visited);
            }
        }
        for (_, item) in world_ref.imports.iter().chain(world_ref.exports.iter()) {
            if let WorldItem::Type { id, .. } = item {
                walk_typedef(resolve, *id, &mut visited);
            }
        }

        for id in &visited {
            reject_unsupported(resolve, *id)?;
        }

        let mut ordered: Vec<_> = visited.into_iter().collect();
        ordered.sort_by_key(|id| id.index());

        Ok(Ctx {
            resolve,
            world,
            type_closure: ordered,
            import_ifaces,
            export_ifaces,
            import_funcs,
            export_funcs,
        })
    }

    pub fn typedef(&self, id: TypeId) -> &'a TypeDef {
        &self.resolve.types[id]
    }

    pub fn world_ref(&self) -> &'a wit_parser::World {
        &self.resolve.worlds[self.world]
    }

    pub fn is_named(&self, id: TypeId) -> bool {
        let td = self.typedef(id);
        td.name.is_some()
            && matches!(
                td.owner,
                TypeOwner::World(_) | TypeOwner::Interface(_)
            )
    }
}

fn collect_side<'a>(
    resolve: &'a Resolve,
    map: &'a IndexMap<WorldKey, WorldItem>,
) -> Result<(Vec<IfaceGroup<'a>>, Vec<(String, &'a Function)>)> {
    let mut ifaces = Vec::new();
    let mut funcs = Vec::new();
    for (key, item) in map {
        match item {
            WorldItem::Function(f) => {
                funcs.push((key_name(resolve, key), f));
            }
            WorldItem::Interface { id, .. } => {
                let ns = resolve.name_world_key(key);
                let iface = &resolve.interfaces[*id];
                let funcs: Vec<_> = iface
                    .functions
                    .iter()
                    .map(|(n, f)| (n.clone(), f))
                    .collect();
                let ts_name = iface_ts_name(resolve, key, *id);
                ifaces.push(IfaceGroup {
                    ns,
                    iface_id: *id,
                    funcs,
                    ts_name,
                });
            }
            WorldItem::Type { .. } => {}
        }
    }
    ifaces.sort_by(|a, b| a.ns.cmp(&b.ns));
    Ok((ifaces, funcs))
}

pub fn key_name(_resolve: &Resolve, k: &WorldKey) -> String {
    match k {
        WorldKey::Name(n) => n.clone(),
        WorldKey::Interface(_) => unreachable!("WorldItem::Function keys are always Name"),
    }
}

fn iface_ts_name(resolve: &Resolve, key: &WorldKey, id: InterfaceId) -> String {
    use heck::ToUpperCamelCase;
    match key {
        WorldKey::Name(n) => n.to_upper_camel_case(),
        WorldKey::Interface(_) => {
            let iface = &resolve.interfaces[id];
            let iface_part = iface.name.clone().unwrap_or_else(|| format!("Iface{}", id.index()));
            let pkg_part = iface
                .package
                .and_then(|p| resolve.packages.get(p))
                .map(|p| {
                    let ns = p.name.namespace.to_upper_camel_case();
                    let name = p.name.name.to_upper_camel_case();
                    format!("{ns}{name}")
                })
                .unwrap_or_default();
            format!("{pkg_part}{}", iface_part.to_upper_camel_case())
        }
    }
}

fn walk_func(resolve: &Resolve, f: &Function, out: &mut IndexSet<TypeId>) {
    for p in &f.params {
        walk_type(resolve, &p.ty, out);
    }
    if let Some(r) = &f.result {
        walk_type(resolve, r, out);
    }
}

fn walk_type(resolve: &Resolve, ty: &Type, out: &mut IndexSet<TypeId>) {
    if let Type::Id(id) = ty {
        walk_typedef(resolve, *id, out);
    }
}

fn walk_typedef(resolve: &Resolve, id: TypeId, out: &mut IndexSet<TypeId>) {
    if !out.insert(id) {
        return;
    }
    let td = &resolve.types[id];
    match &td.kind {
        TypeDefKind::Record(r) => {
            for f in &r.fields {
                walk_type(resolve, &f.ty, out);
            }
        }
        TypeDefKind::Tuple(t) => {
            for ty in &t.types {
                walk_type(resolve, ty, out);
            }
        }
        TypeDefKind::Variant(v) => {
            for c in &v.cases {
                if let Some(ty) = &c.ty {
                    walk_type(resolve, ty, out);
                }
            }
        }
        TypeDefKind::Option(ty) => walk_type(resolve, ty, out),
        TypeDefKind::Result(r) => {
            if let Some(ty) = &r.ok {
                walk_type(resolve, ty, out);
            }
            if let Some(ty) = &r.err {
                walk_type(resolve, ty, out);
            }
        }
        TypeDefKind::List(ty) => walk_type(resolve, ty, out),
        TypeDefKind::Type(ty) => walk_type(resolve, ty, out),
        TypeDefKind::Enum(_) | TypeDefKind::Flags(_) => {}
        TypeDefKind::Resource
        | TypeDefKind::Handle(_)
        | TypeDefKind::Future(_)
        | TypeDefKind::Stream(_)
        | TypeDefKind::Map(_, _)
        | TypeDefKind::FixedLengthList(_, _)
        | TypeDefKind::Unknown => {}
    }
}

fn reject_unsupported(resolve: &Resolve, id: TypeId) -> Result<()> {
    let td = &resolve.types[id];
    let label = td.name.clone().unwrap_or_else(|| format!("anon-{}", id.index()));
    match &td.kind {
        TypeDefKind::Resource | TypeDefKind::Handle(_) => Err(anyhow!(
            "resource types (`{label}`) are not yet supported — planned for the next iteration"
        )),
        TypeDefKind::Future(_) | TypeDefKind::Stream(_) => Err(anyhow!(
            "async types (future/stream on `{label}`) are not yet supported"
        )),
        TypeDefKind::Map(_, _) | TypeDefKind::FixedLengthList(_, _) => Err(anyhow!(
            "`{label}`: map / fixed-length-list are not yet supported"
        )),
        _ => Ok(()),
    }
}
