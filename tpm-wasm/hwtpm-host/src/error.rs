use wasmos_runtime_api::RuntimeError;

/// Error returned by hwtpm-host operations.
#[derive(Debug)]
pub enum HwTpmError {
    /// A TPM-level error code from the WASM component.
    Tpm(u32),
    /// A WASM runtime or instantiation error.
    Runtime(RuntimeError),
    /// A protocol error: the guest returned a shape the host
    /// doesn't recognize (adapter drift, WIT version mismatch, or
    /// a value-tree lifting bug).
    Protocol(String),
}

impl std::fmt::Display for HwTpmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tpm(code) => write!(f, "TPM error 0x{:08X}", code),
            Self::Runtime(e) => write!(f, "runtime error: {}", e),
            Self::Protocol(msg) => write!(f, "protocol error: {}", msg),
        }
    }
}

impl std::error::Error for HwTpmError {}

impl From<RuntimeError> for HwTpmError {
    fn from(e: RuntimeError) -> Self {
        Self::Runtime(e)
    }
}
