//! Plan §Checkpoint-C §C6 counter fixture — emitter-level assertions.
//!
//! Runs the cpython-ext emitter over `tests/fixtures/cpython_ext_counter.wit`
//! and verifies the generated C extension carries the lifecycle shape
//! the plan prescribes:
//!
//! - `_CapResource_counter` struct with `PyObject_HEAD`, `__handle`,
//!   `_closed`, `_owned`.
//! - `_CapResource_counter_Type` PyTypeObject exposing the resource.
//! - `tp_dealloc` wired to `_CapResource_counter_dealloc`, which
//!   routes through `_CapResource_counter_release` so the drop fires
//!   AT MOST ONCE (gated on `!_closed && _owned`).
//! - `close()` method that is idempotent (checks `_closed` first) and
//!   drops only when `_owned`.
//! - `__enter__` / `__exit__` for `with`-statement support.
//! - `tp_new` set to a stub that raises TypeError (direct construction
//!   from Python is forbidden).
//! - `tp_methods` entries for the resource's methods (`increment`,
//!   `value`) that gate on `_closed` before dispatching.
//! - A static constructor `cap_counter_new` registered in the module
//!   method table.
//! - Module init registers the `Counter` attribute on the module.
//!
//! The test does not compile and run the generated C — it validates
//! the emitter output against the plan's design contract. The 9/9
//! Sapera release gate + the typed-wrapper runtime tests inside
//! `crates/wasmos-py-sqlite-ext/python/tests/edge_cases.py` cover the
//! runtime behavior for the SAME code paths against a real resource.
//! This fixture is here so the plan's "tiny WIT, no SQLite complexity"
//! assertion has a direct test.

use std::path::PathBuf;

use wit_js_bindgen::{generate_with, load_wit, select_world, Role};

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/cpython_ext_counter.wit")
}

fn emit_counter_c() -> String {
    let path = fixture_path();
    let (resolve, worlds) = load_wit(&path).expect("load counter.wit");
    let world = select_world(
        &resolve,
        &worlds,
        Some("cpython-ext-counter-cap-import"),
    )
    .expect("select world");
    let gen = generate_with(&resolve, world, Role::CPythonExt).expect("emit");
    gen.js
}

fn assert_contains(c: &str, needle: &str, label: &str) {
    assert!(
        c.contains(needle),
        "[{label}] generated C missing substring: {needle:?}\n\
         ---- generated C (first 400 chars) ----\n{}",
        &c.chars().take(400).collect::<String>()
    );
}

#[test]
fn c6_counter_struct_declared() {
    let c = emit_counter_c();
    assert_contains(
        &c,
        "typedef struct {\n    PyObject_HEAD\n    int32_t __handle;\n    int _closed;\n    int _owned;\n} _CapResource_counter;",
        "struct",
    );
}

#[test]
fn c6_counter_type_object_present() {
    let c = emit_counter_c();
    assert_contains(&c, "static PyTypeObject _CapResource_counter_Type", "type-decl");
    assert_contains(&c, ".tp_name = \"_cap.counter\"", "tp_name");
    assert_contains(
        &c,
        ".tp_dealloc = (destructor) _CapResource_counter_dealloc",
        "tp_dealloc wiring",
    );
    assert_contains(
        &c,
        ".tp_methods = _CapResource_counter_methods",
        "tp_methods wiring",
    );
    assert_contains(
        &c,
        ".tp_getset = _CapResource_counter_getsets",
        "tp_getset wiring",
    );
    assert_contains(
        &c,
        ".tp_new = _CapResource_counter_tp_new",
        "tp_new wiring",
    );
}

#[test]
fn c6_counter_dealloc_gates_on_owned_and_closed() {
    let c = emit_counter_c();
    // The _release helper is the shared gate used by both dealloc and
    // close. Its guard enforces "drop EXACTLY once" — zero drops when
    // _closed=1 OR _owned=0, one drop otherwise.
    assert_contains(
        &c,
        "static void _CapResource_counter_release(_CapResource_counter *self)",
        "release helper",
    );
    assert_contains(
        &c,
        "if (self->_closed || !self->_owned) return;",
        "release gate",
    );
    assert_contains(
        &c,
        "static void _CapResource_counter_dealloc(PyObject *obj)",
        "dealloc fn",
    );
    assert_contains(
        &c,
        "_CapResource_counter_release(self);",
        "dealloc delegates to release",
    );
}

#[test]
fn c6_counter_close_is_idempotent_and_marks_closed() {
    let c = emit_counter_c();
    assert_contains(
        &c,
        "static PyObject *_CapResource_counter_close(PyObject *obj, PyObject *_a)",
        "close method",
    );
    // Idempotency: short-circuit when already closed.
    assert_contains(&c, "if (self->_closed) Py_RETURN_NONE;", "close idempotent guard");
    // Drops only when owned; always sets _closed.
    assert_contains(&c, "if (self->_owned)", "close owned-branch");
    assert_contains(&c, "self->_closed = 1;", "close sets _closed=1");
}

#[test]
fn c6_counter_context_manager_methods() {
    let c = emit_counter_c();
    assert_contains(
        &c,
        "static PyObject *_CapResource_counter_enter(PyObject *obj",
        "__enter__",
    );
    assert_contains(
        &c,
        "static PyObject *_CapResource_counter_exit(PyObject *obj",
        "__exit__",
    );
    // __enter__ returns self.
    assert_contains(&c, "Py_INCREF(obj); return obj;", "__enter__ returns self");
    // __exit__ delegates to close.
    assert_contains(&c, "_CapResource_counter_close(obj, NULL);", "__exit__ delegates to close");
}

#[test]
fn c6_counter_tp_new_forbids_direct_construction() {
    let c = emit_counter_c();
    assert_contains(
        &c,
        "static PyObject *_CapResource_counter_tp_new(PyTypeObject *type, PyObject *args, PyObject *kwargs)",
        "tp_new stub",
    );
    assert_contains(
        &c,
        "PyErr_SetString(PyExc_TypeError, \"counter instances are created by cap functions, not directly\");",
        "tp_new raises TypeError",
    );
}

#[test]
fn c6_counter_methods_table_lists_resource_methods_and_lifecycle() {
    let c = emit_counter_c();
    assert_contains(
        &c,
        "static PyMethodDef _CapResource_counter_methods[]",
        "tp_methods table",
    );
    // Lifecycle slots.
    assert_contains(&c, "\"close\",", "close in tp_methods");
    assert_contains(&c, "\"__enter__\",", "__enter__ in tp_methods");
    assert_contains(&c, "\"__exit__\",", "__exit__ in tp_methods");
    // Resource methods from the WIT: increment, value.
    assert_contains(&c, "\"increment\",", "increment in tp_methods");
    assert_contains(&c, "\"value\",", "value in tp_methods");
    assert_contains(
        &c,
        "_CapType_counter_increment",
        "increment forwarder emitted",
    );
    assert_contains(
        &c,
        "_CapType_counter_value",
        "value forwarder emitted",
    );
}

#[test]
fn c6_counter_tp_methods_gate_on_closed() {
    let c = emit_counter_c();
    // Each forwarder must guard on self->_closed before dispatching,
    // otherwise a use-after-close could reach the real host call.
    for forwarder in [
        "_CapType_counter_increment",
        "_CapType_counter_value",
    ] {
        let block_hdr = format!(
            "static PyObject *\n{forwarder}(PyObject *self_obj, PyObject *args)"
        );
        let idx = c
            .find(&block_hdr)
            .unwrap_or_else(|| panic!("missing forwarder block for {forwarder}"));
        // Pull a slice from the function header to a reasonable end;
        // we just need to see the _closed check inside.
        let slice = &c[idx..idx + 1024.min(c.len() - idx)];
        assert!(
            slice.contains("if (self->_closed) { PyErr_SetString(CapError, \"counter is closed\");"),
            "{forwarder} missing _closed guard — use-after-close would reach host"
        );
    }
}

#[test]
fn c6_counter_static_constructor_registered() {
    let c = emit_counter_c();
    // Static ctor `counter.new()` → module-level `cap_counter_new`.
    assert_contains(&c, "cap_counter_new", "static ctor fn");
    // The static ctor calls the wit-bindgen-c static entrypoint.
    assert_contains(&c, "test_counter_counter_static_counter_new", "wit-bindgen-c static call");
    // The static ctor's return (own<counter>) is wrapped in a typed
    // instance via _CapResource_counter_wrap.
    assert_contains(&c, "_CapResource_counter_wrap", "ctor wraps as typed instance");
}

#[test]
fn c6_counter_registered_in_module_init() {
    let c = emit_counter_c();
    assert_contains(&c, "PyType_Ready(&_CapResource_counter_Type)", "PyType_Ready");
    assert_contains(
        &c,
        "PyModule_AddObject(m, \"Counter\", (PyObject *) &_CapResource_counter_Type)",
        "attr registration (CamelCase)",
    );
}

#[test]
fn c6_counter_getset_exposes_introspection_fields() {
    let c = emit_counter_c();
    assert_contains(
        &c,
        "static PyGetSetDef _CapResource_counter_getsets[]",
        "getset table",
    );
    assert_contains(&c, "\"handle\"", "handle getter");
    assert_contains(&c, "\"owned\"", "owned getter");
    assert_contains(&c, "\"closed\"", "closed getter");
}
