//! ExecuTorch → WIT error mapping.
//!
//! [`map_et_error`] folds ExecuTorch's 21-arm `Error` enum into the
//! 5-arm WIT `runtime-error` variant shared with the ORT / TVM
//! siblings. The mapping bias — `invalid-model` over `internal-error`
//! on load failures, `invalid-input` over `execution-failed` on
//! argument-shape errors — is documented on the function itself.

use executorch::Error as EtError;

use super::runtime;

/// Map an `executorch::Error` variant onto the 5-arm WIT
/// `runtime-error` variant. The executorch crate exposes 21 error
/// codes (see the `Error` enum in `executorch::error`); we fold
/// them into the joint 5-arm contract shared with ORT / TVM.
///
/// Bias: prefer `invalid-model` over `internal-error` on load
/// failures (helps callers distinguish "bad bytes" from "host is
/// unhappy"). Prefer `invalid-input` over `execution-failed` on
/// argument-shape errors that surface during execute.
pub(super) fn map_et_error(err: EtError, ctx: &str) -> runtime::RuntimeError {
    match err {
        // Model bytes / program-structure errors → invalid-model.
        EtError::InvalidProgram
        | EtError::InvalidExternalData
        | EtError::DelegateInvalidCompatibility => {
            runtime::RuntimeError::InvalidModel(format!("{ctx}: {err:?}"))
        }
        // Caller-provided argument problems → invalid-input.
        EtError::InvalidArgument
        | EtError::InvalidType
        | EtError::InvalidString
        | EtError::NotFound => runtime::RuntimeError::InvalidInput(format!("{ctx}: {err:?}")),
        // "This host build doesn't do that" → unsupported.
        EtError::NotSupported
        | EtError::NotImplemented
        | EtError::OperatorMissing
        | EtError::RegistrationExceedingMaxKernels
        | EtError::RegistrationAlreadyRegistered => {
            runtime::RuntimeError::Unsupported(format!("{ctx}: {err:?}"))
        }
        // Everything else is a runtime failure that happened
        // during execute — surface as execution-failed if the
        // context implies we were mid-execute, otherwise
        // internal-error. The context prefix carries the
        // distinction; keep the mapping conservative.
        EtError::EndOfMethod
        | EtError::InvalidState
        | EtError::AlreadyLoaded
        | EtError::MemoryAllocationFailed
        | EtError::AccessFailed
        | EtError::OutOfResources
        | EtError::DelegateMemoryAllocationFailed
        | EtError::DelegateInvalidHandle
        | EtError::Internal => {
            if ctx.starts_with("execute ") {
                runtime::RuntimeError::ExecutionFailed(format!("{ctx}: {err:?}"))
            } else {
                runtime::RuntimeError::InternalError(format!("{ctx}: {err:?}"))
            }
        }
        // `executorch::Error` is `#[non_exhaustive]` — future
        // executorch releases may add variants we don't know
        // about. Route unknowns to `internal-error` with the
        // Debug-printed variant so operators can see what
        // needs mapping. Add the new arm here when it lands.
        _ => runtime::RuntimeError::InternalError(format!(
            "{ctx}: unmapped executorch error {err:?} (please add \
             a match arm in executorch-runtime-native::map_et_error)"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::super::runtime;

    // ── smoke that the WIT variant is what we expect at the type
    //    level. Doesn't need a linked ExecuTorch — just walks the
    //    bindgen!-generated types.
    #[test]
    fn runtime_error_arms_match_wit_contract() {
        let _ = runtime::RuntimeError::InvalidModel("x".into());
        let _ = runtime::RuntimeError::InvalidInput("x".into());
        let _ = runtime::RuntimeError::ExecutionFailed("x".into());
        let _ = runtime::RuntimeError::Unsupported("x".into());
        let _ = runtime::RuntimeError::InternalError("x".into());
    }
}
