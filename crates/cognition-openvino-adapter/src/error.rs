//! §36 Error model — the Cognition-side generic
//! [`InferenceError`] categories that every backend maps its
//! native diagnostics into.
//!
//! This is deliberately separate from
//! [`cognition_runtime::EngineError`]. `EngineError` is the
//! trait-level error the engine impl returns; `InferenceError`
//! is the categorized shape the planner + fallback layer
//! reasons over. The adapter surfaces both — the raw
//! `EngineError` for callers that consumed the load, and a
//! classified `InferenceError` fallback code so the planner
//! knows whether to retry on another device.

use cognition_runtime::EngineError;

/// §36 categorised error shape.
///
/// Callers switch on this rather than the raw
/// [`EngineError`] string.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InferenceError {
    /// Model format the plugin can't parse (invalid ONNX,
    /// unsupported IR version).
    UnsupportedModel,
    /// A specific op the plugin doesn't know how to lower for
    /// this device.
    UnsupportedOperator,
    /// The model expects an element type the plugin can't
    /// handle on this device (e.g. bfloat16 on old CPU).
    UnsupportedTensorType,
    /// Caller-supplied input tensor is malformed (wrong dtype,
    /// zero-len, non-contiguous).
    InvalidInput,
    /// Caller shape doesn't match the model's declared shape.
    ShapeMismatch,
    /// Requested device isn't present in the plugin registry.
    DeviceUnavailable,
    /// The device disappeared between load and infer (a
    /// hot-plug GPU, an unplugged NPU dev-kit).
    DeviceLost,
    /// Plugin returned OOM either at compile or infer.
    OutOfMemory,
    /// Compile succeeded parsing but failed lowering the graph
    /// (an unsupported op combination that only shows up at
    /// compile time).
    CompilationFailed,
    /// Load succeeded parsing but failed at the plugin's own
    /// model-validity check.
    ModelLoadFailed,
    /// Infer returned an error the plugin flagged as a runtime
    /// (not a shape / dtype) issue.
    ExecutionFailed,
    /// Plugin returned an error with no useful categorization.
    RuntimeFailure,
    /// Caller cancelled the request through a Cognition
    /// cancellation token.
    Cancelled,
}

impl InferenceError {
    /// Stable snake-case name for logging + telemetry (matches
    /// the TelemetryEvent error-label convention).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnsupportedModel => "unsupported-model",
            Self::UnsupportedOperator => "unsupported-operator",
            Self::UnsupportedTensorType => "unsupported-tensor-type",
            Self::InvalidInput => "invalid-input",
            Self::ShapeMismatch => "shape-mismatch",
            Self::DeviceUnavailable => "device-unavailable",
            Self::DeviceLost => "device-lost",
            Self::OutOfMemory => "out-of-memory",
            Self::CompilationFailed => "compilation-failed",
            Self::ModelLoadFailed => "model-load-failed",
            Self::ExecutionFailed => "execution-failed",
            Self::RuntimeFailure => "runtime-failure",
            Self::Cancelled => "cancelled",
        }
    }

    /// True if a fallback retry on another engine/device is
    /// worth attempting — DeviceUnavailable, DeviceLost, OOM,
    /// compilation failure, unsupported op should retry.
    /// Invalid input, shape mismatch, and Cancelled should not.
    pub fn is_retriable_on_fallback(self) -> bool {
        matches!(
            self,
            Self::UnsupportedOperator
                | Self::UnsupportedTensorType
                | Self::UnsupportedModel
                | Self::DeviceUnavailable
                | Self::DeviceLost
                | Self::OutOfMemory
                | Self::CompilationFailed
                | Self::ModelLoadFailed
                | Self::RuntimeFailure
        )
    }
}

/// §36 diagnostic detail carried alongside a classified error.
///
/// The plugin's native message + optional native code so a
/// support engineer can trace the failure without a rebuild.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ErrorDetail {
    /// Always `"openvino"` for errors originating here — a
    /// caller that walks a mixed error stream keys off this to
    /// route diagnostics.
    pub engine: String,
    /// OpenVINO's own numeric code if the plugin exposed one
    /// (`GENERAL_ERROR`, `NOT_IMPLEMENTED`, ...). Populated on
    /// best-effort — many plugin failures come back only as a
    /// message.
    pub native_code: Option<String>,
    /// The plugin's own message text.
    pub message: String,
}

impl ErrorDetail {
    /// Build a detail from an OpenVINO plugin message. Best-
    /// effort classification: matches known substrings from the
    /// C API's error strings.
    pub fn from_openvino_message(msg: impl Into<String>) -> Self {
        let msg = msg.into();
        let native_code = detect_native_code(&msg).map(str::to_string);
        Self {
            engine: "openvino".to_string(),
            native_code,
            message: msg,
        }
    }
}

fn detect_native_code(msg: &str) -> Option<&'static str> {
    // Best-effort match against the well-known OpenVINO C API
    // error labels. The plugin usually embeds the label in the
    // human-readable message.
    const KNOWN: &[&str] = &[
        "GENERAL_ERROR",
        "NOT_IMPLEMENTED",
        "NETWORK_NOT_LOADED",
        "PARAMETER_MISMATCH",
        "NOT_FOUND",
        "OUT_OF_BOUNDS",
        "UNEXPECTED",
        "REQUEST_BUSY",
        "RESULT_NOT_READY",
        "NOT_ALLOCATED",
        "INFER_NOT_STARTED",
        "NETWORK_NOT_READ",
        "INFER_CANCELLED",
    ];
    for &code in KNOWN {
        if msg.contains(code) {
            return Some(code);
        }
    }
    None
}

/// Classify an [`EngineError`] into an [`InferenceError`]
/// category using the error variant + message text.
///
/// Message-substring matching is deliberately loose — the
/// plugin's exact wording is not stable API and the shape here
/// tolerates minor text drift. Add new match arms rather than
/// tightening existing ones when new categories surface.
pub fn classify_engine_error(err: &EngineError) -> InferenceError {
    let (msg_lc, best_guess): (String, InferenceError) = match err {
        EngineError::RuntimeUnavailable(m) => (m.to_lowercase(), InferenceError::DeviceUnavailable),
        EngineError::LoadFailed(m) => (m.to_lowercase(), InferenceError::ModelLoadFailed),
        EngineError::RuntimeFailure(m) => (m.to_lowercase(), InferenceError::RuntimeFailure),
        EngineError::InvalidInput(m) => (m.to_lowercase(), InferenceError::InvalidInput),
        EngineError::OutOfMemory(m) => (m.to_lowercase(), InferenceError::OutOfMemory),
        EngineError::UnsupportedDevice(m) => {
            (m.to_lowercase(), InferenceError::DeviceUnavailable)
        }
        _ => (String::new(), InferenceError::RuntimeFailure),
    };
    if msg_lc.contains("out of memory") || msg_lc.contains("oom") {
        return InferenceError::OutOfMemory;
    }
    if msg_lc.contains("shape") && (msg_lc.contains("mismatch") || msg_lc.contains("expected")) {
        return InferenceError::ShapeMismatch;
    }
    if msg_lc.contains("not implemented")
        || msg_lc.contains("not_implemented")
        || msg_lc.contains("unsupported operator")
    {
        return InferenceError::UnsupportedOperator;
    }
    if msg_lc.contains("cancel") {
        return InferenceError::Cancelled;
    }
    if msg_lc.contains("device") && (msg_lc.contains("lost") || msg_lc.contains("hot-plug")) {
        return InferenceError::DeviceLost;
    }
    if msg_lc.contains("device") && msg_lc.contains("unavailable") {
        return InferenceError::DeviceUnavailable;
    }
    if msg_lc.contains("invalid input") || msg_lc.contains("bad input") {
        return InferenceError::InvalidInput;
    }
    if msg_lc.contains("compile") || msg_lc.contains("lowering") {
        return InferenceError::CompilationFailed;
    }
    best_guess
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_names_stable() {
        assert_eq!(InferenceError::OutOfMemory.as_str(), "out-of-memory");
        assert_eq!(InferenceError::ShapeMismatch.as_str(), "shape-mismatch");
        assert_eq!(InferenceError::Cancelled.as_str(), "cancelled");
    }

    #[test]
    fn retriable_categories() {
        // Fallback categories.
        assert!(InferenceError::DeviceUnavailable.is_retriable_on_fallback());
        assert!(InferenceError::UnsupportedOperator.is_retriable_on_fallback());
        assert!(InferenceError::OutOfMemory.is_retriable_on_fallback());
        // Terminal categories.
        assert!(!InferenceError::InvalidInput.is_retriable_on_fallback());
        assert!(!InferenceError::ShapeMismatch.is_retriable_on_fallback());
        assert!(!InferenceError::Cancelled.is_retriable_on_fallback());
    }

    #[test]
    fn detail_from_openvino_message_extracts_code() {
        let d = ErrorDetail::from_openvino_message(
            "GENERAL_ERROR: op X is not implemented on this device",
        );
        assert_eq!(d.engine, "openvino");
        assert_eq!(d.native_code.as_deref(), Some("GENERAL_ERROR"));
    }

    #[test]
    fn detail_leaves_native_code_none_when_absent() {
        let d = ErrorDetail::from_openvino_message("something broke");
        assert!(d.native_code.is_none());
    }

    #[test]
    fn classify_oom() {
        let e = EngineError::OutOfMemory("Out of memory allocating tensor".into());
        assert_eq!(classify_engine_error(&e), InferenceError::OutOfMemory);
    }

    #[test]
    fn classify_shape_mismatch() {
        let e = EngineError::RuntimeFailure(
            "input shape mismatch: expected [1,3,224,224], got [1,3,240,240]".into(),
        );
        assert_eq!(classify_engine_error(&e), InferenceError::ShapeMismatch);
    }

    #[test]
    fn classify_unsupported_operator() {
        let e = EngineError::LoadFailed("NOT_IMPLEMENTED: op X".into());
        assert_eq!(
            classify_engine_error(&e),
            InferenceError::UnsupportedOperator
        );
    }

    #[test]
    fn classify_runtime_unavailable() {
        let e = EngineError::RuntimeUnavailable("no plugin".into());
        assert_eq!(
            classify_engine_error(&e),
            InferenceError::DeviceUnavailable
        );
    }

    #[test]
    fn classify_cancelled() {
        let e = EngineError::RuntimeFailure("request cancelled by caller".into());
        assert_eq!(classify_engine_error(&e), InferenceError::Cancelled);
    }
}
