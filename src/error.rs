/// Error returned by hwtpm-host operations.
#[derive(Debug)]
pub enum HwTpmError {
    /// A TPM-level error code (either from the physical TPM or the
    /// component's stubs — 0x143 TPM_RC_COMMAND_CODE for unsupported ops).
    Tpm(u32),
    /// A WASM runtime or instantiation error.
    Runtime(wasmtime::Error),
}

impl std::fmt::Display for HwTpmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tpm(code) => write!(f, "TPM error 0x{:08X}", code),
            Self::Runtime(e) => write!(f, "runtime error: {}", e),
        }
    }
}

impl std::error::Error for HwTpmError {}

impl From<wasmtime::Error> for HwTpmError {
    fn from(e: wasmtime::Error) -> Self {
        Self::Runtime(e)
    }
}
