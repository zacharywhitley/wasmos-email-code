//! Native wasmos satisfier for mohabi engine-core's four custom
//! imports.
//!
//! Mirrors `~/git/mohabi-wasm/launcher-rs/src/bindings.rs` but on
//! the ADR-0029 abstraction. Each interface gets a
//! `#[host_iface(sync)]` service; a `install_matching` entry point
//! wires every one whose interface the compiled component actually
//! imports (same conditional-install shape as
//! `wasmos-host-terminal::install_matching`).
//!
//! All four impls are **stubs**. The `host-callbacks.invoke` and
//! `caller-realm-hook.invoke-with-caller-realm` return `throw` —
//! engine-core's trampoline only reaches these when JS calls a host-
//! installed wrapping function, and the demo workload (`realm.eval
//! ("1+1")`) installs none. The `tegmentum:url/parser` and
//! `tegmentum:case/convert` functions mirror launcher-rs's panic
//! stubs; engine-core imports them because the C++ exports.cpp
//! installs `url.*` and `strcase.*` JSNatives on every new realm's
//! global, but reaching them requires JS code that actually calls
//! those globals. Our demo doesn't.
//!
//! When a real driver appears — a workload that calls `url.parse
//! (...)` from JS — the stub crate grows real impls (via the `url`
//! and `convert_case` Rust crates). The surface shape doesn't change.

#![deny(missing_docs)]

use wasmos_runtime_api::{host_iface, HostCallContext, HostImports, RuntimeResult, WitRecord, WitVariant};

// ────────────────────────────────────────────────────────────────────
// Shared types — mirrors of the WIT in
// ~/git/mohabi-wasm/design/wit/engine-core/engine-core.wit.
// ────────────────────────────────────────────────────────────────────

/// Mirror of `wasmos:engine-core/types.primitive`. Six arms. Used as
/// the args payload for both host-callbacks and caller-realm-hook.
#[derive(Debug, Clone, PartialEq, WitVariant)]
#[allow(missing_docs)]
pub enum Primitive {
    Undefined,
    Null,
    Bool(bool),
    Int32(i32),
    Double(f64),
    String(String),
}

/// Mirror of `wasmos:engine-core/host-callbacks.host-exception`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
#[allow(missing_docs)]
pub struct HostException {
    pub message: String,
    pub name: String,
}

/// Mirror of `wasmos:engine-core/host-callbacks.callback-result`.
/// Nested variant with payloads of three different types.
#[derive(Debug, Clone, PartialEq, WitVariant)]
#[allow(missing_docs)]
pub enum CallbackResult {
    RetPrimitive(Primitive),
    Throw(HostException),
    AsyncTicket(u64),
}

/// Mirror of `wasmos:engine-core/caller-realm-hook.caller-realm-hook-exception`.
/// Byte-compatible with [`HostException`] but a distinct type at the
/// WIT level (per engine-core's shape to avoid cross-interface type
/// dependencies — see the WIT comments on `caller-realm-hook`).
#[derive(Debug, Clone, PartialEq, WitRecord)]
#[allow(missing_docs)]
pub struct CallerRealmHookException {
    pub message: String,
    pub name: String,
}

/// Mirror of `wasmos:engine-core/caller-realm-hook.caller-realm-hook-result`.
#[derive(Debug, Clone, PartialEq, WitVariant)]
#[allow(missing_docs)]
pub enum CallerRealmHookResult {
    RetPrimitive(Primitive),
    Throw(CallerRealmHookException),
    AsyncTicket(u64),
}

/// Mirror of `tegmentum:case/convert.text-case`. Six arms, no payload.
#[derive(Debug, Clone, PartialEq, WitVariant)]
#[allow(missing_docs)]
pub enum TextCase {
    Snake,
    Kebab,
    Camel,
    Pascal,
    Constant,
    Title,
}

/// Mirror of `tegmentum:url/parser.url-info`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
#[allow(missing_docs)]
pub struct UrlInfo {
    pub scheme: String,
    pub username: String,
    pub password: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
    pub href: String,
}

// ────────────────────────────────────────────────────────────────────
// Four services + their interface-name constants.
// ────────────────────────────────────────────────────────────────────

/// Canonical interface name for `wasmos:engine-core/host-callbacks@0.1.0`.
pub const HOST_CALLBACKS_INTERFACE: &str = "wasmos:engine-core/host-callbacks@0.1.0";
/// Canonical interface name for `wasmos:engine-core/caller-realm-hook@0.1.0`.
pub const CALLER_REALM_HOOK_INTERFACE: &str = "wasmos:engine-core/caller-realm-hook@0.1.0";
/// Canonical interface name for `tegmentum:case/convert@0.1.0`.
pub const CASE_CONVERT_INTERFACE: &str = "tegmentum:case/convert@0.1.0";
/// Canonical interface name for `tegmentum:url/parser@0.1.0`.
pub const URL_PARSER_INTERFACE: &str = "tegmentum:url/parser@0.1.0";

/// `host-callbacks.invoke` service. Stub: always throws.
pub struct HostCallbacksService;

#[host_iface(sync)]
impl HostCallbacksService {
    #[method("invoke")]
    #[allow(clippy::needless_pass_by_value)]
    fn invoke(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handler_id: u64,
        _args: Vec<Primitive>,
    ) -> RuntimeResult<CallbackResult> {
        Ok(CallbackResult::Throw(HostException {
            name: "InternalError".to_string(),
            message:
                "wasmos-host-engine-core: host-callbacks.invoke stub — no handler-id registered"
                    .to_string(),
        }))
    }
}

/// `caller-realm-hook.invoke-with-caller-realm` service. Stub: always throws.
pub struct CallerRealmHookService;

#[host_iface(sync)]
impl CallerRealmHookService {
    #[method("invoke-with-caller-realm")]
    #[allow(clippy::needless_pass_by_value)]
    fn invoke_with_caller_realm(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handler_id: u64,
        _args: Vec<Primitive>,
        _caller_realm: u64,
    ) -> RuntimeResult<CallerRealmHookResult> {
        Ok(CallerRealmHookResult::Throw(CallerRealmHookException {
            name: "InternalError".to_string(),
            message:
                "wasmos-host-engine-core: caller-realm-hook.invoke stub — no handler-id registered"
                    .to_string(),
        }))
    }
}

/// `tegmentum:case/convert.to-case` service. Stub: returns input unchanged.
pub struct CaseConvertService;

#[host_iface(sync)]
impl CaseConvertService {
    #[method("to-case")]
    fn to_case(
        &self,
        _ctx: &mut HostCallContext<'_>,
        input: String,
        _target: TextCase,
    ) -> RuntimeResult<String> {
        // Identity. SM's `strcase.*` JSNatives aren't invoked by the
        // `1+1` demo. A real driver would delegate to `convert_case`.
        Ok(input)
    }
}

/// `tegmentum:url/parser.*` service. Stubs: errors / empties.
///
/// Hand-rolled `SyncHostCall` rather than `#[host_iface(sync)]`
/// because the WIT method `parse-query -> list<tuple<string, string>>`
/// uses an inline-tuple inside a list; the macro's `Vec<T>` lifter
/// only accepts path types (named records / variants) for T, not
/// tuples. For a six-method stub bundle, a manual `match method`
/// is simpler than defining a one-off `KeyValuePair` WitRecord
/// (which would have a different wire shape anyway —
/// `record { key, value }` lowers differently from
/// `tuple<string, string>`).
pub struct UrlParserService;

impl wasmos_runtime_api::SyncHostCall for UrlParserService {
    fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        _args: Vec<wasmos_runtime_api::Value>,
    ) -> RuntimeResult<Vec<wasmos_runtime_api::Value>> {
        use wasmos_runtime_api::Value;
        // Shared error-shaped Result<T, string> lowered as a WIT
        // variant: `result<T, string>` → `Value::Result(Err(string))`.
        // Return types land as a single-element Vec per the trait
        // contract (one output param slot).
        let err_result =
            |msg: &str| Value::Result(Err(Some(Box::new(Value::String(msg.to_string())))));

        let out = match method {
            "parse" => err_result("wasmos-host-engine-core: url.parse stub"),
            "join" => err_result("wasmos-host-engine-core: url.join stub"),
            "normalize" => err_result("wasmos-host-engine-core: url.normalize stub"),
            "parse-query" => Value::List(Vec::new()),
            "encode-component" => {
                // Input is in args[0]; return it untouched (base64-of-nothing
                // identity would be wrong — identity is "safer" for a stub
                // because real JS code building a URL expects a string back
                // that still deserialises).
                match _args.into_iter().next() {
                    Some(v @ Value::String(_)) => v,
                    _ => Value::String(String::new()),
                }
            }
            "decode-component" => err_result(
                "wasmos-host-engine-core: url.decode-component stub",
            ),
            other => {
                return Err(wasmos_runtime_api::RuntimeError::msg(format!(
                    "wasmos-host-engine-core: unknown tegmentum:url/parser method {other:?}"
                )));
            }
        };
        Ok(vec![out])
    }
}

/// Report of what [`install_matching`] actually registered. Each
/// field is `true` when the compiled component declared the import
/// and the service landed on `imports`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct EngineCoreInstallation {
    pub host_callbacks: bool,
    pub caller_realm_hook: bool,
    pub case_convert: bool,
    pub url_parser: bool,
}

impl EngineCoreInstallation {
    /// `true` when any of the four landed. The guest will instantiate
    /// cleanly against our linker iff this returns `true` for every
    /// engine-core-shaped import the component declared.
    pub fn any_installed(&self) -> bool {
        self.host_callbacks
            || self.caller_realm_hook
            || self.case_convert
            || self.url_parser
    }
}

/// Install stub services for every engine-core-shaped import the
/// compiled component declares. Mirrors
/// `wasmos_host_terminal::install_matching` /
/// `wasmos_host_network::install_matching`: conditional on
/// `component.imported_instance_names()` so a component that doesn't
/// reach for mohabi pays no runtime cost.
#[must_use]
pub fn install_matching(
    mut imports: HostImports,
    component: &wasmos_runtime_api::CompiledComponent,
) -> (HostImports, EngineCoreInstallation) {
    let names = component.imported_instance_names();
    let has = |n: &str| names.iter().any(|m| m == n);

    let mut report = EngineCoreInstallation::default();

    if has(HOST_CALLBACKS_INTERFACE) {
        imports = imports.register_sync(HOST_CALLBACKS_INTERFACE, HostCallbacksService);
        report.host_callbacks = true;
    }
    if has(CALLER_REALM_HOOK_INTERFACE) {
        imports = imports.register_sync(CALLER_REALM_HOOK_INTERFACE, CallerRealmHookService);
        report.caller_realm_hook = true;
    }
    if has(CASE_CONVERT_INTERFACE) {
        imports = imports.register_sync(CASE_CONVERT_INTERFACE, CaseConvertService);
        report.case_convert = true;
    }
    if has(URL_PARSER_INTERFACE) {
        imports = imports.register_sync(URL_PARSER_INTERFACE, UrlParserService);
        report.url_parser = true;
    }

    (imports, report)
}
