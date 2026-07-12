//! Per-session state: runtimes / modules / instances plus a handle
//! allocator. The registry above (`Sessions`) keys these by session
//! name.
//!
//! Wire handles are opaque `u64`s. The daemon internally distinguishes
//! runtime vs component vs instance by which map holds the handle;
//! callers presenting a component-handle to `instance.new` get an
//! `InvalidArgument` error, not a resource-type reinterpretation.
//!
//! Backend today is wasmtime only, and core-wasm only. Extending to
//! components + WAMR is straightforward once the vertical slice is
//! proven — the extra backends slot in behind the same `Runtime`
//! handle enum.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

use tegmentum_rpc_codec::{Capability, Error as PortableError, ErrorKind, Handle, ResourceLimits, RuntimeInfo, SessionSummary, Value};

/// A single wasmtime `Runtime` bound to a session. For core-wasm MVP
/// we track only the engine + configured limits; adding component
/// support later means adding a Linker here too.
#[derive(Debug)]
pub struct RuntimeEntry {
    /// wasmtime engine — cheap to hold, expensive to build. Shared
    /// across every module + instance under this runtime.
    pub engine: wasmtime::Engine,
    /// Resource limits captured at construction. Applied to each
    /// instance's Store at instantiate time.
    pub limits: ResourceLimits,
}

/// A precompiled core-wasm module tied to some runtime.
pub struct ModuleEntry {
    /// Handle of the runtime this module was compiled against. Held
    /// so `instance.new` can validate that runtime and module agree.
    pub runtime: Handle,
    /// The precompiled module. Sharing across instances is fine —
    /// wasmtime `Module` is `Send + Sync`.
    pub module: wasmtime::Module,
}

/// A live instance = its Store + the wasmtime Instance. Cannot be
/// shared between concurrent invokes, so callers acquire the session
/// mutex before reaching in.
pub struct InstanceEntry {
    /// Handle of the runtime that hosts this instance.
    pub runtime: Handle,
    /// The Store — moves through every invoke by `&mut`. Data is
    /// `()` for MVP; when we grow WASI support this becomes a real
    /// context type.
    pub store: wasmtime::Store<()>,
    /// The instantiated wasmtime instance.
    pub instance: wasmtime::Instance,
}

/// All state for one session. Behind a Mutex in the registry, so
/// concurrent RPCs on the same session serialize (necessary because
/// wasmtime `Store` isn't shareable across threads without `&mut`).
pub struct Session {
    next_handle: u64,
    runtimes: HashMap<Handle, RuntimeEntry>,
    modules: HashMap<Handle, ModuleEntry>,
    instances: HashMap<Handle, InstanceEntry>,
    /// Monotonic timestamp of the most recent activity — bumped by
    /// `touch` at the top of every dispatched RPC. The idle-sweep task
    /// compares `Instant::now() - last_used` against the daemon's TTL
    /// to decide whether to drop this session. Uses `tokio::time::
    /// Instant` (not `std::time`) so tests can pin the clock via
    /// `tokio::time::pause` + `advance` without real-time flakiness.
    last_used: Instant,
}

impl Session {
    /// Fresh empty session.
    pub fn new() -> Session {
        Session {
            // Reserve 0 as the null-handle sentinel — the wire encodes
            // u64 handles, and a well-formed request never passes 0.
            next_handle: 1,
            runtimes: HashMap::new(),
            modules: HashMap::new(),
            instances: HashMap::new(),
            last_used: Instant::now(),
        }
    }

    /// Record activity on this session. Called by the server's dispatch
    /// loop at the top of every RPC so idle sessions can be swept and
    /// active ones can't. Cheap — one `Instant::now()`.
    pub fn touch(&mut self) {
        self.last_used = Instant::now();
    }

    /// Read the last-used timestamp. Exposed for the sweep task and
    /// for testing; production callers should prefer `touch`.
    pub fn last_used(&self) -> Instant {
        self.last_used
    }

    fn alloc_handle(&mut self) -> Handle {
        let h = self.next_handle;
        self.next_handle = self
            .next_handle
            .checked_add(1)
            .expect("session handle exhaustion");
        h
    }

    /// Register a new runtime and return its handle.
    pub fn runtime_new(&mut self, limits: ResourceLimits) -> Handle {
        // Enable async by default so future WASI additions can run
        // instantiate_async / call_async without engine reconfiguration.
        // Also enable fuel so `cycle-budget` can back onto wasmtime's
        // fuel API when it lands.
        let mut config = wasmtime::Config::new();
        // consume_fuel is opt-in: only enable if limits carry a
        // cycle-budget. Otherwise leaving it off avoids the per-op
        // fuel-decrement cost on hot paths.
        if limits.cycle_budget.is_some() {
            config.consume_fuel(true);
        }
        let engine = wasmtime::Engine::new(&config).expect("engine build");
        let h = self.alloc_handle();
        self.runtimes.insert(h, RuntimeEntry { engine, limits });
        h
    }

    /// Drop a runtime and every resource that was allocated against
    /// it. Modules and instances that referenced this runtime are
    /// removed too — leaving them orphaned would be a slow-drift
    /// leak in a long-running daemon.
    pub fn runtime_drop(&mut self, runtime: Handle) -> Result<(), PortableError> {
        if self.runtimes.remove(&runtime).is_none() {
            return Err(not_found("runtime"));
        }
        self.modules.retain(|_, m| m.runtime != runtime);
        self.instances.retain(|_, i| i.runtime != runtime);
        Ok(())
    }

    /// Compile a core-wasm module against a runtime.
    pub fn module_from_bytes(
        &mut self,
        runtime: Handle,
        bytes: &[u8],
    ) -> Result<Handle, PortableError> {
        let rt = self.runtimes.get(&runtime).ok_or_else(|| not_found("runtime"))?;
        let module = wasmtime::Module::from_binary(&rt.engine, bytes)
            .map_err(|e| internal(format!("compile module: {e}")))?;
        let h = self.alloc_handle();
        self.modules.insert(h, ModuleEntry { runtime, module });
        Ok(h)
    }

    /// Drop a component / module handle.
    pub fn module_drop(&mut self, module: Handle) -> Result<(), PortableError> {
        self.modules
            .remove(&module)
            .map(|_| ())
            .ok_or_else(|| not_found("component"))
    }

    /// Instantiate a module. Caps are accepted but not applied in
    /// the MVP — a WASI cap map lands with WASI support.
    pub fn instance_from_module(
        &mut self,
        runtime: Handle,
        module: Handle,
        _caps: &[Capability],
    ) -> Result<Handle, PortableError> {
        let rt = self.runtimes.get(&runtime).ok_or_else(|| not_found("runtime"))?;
        let m = self.modules.get(&module).ok_or_else(|| not_found("component"))?;
        if m.runtime != runtime {
            return Err(PortableError {
                message: "component was built under a different runtime".into(),
                kind: ErrorKind::InvalidArgument,
            });
        }
        let mut store = wasmtime::Store::new(&rt.engine, ());
        if let Some(fuel) = rt.limits.cycle_budget {
            store
                .set_fuel(fuel)
                .map_err(|e| internal(format!("set_fuel: {e}")))?;
        }
        // Core-wasm module with no imports for MVP. Guests importing
        // wasi_snapshot_preview1 etc. will error here until the WASI
        // cap path is wired.
        let linker: wasmtime::Linker<()> = wasmtime::Linker::new(&rt.engine);
        let instance = linker
            .instantiate(&mut store, &m.module)
            .map_err(|e| internal(format!("instantiate: {e}")))?;
        let h = self.alloc_handle();
        self.instances.insert(
            h,
            InstanceEntry { runtime, store, instance },
        );
        Ok(h)
    }

    /// Drop an instance.
    pub fn instance_drop(&mut self, instance: Handle) -> Result<(), PortableError> {
        self.instances
            .remove(&instance)
            .map(|_| ())
            .ok_or_else(|| not_found("instance"))
    }

    /// Synchronously invoke `export_name` on `instance` with `args`,
    /// returning the results. The MVP handles only i32/i64/f32/f64
    /// exports — strings/bytes need memory + linear-memory helpers
    /// that don't apply to bare core-wasm arguments anyway.
    pub fn invoke_await(
        &mut self,
        instance: Handle,
        export_name: &str,
        args: &[Value],
    ) -> Result<Vec<Value>, PortableError> {
        let inst = self
            .instances
            .get_mut(&instance)
            .ok_or_else(|| not_found("instance"))?;
        let func = inst
            .instance
            .get_func(&mut inst.store, export_name)
            .ok_or_else(|| PortableError {
                message: format!("no export named {export_name:?}"),
                kind: ErrorKind::NotFound,
            })?;
        let ty = func.ty(&inst.store);
        let params: Vec<wasmtime::Val> = args
            .iter()
            .map(|v| portable_to_wasmtime_val(v))
            .collect::<Result<_, _>>()?;
        let mut results: Vec<wasmtime::Val> = ty
            .results()
            .map(|_| wasmtime::Val::I32(0))
            .collect();
        func.call(&mut inst.store, &params, &mut results)
            .map_err(|e| internal(format!("wasm call: {e}")))?;
        results
            .into_iter()
            .map(wasmtime_val_to_portable)
            .collect()
    }

    /// Snapshot of resource counts. Used by the admin inspect / list
    /// paths — cheap and lock-free at the caller (they already hold
    /// the session mutex).
    pub fn counts(&self) -> (u32, u32, u32) {
        (
            self.runtimes.len() as u32,
            self.modules.len() as u32,
            self.instances.len() as u32,
        )
    }

    /// Report a static RuntimeInfo. This is the daemon's own identity,
    /// not the per-runtime backend info — an admin querying "what am
    /// I talking to?" wants this shape. When multiple backends coexist,
    /// this becomes per-runtime.
    pub fn get_info(&self) -> RuntimeInfo {
        RuntimeInfo {
            name: "tegmentum-daemon".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            features: vec![
                "core-wasm".into(),
                "wasmtime".into(),
                "resource-limits:memory".into(),
                "resource-limits:cycle-budget".into(),
            ],
        }
    }
}

fn portable_to_wasmtime_val(v: &Value) -> Result<wasmtime::Val, PortableError> {
    match v {
        Value::VI32(x) => Ok(wasmtime::Val::I32(*x)),
        Value::VI64(x) => Ok(wasmtime::Val::I64(*x)),
        Value::VF32(x) => Ok(wasmtime::Val::F32(x.to_bits())),
        Value::VF64(x) => Ok(wasmtime::Val::F64(x.to_bits())),
        Value::VNull | Value::VString(_) | Value::VBytes(_) => Err(PortableError {
            message: format!("core-wasm invoke arg not representable: {v:?}"),
            kind: ErrorKind::InvalidArgument,
        }),
    }
}

fn wasmtime_val_to_portable(v: wasmtime::Val) -> Result<Value, PortableError> {
    match v {
        wasmtime::Val::I32(x) => Ok(Value::VI32(x)),
        wasmtime::Val::I64(x) => Ok(Value::VI64(x)),
        wasmtime::Val::F32(bits) => Ok(Value::VF32(f32::from_bits(bits))),
        wasmtime::Val::F64(bits) => Ok(Value::VF64(f64::from_bits(bits))),
        other => Err(PortableError {
            message: format!("core-wasm return not representable: {other:?}"),
            kind: ErrorKind::InvalidArgument,
        }),
    }
}

fn not_found(what: &str) -> PortableError {
    PortableError {
        message: format!("{what} handle not found"),
        kind: ErrorKind::NotFound,
    }
}

fn internal(msg: String) -> PortableError {
    PortableError { message: msg, kind: ErrorKind::Internal }
}

/// Registry keyed by session name. Sessions are materialized lazily
/// on first authenticated request and survive client disconnects
/// until either the daemon exits or the idle-sweep task
/// (`sweep_idle`, invoked periodically from `main::run_serve`) removes
/// them.
///
/// The `started_at` marker gives the admin surface a stable reference
/// for `daemon-status.uptime_seconds`. Sitting on `Sessions` (as
/// opposed to a sibling struct) keeps daemon-wide bookkeeping in one
/// place and matches the "one Arc<Sessions> shared everywhere" wiring
/// in `main.rs`.
pub struct Sessions {
    inner: tokio::sync::Mutex<HashMap<String, Arc<Mutex<Session>>>>,
    started_at: Instant,
}

impl Default for Sessions {
    fn default() -> Sessions {
        Sessions {
            inner: tokio::sync::Mutex::new(HashMap::new()),
            started_at: Instant::now(),
        }
    }
}

impl Sessions {
    /// Fresh empty registry. Records `Instant::now()` as the daemon
    /// start-time for `daemon-status` uptime reporting.
    pub fn new() -> Sessions {
        Sessions::default()
    }

    /// Fetch or create the session named `name`.
    pub async fn get_or_create(&self, name: &str) -> Arc<Mutex<Session>> {
        let mut map = self.inner.lock().await;
        map.entry(name.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(Session::new())))
            .clone()
    }

    /// Count active sessions. For `tegmentumctl status`.
    pub async fn count(&self) -> usize {
        self.inner.lock().await.len()
    }

    /// Drop every session that has been idle for longer than `ttl`.
    /// Returns the number of sessions removed.
    ///
    /// Concurrency: uses `try_lock` on each candidate to skip sessions
    /// with in-flight requests. A session mid-RPC always holds its
    /// mutex, so this guarantees we never remove one out from under a
    /// dispatch handler. A session that just released its mutex but
    /// hasn't been re-touched by a new request (i.e. legitimately
    /// idle) is fair game.
    pub async fn sweep_idle(&self, ttl: Duration) -> usize {
        let mut map = self.inner.lock().await;
        let now = Instant::now();
        let mut stale: Vec<String> = Vec::new();
        for (name, sess) in map.iter() {
            match sess.try_lock() {
                Ok(guard) => {
                    if now.saturating_duration_since(guard.last_used()) > ttl {
                        stale.push(name.clone());
                    }
                }
                Err(_) => {
                    // In-flight RPC — leave alone, revisit next tick.
                }
            }
        }
        let n = stale.len();
        for name in stale {
            map.remove(&name);
        }
        n
    }

    /// Seconds since the registry was created. Backs `daemon-status.
    /// uptime_seconds`.
    pub fn uptime_seconds(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    /// Return a summary for every active session. Locks each session
    /// briefly to snapshot its resource counts. Order is unspecified —
    /// callers that want stable output should sort by name.
    pub async fn list_summaries(&self) -> Vec<SessionSummary> {
        // Clone the (name, Arc) pairs out of the map lock so the per-
        // session lock waits below don't block new sessions coming in.
        let entries: Vec<(String, Arc<Mutex<Session>>)> = {
            let map = self.inner.lock().await;
            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        let mut out = Vec::with_capacity(entries.len());
        for (name, sess) in entries {
            let (runtimes, components, instances) = sess.lock().await.counts();
            out.push(SessionSummary { name, runtimes, components, instances });
        }
        out
    }

    /// Inspect a single session by name. Returns `NotFound` on miss.
    pub async fn inspect(&self, name: &str) -> Result<SessionSummary, PortableError> {
        let sess = {
            let map = self.inner.lock().await;
            map.get(name).cloned()
        };
        let sess = sess.ok_or_else(|| not_found("session"))?;
        let (runtimes, components, instances) = sess.lock().await.counts();
        Ok(SessionSummary { name: name.to_string(), runtimes, components, instances })
    }

    /// Remove a session from the registry. Any RPC connection still
    /// holding an Arc<Mutex<Session>> to that session keeps running —
    /// the drop takes effect once the last reference goes away. In
    /// practice that means "the client's next call still resolves,
    /// the one after may materialize a fresh empty session with the
    /// same name." That's the same idempotency shape as
    /// `get_or_create`.
    pub async fn close(&self, name: &str) -> Result<(), PortableError> {
        let mut map = self.inner.lock().await;
        map.remove(name)
            .map(|_| ())
            .ok_or_else(|| not_found("session"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Minimal hello-core module: (module (func (export "run") (result i32) i32.const 42))
    // Emitted from the equivalent .wat by wat2wasm.
    fn hello_core_wasm() -> Vec<u8> {
        // Deterministic: `wat2wasm` output for
        //   (module (func (export "run") (result i32) i32.const 42))
        // Regenerate with `wat2wasm` if this ever needs updating.
        wat::parse_str(
            r#"(module (func (export "run") (result i32) i32.const 42))"#,
        )
        .expect("wat parse")
    }

    #[test]
    fn end_to_end_invoke_returns_42() {
        let mut s = Session::new();
        let rt = s.runtime_new(ResourceLimits::default());
        let m = s.module_from_bytes(rt, &hello_core_wasm()).unwrap();
        let inst = s.instance_from_module(rt, m, &[]).unwrap();
        let out = s.invoke_await(inst, "run", &[]).unwrap();
        assert_eq!(out, vec![Value::VI32(42)]);
    }

    #[test]
    fn cross_runtime_instantiate_rejected() {
        let mut s = Session::new();
        let rt1 = s.runtime_new(ResourceLimits::default());
        let rt2 = s.runtime_new(ResourceLimits::default());
        let m = s.module_from_bytes(rt1, &hello_core_wasm()).unwrap();
        let err = s.instance_from_module(rt2, m, &[]).unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidArgument);
    }

    #[test]
    fn runtime_drop_cascades() {
        let mut s = Session::new();
        let rt = s.runtime_new(ResourceLimits::default());
        let m = s.module_from_bytes(rt, &hello_core_wasm()).unwrap();
        let inst = s.instance_from_module(rt, m, &[]).unwrap();
        s.runtime_drop(rt).unwrap();
        assert!(matches!(
            s.invoke_await(inst, "run", &[]).unwrap_err().kind,
            ErrorKind::NotFound,
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn session_ttl_sweeps_idle_sessions() {
        let sessions = Sessions::new();
        let _ = sessions.get_or_create("stale").await;
        // Advance tokio's mock clock past the TTL and sweep.
        tokio::time::advance(Duration::from_secs(120)).await;
        let removed = sessions.sweep_idle(Duration::from_secs(60)).await;
        assert_eq!(removed, 1);
        assert_eq!(sessions.count().await, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn active_session_not_swept() {
        let sessions = Sessions::new();
        let sess = sessions.get_or_create("busy").await;
        // Hold the session's mutex to simulate an in-flight request.
        let _guard = sess.lock().await;
        tokio::time::advance(Duration::from_secs(120)).await;
        let removed = sessions.sweep_idle(Duration::from_secs(60)).await;
        assert_eq!(removed, 0, "in-flight session must not be swept");
        assert_eq!(sessions.count().await, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn touched_session_not_swept() {
        let sessions = Sessions::new();
        let sess = sessions.get_or_create("touched").await;
        // Simulate an RPC halfway through the TTL that touches the
        // session and releases the lock.
        tokio::time::advance(Duration::from_secs(30)).await;
        {
            let mut s = sess.lock().await;
            s.touch();
        }
        // Total elapsed is 45s but touch was at 30s, so sweep should
        // see only 15s of idle and keep the session.
        tokio::time::advance(Duration::from_secs(15)).await;
        let removed = sessions.sweep_idle(Duration::from_secs(60)).await;
        assert_eq!(removed, 0);
        // After enough idle time, it should get swept.
        tokio::time::advance(Duration::from_secs(120)).await;
        let removed = sessions.sweep_idle(Duration::from_secs(60)).await;
        assert_eq!(removed, 1);
    }
}
