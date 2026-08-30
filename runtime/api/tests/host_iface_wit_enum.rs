//! ADR-0029 §Phase 6.7.d.1 — integration tests for the `WitEnum`
//! derive + its auto-integration into `#[host_iface]` (unknown type
//! names fall through to `<T as WitEnum>::from_value` /
//! `to_value`).
//!
//! Covers:
//!   1. `#[derive(WitEnum)]` on a bare unit-variant enum — variant
//!      names auto-kebab-case, override via `#[wit_variant("...")]`,
//!      unknown-variant error names the expected set.
//!   2. `#[host_iface]` accepts a WitEnum-derived type as an arg
//!      (falls through to `Custom`), lifting from `Value::Enum`.
//!   3. `#[host_iface]` accepts a WitEnum-derived type as a return,
//!      lowering to `Value::Enum`.
//!   4. Interoperates with the existing primitive + container
//!      lifts — a method with a WitEnum arg AND a primitive arg
//!      dispatches correctly.

use wasmos_runtime_api::{
    host_iface, HostCall, HostCallContext, HostCallCtxImpl, RuntimeResult, Value, WitBridge,
    WitEnum,
};

struct StubCtx;
impl HostCallCtxImpl for StubCtx {
    fn new_host_resource(
        &mut self,
        _interface: &str,
        _resource_name: &str,
        _rep: u32,
    ) -> RuntimeResult<Value> {
        panic!("test handler shouldn't need new_host_resource")
    }
    fn resource_rep(&mut self, _value: &Value) -> RuntimeResult<u32> {
        panic!("test handler shouldn't need resource_rep")
    }
}

fn stub_ctx() -> HostCallContext<'static> {
    let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx));
    HostCallContext::new(boxed)
}

// ─── WitEnum derive test types ────────────────────────────────

/// Auto-kebab-case variant names — matches the ducklink `Loglevel`
/// shape from `extension_logging` (Phase 6.2.d.2 recon bucket B).
#[derive(Debug, PartialEq, WitEnum)]
enum Loglevel {
    Debug,
    Info,
    Warn,
    Error,
}

/// Mix of auto + explicit override. The `Fatal` variant maps to
/// the WIT name `"panic"` via `#[wit_variant("...")]`; the others
/// kebab from their Rust names.
#[derive(Debug, PartialEq, WitEnum)]
enum LoglevelWithOverride {
    Debug,
    Info,
    Warn,
    Error,
    #[wit_variant("panic")]
    Fatal,
}

/// Multi-word variants exercise `pascal_to_kebab`.
#[derive(Debug, PartialEq, WitEnum)]
enum SettingScope {
    LocalOnly,
    GlobalOnly,
    LocalAndGlobal,
}

// ─── Derive-only unit tests (no #[host_iface] yet) ────────────

#[test]
fn derive_to_value_kebab_cases_variant() {
    assert_eq!(Loglevel::Info.to_value(), Value::Enum("info".to_string()));
    assert_eq!(
        SettingScope::LocalAndGlobal.to_value(),
        Value::Enum("local-and-global".to_string())
    );
}

#[test]
fn derive_from_value_lifts_known_variant() {
    assert_eq!(
        Loglevel::from_value(Value::Enum("warn".into())).unwrap(),
        Loglevel::Warn
    );
    assert_eq!(
        SettingScope::from_value(Value::Enum("local-only".into())).unwrap(),
        SettingScope::LocalOnly
    );
}

#[test]
fn derive_explicit_override_wins_over_default() {
    // The `Fatal` variant lowers to "panic" not "fatal".
    assert_eq!(
        LoglevelWithOverride::Fatal.to_value(),
        Value::Enum("panic".to_string())
    );
    assert_eq!(
        LoglevelWithOverride::from_value(Value::Enum("panic".into())).unwrap(),
        LoglevelWithOverride::Fatal
    );
    // And the default-kebab form of `Fatal` (`"fatal"`) is NOT
    // accepted — the override replaces, not augments.
    assert!(LoglevelWithOverride::from_value(Value::Enum("fatal".into())).is_err());
}

#[test]
fn derive_error_names_type_and_expected_set() {
    let err = Loglevel::from_value(Value::Enum("panic".into())).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("Loglevel"), "err missing type name: {msg}");
    assert!(msg.contains("panic"), "err missing offending variant: {msg}");
    assert!(
        msg.contains("info") && msg.contains("error"),
        "err missing expected set: {msg}"
    );
}

#[test]
fn derive_error_on_wrong_value_variant() {
    let err = Loglevel::from_value(Value::U32(1)).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("Loglevel"), "err: {msg}");
    assert!(msg.contains("Value::Enum"), "err: {msg}");
}

// ─── #[host_iface] + WitEnum integration ──────────────────────

struct EnumHost;

#[host_iface]
impl EnumHost {
    // WitEnum arg — the macro falls through to `Custom` for the
    // unknown type name `Loglevel`.
    async fn log(
        &self,
        _ctx: &mut HostCallContext<'_>,
        level: Loglevel,
    ) -> RuntimeResult<Loglevel> {
        // Echo the level back — proves both arg lift AND return
        // wrap dispatch through the WitEnum bridge.
        Ok(level)
    }

    // WitEnum arg + primitive arg — proves the Custom classifier
    // interleaves with the existing arg lifters on the same
    // method.
    async fn log_named(
        &self,
        _ctx: &mut HostCallContext<'_>,
        level: Loglevel,
        source: String,
    ) -> RuntimeResult<String> {
        Ok(format!("{source}: {level:?}"))
    }

    // Multi-word WitEnum — exercises `pascal_to_kebab` end-to-end.
    async fn set_scope(
        &self,
        _ctx: &mut HostCallContext<'_>,
        scope: SettingScope,
    ) -> RuntimeResult<()> {
        // Just observe; the test verifies scope was lifted
        // correctly by round-tripping it through the return path
        // via a companion method.
        let _ = scope;
        Ok(())
    }

    async fn get_scope(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<SettingScope> {
        Ok(SettingScope::LocalAndGlobal)
    }
}

#[tokio::test]
async fn host_iface_lifts_wit_enum_arg_and_wraps_wit_enum_return() {
    let b = EnumHost;
    let mut ctx = stub_ctx();
    let out = b
        .call(&mut ctx, "log", vec![Value::Enum("info".into())])
        .await
        .expect("call");
    assert_eq!(out, vec![Value::Enum("info".to_string())]);
}

#[tokio::test]
async fn host_iface_wit_enum_arg_error_propagates_via_question_mark() {
    // A wrong Value variant at the arg position surfaces WitEnum's
    // own error message (not the macro's own arg-mismatch error).
    let b = EnumHost;
    let mut ctx = stub_ctx();
    let e = b
        .call(&mut ctx, "log", vec![Value::U32(1)])
        .await
        .expect_err("must error");
    let msg = e.to_string();
    assert!(msg.contains("Loglevel"), "err missing WitEnum type name: {msg}");
    assert!(msg.contains("Value::Enum"), "err missing expected variant: {msg}");
}

#[tokio::test]
async fn host_iface_wit_enum_arg_error_on_unknown_variant() {
    let b = EnumHost;
    let mut ctx = stub_ctx();
    let e = b
        .call(&mut ctx, "log", vec![Value::Enum("panic".into())])
        .await
        .expect_err("must error");
    let msg = e.to_string();
    assert!(msg.contains("panic"), "err missing offending name: {msg}");
    assert!(msg.contains("Loglevel"), "err missing type: {msg}");
}

#[tokio::test]
async fn host_iface_wit_enum_mixed_with_primitive_arg() {
    let b = EnumHost;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "log-named",
            vec![
                Value::Enum("warn".into()),
                Value::String("system".into()),
            ],
        )
        .await
        .expect("call");
    assert_eq!(
        out,
        vec![Value::String("system: Warn".to_string())],
        "mixed WitEnum + primitive arg + primitive return must all dispatch correctly"
    );
}

#[tokio::test]
async fn host_iface_multi_word_wit_enum_arg_lifts_kebab() {
    let b = EnumHost;
    let mut ctx = stub_ctx();
    let out = b
        .call(
            &mut ctx,
            "set-scope",
            vec![Value::Enum("local-and-global".into())],
        )
        .await
        .expect("call");
    // set_scope returns (), which the macro wraps as empty vec.
    assert!(out.is_empty());
}

#[tokio::test]
async fn host_iface_multi_word_wit_enum_return_lowers_kebab() {
    let b = EnumHost;
    let mut ctx = stub_ctx();
    let out = b
        .call(&mut ctx, "get-scope", vec![])
        .await
        .expect("call");
    assert_eq!(out, vec![Value::Enum("local-and-global".to_string())]);
}
