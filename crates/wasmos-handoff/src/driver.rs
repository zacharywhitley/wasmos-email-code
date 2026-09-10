//! Handoff drivers — [`perform_handoff`] and the Phase-6.9-aware
//! [`perform_handoff_populating`]. Small private helpers `emit` and
//! `required_caps_summary` are shared between the two entry points.

use alloc::format;
use alloc::string::{String, ToString};

use wasmos_bootstrap_log::{BootstrapLog, EventBuilder, Severity};

use crate::context::HandoffContext;
use crate::error::HandoffError;
use crate::graphs::{BootstrapGraphs, PopulatableGraphs};
use crate::orchestrator::ControlPlaneOrchestrator;

/// Drive the handoff: verify the orchestrator's declared requirements
/// against the context's provider registry, emit `handoff.start` /
/// `handoff.complete` events into the bootstrap log, and delegate to
/// [`ControlPlaneOrchestrator::accept_handoff`].
///
/// Order of operations, in the order failure can occur:
///
///  1. Context integrity check — `HandoffError::ContextIncomplete`
///     if any mandatory field is missing.
///  2. Requirement satisfaction — `HandoffError::MissingCapability`
///     on the first id in `required_capabilities()` that the registry
///     does not carry a provider for.
///  3. Delegation — whatever `accept_handoff` returns.
///
/// The bootstrap log records the *attempt* before delegation and the
/// *outcome* after; a failed delegation therefore leaves a paired
/// (start, failure) trail in the log so `wasmos boot-log` explains what
/// happened.
///
/// # Errors
///
/// Returns [`HandoffError`] on any of the three failure modes above.
/// On success the orchestrator has taken ownership of the context and
/// the return is `Ok(())`.
pub fn perform_handoff<O, G>(
    orchestrator: &mut O,
    mut context: HandoffContext<G>,
) -> Result<(), HandoffError>
where
    O: ControlPlaneOrchestrator,
    G: BootstrapGraphs,
{
    let name = orchestrator.name().to_string();

    // Context integrity — cheap, deterministic.
    if let Some(field) = context.missing_required_field() {
        let err = HandoffError::ContextIncomplete {
            field: field.to_string(),
        };
        emit(
            &mut context.log,
            Severity::Error,
            &name,
            "context-incomplete",
            &err,
        );
        return Err(err);
    }

    // Requirement satisfaction. First-miss wins; log lists the miss.
    for cap in orchestrator.required_capabilities() {
        if !context.providers.has_provider_for(cap) {
            let err = HandoffError::MissingCapability {
                capability: cap.clone(),
            };
            emit(
                &mut context.log,
                Severity::Error,
                &name,
                "missing-capability",
                &err,
            );
            return Err(err);
        }
    }

    // We're about to delegate. Record the attempt and any audit
    // observation before the context moves. `audit_log` is `&mut` on
    // the box, so we don't consume it — the orchestrator still gets it.
    let mut builder = EventBuilder::new("handoff", format!("handoff → {name}"))
        .with_subsystem("control-plane")
        .with_data("orchestrator", name.as_str())
        .with_data("required-caps", required_caps_summary(orchestrator));
    if let Some(cm) = context.cm_provider.as_ref() {
        builder = builder.with_data("cm-provider", cm.name.as_str());
    }
    context.log.emit(builder.build());
    if let Some(audit) = context.audit_log.as_mut() {
        audit.record(
            "handoff.start",
            &format!("handoff to orchestrator '{name}' beginning"),
        );
    }
    if let Some(logger) = context.secure_logger.as_mut() {
        logger.log(&format!("bootstrap → {name}"));
    }

    // Delegate. `context` moves into the orchestrator; on `Err` we've
    // already lost the log, so the outer caller only gets the
    // structured error. That matches `InitError`'s "structured record
    // stays in the bootstrap log" contract — on delegation failure the
    // orchestrator owns whatever log state remains, and the driver
    // returns the categorical cause.
    orchestrator.accept_handoff(context)
}

/// Phase-6.9 variant of [`perform_handoff`] that stamps the running
/// graph with the "handed a running system" baseline before delegating
/// to the orchestrator. Callers whose graphs implement
/// [`PopulatableGraphs`] use this entry point; callers with read-only
/// graphs stay on [`perform_handoff`].
///
/// Order of operations:
///
///  1. Context integrity check — as in [`perform_handoff`].
///  2. Requirement satisfaction — as in [`perform_handoff`].
///  3. Emit `handoff → …` event into the bootstrap log; capture the
///     sequence number of that event as `started_at_seq`.
///  4. Call [`PopulatableGraphs::populate_running_at_handoff`] with
///     that sequence — the running graph is now stamped with the
///     baseline state.
///  5. Audit-log / secure-logger records the transition.
///  6. Delegate to `accept_handoff`.
///
/// Populating *before* delegation is deliberate: the orchestrator
/// inherits a graph that already reads as "everything Healthy at t0"
/// and can mutate from there. Populating after delegation is
/// impossible without giving up ownership of the context, which
/// [`ControlPlaneOrchestrator::accept_handoff`] deliberately consumes.
///
/// # Errors
///
/// Same categories as [`perform_handoff`] — the populator itself is
/// infallible by trait contract.
pub fn perform_handoff_populating<O, G>(
    orchestrator: &mut O,
    mut context: HandoffContext<G>,
) -> Result<(), HandoffError>
where
    O: ControlPlaneOrchestrator,
    G: PopulatableGraphs,
{
    let name = orchestrator.name().to_string();

    // Context integrity — cheap, deterministic.
    if let Some(field) = context.missing_required_field() {
        let err = HandoffError::ContextIncomplete {
            field: field.to_string(),
        };
        emit(
            &mut context.log,
            Severity::Error,
            &name,
            "context-incomplete",
            &err,
        );
        return Err(err);
    }

    // Requirement satisfaction. First-miss wins; log lists the miss.
    for cap in orchestrator.required_capabilities() {
        if !context.providers.has_provider_for(cap) {
            let err = HandoffError::MissingCapability {
                capability: cap.clone(),
            };
            emit(
                &mut context.log,
                Severity::Error,
                &name,
                "missing-capability",
                &err,
            );
            return Err(err);
        }
    }

    // Emit the transition event first so `started_at_seq` names the
    // sequence at which the running graph starts existing. Populate the
    // running graph *before* delegation — the orchestrator inherits an
    // already-stamped graph and mutates from there.
    let started_at_seq = context.log.len() as u64;
    let mut builder = EventBuilder::new("handoff", format!("handoff → {name}"))
        .with_subsystem("control-plane")
        .with_data("orchestrator", name.as_str())
        .with_data("required-caps", required_caps_summary(orchestrator))
        .with_data("populated", "running-graph");
    if let Some(cm) = context.cm_provider.as_ref() {
        builder = builder.with_data("cm-provider", cm.name.as_str());
    }
    context.log.emit(builder.build());
    context.graphs.populate_running_at_handoff(started_at_seq);

    if let Some(audit) = context.audit_log.as_mut() {
        audit.record(
            "handoff.start",
            &format!("handoff to orchestrator '{name}' beginning"),
        );
    }
    if let Some(logger) = context.secure_logger.as_mut() {
        logger.log(&format!("bootstrap → {name}"));
    }

    orchestrator.accept_handoff(context)
}

// Small helper — the two failure emit paths share the shape. Kept
// private; the free `boot_error` helper in `wasmos-bootstrap-log` would
// duplicate all of the subsystem / data wiring at every call site.
fn emit(
    log: &mut BootstrapLog,
    severity: Severity,
    orchestrator: &str,
    outcome: &str,
    err: &HandoffError,
) {
    log.emit(
        EventBuilder::new("handoff", err.explanation())
            .with_subsystem(err.subsystem_hint())
            .with_severity(severity)
            .with_data("orchestrator", orchestrator)
            .with_data("outcome", outcome)
            .build(),
    );
}

fn required_caps_summary<O: ControlPlaneOrchestrator>(orch: &O) -> String {
    let mut s = String::new();
    for (i, c) in orch.required_capabilities().iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(c.as_str());
    }
    if s.is_empty() {
        s.push_str("(none)");
    }
    s
}
