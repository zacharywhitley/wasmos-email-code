//! Boot manager — top-level orchestration of provider lookup,
//! validation, preparation, and chaining.
//!
//! v1 deliberately uses a compile-time `match` on `provider_id`
//! rather than a runtime registry.  Until we have more than one
//! provider, the registry adds complexity without delivering value.
//! When the second provider lands (SeaBIOS adapter — §22.12 step 5)
//! we'll grow this into a proper `HashMap<&'static str, Box<dyn
//! BootProvider>>`.
//!
//! Chaining (§22.9): if a provider returns `BootStageResult::Chain`,
//! the manager validates the next stage's policy and dispatches to
//! the next provider.  v1 has no providers that chain, so the chain
//! arm is a clearly-marked TODO that returns an error.

use super::linux_direct::{LinuxDirectProvider, PROVIDER_ID as LINUX_DIRECT_ID};
use super::provider::BootProvider;
use super::types::{BootError, BootHandoff, BootRequest, BootStageResult};

/// Run a boot request to completion.  Returns the final
/// `BootHandoff` ready for `apply::apply_handoff`.
pub fn run(request: &BootRequest) -> Result<BootHandoff, BootError> {
    eprintln!(
        "v86 boot: starting — provider={} profile={}",
        request.provider_id, request.machine_profile_id,
    );

    // Step 1: locate the provider.
    let provider = lookup_provider(&request.provider_id)?;

    // Step 2: validate the request.
    let validation = provider.validate(request);
    if !validation.ok {
        let messages: Vec<String> = validation
            .messages
            .iter()
            .map(|m| m.message.clone())
            .collect();
        return Err(BootError::ConfigurationError(messages.join("; ")));
    }
    eprintln!("v86 boot: validated request");

    // Step 3: prepare.
    let stage = provider.prepare(request)?;

    // Step 4: handle the result.  v1 only Final; chaining is a TODO.
    match stage {
        BootStageResult::Final(handoff) => {
            eprintln!(
                "v86 boot: prepared handoff — {} memory segments, entry={}",
                handoff.memory.len(),
                handoff.metadata.entry_point_description,
            );
            Ok(handoff)
        }
        BootStageResult::Chain(_next) => Err(BootError::Unsupported(
            "provider chaining is not implemented in v1 — \
             no current provider returns BootStageResult::Chain"
                .into(),
        )),
    }
}

/// Compile-time provider lookup.  Returns a boxed `BootProvider`
/// because the trait isn't object-safe-friendly to return as a
/// reference (no inherent state to borrow from), and because the
/// future runtime registry will return boxed providers.
fn lookup_provider(provider_id: &str) -> Result<Box<dyn BootProvider>, BootError> {
    match provider_id {
        LINUX_DIRECT_ID => Ok(Box::new(LinuxDirectProvider::new())),
        other => Err(BootError::Unsupported(format!(
            "unknown boot provider {:?} (known: {})",
            other, LINUX_DIRECT_ID,
        ))),
    }
}
