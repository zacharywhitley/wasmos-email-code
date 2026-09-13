//! Dependency-graph inspection.
//!
//! Backs `component-opt graph` (§28). Walks the IR from every export
//! and prints a per-export reference chain: text, dot, or JSON. Uses
//! only IR IDs — no binary indices leak into the output.

use std::collections::HashSet;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::ir::{
    Alias, AliasId, ArenaId, CanonicalOption, Component, ComponentExportTarget, ComponentFunc,
    ComponentFuncId, ComponentType, ComponentTypeId, ComponentValType, CoreFunc, CoreFuncId,
    CoreInstance, CoreInstanceId, CoreModuleId, ImportId,
};

// ============================================================================
// Node model
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Node {
    Export {
        name: String,
    },
    Import {
        id: u32,
        name: String,
    },
    ComponentType {
        id: u32,
    },
    ComponentFuncLift {
        id: u32,
    },
    ComponentFuncImport {
        id: u32,
    },
    CoreFuncAlias {
        id: u32,
    },
    CoreFuncLower {
        id: u32,
    },
    CoreFuncResource {
        id: u32,
        resource_op: String,
    },
    Alias {
        id: u32,
        core_kind: String,
        export_name: String,
    },
    CoreInstance {
        id: u32,
    },
    CoreModule {
        id: u32,
        byte_size: u64,
    },
}

impl Node {
    fn label(&self) -> String {
        match self {
            Node::Export { name } => format!("export {name:?}"),
            Node::Import { id, name } => format!("import #{id} {name:?}"),
            Node::ComponentType { id } => format!("component type #{id}"),
            Node::ComponentFuncLift { id } => format!("component func #{id} (lift)"),
            Node::ComponentFuncImport { id } => format!("component func #{id} (import)"),
            Node::CoreFuncAlias { id } => format!("core func #{id} (alias)"),
            Node::CoreFuncLower { id } => format!("core func #{id} (lower)"),
            Node::CoreFuncResource { id, resource_op } => format!("core func #{id} (resource.{resource_op})"),
            Node::Alias {
                id,
                core_kind,
                export_name,
            } => format!("alias #{id} core.{core_kind} {export_name:?}"),
            Node::CoreInstance { id } => format!("core instance #{id}"),
            Node::CoreModule { id, byte_size } => {
                format!("core module #{id} ({byte_size} B)")
            }
        }
    }

    fn dot_shape(&self) -> &'static str {
        match self {
            Node::Export { .. } | Node::Import { .. } => "box",
            Node::CoreModule { .. } => "cylinder",
            Node::CoreInstance { .. } => "component",
            _ => "ellipse",
        }
    }
}

// ============================================================================
// Text tree
// ============================================================================

pub fn render_text(c: &Component) -> String {
    let mut out = String::new();
    if c.exports.is_empty() {
        let _ = writeln!(out, "(no exports)");
        return out;
    }
    for (_id, e) in c.exports.iter() {
        let root = Node::Export { name: e.name.clone() };
        write_tree(&mut out, c, &root, "", true, &mut HashSet::new());
        match e.target {
            ComponentExportTarget::Func(cf_id) => walk_component_func_tree(
                &mut out,
                c,
                cf_id,
                "",
                true,
                &mut HashSet::new(),
            ),
            ComponentExportTarget::Type(ct_id) => {
                let _ = writeln!(&mut out, "  → component type ct{}", ct_id.index());
            }
            ComponentExportTarget::Module(m_id) => {
                let _ = writeln!(&mut out, "  → core module m{}", m_id.index());
            }
            ComponentExportTarget::Instance(i_id) => {
                let _ = writeln!(&mut out, "  → component instance i{}", i_id.index());
            }
            ComponentExportTarget::Component(n_id) => {
                let _ = writeln!(&mut out, "  → nested component n{}", n_id.index());
            }
            ComponentExportTarget::Raw { kind, index } => {
                let _ = writeln!(
                    &mut out,
                    "  → (raw {kind:?} at binary index {index}, not walked)"
                );
            }
        }
    }
    out
}

fn write_tree(
    out: &mut String,
    _c: &Component,
    node: &Node,
    prefix: &str,
    _is_last: bool,
    _visited: &mut HashSet<String>,
) {
    let _ = writeln!(out, "{prefix}{}", node.label());
}

fn child_prefix(prefix: &str, is_last: bool) -> String {
    let mut s = String::from(prefix);
    s.push_str(if is_last { "    " } else { "|   " });
    s
}

fn line(prefix: &str, is_last: bool) -> String {
    let mut s = String::from(prefix);
    s.push_str(if is_last { "`-- " } else { "|-- " });
    s
}

fn walk_component_func_tree(
    out: &mut String,
    c: &Component,
    id: ComponentFuncId,
    prefix: &str,
    is_last: bool,
    visited: &mut HashSet<String>,
) {
    let key = format!("cf:{}", id.index());
    let already = !visited.insert(key.clone());
    let node = match c.component_funcs.get(id) {
        Some(ComponentFunc::Lift(_)) => Node::ComponentFuncLift { id: id.index() },
        Some(ComponentFunc::Import(_)) => Node::ComponentFuncImport { id: id.index() },
        Some(ComponentFunc::Alias(_)) => Node::ComponentFuncLift { id: id.index() },
        None => return,
    };
    let mut label = node.label();
    if already {
        label.push_str(" (already visited)");
    }
    let _ = writeln!(out, "{}{label}", line(prefix, is_last));
    if already {
        return;
    }
    let cprefix = child_prefix(prefix, is_last);
    match c.component_funcs.get(id).unwrap() {
        ComponentFunc::Lift(lift) => {
            walk_component_type_tree(out, c, lift.ty, &cprefix, false, visited);
            walk_options_tree(out, c, &lift.options, &cprefix, false, visited);
            walk_core_func_tree(out, c, lift.core_func, &cprefix, true, visited);
        }
        ComponentFunc::Import(iid) => {
            walk_import_tree(out, c, *iid, &cprefix, true, visited);
        }
        ComponentFunc::Alias(a) => {
            walk_alias_tree(out, c, *a, &cprefix, true, visited);
        }
    }
}

fn walk_component_type_tree(
    out: &mut String,
    c: &Component,
    id: ComponentTypeId,
    prefix: &str,
    is_last: bool,
    visited: &mut HashSet<String>,
) {
    let key = format!("ct:{}", id.index());
    let already = !visited.insert(key.clone());
    let mut label = Node::ComponentType { id: id.index() }.label();
    if already {
        label.push_str(" (already visited)");
    }
    let _ = writeln!(out, "{}{label}", line(prefix, is_last));
    if already {
        return;
    }
    let cprefix = child_prefix(prefix, is_last);
    if let Some(ComponentType::Func(ft)) = c.component_types.get(id) {
        for p in &ft.params {
            if let ComponentValType::Ref(rid) = &p.ty {
                walk_component_type_tree(out, c, *rid, &cprefix, false, visited);
            }
        }
        if let Some(ComponentValType::Ref(rid)) = &ft.result {
            walk_component_type_tree(out, c, *rid, &cprefix, true, visited);
        }
    }
}

fn walk_options_tree(
    out: &mut String,
    c: &Component,
    options: &[CanonicalOption],
    prefix: &str,
    _is_last: bool,
    visited: &mut HashSet<String>,
) {
    for (i, o) in options.iter().enumerate() {
        let is_last_o = i == options.len() - 1;
        match o {
            CanonicalOption::Realloc(cf) => {
                let _ = writeln!(out, "{}option realloc", line(prefix, false));
                walk_core_func_tree(
                    out,
                    c,
                    *cf,
                    &child_prefix(prefix, false),
                    is_last_o,
                    visited,
                );
            }
            CanonicalOption::PostReturn(cf) => {
                let _ = writeln!(out, "{}option post-return", line(prefix, false));
                walk_core_func_tree(
                    out,
                    c,
                    *cf,
                    &child_prefix(prefix, false),
                    is_last_o,
                    visited,
                );
            }
            CanonicalOption::Callback(cf) => {
                let _ = writeln!(out, "{}option callback", line(prefix, false));
                walk_core_func_tree(
                    out,
                    c,
                    *cf,
                    &child_prefix(prefix, false),
                    is_last_o,
                    visited,
                );
            }
            _ => {
                let _ = writeln!(out, "{}option {o:?}", line(prefix, false));
            }
        }
    }
}

fn walk_core_func_tree(
    out: &mut String,
    c: &Component,
    id: CoreFuncId,
    prefix: &str,
    is_last: bool,
    visited: &mut HashSet<String>,
) {
    let key = format!("corefn:{}", id.index());
    let already = !visited.insert(key.clone());
    let node = match c.core_funcs.get(id) {
        Some(CoreFunc::Alias(_)) => Node::CoreFuncAlias { id: id.index() },
        Some(CoreFunc::Lower(_)) => Node::CoreFuncLower { id: id.index() },
        Some(CoreFunc::ResourceNew(_)) => Node::CoreFuncResource {
            id: id.index(),
            resource_op: "new".to_string(),
        },
        Some(CoreFunc::ResourceDrop(_)) => Node::CoreFuncResource {
            id: id.index(),
            resource_op: "drop".to_string(),
        },
        Some(CoreFunc::ResourceRep(_)) => Node::CoreFuncResource {
            id: id.index(),
            resource_op: "rep".to_string(),
        },
        Some(CoreFunc::Canonical(_)) => Node::CoreFuncResource {
            id: id.index(),
            resource_op: "canonical".to_string(),
        },
        None => return,
    };
    let mut label = node.label();
    if already {
        label.push_str(" (already visited)");
    }
    let _ = writeln!(out, "{}{label}", line(prefix, is_last));
    if already {
        return;
    }
    let cprefix = child_prefix(prefix, is_last);
    match c.core_funcs.get(id).unwrap() {
        CoreFunc::Alias(a) => walk_alias_tree(out, c, *a, &cprefix, true, visited),
        CoreFunc::Lower(lower) => {
            walk_options_tree(out, c, &lower.options, &cprefix, false, visited);
            walk_component_func_tree(out, c, lower.func, &cprefix, true, visited);
        }
        CoreFunc::ResourceNew(ty)
        | CoreFunc::ResourceDrop(ty)
        | CoreFunc::ResourceRep(ty) => {
            let _ = writeln!(
                out,
                "{}component type #{}",
                line(&cprefix, true),
                ty.index()
            );
        }
        CoreFunc::Canonical(_) => {
            // Canonical intrinsics carry a variety of refs;
            // the graph layer summarises them as one node.
        }
    }
}

fn walk_alias_tree(
    out: &mut String,
    c: &Component,
    id: AliasId,
    prefix: &str,
    is_last: bool,
    visited: &mut HashSet<String>,
) {
    let key = format!("alias:{}", id.index());
    let already = !visited.insert(key.clone());
    let (core_kind, export_name, next_instance) = match c.aliases.get(id) {
        Some(Alias::CoreInstanceExport {
            kind,
            name,
            instance,
        }) => (format!("{kind:?}").to_lowercase(), name.clone(), Some(*instance)),
        Some(Alias::InstanceExport { kind, name, .. }) => {
            (format!("{kind:?}").to_lowercase(), name.clone(), None)
        }
        Some(Alias::Outer { kind, .. }) => {
            (format!("outer-{kind:?}").to_lowercase(), String::new(), None)
        }
        None => return,
    };
    let mut label = Node::Alias {
        id: id.index(),
        core_kind,
        export_name,
    }
    .label();
    if already {
        label.push_str(" (already visited)");
    }
    let _ = writeln!(out, "{}{label}", line(prefix, is_last));
    if already {
        return;
    }
    if let Some(inst) = next_instance {
        walk_core_instance_tree(out, c, inst, &child_prefix(prefix, is_last), true, visited);
    }
}

fn walk_core_instance_tree(
    out: &mut String,
    c: &Component,
    id: CoreInstanceId,
    prefix: &str,
    is_last: bool,
    visited: &mut HashSet<String>,
) {
    let key = format!("inst:{}", id.index());
    let already = !visited.insert(key.clone());
    let mut label = Node::CoreInstance { id: id.index() }.label();
    if already {
        label.push_str(" (already visited)");
    }
    let _ = writeln!(out, "{}{label}", line(prefix, is_last));
    if already {
        return;
    }
    let cprefix = child_prefix(prefix, is_last);
    if let Some(CoreInstance::Instantiate { module, args }) = c.core_instances.get(id) {
        walk_core_module_tree(out, c, *module, &cprefix, args.is_empty(), visited);
        for (i, arg) in args.iter().enumerate() {
            let is_last_arg = i == args.len() - 1;
            let _ = writeln!(
                out,
                "{}arg {:?}",
                line(&cprefix, false),
                arg.name
            );
            walk_core_instance_tree(
                out,
                c,
                arg.instance,
                &child_prefix(&cprefix, false),
                is_last_arg,
                visited,
            );
        }
    }
}

fn walk_core_module_tree(
    out: &mut String,
    c: &Component,
    id: CoreModuleId,
    prefix: &str,
    is_last: bool,
    _visited: &mut HashSet<String>,
) {
    if let Some(m) = c.core_modules.get(id) {
        let node = Node::CoreModule {
            id: id.index(),
            byte_size: m.bytes.len() as u64,
        };
        let _ = writeln!(out, "{}{}", line(prefix, is_last), node.label());
    }
}

fn walk_import_tree(
    out: &mut String,
    c: &Component,
    id: ImportId,
    prefix: &str,
    is_last: bool,
    _visited: &mut HashSet<String>,
) {
    if let Some(imp) = c.imports.get(id) {
        let node = Node::Import {
            id: id.index(),
            name: imp.name.clone(),
        };
        let _ = writeln!(out, "{}{}", line(prefix, is_last), node.label());
    }
}

// ============================================================================
// DOT (Graphviz)
// ============================================================================

pub fn render_dot(c: &Component) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "digraph component {{");
    let _ = writeln!(out, "  rankdir=LR;");
    let _ = writeln!(out, "  node [fontname=\"Menlo\", fontsize=10];");

    // Nodes
    for (id, imp) in c.imports.iter() {
        let n = Node::Import {
            id: id.index(),
            name: imp.name.clone(),
        };
        let _ = writeln!(
            out,
            "  imp_{} [shape={}, label={:?}];",
            id.index(),
            n.dot_shape(),
            n.label()
        );
    }
    for (id, _e) in c.exports.iter() {
        let n = Node::Export {
            name: c.exports[id].name.clone(),
        };
        let _ = writeln!(
            out,
            "  exp_{} [shape={}, label={:?}];",
            id.index(),
            n.dot_shape(),
            n.label()
        );
    }
    for (id, _) in c.core_modules.iter() {
        let byte_size = c.core_modules[id].bytes.len() as u64;
        let n = Node::CoreModule {
            id: id.index(),
            byte_size,
        };
        let _ = writeln!(
            out,
            "  mod_{} [shape={}, label={:?}];",
            id.index(),
            n.dot_shape(),
            n.label()
        );
    }
    for (id, _) in c.core_instances.iter() {
        let n = Node::CoreInstance { id: id.index() };
        let _ = writeln!(
            out,
            "  inst_{} [shape={}, label={:?}];",
            id.index(),
            n.dot_shape(),
            n.label()
        );
    }
    for (id, _) in c.aliases.iter() {
        let (core_kind, name) = match &c.aliases[id] {
            Alias::CoreInstanceExport { kind, name, .. } => {
                (format!("{kind:?}").to_lowercase(), name.clone())
            }
            Alias::InstanceExport { kind, name, .. } => {
                (format!("{kind:?}").to_lowercase(), name.clone())
            }
            Alias::Outer { kind, .. } => {
                (format!("outer-{kind:?}").to_lowercase(), String::new())
            }
        };
        let n = Node::Alias {
            id: id.index(),
            core_kind,
            export_name: name,
        };
        let _ = writeln!(
            out,
            "  alias_{} [shape={}, label={:?}];",
            id.index(),
            n.dot_shape(),
            n.label()
        );
    }
    for (id, cf) in c.core_funcs.iter() {
        let n = match cf {
            CoreFunc::Alias(_) => Node::CoreFuncAlias { id: id.index() },
            CoreFunc::Lower(_) => Node::CoreFuncLower { id: id.index() },
            CoreFunc::ResourceNew(_) => Node::CoreFuncResource {
                id: id.index(),
                resource_op: "new".to_string(),
            },
            CoreFunc::ResourceDrop(_) => Node::CoreFuncResource {
                id: id.index(),
                resource_op: "drop".to_string(),
            },
            CoreFunc::ResourceRep(_) => Node::CoreFuncResource {
                id: id.index(),
                resource_op: "rep".to_string(),
            },
            CoreFunc::Canonical(_) => Node::CoreFuncResource {
                id: id.index(),
                resource_op: "canonical".to_string(),
            },
        };
        let _ = writeln!(
            out,
            "  corefn_{} [shape={}, label={:?}];",
            id.index(),
            n.dot_shape(),
            n.label()
        );
    }
    for (id, cf) in c.component_funcs.iter() {
        let n = match cf {
            ComponentFunc::Lift(_) => Node::ComponentFuncLift { id: id.index() },
            ComponentFunc::Import(_) => Node::ComponentFuncImport { id: id.index() },
            ComponentFunc::Alias(_) => Node::ComponentFuncLift { id: id.index() },
        };
        let _ = writeln!(
            out,
            "  compfn_{} [shape={}, label={:?}];",
            id.index(),
            n.dot_shape(),
            n.label()
        );
    }
    for (id, _) in c.component_types.iter() {
        let n = Node::ComponentType { id: id.index() };
        let _ = writeln!(
            out,
            "  ct_{} [shape={}, label={:?}];",
            id.index(),
            n.dot_shape(),
            n.label()
        );
    }

    // Edges
    for (id, e) in c.exports.iter() {
        match e.target {
            ComponentExportTarget::Func(cf_id) => {
                let _ = writeln!(
                    out,
                    "  exp_{} -> compfn_{};",
                    id.index(),
                    cf_id.index()
                );
            }
            ComponentExportTarget::Type(ct_id) => {
                let _ = writeln!(out, "  exp_{} -> ct_{};", id.index(), ct_id.index());
            }
            ComponentExportTarget::Module(m_id) => {
                let _ = writeln!(out, "  exp_{} -> cmod_{};", id.index(), m_id.index());
            }
            ComponentExportTarget::Instance(i_id) => {
                let _ = writeln!(out, "  exp_{} -> cinst_{};", id.index(), i_id.index());
            }
            ComponentExportTarget::Component(n_id) => {
                let _ = writeln!(out, "  exp_{} -> nested_{};", id.index(), n_id.index());
            }
            ComponentExportTarget::Raw { .. } => {
                // Raw remains for kinds without IR modeling (Value).
            }
        }
    }
    for (id, cf) in c.component_funcs.iter() {
        match cf {
            ComponentFunc::Lift(l) => {
                let _ = writeln!(
                    out,
                    "  compfn_{} -> corefn_{} [label=\"lifts\"];",
                    id.index(),
                    l.core_func.index()
                );
                let _ = writeln!(
                    out,
                    "  compfn_{} -> ct_{} [label=\"typed\"];",
                    id.index(),
                    l.ty.index()
                );
            }
            ComponentFunc::Import(iid) => {
                let _ = writeln!(
                    out,
                    "  compfn_{} -> imp_{} [label=\"import\"];",
                    id.index(),
                    iid.index()
                );
            }
            ComponentFunc::Alias(a) => {
                let _ = writeln!(
                    out,
                    "  compfn_{} -> alias_{};",
                    id.index(),
                    a.index()
                );
            }
        }
    }
    for (id, cf) in c.core_funcs.iter() {
        match cf {
            CoreFunc::Alias(a) => {
                let _ = writeln!(
                    out,
                    "  corefn_{} -> alias_{};",
                    id.index(),
                    a.index()
                );
            }
            CoreFunc::Lower(l) => {
                let _ = writeln!(
                    out,
                    "  corefn_{} -> compfn_{} [label=\"lowers\"];",
                    id.index(),
                    l.func.index()
                );
            }
            CoreFunc::ResourceNew(ty)
            | CoreFunc::ResourceDrop(ty)
            | CoreFunc::ResourceRep(ty) => {
                let _ = writeln!(
                    out,
                    "  corefn_{} -> ct_{} [label=\"resource\"];",
                    id.index(),
                    ty.index()
                );
            }
            CoreFunc::Canonical(_) => {
                // Canonical intrinsics carry heterogeneous refs;
                // no single graph edge captures them.
            }
        }
    }
    for (id, _) in c.aliases.iter() {
        // Only CoreInstanceExport aliases point at an IR core instance;
        // InstanceExport uses a binary index, Outer references an outer
        // scope. Neither has a graph edge we can render at this layer.
        if let Alias::CoreInstanceExport { instance, .. } = &c.aliases[id] {
            let _ = writeln!(
                out,
                "  alias_{} -> inst_{};",
                id.index(),
                instance.index()
            );
        }
    }
    for (id, inst) in c.core_instances.iter() {
        match inst {
            CoreInstance::Instantiate { module, args } => {
                let _ = writeln!(
                    out,
                    "  inst_{} -> mod_{} [label=\"instantiates\"];",
                    id.index(),
                    module.index()
                );
                for arg in args {
                    let _ = writeln!(
                        out,
                        "  inst_{} -> inst_{} [label={:?}];",
                        id.index(),
                        arg.instance.index(),
                        arg.name
                    );
                }
            }
            // FromExports draws no edges: items reference raw
            // core index spaces the graph layer doesn't model.
            CoreInstance::FromExports { .. } => {}
        }
    }

    let _ = writeln!(out, "}}");
    out
}

// ============================================================================
// JSON
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphJson {
    pub exports: Vec<ExportChain>,
    pub imports: Vec<ImportSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportChain {
    pub name: String,
    pub reaches: Vec<Node>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportSummary {
    pub id: u32,
    pub name: String,
    pub reachable: bool,
}

pub fn render_json(c: &Component) -> GraphJson {
    let live = crate::passes::dce::compute_reachable(c);
    let mut exports = Vec::new();
    for (_eid, e) in c.exports.iter() {
        let mut chain = Vec::new();
        chain.push(Node::Export { name: e.name.clone() });
        match e.target {
            ComponentExportTarget::Func(cf_id) => collect_chain(&mut chain, c, cf_id),
            ComponentExportTarget::Type(_)
            | ComponentExportTarget::Module(_)
            | ComponentExportTarget::Instance(_)
            | ComponentExportTarget::Component(_)
            | ComponentExportTarget::Raw { .. } => {
                // Non-func exports don't have a lift/lower chain
                // to walk. Their reachability is still tracked
                // via the DCE reachability walker.
            }
        }
        exports.push(ExportChain {
            name: e.name.clone(),
            reaches: chain,
        });
    }
    let imports = c
        .imports
        .iter()
        .map(|(id, imp)| ImportSummary {
            id: id.index(),
            name: imp.name.clone(),
            reachable: live.imports.contains(&id),
        })
        .collect();
    GraphJson { exports, imports }
}

fn collect_chain(chain: &mut Vec<Node>, c: &Component, id: ComponentFuncId) {
    if let Some(cf) = c.component_funcs.get(id) {
        match cf {
            ComponentFunc::Lift(l) => {
                chain.push(Node::ComponentFuncLift { id: id.index() });
                chain.push(Node::ComponentType { id: l.ty.index() });
                collect_chain_core(chain, c, l.core_func);
            }
            ComponentFunc::Import(iid) => {
                chain.push(Node::ComponentFuncImport { id: id.index() });
                if let Some(imp) = c.imports.get(*iid) {
                    chain.push(Node::Import {
                        id: iid.index(),
                        name: imp.name.clone(),
                    });
                }
            }
            ComponentFunc::Alias(_) => {
                // Alias-sourced funcs — chain terminates at the
                // alias itself; the graph layer doesn't chase into
                // outer / instance-export target scopes.
                chain.push(Node::ComponentFuncLift { id: id.index() });
            }
        }
    }
}

fn collect_chain_core(chain: &mut Vec<Node>, c: &Component, id: CoreFuncId) {
    if let Some(cf) = c.core_funcs.get(id) {
        match cf {
            CoreFunc::Alias(a) => {
                chain.push(Node::CoreFuncAlias { id: id.index() });
                if let Some(Alias::CoreInstanceExport {
                    kind,
                    name,
                    instance,
                }) = c.aliases.get(*a)
                {
                    chain.push(Node::Alias {
                        id: a.index(),
                        core_kind: format!("{kind:?}").to_lowercase(),
                        export_name: name.clone(),
                    });
                    collect_chain_instance(chain, c, *instance);
                }
            }
            CoreFunc::Lower(l) => {
                chain.push(Node::CoreFuncLower { id: id.index() });
                collect_chain(chain, c, l.func);
            }
            CoreFunc::ResourceNew(ty)
            | CoreFunc::ResourceDrop(ty)
            | CoreFunc::ResourceRep(ty) => {
                let resource_op = match cf {
                    CoreFunc::ResourceNew(_) => "new",
                    CoreFunc::ResourceDrop(_) => "drop",
                    _ => "rep",
                }
                .to_string();
                chain.push(Node::CoreFuncResource {
                    id: id.index(),
                    resource_op,
                });
                chain.push(Node::ComponentType { id: ty.index() });
            }
            CoreFunc::Canonical(_) => {
                chain.push(Node::CoreFuncResource {
                    id: id.index(),
                    resource_op: "canonical".to_string(),
                });
            }
        }
    }
}

fn collect_chain_instance(chain: &mut Vec<Node>, c: &Component, id: CoreInstanceId) {
    if let Some(CoreInstance::Instantiate { module, .. }) = c.core_instances.get(id) {
        chain.push(Node::CoreInstance { id: id.index() });
        if let Some(m) = c.core_modules.get(*module) {
            chain.push(Node::CoreModule {
                id: module.index(),
                byte_size: m.bytes.len() as u64,
            });
        }
    }
}
