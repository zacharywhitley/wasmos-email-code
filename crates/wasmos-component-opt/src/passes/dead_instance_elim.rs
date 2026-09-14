//! Dead component-instance elimination.
//!
//! Purpose:      §17.8 — drop entries from `c.instances` that no live
//!               entity in the IR references.
//! Safety:       SAFE.
//! Preconditions:
//!               - IR passes `verify_ir` (no dangling refs going in).
//! Transformation:
//!               - Compute reachability from every export (delegated to
//!                 `dce::compute_reachable` via `ctx.reachability`).
//!               - Compact `c.instances` to keep only entries whose ID
//!                 appears in `live.instances` and remap every surviving
//!                 cross-reference — export targets, component-instance
//!                 targets inside instance args, and `section_order`.
//! Preserves:
//!               - Set of exports and their observable types.
//!               - Every reference chain that reaches an export.
//! Note:         DCE's reachability walker treats this subset
//!               conservatively already; registering the pass on its
//!               own lets callers opt in via `--passes dead-instance`
//!               when they want the narrow rewrite in isolation. The
//!               default `-O2` pipeline still relies on `dce`, which
//!               covers this case together with every other arena.

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::ir::{ArenaId, Component, ComponentExportTarget, InstanceId};

pub struct DeadInstanceElimination;

impl Pass for DeadInstanceElimination {
    fn name(&self) -> &'static str {
        "dead-instance"
    }
    fn description(&self) -> &'static str {
        "Remove component-instance entries with no reachable user (§17.8)."
    }
    fn safety(&self) -> PassSafety {
        PassSafety::Safe
    }

    fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<PassResult> {
        // Mirror DCE's opaque guard. `ComponentInstance::PassThrough`
        // in particular carries raw section-entry bytes whose args
        // reference other instances by binary index; dropping any
        // entry would shift those indices out from under the
        // PassThrough re-emission.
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
        let before = c.instances.len();
        let instance_remap = c
            .instances
            .retain_remap(|id, _| live.instances.contains(&id));
        let removed = before - c.instances.len();
        if removed == 0 {
            return Ok(PassResult::unchanged());
        }

        // Rewrite every surviving reference that carries an
        // `InstanceId`. See DCE for the exhaustive list of spots —
        // instance IDs appear in exports, in `ComponentInstanceItem`
        // args inside surviving instances, and in `section_order`.
        // Any reference to a dropped instance here would have kept
        // it live via the walker, so every look-up below expects
        // `Some`.
        for (_id, e) in c.exports.iter_mut() {
            if let ComponentExportTarget::Instance(id) = &mut e.target {
                *id = look_up(&instance_remap, *id);
            }
        }
        c.instances.transform(|_, inst| match inst {
            crate::ir::ComponentInstance::Instantiate {
                component,
                mut args,
            } => {
                for item in args.iter_mut() {
                    if let crate::ir::ComponentInstanceItemRef::Instance(id) =
                        &mut item.target
                    {
                        *id = look_up(&instance_remap, *id);
                    }
                }
                crate::ir::ComponentInstance::Instantiate { component, args }
            }
            crate::ir::ComponentInstance::FromExports(mut items) => {
                for item in items.iter_mut() {
                    if let crate::ir::ComponentInstanceItemRef::Instance(id) =
                        &mut item.target
                    {
                        *id = look_up(&instance_remap, *id);
                    }
                }
                crate::ir::ComponentInstance::FromExports(items)
            }
            other @ crate::ir::ComponentInstance::PassThrough(_) => other,
        });
        if !c.section_order.is_empty() {
            c.section_order.retain_mut(|item| match item {
                crate::ir::SectionItem::ComponentInstance(id) => match instance_remap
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
            vec![format!("removed {removed} unreachable instance(s)")]
        } else {
            Vec::new()
        };
        Ok(PassResult::changed(PassStats {
            removed_entities: removed,
            notes,
        }))
    }
}

fn look_up(remap: &[Option<InstanceId>], id: InstanceId) -> InstanceId {
    remap
        .get(id.index() as usize)
        .and_then(|x| *x)
        .expect("live instance ref must survive dead-instance elim")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{
        ComponentExternKind, ComponentInstance, Export, NestedComponent,
    };

    /// One dead component-instance and one live component-instance
    /// (kept alive by an export). After the pass only the live one
    /// remains and the export still resolves.
    #[test]
    fn drops_dead_instance_but_keeps_live_one() {
        let mut c = Component::new();

        // Two nested components with distinct byte payloads so the
        // surviving instance can be identified after compaction
        // shuffles IDs. Byte contents are otherwise irrelevant —
        // the reachability walker treats nested-components as
        // opaque bodies.
        let nested_dead = c
            .nested_components
            .push(NestedComponent { bytes: vec![0xDE] });
        let nested_live = c
            .nested_components
            .push(NestedComponent { bytes: vec![0xAD] });

        // Two instances, one per nested. Tagging via distinct
        // component-slots lets the assertions below check which
        // one survived without relying on ID stability.
        let _dead = c.instances.push(ComponentInstance::Instantiate {
            component: nested_dead,
            args: Vec::new(),
        });
        let live = c.instances.push(ComponentInstance::Instantiate {
            component: nested_live,
            args: Vec::new(),
        });

        // Live instance is reached from an export. Dead instance
        // has no reference anywhere.
        c.exports.push(Export {
            name: "used".into(),
            kind: ComponentExternKind::Instance,
            target: ComponentExportTarget::Instance(live),
            ascribed_type: None,
        });

        assert_eq!(c.instances.len(), 2);

        let mut ctx = PassContext::new();
        let result = DeadInstanceElimination
            .run(&mut c, &mut ctx)
            .expect("pass runs");
        assert!(result.changed, "pass must report a change");
        assert_eq!(result.stats.removed_entities, 1);

        // Only the live entry survived. It occupies slot 0 in the
        // compacted arena; its `component` field pointing at
        // `nested_live` proves it's the one we tagged live.
        assert_eq!(c.instances.len(), 1);
        let (surviving_id, surviving) =
            c.instances.iter().next().expect("one entry left");
        match surviving {
            ComponentInstance::Instantiate { component, .. } => {
                assert_eq!(*component, nested_live);
            }
            other => panic!("expected Instantiate variant; got {other:?}"),
        }

        // Export target has been remapped to the surviving ID.
        let (_, e) = c.exports.iter().next().expect("export preserved");
        match e.target {
            ComponentExportTarget::Instance(id) => {
                assert_eq!(id, surviving_id);
            }
            other => panic!("expected Instance target; got {other:?}"),
        }
    }
}
