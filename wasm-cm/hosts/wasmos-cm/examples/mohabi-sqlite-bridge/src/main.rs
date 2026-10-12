//! Stdio JSON-RPC bridge for the Mohabi integration proof.
//!
//! Protocol: newline-delimited JSON on stdin / stdout. One request
//! per line, one response per line. Request shape:
//!
//! ```json
//! {"id": <u64>, "method": <string>, "params": {...}}
//! ```
//!
//! Methods (match the generated runtime-guest JS driver contract):
//!
//! | method                     | params                                              | result                         |
//! |----------------------------|-----------------------------------------------------|--------------------------------|
//! | `parse_component`          | `{"iface": "<wit-iface>"}`                          | `{"handle": <u32>}`            |
//! | `register_host_provider`   | `{"iface": "<wit-iface>", "func_count": <u32>}`     | `{"handle": <u32>}`            |
//! | `register_router`          | `{"provider_handle": <u32>}`                        | `null`                         |
//! | `instantiate_with_imports` | `{"component": <u32>, "imports": [{"iface": ..., "provider": <u32>}, ...]}` | `{"handle": <u32>}` |
//! | `call_export`              | `{"instance": <u32>, "name": "<iface#method>", "args_frame_b64": "<base64>"}` | `{"result_frame_b64": "<base64>"}` |
//! | `dispose_instance`         | `{"instance": <u32>}`                               | `null`                         |
//!
//! Errors return `{"id": <u64>, "error": {"code": <string>, "message": <string>}}` where
//! `code` is a stable category (`unauthorized`, `provider`, `unknown-instance`,
//! `unknown-resource`, `malformed-frame`, `missing-interface`,
//! `instance-disposed`, `malformed-rpc`, etc.) matching the
//! `DriverError` variants.
//!
//! The bridge binds **one** `SqliteService` on **one** `ExecutionContext`
//! shared across all `call_export` invocations. Instance isolation at
//! the driver layer (per-instance guest-resource maps) carries the
//! "two Mohabi instances cannot exchange handles" invariant.

use std::sync::Arc;

use anyhow::{anyhow, Context};
use base64::prelude::*;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use wasmcm_cmhost_wasmos::native_driver::{
    ComponentHandle, DriverError, HostProviderHandle, ImportBinding, InstanceHandle,
    NativeDriver,
};
use wasmos_runtime_api::{
    context::ExecutionContext,
    host_imports::{HostCallContext, HostCallCtxImpl},
    policy::CapabilityPolicy,
    value::Value,
    wasi::WasiEnvironment,
    HostCallCtxImpl as _,
    RuntimeError, RuntimeResult, ServiceRegistry,
};
use wasmos_sqlite::{SqliteConfig, SqliteService};

#[derive(Deserialize)]
struct Request {
    id: u64,
    method: String,
    #[serde(default)]
    params: serde_json::Value,
}

#[derive(Serialize)]
struct Response<'a> {
    id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<RpcError<'a>>,
}

#[derive(Serialize)]
struct RpcError<'a> {
    code: &'a str,
    message: String,
}

/// Minimal `HostCallCtxImpl` for the bridge. We don't need the
/// resource-allocation path because the services we invoke
/// (SqliteService) already mint their own reps internally.
struct BridgeCtx;

impl HostCallCtxImpl for BridgeCtx {
    fn new_host_resource(
        &mut self,
        _iface: &str,
        _resource: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        Ok(Value::Resource {
            store_id: 0xBEEF_C0DE_CAFE_FADE,
            handle_id: rep as u64,
        })
    }
    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        match value {
            Value::Resource { handle_id, .. } => Ok(*handle_id as u32),
            other => Err(RuntimeError::msg(format!(
                "BridgeCtx::resource_rep: expected Value::Resource, got {other:?}"
            ))),
        }
    }
    fn new_host_stream(
        &mut self,
        _iface: &str,
        _resource: &str,
        _iter: Box<dyn Iterator<Item = RuntimeResult<Value>> + Send + 'static>,
    ) -> RuntimeResult<Value> {
        Err(RuntimeError::msg("BridgeCtx: new_host_stream unsupported"))
    }
}

fn classify(err: &DriverError) -> &'static str {
    match err {
        DriverError::MalformedFrame(_) => "malformed-frame",
        DriverError::MalformedExportName(_) => "malformed-export-name",
        DriverError::MissingInterface(_) => "missing-interface",
        DriverError::UnknownComponent(_) => "unknown-component",
        DriverError::UnknownInstance(_) => "unknown-instance",
        DriverError::UnknownProvider(_) => "unknown-provider",
        DriverError::UnknownResource { .. } => "unknown-resource",
        DriverError::ResourceInterfaceMismatch { .. } => "resource-iface-mismatch",
        DriverError::InvalidResourceDrop(_) => "invalid-resource-drop",
        DriverError::InstanceDisposed(_) => "instance-disposed",
        DriverError::UnsupportedComponentForm(_) => "unsupported-component-form",
        DriverError::UnsupportedValueKind { .. } => "unsupported-value-kind",
        DriverError::Unauthorized(_) => "unauthorized",
        DriverError::Provider(_) => "provider",
        DriverError::InvalidArgument(_) => "invalid-argument",
        DriverError::HandleExhausted(_) => "handle-exhausted",
    }
}

/// Policy that denies any mutating SQL on `connection.execute`
/// (identified by SQL prefix). Shallow heuristic — this is a
/// mechanism-level demonstration, not a production SQL analyzer.
struct ReadOnlySqlPolicy;

fn is_read_only_sql(sql: &str) -> bool {
    let s = sql.trim_start().to_ascii_lowercase();
    s.starts_with("select") || s.starts_with("explain") || s.starts_with("with")
}

impl CapabilityPolicy for ReadOnlySqlPolicy {
    fn authorize(
        &self,
        _ctx: &HostCallContext<'_>,
        _iface: &str,
        method: &str,
        args: &[Value],
    ) -> RuntimeResult<()> {
        if method == "[method]connection.execute" || method == "[method]transaction.execute" {
            let Some(Value::String(sql)) = args.get(1) else {
                return Err(RuntimeError::msg("ReadOnlySqlPolicy: expected sql at args[1]"));
            };
            if !is_read_only_sql(sql) {
                return Err(RuntimeError::msg(format!(
                    "ReadOnlySqlPolicy: mutating SQL denied: {sql:?}"
                )));
            }
        }
        Ok(())
    }
}

/// Second (minimal) WIT interface to prove gate 7: a new WIT
/// contract requires only binding generation + provider
/// registration — no engine code change on the Mohabi side and no
/// bespoke host handling beyond this HostCall impl.
///
/// WIT (wasmos:greet/greeter@0.1.0):
///   greet: func(name: string) -> string
///   count-byte: func(s: string, byte: u8) -> u32
struct GreetHost;

#[async_trait::async_trait]
impl wasmos_runtime_api::HostCall for GreetHost {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "greet" => {
                let Some(Value::String(name)) = args.first() else {
                    return Err(RuntimeError::msg("greet: expected string arg"));
                };
                Ok(vec![Value::String(format!("hello, {name}!"))])
            }
            "count-byte" => {
                let Some(Value::String(s)) = args.first() else {
                    return Err(RuntimeError::msg("count-byte: expected string arg[0]"));
                };
                let byte = match args.get(1) {
                    Some(Value::U8(b)) => *b,
                    _ => return Err(RuntimeError::msg("count-byte: expected u8 arg[1]")),
                };
                let n = s.as_bytes().iter().filter(|b| **b == byte).count() as u32;
                Ok(vec![Value::U32(n)])
            }
            other => Err(RuntimeError::msg(format!("greet: unknown method {other}"))),
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let readonly = args.iter().any(|a| a == "--readonly");
    // Optional `--db-file PATH` points the backing SqliteService at a
    // file instead of an in-memory DB — used by the cross-language
    // gate 7 test to share one database across runtimes. If the file
    // doesn't exist it is created on first write.
    let db_file: Option<String> = {
        let mut it = args.iter();
        let mut found = None;
        while let Some(a) = it.next() {
            if a == "--db-file" {
                found = it.next().cloned();
                break;
            } else if let Some(rest) = a.strip_prefix("--db-file=") {
                found = Some(rest.to_string());
                break;
            }
        }
        found
    };

    // One Mohabi instance = one bridge subprocess. Everything in
    // this process is single-threaded; the NativeDriver + the
    // ExecutionContext live for the lifetime of the subprocess.
    let driver = Arc::new(NativeDriver::new());
    let sqlite_config = match &db_file {
        Some(path) => {
            eprintln!("mohabi-sqlite-bridge: file-backed SQLite at {path}");
            SqliteConfig::file(path)
        }
        None => SqliteConfig::in_memory(),
    };
    let registry = ServiceRegistry::new().register(
        SqliteService::open(&sqlite_config)
            .context("open SqliteService")?,
    );
    let mut ctx = ExecutionContext::new()
        .with_wasi(WasiEnvironment::sandboxed())
        .with_services(&registry)
        .context("bind services")?;
    if readonly {
        ctx = ctx
            .with_authority(
                "wasmos:sqlite/session@1.0.0",
                Arc::new(ReadOnlySqlPolicy),
            )
            .context("install ReadOnlySqlPolicy")?;
        eprintln!("mohabi-sqlite-bridge: --readonly engaged");
    }

    // Gate 7: register the greet HostCall under its WIT interface.
    // This is the SOLE Rust-side change required to serve a new WIT
    // contract — no Mohabi engine edit, no transport change.
    ctx.host_imports = std::mem::take(&mut ctx.host_imports)
        .register("wasmos:greet/greeter@0.1.0", Arc::new(GreetHost));

    let stdin = BufReader::new(tokio::io::stdin());
    let mut stdout = tokio::io::stdout();
    let mut lines = stdin.lines();

    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let req: Request = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                let resp = Response {
                    id: 0,
                    result: None,
                    error: Some(RpcError {
                        code: "malformed-rpc",
                        message: format!("parse: {e}"),
                    }),
                };
                let bytes = serde_json::to_vec(&resp)?;
                stdout.write_all(&bytes).await?;
                stdout.write_all(b"\n").await?;
                stdout.flush().await?;
                continue;
            }
        };

        let resp = dispatch(&driver, &ctx, req).await;
        let bytes = serde_json::to_vec(&resp)?;
        stdout.write_all(&bytes).await?;
        stdout.write_all(b"\n").await?;
        stdout.flush().await?;
    }

    Ok(())
}

async fn dispatch(
    driver: &NativeDriver,
    ctx: &ExecutionContext,
    req: Request,
) -> Response<'static> {
    let id = req.id;
    let out = handle_method(driver, ctx, &req.method, req.params).await;
    match out {
        Ok(value) => Response {
            id,
            result: Some(value),
            error: None,
        },
        Err(e) => {
            // DriverError → stable code; anyhow::Error → "internal"
            let code = e
                .downcast_ref::<DriverError>()
                .map(classify)
                .unwrap_or("internal");
            Response {
                id,
                result: None,
                error: Some(RpcError {
                    code,
                    message: format!("{e:#}"),
                }),
            }
        }
    }
}

async fn handle_method(
    driver: &NativeDriver,
    ctx: &ExecutionContext,
    method: &str,
    params: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    match method {
        "parse_component" => {
            #[derive(Deserialize)]
            struct P {
                iface: String,
            }
            let p: P = serde_json::from_value(params)?;
            let h = driver.parse_component_host_backed(p.iface)?;
            Ok(serde_json::json!({ "handle": h.0 }))
        }
        "register_host_provider" => {
            #[derive(Deserialize)]
            struct P {
                iface: String,
                func_count: u32,
            }
            let p: P = serde_json::from_value(params)?;
            let h = driver.register_host_provider(p.iface, p.func_count)?;
            Ok(serde_json::json!({ "handle": h.0 }))
        }
        "register_router" => {
            #[derive(Deserialize)]
            struct P {
                provider_handle: u32,
            }
            let p: P = serde_json::from_value(params)?;
            driver.register_router(HostProviderHandle(p.provider_handle))?;
            Ok(serde_json::Value::Null)
        }
        "instantiate_with_imports" => {
            #[derive(Deserialize)]
            struct Import {
                iface: String,
                provider: u32,
            }
            #[derive(Deserialize)]
            struct P {
                component: u32,
                imports: Vec<Import>,
            }
            let p: P = serde_json::from_value(params)?;
            let imports: Vec<ImportBinding> = p
                .imports
                .into_iter()
                .map(|i| ImportBinding {
                    interface_name: i.iface,
                    provider_handle: HostProviderHandle(i.provider),
                })
                .collect();
            let h = driver.instantiate_with_imports(ComponentHandle(p.component), &imports)?;
            Ok(serde_json::json!({ "handle": h.0 }))
        }
        "call_export" => {
            #[derive(Deserialize)]
            struct P {
                instance: u32,
                name: String,
                args_frame_b64: String,
            }
            let p: P = serde_json::from_value(params)?;
            let frame = BASE64_STANDARD
                .decode(&p.args_frame_b64)
                .map_err(|e| anyhow!("base64 decode args_frame: {e}"))?;
            let mut inner = BridgeCtx;
            let mut cx = HostCallContext::new(&mut inner);
            let out = driver
                .call_export(ctx, &mut cx, InstanceHandle(p.instance), &p.name, &frame)
                .await?;
            Ok(serde_json::json!({
                "result_frame_b64": BASE64_STANDARD.encode(&out)
            }))
        }
        "dispose_instance" => {
            #[derive(Deserialize)]
            struct P {
                instance: u32,
            }
            let p: P = serde_json::from_value(params)?;
            driver.dispose_instance(InstanceHandle(p.instance))?;
            Ok(serde_json::Value::Null)
        }
        other => Err(anyhow!("unknown method: {other}")),
    }
}
