//! compose-dynlink-adapter — implements `compose:dynlink/linker` on
//! top of `host:bootstrap` + `wasmos:runtime/component-model`.
//!
//! ## Shape
//!
//! A wasm-guest adapter (cdylib compiled to wasm32-wasip1), sibling
//! to `adapter-wasmtime` / `adapter-wamr` in the runtime-guest split.
//! Any wasm guest can import `compose:dynlink/linker` and `resolve`
//! providers by id or digest; this adapter is what turns those calls
//! into real runtime instantiations.
//!
//! ## Provider lookup
//!
//! - `resolve-by-id(name)`     — filter `bootstrap.list-artifacts`
//!   for `role == "compose-dynlink-provider"` + matching name, then
//!   `bootstrap.get-artifact(name)` + `component.from-bytes` +
//!   `instance.from-component`.
//! - `resolve-by-digest(digest)` — same shape but matched by
//!   `artifact-descriptor.digest`.
//!
//! ## Cache
//!
//! `Component` handles are cached per digest (thread-local
//! `BTreeMap`). Repeat resolves reuse the compiled artifact — the
//! compile step is the expensive one (~seconds for large providers),
//! so this saves most of it. Instance handles are NOT cached: each
//! resolve yields a fresh instance, so per-provider state (v0.3
//! session caches, etc.) does not survive across resolves through
//! this adapter — a limitation vs the itk-wasm native satisfier,
//! documented in the crate README.
//!
//! ## Invoke gap
//!
//! Sibling adapters (`adapter-wasmtime`, `adapter-wamr`, etc.) allow
//! `unsafe` at the crate root because wit-bindgen's expansion in
//! `bindings.rs` contains `unsafe extern` blocks. We mirror that
//! escape below.
//!
//! `compose:dynlink/endpoint#handle` returns a WIT variant
//! (`result<list<u8>, sys:compose/types.error>`). The portable
//! `wasmos:runtime/types.value` today has no variant arm, so a
//! guest-side `err(...)` return cannot round-trip losslessly through
//! this adapter. We pack `(method, payload)` as
//! `[v-string, v-bytes]`, and on the return side accept a single
//! `v-bytes` as ok; every other shape maps to
//! `error-code::internal-error` with a message noting the
//! limitation. A follow-on that extends `value` with a `variant` or
//! `record` arm (or a companion typed-invoke primitive) closes this.

// Workspace [lints] deny `unsafe_code`; wit-bindgen's expansion in
// bindings.rs contains `unsafe extern` blocks. Match how every other
// cdylib in this workspace (adapter-{wasmtime,js,wamr}) opts in.
#![allow(unsafe_code)]

// Everything below only exists on the wasm target — cdylib output.
// Native `cargo build --workspace` walks the manifest but doesn't
// run cargo-component, so `bindings.rs` isn't there. Gating the whole
// surface produces an empty native cdylib. Mirrors the pattern in
// crates/adapter-{wasmtime,js,wamr}.
#[cfg(target_family = "wasm")]
mod component {

extern crate alloc;

#[allow(warnings)]
mod bindings {
    include!("bindings.rs");
}

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use bindings::exports::compose::dynlink::linker::{
    self as linker_exports, Guest, GuestInstance,
};
use bindings::host::bootstrap::bootstrap;
use bindings::sys::compose::types::{Error, ErrorCode};
use bindings::wasmos::runtime::component_model as cm;
use bindings::wasmos::runtime::core::Runtime;
use bindings::wasmos::runtime::types::{ResourceLimits, Value};

/// Role marker embedded artifact descriptors carry when they are
/// compose:dynlink providers (as opposed to config docs or the
/// initial control-plane module). Adapter filters
/// `bootstrap.list-artifacts` on this.
const PROVIDER_ROLE: &str = "compose-dynlink-provider";

/// Digest key for the cache. `artifact-descriptor.digest` is a
/// tagged hex string (e.g. `"blake3:abc..."` or `"sha256:..."`); the
/// exact format is embedder policy — we use it verbatim as an opaque
/// key and don't parse.
type DigestKey = String;

thread_local! {
    /// Cached compiled components. Keyed by artifact digest (opaque
    /// string). Repeat resolves reuse the compiled artefact.
    /// Instance handles are NOT cached — see module docs.
    static COMPONENT_CACHE: RefCell<BTreeMap<DigestKey, cm::Component>> =
        RefCell::new(BTreeMap::new());

    /// One shared runtime for every provider instantiation this
    /// adapter does. Isolation-wise this matches the itk-wasm native
    /// satisfier (all providers share the embedder's engine); a
    /// finer-grained embedding could give each provider its own
    /// runtime by not caching this and constructing per resolve.
    static SHARED_RUNTIME: RefCell<Option<Runtime>> = RefCell::new(None);
}

fn with_runtime<R>(f: impl FnOnce(&Runtime) -> R) -> R {
    SHARED_RUNTIME.with(|slot| {
        let mut borrow = slot.borrow_mut();
        if borrow.is_none() {
            *borrow = Some(Runtime::new(ResourceLimits {
                max_memory_bytes: None,
                cycle_budget: None,
            }));
        }
        f(borrow.as_ref().unwrap())
    })
}

/// Look up an artifact descriptor by predicate. Returns the first
/// match — bootstrap doesn't declare uniqueness semantics.
fn find_artifact<F: Fn(&bootstrap::ArtifactDescriptor) -> bool>(
    pred: F,
) -> Option<bootstrap::ArtifactDescriptor> {
    bootstrap::list_artifacts().into_iter().find(|d| pred(d))
}

fn err(code: ErrorCode, msg: impl Into<String>) -> Error {
    Error {
        code,
        message: msg.into(),
        context: None,
    }
}

fn map_cm_err(prefix: &str, e: cm::Error) -> Error {
    err(ErrorCode::EmitLinkError, alloc::format!("{prefix}: {}", e.message))
}

/// Load bytes + compile + wrap in ProviderInstance. Cached on hit.
fn load_provider(
    digest: DigestKey,
    artifact_name: String,
) -> Result<ProviderInstance, Error> {
    let cache_hit = COMPONENT_CACHE.with(|c| c.borrow().contains_key(&digest));
    if !cache_hit {
        let bytes = bootstrap::get_artifact(&artifact_name)
            .map_err(|s| err(ErrorCode::EmitMissingBlob,
                alloc::format!("bootstrap.get-artifact({artifact_name:?}): {s}")))?;
        let component = with_runtime(|rt| cm::Component::from_bytes(rt, &bytes))
            .map_err(|e| map_cm_err("component.from-bytes", e))?;
        COMPONENT_CACHE.with(|c| { c.borrow_mut().insert(digest.clone(), component); });
    }
    // Freshly instantiate — the compiled component is reusable, the
    // instance is not.
    let instance = COMPONENT_CACHE.with(|c| {
        let cache = c.borrow();
        let component = cache.get(&digest).expect("cache filled above");
        with_runtime(|rt| cm::Instance::from_component(rt, component, &[]))
    }).map_err(|e| map_cm_err("instance.from-component", e))?;
    Ok(ProviderInstance { inner: instance })
}

/// Exported compose:dynlink/linker/instance resource — wraps a
/// wasmos:runtime instance handle. Not Clone (the underlying
/// runtime instance isn't); each resolve returns a fresh one.
pub struct ProviderInstance {
    inner: cm::Instance,
}

impl GuestInstance for ProviderInstance {
    fn invoke(&self, method: String, payload: Vec<u8>) -> Result<Vec<u8>, Error> {
        // Pack (method, payload) as [v-string, v-bytes]. The typed
        // invoke path on the runtime side matches these to the
        // provider's declared handle(string, list<u8>) parameters.
        let args = vec![Value::VString(method.clone()), Value::VBytes(payload)];

        // Provider export lookup: try the top-level `handle` first,
        // then the compose:dynlink/endpoint@0.1.0#handle interface-
        // namespaced form. The top-level shape is what a bare-list<u8>
        // provider (e.g. examples/echo-provider-compose-dynlink)
        // uses today because the wasmos:runtime value channel has
        // no variant arm — see the "Invoke gap" note in the crate
        // README. When the value enum gains a variant arm this
        // adapter will prefer the interface-namespaced form because
        // it carries the richer `result<list<u8>, error>` return.
        const HANDLE_TOP: &str = "handle";
        const HANDLE_IFACE: &str = "compose:dynlink/endpoint@0.1.0#handle";

        let ret = match self.inner.invoke(HANDLE_TOP, &args) {
            Ok(r) => r,
            Err(_) => {
                // Fall through — try the interface form. Only
                // surface the interface-form error to the caller so
                // the message names the shape the adapter tried.
                self.inner
                    .invoke(HANDLE_IFACE, &args)
                    .map_err(|e| err(ErrorCode::EmitLinkError,
                        alloc::format!(
                            "instance.invoke: provider exports neither top-level {HANDLE_TOP:?} nor {HANDLE_IFACE:?} ({} on the interface-form lookup)",
                            e.message,
                        )))?
            }
        };

        // Accept both shapes on the return:
        //   - `[v-bytes(...)]` — bare-list<u8> providers
        //   - `[v-string(...)]` — providers signalling errors inline
        //     (rare; some conventions use string returns). Treat as
        //     a byte-encoded response for pass-through.
        // Everything else collapses to internal-error. Once the
        // value channel gains a variant arm we'll also accept
        // Value::Result variants here.
        match ret.as_slice() {
            [Value::VBytes(b)] => Ok(b.clone()),
            [Value::VString(s)] => Ok(s.as_bytes().to_vec()),
            other => Err(err(
                ErrorCode::InternalError,
                alloc::format!(
                    "handle({method:?}) returned {} value(s); expected [v-bytes] or [v-string] — the wasmos:runtime value channel cannot carry a guest-side variant return, so guest-side err(...) results are lost through this adapter (see compose-dynlink-adapter README §Invoke gap)",
                    other.len(),
                ),
            )),
        }
    }
}

struct Linker;

impl Guest for Linker {
    type Instance = ProviderInstance;

    fn resolve_by_id(id: String) -> Result<linker_exports::Instance, Error> {
        let descriptor = find_artifact(|d| d.role == PROVIDER_ROLE && d.name == id)
            .ok_or_else(|| err(
                ErrorCode::PlanMissingField,
                alloc::format!("no bootstrap artifact with role={PROVIDER_ROLE:?} and name={id:?}"),
            ))?;
        // Fall back to the artifact name as the cache key when the
        // embedder didn't supply a digest — cache dedupes per name in
        // that mode. Real deploys should populate digest so distinct
        // artifacts under the same name (e.g. after a swap) are
        // treated as distinct.
        let key = if descriptor.digest.is_empty() {
            alloc::format!("name:{}", descriptor.name)
        } else {
            descriptor.digest.clone()
        };
        let name = descriptor.name.clone();
        let inst = load_provider(key, name)?;
        Ok(linker_exports::Instance::new(inst))
    }

    fn resolve_by_digest(digest: Vec<u8>) -> Result<linker_exports::Instance, Error> {
        // compose:dynlink `digest` is a byte-string (32 bytes for
        // SHA-256; the WIT lets it be any length). Match against the
        // stringly-typed `artifact-descriptor.digest` after formatting
        // the requested digest as `"sha256:<hex>"` — the embedder
        // convention `crates/wasmos-artifact-cache` uses. Non-SHA256
        // sizes are surfaced as a not-yet-implemented error rather
        // than a silent miss.
        let hex_key = if digest.len() == 32 {
            alloc::format!("sha256:{}", hex(&digest))
        } else {
            return Err(err(
                ErrorCode::NotImplemented,
                alloc::format!(
                    "resolve-by-digest: only 32-byte SHA-256 digests are matched to bootstrap descriptors ({}-byte input)",
                    digest.len(),
                ),
            ));
        };
        let descriptor = find_artifact(|d|
            d.role == PROVIDER_ROLE && (d.digest == hex_key || d.digest == hex(&digest))
        ).ok_or_else(|| err(
            ErrorCode::PlanMissingField,
            alloc::format!("no bootstrap artifact with role={PROVIDER_ROLE:?} and digest={hex_key}"),
        ))?;
        let key = descriptor.digest.clone();
        let name = descriptor.name.clone();
        let inst = load_provider(key, name)?;
        Ok(linker_exports::Instance::new(inst))
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&alloc::format!("{b:02x}"));
    }
    s
}

bindings::export!(Linker with_types_in bindings);

} // mod component
