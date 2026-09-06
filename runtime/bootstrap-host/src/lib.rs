//! `host:bootstrap` HostCall handler that injects provider `.wasm`
//! bytes into a compose:dynlink-importing guest.
//!
//! Both this crate's `#[test]`s (see `tests/`) and
//! `runtime/cli/src/main.rs`'s `--bootstrap-artifact` flag use the
//! same handler to satisfy `host:bootstrap/bootstrap` on the wasmos
//! runtime abstraction's `HostImports`.
//!
//! ## Wire mapping
//!
//! The handler implements `wasmos_runtime_api::HostCall` and
//! dispatches by WIT method name:
//!
//!   `list-artifacts()` → `Vec<Value::Record>` — one entry per
//!     registered artifact, fields `{name, role, digest, size}`.
//!   `get-artifact(name)` → `Value::Result` — Ok with
//!     `Value::Bytes(...)` on hit, Err with `Value::String(...)` on
//!     miss.
//!   `args()` → `Value::List<Value::String>`.
//!
//! Any other method returns `RuntimeError` (surfaces as a wasm trap
//! at the guest's call site).

use std::collections::BTreeMap;

use async_trait::async_trait;
use bytes::Bytes;
use wasmos_runtime_api::{HostCall, HostCallContext, RuntimeError, RuntimeResult, Value};

/// One artifact entry the bootstrap surface will hand out.
///
/// Corresponds one-for-one with WIT's `artifact-descriptor` record
/// PLUS the byte payload; the size field on the descriptor is
/// computed from `bytes.len()` at dispatch time.
#[derive(Debug, Clone)]
pub struct BootstrapArtifact {
    /// Role hint — control-plane-specific taxonomy. Convention values
    /// include `"initial-module"`, `"policy-doc"`, `"workload-spec"`,
    /// `"compose-dynlink-provider"`, or an operator-defined label.
    pub role: String,
    /// Content-address of the bytes (e.g. `"sha256:..."`). Empty
    /// string is legal — matches the WIT `artifact-descriptor.digest`
    /// convention for "embedder didn't compute one."
    pub digest: String,
    /// The artifact bytes themselves — returned verbatim by
    /// `get-artifact(name)`.
    pub bytes: Bytes,
}

/// Bootstrap host state — artifact table + argv-analogue. Register
/// as the handler for `host:bootstrap/bootstrap@0.1.0` on
/// [`wasmos_runtime_api::HostImports`].
#[derive(Debug, Default)]
pub struct BootstrapHost {
    artifacts: BTreeMap<String, BootstrapArtifact>,
    args: Vec<String>,
}

impl BootstrapHost {
    /// Construct an empty bootstrap host — no artifacts, no args.
    /// Extend via [`Self::with_artifact`] + [`Self::with_args`].
    pub fn new() -> Self { Self::default() }

    /// Register one artifact. Overwrites any prior entry with the
    /// same `name` — same "last registration wins" convention as
    /// [`wasmos_runtime_api::HostImports::register`].
    pub fn with_artifact(
        mut self,
        name: impl Into<String>,
        role: impl Into<String>,
        digest: impl Into<String>,
        bytes: impl Into<Bytes>,
    ) -> Self {
        self.artifacts.insert(
            name.into(),
            BootstrapArtifact {
                role: role.into(),
                digest: digest.into(),
                bytes: bytes.into(),
            },
        );
        self
    }

    /// Set the argv-analogue returned by `args()`. Overwrites any
    /// prior value.
    pub fn with_args(mut self, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }
}

#[async_trait]
impl HostCall for BootstrapHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "list-artifacts" => {
                if !args.is_empty() {
                    return Err(RuntimeError::msg(format!(
                        "list-artifacts: expected 0 args, got {}",
                        args.len()
                    )));
                }
                let list = self
                    .artifacts
                    .iter()
                    .map(|(name, a)| {
                        Value::Record(vec![
                            ("name".into(),   Value::String(name.clone())),
                            ("role".into(),   Value::String(a.role.clone())),
                            ("digest".into(), Value::String(a.digest.clone())),
                            ("size".into(),   Value::U64(a.bytes.len() as u64)),
                        ])
                    })
                    .collect();
                Ok(vec![Value::List(list)])
            }
            "get-artifact" => {
                let name = match args.as_slice() {
                    [Value::String(s)] => s.clone(),
                    other => return Err(RuntimeError::msg(format!(
                        "get-artifact: expected [String], got {other:?}"
                    ))),
                };
                let result = match self.artifacts.get(&name) {
                    Some(a) => Ok(Some(Box::new(Value::Bytes(a.bytes.clone())))),
                    None => Err(Some(Box::new(Value::String(
                        format!("no artifact named {name:?}"),
                    )))),
                };
                Ok(vec![Value::Result(result)])
            }
            "args" => {
                if !args.is_empty() {
                    return Err(RuntimeError::msg(format!(
                        "args: expected 0 args, got {}",
                        args.len()
                    )));
                }
                let list = self
                    .args
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect();
                Ok(vec![Value::List(list)])
            }
            other => Err(RuntimeError::msg(format!(
                "host:bootstrap: unknown method {other:?}"
            ))),
        }
    }
}
