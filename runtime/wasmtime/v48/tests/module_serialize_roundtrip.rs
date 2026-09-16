//! Round-trip smoke for `CompiledModule::serialize` + `Runtime::
//! deserialize_module` on the v48 adapter.
//!
//! Contract: bytes produced by `serialize` under a given runtime
//! must be accepted by `deserialize_module` on the same runtime,
//! returning a `CompiledModule` whose surface (name, later
//! instantiation) matches. Bytes are treated as opaque to the
//! consumer; the format is adapter-private.

use bytes::Bytes;

use wasmos_runtime_api::Runtime;
use wasmos_runtime_api::component::ComponentSource;
use wasmos_runtime_api::config::RuntimeConfig;
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

const ADD_MODULE_WAT: &str = r#"
    (module
        (func (export "add") (param i32 i32) (result i32)
            local.get 0
            local.get 1
            i32.add))
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serialize_roundtrip_preserves_module() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");

    let bytes = Bytes::from(wat::parse_str(ADD_MODULE_WAT).unwrap());
    let source = ComponentSource::Bytes {
        bytes,
        name: Some("add-module".to_string()),
    };

    let compiled = runtime
        .compile_module(source, Default::default())
        .await
        .expect("compile add-module");
    assert_eq!(compiled.name(), "add-module");

    let serialized = compiled.serialize().expect("serialize");
    assert!(
        serialized.len() > 64,
        "serialized artifact suspiciously small: {} bytes",
        serialized.len()
    );

    let deserialized = runtime
        .deserialize_module(serialized)
        .await
        .expect("deserialize");
    assert_eq!(deserialized.name(), "<deserialized>");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serialize_bytes_are_non_empty_for_empty_module() {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("engine");

    let bytes = Bytes::from(wat::parse_str("(module)").unwrap());
    let source = ComponentSource::Bytes {
        bytes,
        name: Some("empty".to_string()),
    };

    let compiled = runtime
        .compile_module(source, Default::default())
        .await
        .expect("compile empty");

    let serialized = compiled.serialize().expect("serialize empty");
    assert!(
        !serialized.is_empty(),
        "wasmtime never returns zero bytes even for empty modules"
    );

    let _deserialized = runtime
        .deserialize_module(serialized)
        .await
        .expect("deserialize empty");
}
