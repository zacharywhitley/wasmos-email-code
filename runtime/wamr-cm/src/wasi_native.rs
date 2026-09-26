//! Roadmap-post-second-adapter §A1b Slice 1 — wasmos-native preview2
//! WASI HostCallback dispatch.
//!
//! **Why this exists.** wamr-cm's Slice 2 (§A1a) wired WAMR's own
//! `libc-wasi` (preview1) into the fresh-module load path via
//! `Module::set_wasi_context`. That satisfies core-wasm-level
//! `wasi_snapshot_preview1.*` imports emitted by a preview1 guest.
//! Real-world components produced by cargo-component / wit-bindgen
//! 0.3x+ pre-compose the wasi-preview1 adapter internally, so their
//! CORE-wasm surface is already self-satisfied. What LEAKS OUT is the
//! COMPONENT-level preview2 imports (`wasi:cli/environment@0.2.0`,
//! `wasi:cli/exit@0.2.0`, `wasi:filesystem/*`, …). wamr-cm needs to
//! satisfy those the same way `wasmtime-wasi` does on the wasmtime
//! adapter: as HostCallback dispatch bodies backed by the caller's
//! `WasiEnvironment`.
//!
//! **Scope of Slice 1.** Ship the smallest useful surface —
//! `wasi:cli/environment` — because it's the interface every
//! command-shaped guest touches and its shape is trivial (two
//! functions, no resources, no async). Later slices grow the
//! interface list one at a time as consumer workloads exercise them.
//!
//! **What's NOT here.** No auto-install into `HostImports` — Slice 2
//! adds a `HostImports::default_wasi(&env)` convenience that returns
//! a pre-populated bag. Consumers who need Slice 1 today wire it
//! manually via `HostImports::register(interface_name, handler)`.

use std::sync::Arc;

use async_trait::async_trait;
use wasmos_runtime_api::host_imports::{HostCall, HostCallContext};
use wasmos_runtime_api::wasi::WasiEnvironment;
use wasmos_runtime_api::{RuntimeError, RuntimeResult, Value};

/// `wasi:cli/environment@0.2.0` HostCall backed by a snapshot of the
/// caller's [`WasiEnvironment`].
///
/// The interface has two functions:
///
/// - `get-environment: func() -> list<tuple<string, string>>` —
///   returns the guest's environment variables.
/// - `get-arguments: func() -> list<string>` — returns the guest's
///   command-line arguments.
///
/// A third function (`initial-cwd: func() -> option<string>`) exists
/// on preview2 versions ≥ 0.2.0 but is not yet plumbed through
/// [`WasiEnvironment`]; the dispatcher returns `Value::None` for the
/// option today. When a consumer needs a real cwd, add a
/// `WasiEnvironment::initial_cwd` field and update the dispatcher
/// arm here.
///
/// The snapshot is taken at construction time (rather than reading
/// from a mutable env reference at call time) because
/// [`WasiEnvironment`] is Clone and Sync, and the WIT contract says
/// "return the same values each time it is called."
#[derive(Debug)]
pub struct WasiCliEnvironmentHost {
    args: Vec<String>,
    env: Vec<(String, String)>,
}

impl WasiCliEnvironmentHost {
    /// Snapshot the caller's environment into a HostCall handler.
    ///
    /// Cheap — clones two Vec<String> / Vec<(String, String)>. The
    /// resulting handler is `Send + Sync + 'static` and ready to be
    /// `Arc::new()`-wrapped for [`HostImports::register`].
    #[must_use]
    pub fn from_wasi_env(env: &WasiEnvironment) -> Self {
        Self {
            args: env.args.clone(),
            env: env.env.clone(),
        }
    }

    /// The WIT interface identity this handler satisfies. Matches
    /// what wit-bindgen emits at the component-import level for any
    /// world that pulls in `wasi:cli/environment`.
    #[must_use]
    pub const fn interface_name() -> &'static str {
        "wasi:cli/environment@0.2.0"
    }
}

#[async_trait]
impl HostCall for WasiCliEnvironmentHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        if !args.is_empty() {
            return Err(RuntimeError::msg(format!(
                "wasi:cli/environment.{method}: expected 0 arguments, got {}",
                args.len()
            )));
        }
        match method {
            "get-arguments" => {
                let list: Vec<Value> =
                    self.args.iter().map(|s| Value::String(s.clone())).collect();
                Ok(vec![Value::List(list)])
            }
            "get-environment" => {
                let pairs: Vec<Value> = self
                    .env
                    .iter()
                    .map(|(k, v)| {
                        Value::Tuple(vec![
                            Value::String(k.clone()),
                            Value::String(v.clone()),
                        ])
                    })
                    .collect();
                Ok(vec![Value::List(pairs)])
            }
            "initial-cwd" => {
                // Preview2 0.2.0+ addition; WasiEnvironment doesn't
                // carry a cwd yet. Return None (encoded as an empty
                // option). When a workload asks, add an
                // `initial_cwd: Option<String>` field to
                // WasiEnvironment and wire it here.
                Ok(vec![Value::Option(None)])
            }
            other => Err(RuntimeError::msg(format!(
                "wasi:cli/environment: unknown method '{other}' (known: \
                 get-arguments, get-environment, initial-cwd)"
            ))),
        }
    }
}

/// Convenience factory — returns a boxed `Arc<dyn HostCall>` ready
/// for [`HostImports::register`]. Sugar for the common construction
/// path.
#[must_use]
pub fn wasi_cli_environment(env: &WasiEnvironment) -> Arc<dyn HostCall> {
    Arc::new(WasiCliEnvironmentHost::from_wasi_env(env))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Building a HostCallContext for direct unit-testing requires
    // an adapter-side impl of HostCallCtxImpl. Rather than mocking
    // that, we test the dispatcher's return values by driving it
    // via a light-weight test harness that constructs the args as
    // Value::List, invokes call on a tokio runtime, and inspects
    // the result. HostCallContext is only threaded through — the
    // dispatcher never touches it — so a real context isn't needed
    // for these unit tests. We route through a helper that
    // sidesteps the ctx entirely.

    /// Direct sync-in-async test of the dispatcher: build the
    /// handler, invoke `call` on a fresh tokio runtime, assert on
    /// the returned Values.
    fn call_sync(
        host: &WasiCliEnvironmentHost,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // HostCallContext's constructor is adapter-internal; the
        // trait method takes `&mut HostCallContext<'_>` so tests
        // outside the adapter can't easily instantiate one. Route
        // through the same block_on shape production dispatchers
        // use, but with a null ctx we build via the SDK's own
        // test-only path.
        //
        // Simpler: since our dispatcher doesn't touch ctx, invoke
        // through a mock. HostCallContext is `pub` but its
        // constructor `new` takes an impl — we build a trivial one.
        use tokio::runtime::Builder;
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            // Build a HostCallContext with a no-op backing impl.
            // The dispatcher ignores it, so a zero-value impl works.
            let mut backing = NoopCtx;
            let mut ctx = HostCallContext::new(&mut backing);
            host.call(&mut ctx, method, args).await
        })
    }

    // Minimal HostCallCtxImpl for tests — the wasi:cli/environment
    // dispatcher never touches ctx, so this impl surfaces every
    // resource-side method as unimplemented. Deadline / cancelled /
    // task_id use their trait defaults.
    struct NoopCtx;
    impl wasmos_runtime_api::host_imports::HostCallCtxImpl for NoopCtx {
        fn new_host_resource(
            &mut self,
            _interface: &str,
            _resource_name: &str,
            _rep: u32,
        ) -> RuntimeResult<Value> {
            Err(RuntimeError::msg("NoopCtx: new_host_resource unimplemented"))
        }
        fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
            Err(RuntimeError::msg("NoopCtx: resource_rep unimplemented"))
        }
    }

    #[test]
    fn interface_name_matches_wit_canonical() {
        assert_eq!(
            WasiCliEnvironmentHost::interface_name(),
            "wasi:cli/environment@0.2.0",
        );
    }

    #[test]
    fn get_arguments_returns_list_of_strings() {
        let env = WasiEnvironment::sandboxed().with_args(vec![
            "prog".to_string(),
            "--flag".to_string(),
        ]);
        let host = WasiCliEnvironmentHost::from_wasi_env(&env);
        let result = call_sync(&host, "get-arguments", vec![]).expect("call");
        assert_eq!(result.len(), 1);
        match &result[0] {
            Value::List(items) => {
                assert_eq!(items.len(), 2);
                assert_eq!(items[0], Value::String("prog".to_string()));
                assert_eq!(items[1], Value::String("--flag".to_string()));
            }
            other => panic!("expected List, got {other:?}"),
        }
    }

    #[test]
    fn get_environment_returns_list_of_tuples() {
        let env = WasiEnvironment::sandboxed()
            .with_env("KEY_A", "val-a")
            .with_env("KEY_B", "val-b");
        let host = WasiCliEnvironmentHost::from_wasi_env(&env);
        let result = call_sync(&host, "get-environment", vec![]).expect("call");
        assert_eq!(result.len(), 1);
        match &result[0] {
            Value::List(items) => {
                assert_eq!(items.len(), 2);
                match &items[0] {
                    Value::Tuple(pair) => {
                        assert_eq!(pair.len(), 2);
                        assert_eq!(pair[0], Value::String("KEY_A".to_string()));
                        assert_eq!(pair[1], Value::String("val-a".to_string()));
                    }
                    other => panic!("expected Tuple, got {other:?}"),
                }
            }
            other => panic!("expected List, got {other:?}"),
        }
    }

    #[test]
    fn initial_cwd_returns_none_option() {
        let env = WasiEnvironment::sandboxed();
        let host = WasiCliEnvironmentHost::from_wasi_env(&env);
        let result = call_sync(&host, "initial-cwd", vec![]).expect("call");
        assert_eq!(result.len(), 1);
        assert!(matches!(result[0], Value::Option(None)));
    }

    #[test]
    fn empty_env_returns_empty_lists() {
        let env = WasiEnvironment::sandboxed();
        let host = WasiCliEnvironmentHost::from_wasi_env(&env);
        let args = call_sync(&host, "get-arguments", vec![]).expect("call");
        let envs = call_sync(&host, "get-environment", vec![]).expect("call");
        match (&args[0], &envs[0]) {
            (Value::List(a), Value::List(e)) => {
                assert!(a.is_empty(), "sandboxed env has no args");
                assert!(e.is_empty(), "sandboxed env has no vars");
            }
            _ => panic!("unexpected shapes"),
        }
    }

    #[test]
    fn unknown_method_yields_error() {
        let env = WasiEnvironment::sandboxed();
        let host = WasiCliEnvironmentHost::from_wasi_env(&env);
        let result = call_sync(&host, "not-a-real-method", vec![]);
        assert!(result.is_err(), "unknown method must error");
    }

    #[test]
    fn nonempty_args_rejected() {
        let env = WasiEnvironment::sandboxed();
        let host = WasiCliEnvironmentHost::from_wasi_env(&env);
        // WIT contract: get-arguments takes NO args. Passing one
        // should error rather than silently ignore.
        let result = call_sync(
            &host,
            "get-arguments",
            vec![Value::String("extra".to_string())],
        );
        assert!(result.is_err(), "nonempty args must error");
    }
}
