//! Canonical boundary elision — first mutation slice (CBE-3).
//!
//! For every `lift(lower(F))` sandwich that (a) proves elidable
//! per §12–§19 and (b) falls inside the scalar-only domain of §40's
//! CBE-3, redirect every use of the outer lift's result component
//! func back to the lower's source. The now-unreachable
//! lift/lower/plumbing entities are left to DCE.
//!
//! Safety: `PassSafety::Experimental` until differential runtime
//! testing closes (design §30).

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::canonical::{find_boundary_candidates, prove_elidable};
use crate::canonical::proof::is_scalar_domain;
use crate::ir::{
    Component, ComponentExportTarget, ComponentFuncId, ComponentInstance,
    ComponentInstanceItemRef, CoreFunc,
};

pub struct CanonicalBoundaryElision;

impl Pass for CanonicalBoundaryElision {
    fn name(&self) -> &'static str {
        "canonical-boundary-elision"
    }
    fn description(&self) -> &'static str {
        "Elide `lift(lower(F)) => F` for the scalar-only domain (design §40 CBE-3)."
    }
    fn safety(&self) -> PassSafety {
        // Bumps to `Safe` after CBE-3's differential runtime tests
        // close (design §30). Until then, opt-in via the pass name.
        PassSafety::Experimental
    }

    fn run(&mut self, c: &mut Component, _ctx: &mut PassContext) -> Result<PassResult> {
        let candidates = find_boundary_candidates(c);
        if candidates.is_empty() {
            return Ok(PassResult::unchanged());
        }
        let mut redirects: Vec<(ComponentFuncId, ComponentFuncId)> = Vec::new();
        for cand in &candidates {
            let proof = prove_elidable(cand, c);
            if !proof.verdict.is_elidable() {
                continue;
            }
            if !is_scalar_domain(cand, c) {
                // Belongs to CBE-4/CBE-5's future domains.
                continue;
            }
            // No self-redirect (identity is meaningless).
            if cand.result_func == cand.lower_source_func {
                continue;
            }
            redirects.push((cand.result_func, cand.lower_source_func));
        }
        if redirects.is_empty() {
            return Ok(PassResult::unchanged());
        }

        // Chase transitive redirects so `A -> B -> C` collapses to
        // `A -> C` in one pass. The domain is small; iterate to a
        // fixed point with a defensive cap.
        fn resolve(
            table: &[(ComponentFuncId, ComponentFuncId)],
            mut id: ComponentFuncId,
        ) -> ComponentFuncId {
            for _ in 0..table.len().saturating_add(1) {
                match table.iter().find(|(from, _)| *from == id) {
                    Some((_, to)) => id = *to,
                    None => break,
                }
            }
            id
        }

        let n_before = redirects.len();
        let snapshot = redirects.clone();
        for (_, mapped) in redirects.iter_mut() {
            *mapped = resolve(&snapshot, *mapped);
        }
        let map = |id: ComponentFuncId| -> ComponentFuncId {
            redirects
                .iter()
                .find(|(from, _)| *from == id)
                .map(|(_, to)| *to)
                .unwrap_or(id)
        };

        // §24 — every legal use-site of a ComponentFuncId gets
        // rewritten. Missing any site would leak a dangling ref.
        let mut rewrites = 0usize;

        // 1. Component exports.
        c.exports.transform(|_, mut e| {
            if let ComponentExportTarget::Func(f) = e.target {
                let m = map(f);
                if m != f {
                    e.target = ComponentExportTarget::Func(m);
                    rewrites += 1;
                }
            }
            e
        });

        // 2. Component-instance items — both Instantiate and
        // FromExports carry `Vec<ComponentInstanceItem>` whose
        // `target` can be a ComponentFuncId.
        c.instances.transform(|_, mut inst| {
            match &mut inst {
                ComponentInstance::Instantiate { args, .. } => {
                    for item in args.iter_mut() {
                        if let ComponentInstanceItemRef::Func(f) = item.target {
                            let m = map(f);
                            if m != f {
                                item.target = ComponentInstanceItemRef::Func(m);
                                rewrites += 1;
                            }
                        }
                    }
                }
                ComponentInstance::FromExports(items) => {
                    for item in items.iter_mut() {
                        if let ComponentInstanceItemRef::Func(f) = item.target {
                            let m = map(f);
                            if m != f {
                                item.target = ComponentInstanceItemRef::Func(m);
                                rewrites += 1;
                            }
                        }
                    }
                }
                ComponentInstance::PassThrough(_) => {}
            }
            inst
        });

        // 3. CanonicalLower source funcs — a lower whose source is
        // being redirected must point at the survivor.
        c.core_funcs.transform(|_, mut cf| {
            if let CoreFunc::Lower(ref mut lower) = cf {
                let m = map(lower.func);
                if m != lower.func {
                    lower.func = m;
                    rewrites += 1;
                }
            }
            cf
        });

        let mut stats = PassStats::default();
        stats.notes.push(format!(
            "elided {n_before} boundary pair(s); rewrote {rewrites} ref(s)",
        ));
        // We don't compact arenas — DCE handles that in a follow-up
        // pass. `changed: true` invalidates cached analyses so the
        // subsequent DCE run sees the redirects.
        Ok(PassResult::changed(stats))
    }
}
