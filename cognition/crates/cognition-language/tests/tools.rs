//! §19 tool-call dispatch — registry, handler, dispatcher.

use cognition_language::{
    ClosureHandler, PolicyDispatcher, ToolDispatcher, ToolError, ToolHandler, ToolRegistry,
};
use cognition_llm::ToolCallEvent;

fn call_event(name: &str, args: &[u8]) -> ToolCallEvent {
    ToolCallEvent {
        id: format!("call-{name}"),
        name: name.into(),
        arguments: args.to_vec(),
        arguments_media_type: "application/json".into(),
    }
}

// ── Registry basics ────────────────────────────────────────

#[test]
fn empty_registry_reports_no_tools() {
    let r = ToolRegistry::new();
    assert!(r.is_empty());
    assert_eq!(r.len(), 0);
    assert!(!r.contains("anything"));
    assert!(r.lookup("anything").is_none());
}

#[test]
fn register_and_lookup() {
    let mut r = ToolRegistry::new();
    r.register("echo", Box::new(ClosureHandler::new(|a: &[u8]| Ok(a.to_vec()))));
    assert!(r.contains("echo"));
    assert_eq!(r.len(), 1);
    let handler = r.lookup("echo").expect("registered handler must be looked up");
    assert_eq!(handler.payload_media_type(), "application/json");
}

#[test]
fn register_overwrites_existing_name() {
    let mut r = ToolRegistry::new();
    r.register("t", Box::new(ClosureHandler::new(|_: &[u8]| Ok(b"first".to_vec()))));
    r.register("t", Box::new(ClosureHandler::new(|_: &[u8]| Ok(b"second".to_vec()))));
    assert_eq!(r.len(), 1);
    let result = r.lookup("t").unwrap().handle(b"").unwrap();
    assert_eq!(result, b"second");
}

#[test]
fn names_iterator_is_deterministic() {
    // BTreeMap-backed → alphabetical iteration is stable across
    // runs, matching the discipline the pipeline spec calls for.
    let mut r = ToolRegistry::new();
    r.register("zeta", Box::new(ClosureHandler::new(|_: &[u8]| Ok(vec![]))));
    r.register("alpha", Box::new(ClosureHandler::new(|_: &[u8]| Ok(vec![]))));
    r.register("mu", Box::new(ClosureHandler::new(|_: &[u8]| Ok(vec![]))));
    let names: Vec<&str> = r.names().collect();
    assert_eq!(names, vec!["alpha", "mu", "zeta"]);
}

// ── Handler + closure adapter ─────────────────────────────

#[test]
fn closure_handler_dispatches_call() {
    // Concrete "add two numbers" tool. Reads JSON {a, b},
    // returns their sum as JSON.
    let handler = ClosureHandler::new(|args: &[u8]| {
        let s = std::str::from_utf8(args).map_err(|e| ToolError::InvalidArguments {
            name: "add".into(),
            message: format!("utf8: {e}"),
        })?;
        // Cheap parse: two integers "a=N,b=M".
        let mut a = 0i64;
        let mut b = 0i64;
        for part in s.split(',') {
            if let Some(rest) = part.strip_prefix("a=") {
                a = rest.parse().unwrap_or(0);
            } else if let Some(rest) = part.strip_prefix("b=") {
                b = rest.parse().unwrap_or(0);
            }
        }
        Ok(format!("{{\"sum\":{}}}", a + b).into_bytes())
    });
    let out = handler.handle(b"a=3,b=4").unwrap();
    assert_eq!(&out[..], b"{\"sum\":7}");
}

#[test]
fn closure_handler_custom_media_type() {
    let handler = ClosureHandler::new(|_: &[u8]| Ok(vec![])).with_media_type("text/plain");
    assert_eq!(handler.payload_media_type(), "text/plain");
}

// ── Dispatcher ────────────────────────────────────────────

#[test]
fn dispatch_produces_tool_result_carrying_name_and_media_type() {
    let mut r = ToolRegistry::new();
    r.register(
        "greet",
        Box::new(ClosureHandler::new(|_: &[u8]| Ok(b"hello".to_vec()))),
    );
    let d = ToolDispatcher::new(&r);
    let result = d.dispatch(&call_event("greet", b"{}")).unwrap();
    assert_eq!(result.name, "greet");
    assert_eq!(result.payload, b"hello");
    assert_eq!(result.payload_media_type, "application/json");
}

#[test]
fn dispatch_unknown_tool_yields_no_handler_error() {
    let r = ToolRegistry::new();
    let d = ToolDispatcher::new(&r);
    let err = d.dispatch(&call_event("nonexistent", b"{}")).unwrap_err();
    match err {
        ToolError::NoHandler { name } => assert_eq!(name, "nonexistent"),
        other => panic!("expected NoHandler, got {other:?}"),
    }
}

#[test]
fn dispatch_propagates_handler_error() {
    let mut r = ToolRegistry::new();
    r.register(
        "always-fails",
        Box::new(ClosureHandler::new(|_: &[u8]| {
            Err(ToolError::ExecutionFailed {
                name: "always-fails".into(),
                message: "intentional".into(),
            })
        })),
    );
    let d = ToolDispatcher::new(&r);
    let err = d.dispatch(&call_event("always-fails", b"{}")).unwrap_err();
    match err {
        ToolError::ExecutionFailed { name, message } => {
            assert_eq!(name, "always-fails");
            assert_eq!(message, "intentional");
        }
        other => panic!("expected ExecutionFailed, got {other:?}"),
    }
}

#[test]
fn dispatch_carries_handler_media_type_through_to_result() {
    let mut r = ToolRegistry::new();
    r.register(
        "raw",
        Box::new(
            ClosureHandler::new(|_: &[u8]| Ok(b"raw bytes".to_vec()))
                .with_media_type("application/octet-stream"),
        ),
    );
    let d = ToolDispatcher::new(&r);
    let result = d.dispatch(&call_event("raw", b"")).unwrap();
    assert_eq!(result.payload_media_type, "application/octet-stream");
}

// ── PolicyDispatcher — WasmOS integration seam ─────────────

#[test]
fn policy_dispatcher_allows_when_policy_returns_ok() {
    let mut r = ToolRegistry::new();
    r.register(
        "greet",
        Box::new(ClosureHandler::new(|_: &[u8]| Ok(b"hello".to_vec()))),
    );
    // Allow-all policy.
    let d = PolicyDispatcher::new(&r, |_call| Ok(()));
    let result = d.dispatch(&call_event("greet", b"{}")).unwrap();
    assert_eq!(result.name, "greet");
    assert_eq!(result.payload, b"hello");
}

#[test]
fn policy_dispatcher_denies_and_short_circuits_handler() {
    let mut r = ToolRegistry::new();
    // Handler that would panic if it ever ran — proves the
    // policy check runs BEFORE the handler.
    r.register(
        "dangerous",
        Box::new(ClosureHandler::new(|_: &[u8]| {
            panic!("handler must not run when policy denies")
        })),
    );
    let d = PolicyDispatcher::new(&r, |call| {
        Err(format!("tool '{}' not on the allowlist", call.name))
    });
    let err = d.dispatch(&call_event("dangerous", b"{}")).unwrap_err();
    match err {
        ToolError::PolicyDenied { name, reason } => {
            assert_eq!(name, "dangerous");
            assert!(reason.contains("allowlist"), "reason: {reason}");
        }
        other => panic!("expected PolicyDenied, got {other:?}"),
    }
}

#[test]
fn policy_dispatcher_selective_gating() {
    // Realistic capability-scoped policy: allow "read.*"
    // tools, deny everything else.
    let mut r = ToolRegistry::new();
    r.register(
        "read.file",
        Box::new(ClosureHandler::new(|_: &[u8]| Ok(b"contents".to_vec()))),
    );
    r.register(
        "write.file",
        Box::new(ClosureHandler::new(|_: &[u8]| Ok(b"ok".to_vec()))),
    );
    let d = PolicyDispatcher::new(&r, |call| {
        if call.name.starts_with("read.") {
            Ok(())
        } else {
            Err("only read.* tools are allowed".into())
        }
    });
    // Reads allowed.
    let ok = d.dispatch(&call_event("read.file", b"{}")).unwrap();
    assert_eq!(ok.payload, b"contents");
    // Writes denied.
    let err = d.dispatch(&call_event("write.file", b"{}")).unwrap_err();
    matches!(err, ToolError::PolicyDenied { .. })
        .then_some(())
        .expect("write must be denied");
}

#[test]
fn policy_dispatcher_still_surfaces_unknown_tool_error() {
    // Policy passes, but the tool isn't registered — the
    // inner NoHandler error must bubble.
    let r = ToolRegistry::new();
    let d = PolicyDispatcher::new(&r, |_| Ok(()));
    let err = d.dispatch(&call_event("nonexistent", b"{}")).unwrap_err();
    matches!(err, ToolError::NoHandler { .. })
        .then_some(())
        .expect("registry miss must still surface");
}
