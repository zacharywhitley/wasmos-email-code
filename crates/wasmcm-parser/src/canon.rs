//! Canonical section decoder — section id 8.
//!
//! Translates `wasmparser::CanonicalFunction` into [`wasmcm_ir::Canon`].
//! The five v0.1-supported forms (`lift`, `lower`, `resource.*`) are
//! executable; every other opcode is preserved verbatim in a
//! [`DeferredCanon`] with the correct [`Feature`] tag.

use alloc::boxed::Box;

use wasmcm_ir::{
    Canon, CanonOpts, ContextValType, CoreFuncIdx, CoreMemIdx, DeferredCanon, DeferredCanonKind,
    Feature, FuncIdx, StringEncoding, TypeIdx,
};
use wasmcm_loc::Location;
use wasmparser::{CanonicalFunction, CanonicalOption, ValType as CoreWpValType};

use crate::decoder::ComponentBuilder;
use crate::helpers::u32_index;
use crate::types::translate_valtype;
use crate::ParseResult;

/// Translate a canonical function entry into [`Canon`], updating the
/// enclosing component's feature ledger and, for `lift` / `lower` /
/// `resource.*` variants, growing the appropriate index space.
///
/// # Errors
///
/// Returns [`ParseError`] if the canon ordinal would overflow `u32`
/// (finding #4).
pub(crate) fn translate_canon(
    cf: &CanonicalFunction,
    builder: &mut ComponentBuilder,
    loc: &Location,
) -> ParseResult<Canon> {
    use wasmcm_ir::instances::{Origin, ResolvedRef};

    let canon_ordinal = u32_index(builder.canon.len(), "canon entries", loc)?;

    Ok(match cf {
        CanonicalFunction::Lift {
            core_func_index,
            type_index,
            options,
        } => {
            let opts = translate_opts(options, &mut builder.features_used);
            // Finding #7: if any of the Preview-3-only options
            // (CoreType / Gc) appear on this canon, we downgrade the
            // whole thing to `Canon::Deferred` — the executable path
            // has no way to represent the extra option, and silently
            // accepting produces an executable canon with the option
            // dropped. Deferred surfaces the deferred-ness to the
            // caller *and* the feature ledger.
            if canon_has_deferred_only_opt(options) {
                return Ok(Canon::Deferred(deferred_from_opts(
                    options,
                    &mut builder.features_used,
                )));
            }
            builder
                .funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::Lift {
                core_func: CoreFuncIdx(*core_func_index),
                opts,
                ty: TypeIdx(*type_index),
            }
        }
        CanonicalFunction::Lower {
            func_index,
            options,
        } => {
            let opts = translate_opts(options, &mut builder.features_used);
            if canon_has_deferred_only_opt(options) {
                return Ok(Canon::Deferred(deferred_from_opts(
                    options,
                    &mut builder.features_used,
                )));
            }
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::Lower {
                func: FuncIdx(*func_index),
                opts,
            }
        }
        CanonicalFunction::ResourceNew { resource } => {
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::ResourceNew(TypeIdx(*resource))
        }
        CanonicalFunction::ResourceDrop { resource } => {
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::ResourceDrop(TypeIdx(*resource))
        }
        CanonicalFunction::ResourceRep { resource } => {
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::ResourceRep(TypeIdx(*resource))
        }
        // M12a Error-Context: promote each of the three opcodes to a
        // concrete executable arm.  Each installs a core-func in the
        // enclosing component's core-func space (wit-bindgen 0.36+
        // emits them as core-func imports on the guest module), so we
        // push the canon ordinal onto `builder.core_funcs` — mirroring
        // the resource-canon and lower arms above.  The
        // `Feature::ErrorContext` bit is still marked so introspectors
        // see the feature was used.  See
        // `docs/holdout-1-async-cm-scoping.md` §M12a.
        CanonicalFunction::ErrorContextNew { options } => {
            let opts = translate_opts(options, &mut builder.features_used);
            builder.features_used.mark(Feature::ErrorContext);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::ErrorContextNew { opts }
        }
        CanonicalFunction::ErrorContextDebugMessage { options } => {
            let opts = translate_opts(options, &mut builder.features_used);
            builder.features_used.mark(Feature::ErrorContext);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::ErrorContextDebugMessage { opts }
        }
        CanonicalFunction::ErrorContextDrop => {
            builder.features_used.mark(Feature::ErrorContext);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::ErrorContextDrop
        }

        // M12b Futures tier A (resolve-then-read invariant) — futures
        // become executable ahead of streams / async-tasks / waitables.
        // The `Feature::Future` bit is still marked so components can
        // enumerate what they touch, but the runtime dispatches these
        // canons via `synthesize_canon_lower_func` rather than refusing
        // them at feature-check time. See `docs/holdout-1-async-cm-
        // scoping.md` §M12b for tier A's scope + boundaries.
        //
        // Every future canon produces a guest-callable core func —
        // push into `core_funcs` so downstream `Origin::Canon(_)`
        // alias walks recover the correct core-func ordinal. Not
        // pushing here was a latent bug: for a component with a
        // future canon interleaved with resource canons, every
        // resource-canon core-func ordinal past the first future
        // canon would slide by one. Refusal at the feature check
        // masked it; the executable path exposes it.
        CanonicalFunction::FutureNew { ty } => {
            builder.features_used.mark(Feature::Future);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::FutureNew(TypeIdx(*ty))
        }
        CanonicalFunction::FutureRead { ty, options } => {
            let opts = translate_opts(options, &mut builder.features_used);
            builder.features_used.mark(Feature::Future);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::FutureRead {
                ty: TypeIdx(*ty),
                opts,
            }
        }
        CanonicalFunction::FutureWrite { ty, options } => {
            let opts = translate_opts(options, &mut builder.features_used);
            builder.features_used.mark(Feature::Future);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::FutureWrite {
                ty: TypeIdx(*ty),
                opts,
            }
        }
        CanonicalFunction::FutureCancelRead { ty, async_ } => {
            builder.features_used.mark(Feature::Future);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::FutureCancelRead {
                ty: TypeIdx(*ty),
                async_: *async_,
            }
        }
        CanonicalFunction::FutureCancelWrite { ty, async_ } => {
            builder.features_used.mark(Feature::Future);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::FutureCancelWrite {
                ty: TypeIdx(*ty),
                async_: *async_,
            }
        }
        CanonicalFunction::FutureDropReadable { ty } => {
            builder.features_used.mark(Feature::Future);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::FutureDropReadable(TypeIdx(*ty))
        }
        CanonicalFunction::FutureDropWritable { ty } => {
            builder.features_used.mark(Feature::Future);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::FutureDropWritable(TypeIdx(*ty))
        }

        // --- M12e-alpha Waitables + adjacent async-task canons ---
        //
        // These promote out of `Canon::Deferred` into concrete IR
        // arms so the runtime's `synthesize_canon_lower_func` can
        // dispatch each with a specific diagnostic (or, for the
        // state-only ops, a working handle-table op). `Feature::Async`
        // stays marked on the ledger — the eager refuse-set at
        // `wasmcm_runtime::Runtime::instantiate_with_ref_imports`
        // does NOT retire it in alpha because `waitable-set.wait` is
        // still trapping (see `docs/m12e-scheduler-design.md` §5).
        //
        // Every arm is a guest-callable core func; each pushes onto
        // `builder.core_funcs` so a downstream alias walk recovers
        // the correct core-func ordinal. Not doing so would let a
        // resource / future canon interleaved with a waitable canon
        // slide by one — the exact latent bug the M12b commit fixed
        // for futures.
        CanonicalFunction::WaitableSetNew => {
            builder.features_used.mark(Feature::Async);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::WaitableSetNew
        }
        CanonicalFunction::WaitableSetWait {
            cancellable,
            memory,
        } => {
            builder.features_used.mark(Feature::Async);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::WaitableSetWait {
                cancellable: *cancellable,
                memory: CoreMemIdx(*memory),
            }
        }
        CanonicalFunction::WaitableSetPoll {
            cancellable,
            memory,
        } => {
            builder.features_used.mark(Feature::Async);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::WaitableSetPoll {
                cancellable: *cancellable,
                memory: CoreMemIdx(*memory),
            }
        }
        CanonicalFunction::WaitableSetDrop => {
            builder.features_used.mark(Feature::Async);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::WaitableSetDrop
        }
        CanonicalFunction::WaitableJoin => {
            builder.features_used.mark(Feature::Async);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::WaitableJoin
        }
        CanonicalFunction::TaskCancel => {
            builder.features_used.mark(Feature::Async);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::TaskCancel
        }
        CanonicalFunction::SubtaskCancel { async_ } => {
            builder.features_used.mark(Feature::Async);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::SubtaskCancel { async_: *async_ }
        }
        CanonicalFunction::SubtaskDrop => {
            builder.features_used.mark(Feature::Async);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::SubtaskDrop
        }

        // M12d Streams tier A — hoist the seven stream canons out of
        // `translate_deferred` and into the executable set. Every
        // stream canon produces a guest-callable core func (wit-
        // bindgen 0.36+ emits them as core-func imports on the guest
        // module); push into `core_funcs` so downstream
        // `Origin::Canon(_)` alias walks recover the correct core-
        // func ordinal — same latent-bug-avoidance rationale as the
        // M12b future arms above. See `docs/holdout-1-async-cm-
        // scoping.md` §M12d for the tier scope + boundaries.
        CanonicalFunction::StreamNew { ty } => {
            builder.features_used.mark(Feature::Stream);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::StreamNew(TypeIdx(*ty))
        }
        CanonicalFunction::StreamRead { ty, options } => {
            let opts = translate_opts(options, &mut builder.features_used);
            builder.features_used.mark(Feature::Stream);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::StreamRead {
                ty: TypeIdx(*ty),
                opts,
            }
        }
        CanonicalFunction::StreamWrite { ty, options } => {
            let opts = translate_opts(options, &mut builder.features_used);
            builder.features_used.mark(Feature::Stream);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::StreamWrite {
                ty: TypeIdx(*ty),
                opts,
            }
        }
        CanonicalFunction::StreamCancelRead { ty, async_ } => {
            builder.features_used.mark(Feature::Stream);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::StreamCancelRead {
                ty: TypeIdx(*ty),
                async_: *async_,
            }
        }
        CanonicalFunction::StreamCancelWrite { ty, async_ } => {
            builder.features_used.mark(Feature::Stream);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::StreamCancelWrite {
                ty: TypeIdx(*ty),
                async_: *async_,
            }
        }
        CanonicalFunction::StreamDropReadable { ty } => {
            builder.features_used.mark(Feature::Stream);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::StreamDropReadable(TypeIdx(*ty))
        }
        CanonicalFunction::StreamDropWritable { ty } => {
            builder.features_used.mark(Feature::Stream);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::StreamDropWritable(TypeIdx(*ty))
        }

        // --- M12c Async-task minimal ---
        //
        // Promote task.return + context.{get,set} + backpressure.{inc,dec}
        // to concrete arms.  All five install a core-func in
        // `builder.core_funcs` so downstream `Origin::Canon(_)` alias
        // walks recover the correct core-func ordinal (same discipline
        // as M12a / M12b — not pushing here would slide every canon-
        // core-func ordinal past the first async-task canon by one).
        // The `Feature::Async` bit is still marked so introspectors
        // enumerate what the component touches; the runtime's eager
        // refuse-set no longer trips on it.  See
        // `docs/holdout-1-async-cm-scoping.md` §M12c.
        CanonicalFunction::TaskReturn { result, options } => {
            let opts = translate_opts(options, &mut builder.features_used);
            let result_ty = result.map(|t| translate_valtype(t, &mut builder.features_used));
            builder.features_used.mark(Feature::Async);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::TaskReturn {
                result: result_ty,
                opts,
            }
        }
        CanonicalFunction::ContextGet { ty, slot } => {
            let ctx_ty = translate_context_valtype(*ty, loc)?;
            builder.features_used.mark(Feature::Async);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::ContextGet {
                ty: ctx_ty,
                slot: *slot,
            }
        }
        CanonicalFunction::ContextSet { ty, slot } => {
            let ctx_ty = translate_context_valtype(*ty, loc)?;
            builder.features_used.mark(Feature::Async);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::ContextSet {
                ty: ctx_ty,
                slot: *slot,
            }
        }
        CanonicalFunction::BackpressureInc => {
            builder.features_used.mark(Feature::Async);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::BackpressureInc
        }
        CanonicalFunction::BackpressureDec => {
            builder.features_used.mark(Feature::Async);
            builder
                .core_funcs
                .push(ResolvedRef::new(Origin::Canon(canon_ordinal)));
            Canon::BackpressureDec
        }

        // All remaining Preview 3 opcodes preserve as `Deferred`. We do
        // not reserialize their raw payloads (we did not capture them
        // from wasmparser); `raw` stays empty. If a downstream tool
        // needs byte-exact round-trip, wire capture will live in a
        // future pass — see M2.
        other => Canon::Deferred(translate_deferred(other, &mut builder.features_used)),
    })
}

/// True if the option list contains any option that we cannot faithfully
/// carry in the executable `CanonOpts` shape today (finding #7).
fn canon_has_deferred_only_opt(opts: &[CanonicalOption]) -> bool {
    opts.iter()
        .any(|o| matches!(o, CanonicalOption::CoreType(_) | CanonicalOption::Gc))
}

/// Build a `DeferredCanon` describing a lift/lower we had to downgrade
/// because it carries a Preview-3-only option (CoreType or Gc). The
/// closest matching [`Feature`] is marked — see the code comment on
/// [`translate_opts`] for why `Async` is the fallback for `Gc` today.
fn deferred_from_opts(
    opts: &[CanonicalOption],
    features: &mut wasmcm_ir::FeatureSet,
) -> DeferredCanon {
    // Mark features for every recognised option so the ledger is right
    // even though the Canon body is a `Deferred` sentinel.
    let _ = translate_opts(opts, features);
    // Choose the most-descriptive tag / feature we can, given the IR
    // has no dedicated variant for CoreType / Gc canon options.
    let (kind, feature) = if opts.iter().any(|o| matches!(o, CanonicalOption::Gc)) {
        // GC canon is a Preview-3 addition (spec 🔀). No dedicated
        // FeatureSet::gc bit exists yet (adding one is an IR-shape
        // change, out of scope for this pass); fall back to Async as
        // the closest matching Preview-3 marker. TODO: promote to a
        // proper Gc feature bit once wasmcm-ir grows one.
        (DeferredCanonKind::TaskReturn, Feature::Async)
    } else {
        // CoreType (`(core-type $t)`) is likewise a Preview-3 option;
        // no dedicated tag — reuse an Async placeholder.
        (DeferredCanonKind::TaskReturn, Feature::Async)
    };
    features.mark(feature);
    DeferredCanon {
        kind,
        feature,
        raw: Box::from([]),
    }
}

fn translate_opts(opts: &[CanonicalOption], features: &mut wasmcm_ir::FeatureSet) -> CanonOpts {
    let mut out = CanonOpts::default();
    for o in opts {
        match o {
            CanonicalOption::UTF8 => out.string_encoding = StringEncoding::Utf8,
            CanonicalOption::UTF16 => out.string_encoding = StringEncoding::Utf16,
            CanonicalOption::CompactUTF16 => out.string_encoding = StringEncoding::Latin1Utf16,
            CanonicalOption::Memory(i) => out.memory = Some(CoreMemIdx(*i)),
            CanonicalOption::Realloc(i) => out.realloc = Some(CoreFuncIdx(*i)),
            CanonicalOption::PostReturn(i) => out.post_return = Some(CoreFuncIdx(*i)),
            CanonicalOption::Async => {
                out.async_ = true;
                features.mark(Feature::Async);
            }
            CanonicalOption::Callback(i) => {
                out.callback = Some(CoreFuncIdx(*i));
                features.mark(Feature::Async);
            }
            // Finding #7: `CoreType` / `Gc` are Preview-3 options with
            // no representation in `CanonOpts` yet. Mark the closest
            // available feature bit here (Async — the IR has no
            // dedicated Gc feature; adding one is a scope-limited
            // IR-shape change deferred to a later pass) so the ledger
            // reflects the presence, then the caller wraps the whole
            // canon in `Canon::Deferred` — see
            // `canon_has_deferred_only_opt`.
            CanonicalOption::CoreType(_) | CanonicalOption::Gc => {
                features.mark(Feature::Async);
            }
        }
    }
    out
}

/// Map any non-executable canon opcode to its [`DeferredCanonKind`]
/// tag and record the enclosing [`Feature`].
#[allow(clippy::too_many_lines)] // 40+ canon opcodes, one match arm each.
fn translate_deferred(
    cf: &CanonicalFunction,
    features: &mut wasmcm_ir::FeatureSet,
) -> DeferredCanon {
    let (kind, feature) = match cf {
        CanonicalFunction::FutureNew { .. } => (DeferredCanonKind::FutureNew, Feature::Future),
        CanonicalFunction::FutureRead { .. } => (DeferredCanonKind::FutureRead, Feature::Future),
        CanonicalFunction::FutureWrite { .. } => (DeferredCanonKind::FutureWrite, Feature::Future),
        CanonicalFunction::FutureCancelRead { .. } => {
            (DeferredCanonKind::FutureCancelRead, Feature::Future)
        }
        CanonicalFunction::FutureCancelWrite { .. } => {
            (DeferredCanonKind::FutureCancelWrite, Feature::Future)
        }
        CanonicalFunction::FutureDropReadable { .. } => {
            (DeferredCanonKind::FutureDropReadable, Feature::Future)
        }
        CanonicalFunction::FutureDropWritable { .. } => {
            (DeferredCanonKind::FutureDropWritable, Feature::Future)
        }
        CanonicalFunction::ThreadIndex => (DeferredCanonKind::ThreadIndex, Feature::Threads),
        CanonicalFunction::ThreadNewIndirect { .. } => {
            (DeferredCanonKind::ThreadNewIndirect, Feature::Threads)
        }
        // Thread {Resume,Suspend,Yield}-Later / -ThenPromote / -ThenResume
        // variants only exist on wasmparser 0.253+. `wp-le-252`
        // bisection compat gates them out.
        #[cfg(not(feature = "wp-le-252"))]
        CanonicalFunction::ThreadResumeLater => {
            (DeferredCanonKind::ThreadResumeLater, Feature::Threads)
        }
        CanonicalFunction::ThreadSuspend { .. } => {
            (DeferredCanonKind::ThreadSuspend, Feature::Threads)
        }
        CanonicalFunction::ThreadYield { .. } => (DeferredCanonKind::ThreadYield, Feature::Threads),
        #[cfg(not(feature = "wp-le-252"))]
        CanonicalFunction::ThreadSuspendThenResume { .. } => {
            (DeferredCanonKind::ThreadSuspendThenResume, Feature::Threads)
        }
        #[cfg(not(feature = "wp-le-252"))]
        CanonicalFunction::ThreadYieldThenResume { .. } => {
            (DeferredCanonKind::ThreadYieldThenResume, Feature::Threads)
        }
        #[cfg(not(feature = "wp-le-252"))]
        CanonicalFunction::ThreadSuspendThenPromote { .. } => {
            (DeferredCanonKind::ThreadSuspendThenPromote, Feature::Threads)
        }
        #[cfg(not(feature = "wp-le-252"))]
        CanonicalFunction::ThreadYieldThenPromote { .. } => {
            (DeferredCanonKind::ThreadYieldThenPromote, Feature::Threads)
        }
        CanonicalFunction::ThreadSpawnRef { .. } => {
            (DeferredCanonKind::ThreadSpawnRef, Feature::SharedThreads)
        }
        CanonicalFunction::ThreadSpawnIndirect { .. } => (
            DeferredCanonKind::ThreadSpawnIndirect,
            Feature::SharedThreads,
        ),
        CanonicalFunction::ThreadAvailableParallelism => (
            DeferredCanonKind::ThreadAvailableParallelism,
            Feature::SharedThreads,
        ),
        // Executable variants — handled by the caller before we get
        // here. We match on them exhaustively so the compiler catches
        // any future wasmparser addition.
        // Executable arms — handled by the caller before we get
        // here. Listed exhaustively as a documentation anchor for the
        // "which canons are executable" set; each arm is
        // `#[allow(unreachable_patterns)]` because `translate_canon`
        // consumes them in its outer match. Kept as a debug_assert-
        // reachable fallback so a future refactor that accidentally
        // routes an executable canon through `translate_deferred`
        // fires an assertion rather than silently deferring it.
        #[allow(unreachable_patterns)]
        CanonicalFunction::Lift { .. }
        | CanonicalFunction::Lower { .. }
        | CanonicalFunction::ResourceNew { .. }
        | CanonicalFunction::ResourceDrop { .. }
        | CanonicalFunction::ResourceRep { .. }
        | CanonicalFunction::ErrorContextNew { .. }
        | CanonicalFunction::ErrorContextDebugMessage { .. }
        | CanonicalFunction::ErrorContextDrop
        // M12b futures — executable arms handled by the caller.
        | CanonicalFunction::FutureNew { .. }
        | CanonicalFunction::FutureRead { .. }
        | CanonicalFunction::FutureWrite { .. }
        | CanonicalFunction::FutureCancelRead { .. }
        | CanonicalFunction::FutureCancelWrite { .. }
        | CanonicalFunction::FutureDropReadable { .. }
        | CanonicalFunction::FutureDropWritable { .. }
        // M12e-alpha waitables + adjacent task/subtask canons —
        // executable arms handled by the caller.
        | CanonicalFunction::WaitableSetNew
        | CanonicalFunction::WaitableSetWait { .. }
        | CanonicalFunction::WaitableSetPoll { .. }
        | CanonicalFunction::WaitableSetDrop
        | CanonicalFunction::WaitableJoin
        | CanonicalFunction::TaskCancel
        | CanonicalFunction::SubtaskCancel { .. }
        | CanonicalFunction::SubtaskDrop
        // M12d streams tier A — executable arms handled by the caller.
        | CanonicalFunction::StreamNew { .. }
        | CanonicalFunction::StreamRead { .. }
        | CanonicalFunction::StreamWrite { .. }
        | CanonicalFunction::StreamCancelRead { .. }
        | CanonicalFunction::StreamCancelWrite { .. }
        | CanonicalFunction::StreamDropReadable { .. }
        | CanonicalFunction::StreamDropWritable { .. }
        // M12c-promoted arms:
        | CanonicalFunction::TaskReturn { .. }
        | CanonicalFunction::ContextGet { .. }
        | CanonicalFunction::ContextSet { .. }
        | CanonicalFunction::BackpressureInc
        | CanonicalFunction::BackpressureDec => {
            debug_assert!(false, "translate_deferred called on executable canon");
            (DeferredCanonKind::BackpressureInc, Feature::Async)
        }
        // wasmparser <= 0.252 carries a handful of thread/resource-drop
        // canon variants (ResourceDropAsync, ThreadSuspendTo{Suspended},
        // ThreadUnsuspend, ThreadYieldToSuspended) that were removed in
        // 0.253. Under the bisection compat feature we swallow them into
        // a generic "unsupported deferred canon" bucket so the parser
        // continues to compile against the older wasmparser API.
        #[cfg(feature = "wp-le-252")]
        _ => (DeferredCanonKind::TaskCancel, Feature::Async),
    };
    features.mark(feature);
    DeferredCanon {
        kind,
        feature,
        raw: Box::from([]),
    }
}

/// Translate the core-wasm `ValType` immediate on a `context.get` /
/// `context.set` canon into a [`ContextValType`].  The wire only
/// admits `i32` / `i64` per the CanonicalABI validator; other core
/// value types produce a [`crate::ParseError::Unsupported`] rather
/// than being silently coerced.
fn translate_context_valtype(ty: CoreWpValType, loc: &Location) -> ParseResult<ContextValType> {
    match ty {
        CoreWpValType::I32 => Ok(ContextValType::I32),
        CoreWpValType::I64 => Ok(ContextValType::I64),
        other => Err(crate::ParseError {
            kind: crate::ParseErrorKind::Other(alloc::format!(
                "context.get/set canon: only i32 / i64 slots are legal per the \
                 canonical-ABI validator, got {other:?}"
            )),
            loc: loc.clone(),
        }),
    }
}
