//! Admission consultation — calls a `tegmentum:admission/control`
//! controller before workloads are published.
//!
//! Scope: strictly a client of the admission WIT surface. The
//! executor obligations (`wit/deps/tegmentum-admission/control.wit`)
//! that need to be enforced HERE, in `consult` and its callers:
//!
//! 1. **Cap subsetting.** `intersect_with_requested` narrows the
//!    controller's returned cap set to `request.requested-caps`.
//!    Never widens.
//! 2. **Outer bound.** The caller intersects the result with the
//!    manifest / operator grant scope before publishing to the
//!    workload. (Done in `main::run_manifest`.)
//! 3. **Terse deny.** `AdmissionOutcome::Deny` carries the reason
//!    for the LOG stream; the caller returns a truncated message
//!    to submitters.
//! 4. **TOCTOU.** The controller runs once per workload at manifest
//!    load time. The wasm module IS the "state" — if the module
//!    changes on disk between admit and instantiate, the digest
//!    verification catches it.

use anyhow::{Context, Result};
use std::path::Path;
use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Engine, Store};

use crate::manifest::Capability;

/// Result of consulting the admission controller. Callers still
/// apply the outer-bound intersection before granting caps.
#[derive(Debug, Clone)]
pub enum AdmissionOutcome {
    /// Controller allowed the workload. `caps` is the intersection
    /// of what the controller returned and the workload's requested
    /// caps — the "never widen" enforcement lives here.
    Allow { caps: Vec<Capability> },

    /// Controller denied. `reason` is the full deny string from the
    /// controller — DO NOT surface it to the workload submitter
    /// verbatim; a caller should log it and return a terse
    /// alternative. See executor obligation #4.
    Deny { reason: String },
}

/// Invoke the admission controller at `controller_path` with a
/// synthesized `workload-request` built from the caller-supplied
/// bits. Returns the outcome after the "never widen" intersection
/// against `requested_caps`.
///
/// This function is deliberately low-dependency: it stands up a
/// throwaway engine, store, and linker. The admission controller in
/// this project's design has no runtime imports (types-only), so no
/// caps need to be granted for it to instantiate. A future variant
/// where the controller imports `host:bootstrap` (to read policy
/// config) will need to hand it the relevant HostState — for now,
/// the throwaway is fine and keeps admission cleanly isolated from
/// the workload's executor state.
pub async fn consult(
    controller_path: &Path,
    workload_digest: &str,
    requested_caps: &[Capability],
    metadata: &[(String, String)],
) -> Result<AdmissionOutcome> {
    let bytes = std::fs::read(controller_path).with_context(|| {
        format!("reading admission controller {}", controller_path.display())
    })?;

    let engine = Engine::default();
    let component = Component::from_binary(&engine, &bytes)
        .map_err(anyhow::Error::from)
        .context("compiling admission controller")?;
    let linker: Linker<()> = Linker::new(&engine);
    let mut store = Store::new(&engine, ());

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating admission controller")?;

    // Resolve `tegmentum:admission/control@0.1.0`.admit — the
    // controller MUST export this interface. get_export returns
    // (ComponentItem, ComponentExportIndex); we only care about the
    // index when walking down into the interface's sub-exports.
    let (_ctrl_kind, ctrl_idx) = instance
        .get_export(&mut store, None, "tegmentum:admission/control@0.1.0")
        .ok_or_else(|| {
            anyhow::anyhow!(
                "admission controller does not export tegmentum:admission/control@0.1.0"
            )
        })?;
    let (_admit_kind, admit_idx) = instance
        .get_export(&mut store, Some(&ctrl_idx), "admit")
        .ok_or_else(|| {
            anyhow::anyhow!("admission controller missing `admit` function")
        })?;
    let admit = instance
        .get_func(&mut store, admit_idx)
        .ok_or_else(|| anyhow::anyhow!("admission controller: admit is not a function"))?;

    // Build the workload-request record.
    let request = build_workload_request(workload_digest, requested_caps, metadata);

    let mut results = vec![Val::Bool(false); 1];
    admit
        .call_async(&mut store, &[request], &mut results)
        .await
        .map_err(anyhow::Error::from)
        .context("calling admission controller admit()")?;
    // wasmtime 46 auto-calls post_return; the deprecated explicit
    // call is unnecessary and generates a warning.

    parse_decision(&results[0]).map(|outcome| enforce_subset(outcome, requested_caps))
}

/// Build a `tegmentum:admission/types.workload-request` Val::Record.
fn build_workload_request(
    digest: &str,
    caps: &[Capability],
    metadata: &[(String, String)],
) -> Val {
    let cap_vals: Vec<Val> = caps.iter().map(capability_val).collect();
    let meta_vals: Vec<Val> = metadata
        .iter()
        .map(|(k, v)| Val::Tuple(vec![Val::String(k.clone()), Val::String(v.clone())]))
        .collect();
    Val::Record(vec![
        ("digest".into(), Val::String(digest.into())),
        ("requested-caps".into(), Val::List(cap_vals)),
        ("metadata".into(), Val::List(meta_vals)),
    ])
}

/// Build a `tegmentum:runtime/types.capability` Val::Record from a
/// manifest Capability.
fn capability_val(c: &Capability) -> Val {
    Val::Record(vec![
        ("name".into(), Val::String(c.name.clone())),
        (
            "scope".into(),
            match &c.scope {
                Some(s) => Val::Option(Some(Box::new(Val::String(s.clone())))),
                None => Val::Option(None),
            },
        ),
    ])
}

/// Parse a `decision` variant returned by the controller.
fn parse_decision(v: &Val) -> Result<AdmissionOutcome> {
    let Val::Variant(case, payload) = v else {
        anyhow::bail!("admission controller returned non-variant: {v:?}");
    };
    match case.as_str() {
        "allow" => {
            let Some(payload) = payload.as_deref() else {
                anyhow::bail!("allow variant missing payload");
            };
            let Val::List(items) = payload else {
                anyhow::bail!("allow payload is not a list: {payload:?}");
            };
            let caps = items
                .iter()
                .map(parse_capability)
                .collect::<Result<Vec<_>>>()?;
            Ok(AdmissionOutcome::Allow { caps })
        }
        "deny" => {
            let Some(payload) = payload.as_deref() else {
                anyhow::bail!("deny variant missing payload");
            };
            let Val::String(reason) = payload else {
                anyhow::bail!("deny payload is not a string: {payload:?}");
            };
            Ok(AdmissionOutcome::Deny {
                reason: reason.clone(),
            })
        }
        other => anyhow::bail!("unknown decision variant {other:?}"),
    }
}

fn parse_capability(v: &Val) -> Result<Capability> {
    let Val::Record(fields) = v else {
        anyhow::bail!("capability is not a record: {v:?}");
    };
    let mut name = None;
    let mut scope = None;
    for (k, val) in fields {
        match (k.as_str(), val) {
            ("name", Val::String(s)) => name = Some(s.clone()),
            ("scope", Val::Option(Some(inner))) => match inner.as_ref() {
                Val::String(s) => scope = Some(s.clone()),
                other => anyhow::bail!("capability.scope inner not string: {other:?}"),
            },
            ("scope", Val::Option(None)) => {}
            (other, _) => anyhow::bail!("unknown capability field {other:?}"),
        }
    }
    let name = name.ok_or_else(|| anyhow::anyhow!("capability record missing `name`"))?;
    Ok(Capability { name, scope })
}

/// Enforce the "never widen" rule — intersect the controller's
/// returned cap set with the request's `requested-caps`.
fn enforce_subset(
    outcome: AdmissionOutcome,
    requested: &[Capability],
) -> AdmissionOutcome {
    match outcome {
        AdmissionOutcome::Allow { caps } => {
            let intersected: Vec<Capability> = caps
                .into_iter()
                .filter(|c| requested.iter().any(|r| r.name == c.name))
                .collect();
            AdmissionOutcome::Allow {
                caps: intersected,
            }
        }
        deny => deny,
    }
}
