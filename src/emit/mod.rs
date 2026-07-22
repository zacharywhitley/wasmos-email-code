//! Shared emission scaffolding.
//!
//! Both TS and JS emitters share a walk over the WIT world's type
//! closure and a canonical type-name mapping.

use anyhow::{anyhow, Result};
use indexmap::IndexSet;
use wit_parser::{
    Resolve, Type, TypeDef, TypeDefKind, TypeId, TypeOwner, WorldId, WorldItem, WorldKey,
};

pub mod js;
pub mod ts;

pub struct Ctx<'a> {
    pub resolve: &'a Resolve,
    pub world: WorldId,
    pub type_closure: Vec<TypeId>,
}

impl<'a> Ctx<'a> {
    pub fn build(resolve: &'a Resolve, world: WorldId) -> Result<Self> {
        let mut visited = IndexSet::new();
        let world_ref = &resolve.worlds[world];
        for (_, item) in world_ref.imports.iter().chain(world_ref.exports.iter()) {
            match item {
                WorldItem::Function(f) => {
                    for p in &f.params {
                        walk_type(resolve, &p.ty, &mut visited);
                    }
                    if let Some(r) = &f.result {
                        walk_type(resolve, r, &mut visited);
                    }
                }
                WorldItem::Type { id, .. } => {
                    walk_typedef(resolve, *id, &mut visited);
                }
                WorldItem::Interface { .. } => {
                    return Err(anyhow!(
                        "interface imports/exports not supported in MVP; use inline func types"
                    ));
                }
            }
        }
        let mut ordered = visited.into_iter().collect::<Vec<_>>();
        ordered.sort_by_key(|id| id.index());
        Ok(Ctx {
            resolve,
            world,
            type_closure: ordered,
        })
    }

    pub fn typedef(&self, id: TypeId) -> &'a TypeDef {
        &self.resolve.types[id]
    }

    pub fn world_ref(&self) -> &'a wit_parser::World {
        &self.resolve.worlds[self.world]
    }

    pub fn is_named_in_world(&self, id: TypeId) -> bool {
        let td = self.typedef(id);
        matches!(td.owner, TypeOwner::World(w) if w == self.world) && td.name.is_some()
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

pub fn world_key_name(k: &WorldKey, resolve: &Resolve) -> String {
    match k {
        WorldKey::Name(n) => n.clone(),
        WorldKey::Interface(i) => resolve.interfaces[*i]
            .name
            .clone()
            .unwrap_or_else(|| format!("interface-{}", i.index())),
    }
}
