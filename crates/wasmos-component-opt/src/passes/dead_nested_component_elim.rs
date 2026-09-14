//! Dead nested-component elimination.
//!
//! Purpose:      §17.7 — drop entries from `c.nested_components` that no
//!               live entity in the IR references.
//! Safety:       SAFE.
//! Preconditions:
//!               - IR passes `verify_ir` (no dangling refs going in).
//! Transformation:
//!               - Compute reachability from every export (delegated to
//!                 `dce::compute_reachable` via `ctx.reachability`).
//!               - Compact `c.nested_components` to keep only entries
//!                 whose ID appears in `live.nested_components` and
//!                 remap every surviving cross-reference — export
//!                 targets, `ComponentInstance::Instantiate.component`,
//!                 nested-component targets inside instance args, and
//!                 `section_order`.
//! Preserves:
//!               - Set of exports and their observable types.
//!               - Every reference chain that reaches an export.
//! Note:         DCE's reachability walker already treats this subset
//!               conservatively (dropping nested-component payloads
//!               when unreachable); registering it as its own pass
//!               lets callers opt in via `--passes dead-nested` when
//!               they want the narrow rewrite in isolation. The
//!               default `-O2` pipeline still relies on `dce`, which
//!               covers this case together with every other arena.

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::ir::{ArenaId, Component, ComponentExportTarget, NestedComponentId};

pub struct DeadNestedComponentElimination;

impl Pass for DeadNestedComponentElimination {
    fn name(&self) -> &'static str {
        "dead-nested"
    }
    fn description(&self) -> &'static str {
        "Remove nested-component entries with no reachable user (§17.7)."
    }
    fn safety(&self) -> PassSafety {
        PassSafety::Safe
    }

    fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<PassResult> {
        // Mirror DCE's opaque guard. Any IR entry whose internal
        // references the reachability walker cannot inspect could
        // hide a live use of a nested-component payload; dropping
        // would shift binary index spaces out from under it.
        if super::dce::has_opaque_entries(c) {
            if ctx.explain {
                let cats = super::dce::opaque_entry_categories(c);
                let total: usize = cats.values().sum();
                let mut note =
                    format!("skipped: {total} opaque entry(ies) block compaction —");
                use std::fmt::Write as _;
                for (name, count) in &cats {
                    if *count > 0 {
                        let _ = write!(note, " {name}={count}");
                    }
                }
                return Ok(PassResult {
                    changed: false,
                    stats: PassStats {
                        removed_entities: 0,
                        notes: vec![note],
                    },
                });
            }
            return Ok(PassResult::unchanged());
        }

        let live = ctx.reachability(c).clone();
        let before = c.nested_components.len();
        let nested_remap = c
            .nested_components
            .retain_remap(|id, _| live.nested_components.contains(&id));
        let removed = before - c.nested_components.len();
        if removed == 0 {
            return Ok(PassResult::unchanged());
        }

        // Rewrite every surviving reference that carries a
        // `NestedComponentId`. See DCE for the exhaustive list of
        // spots — nested-component IDs appear in exports, in
        // component-instance instantiations (both the top-level
        // `component` slot and instance-item args), and in
        // `section_order`. Any reference to a dropped nested
        // component here would have kept it live via the walker,
        // so every look-up below expects `Some`.
        for (_id, e) in c.exports.iter_mut() {
            if let ComponentExportTarget::Component(id) = &mut e.target {
                *id = look_up(&nested_remap, *id);
            }
        }
        c.instances.transform(|_, inst| match inst {
            crate::ir::ComponentInstance::Instantiate {
                component,
                mut args,
            } => {
                let new_component = look_up(&nested_remap, component);
                for item in args.iter_mut() {
                    if let crate::ir::ComponentInstanceItemRef::Component(id) =
                        &mut item.target
                    {
                        *id = look_up(&nested_remap, *id);
                    }
                }
                crate::ir::ComponentInstance::Instantiate {
                    component: new_component,
                    args,
                }
            }
            crate::ir::ComponentInstance::FromExports(mut items) => {
                for item in items.iter_mut() {
                    if let crate::ir::ComponentInstanceItemRef::Component(id) =
                        &mut item.target
                    {
                        *id = look_up(&nested_remap, *id);
                    }
                }
                crate::ir::ComponentInstance::FromExports(items)
            }
            other @ crate::ir::ComponentInstance::PassThrough(_) => other,
        });
        if !c.section_order.is_empty() {
            c.section_order.retain_mut(|item| match item {
                crate::ir::SectionItem::NestedComponent(id) => match nested_remap
                    .get(id.index() as usize)
                    .and_then(|x| *x)
                {
                    Some(new) => {
                        *id = new;
                        true
                    }
                    None => false,
                },
                _ => true,
            });
        }

        let notes = if ctx.explain {
            vec![format!("removed {removed} unreachable nested component(s)")]
        } else {
            Vec::new()
        };
        Ok(PassResult::changed(PassStats {
            removed_entities: removed,
            notes,
        }))
    }
}

fn look_up(
    remap: &[Option<NestedComponentId>],
    id: NestedComponentId,
) -> NestedComponentId {
    remap
        .get(id.index() as usize)
        .and_then(|x| *x)
        .expect("live nested-component ref must survive dead-nested elim")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{
        ComponentExternKind, Export, NestedComponent,
    };

    /// One dead nested component and one live nested component
    /// (kept alive by an export). After the pass only the live one
    /// remains and the export still resolves.
    #[test]
    fn drops_dead_nested_but_keeps_live_one() {
        let mut c = Component::new();

        // Two nested components — trivial one-byte payloads. The
        // reader/writer don't touch these in this unit test, so
        // the exact bytes are what tells the two apart after
        // compaction shuffles IDs.
        let _dead = c
            .nested_components
            .push(NestedComponent { bytes: vec![0xDE] });
        let live = c
            .nested_components
            .push(NestedComponent { bytes: vec![0xAD] });

        // Live one is reached from an export. Dead one has no
        // reference anywhere.
        c.exports.push(Export {
            name: "used".into(),
            kind: ComponentExternKind::Component,
            target: ComponentExportTarget::Component(live),
            ascribed_type: None,
        });

        assert_eq!(c.nested_components.len(), 2);

        let mut ctx = PassContext::new();
        let result = DeadNestedComponentElimination
            .run(&mut c, &mut ctx)
            .expect("pass runs");
        assert!(result.changed, "pass must report a change");
        assert_eq!(result.stats.removed_entities, 1);

        // Only the live entry survived. It moves to slot 0 in the
        // compacted arena; the payload bytes prove it's the one
        // we tagged live.
        assert_eq!(c.nested_components.len(), 1);
        let (surviving_id, surviving) =
            c.nested_components.iter().next().expect("one entry left");
        assert_eq!(surviving.bytes, vec![0xAD]);

        // Export target has been remapped to the surviving ID.
        let (_, e) = c.exports.iter().next().expect("export preserved");
        match e.target {
            ComponentExportTarget::Component(id) => {
                assert_eq!(id, surviving_id);
            }
            other => panic!("expected Component target; got {other:?}"),
        }
    }
}
