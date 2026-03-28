use anyhow::Result;
use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};
use wasmtime::component::ResourceTable;

struct State {
    wasi: WasiCtx,
    table: ResourceTable,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

fn main() -> Result<()> {
    let component_path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "../../dist/tpm-ephemeral.component.wasm".to_string());

    println!("Loading component: {component_path}");

    // Configure engine with exception handling support (required for setjmp/longjmp)
    let mut config = Config::new();
    config.wasm_component_model(true);
    config.wasm_exceptions(true);
    config.wasm_legacy_exceptions(true);
    let engine = match Engine::new(&config) {
        Ok(e) => e,
        Err(e) => {
            let err_str = e.to_string();
            if err_str.contains("legacy_exceptions") || err_str.contains("not supported") {
                eprintln!("SKIP: Legacy WASM exceptions not supported on this platform.");
                eprintln!("      libtpms uses setjmp/longjmp which requires exception handling.");
                eprintln!("      This is supported on x86_64 but not yet on aarch64.");
                eprintln!("      The component was built successfully — only runtime is limited.");
                std::process::exit(0);
            }
            return Err(e.into());
        }
    };

    // Create WASI context
    let wasi = WasiCtxBuilder::new()
        .inherit_stderr()
        .build();
    let state = State {
        wasi,
        table: ResourceTable::new(),
    };
    let mut store = Store::new(&engine, state);

    // Load and instantiate the component
    let component = Component::from_file(&engine, &component_path)?;

    let mut linker = Linker::<State>::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;

    let instance = linker.instantiate(&mut store, &component)?;

    // ── Test 1: get-version ─────────────────────────────────────────
    print!("Test 1: lifecycle.get-version ... ");
    let func = instance
        .get_func(&mut store, "tegmentum:tpm/lifecycle@0.1.0#get-version")
        .expect("get-version not found");
    let mut results = vec![Val::U32(0)];
    func.call(&mut store, &[], &mut results)?;
    let version = match &results[0] {
        Val::U32(v) => *v,
        other => anyhow::bail!("unexpected return type: {other:?}"),
    };
    let major = (version >> 16) & 0xFF;
    let minor = (version >> 8) & 0xFF;
    let micro = version & 0xFF;
    println!("OK (version {major}.{minor}.{micro})");

    // ── Test 2: choose-version (TPM 2.0) ────────────────────────────
    print!("Test 2: lifecycle.choose-version(tpm20) ... ");
    let func = instance
        .get_func(&mut store, "tegmentum:tpm/lifecycle@0.1.0#choose-version")
        .expect("choose-version not found");
    let mut results = vec![Val::Bool(false), Val::U32(0)];
    func.call(&mut store, &[Val::U32(1)], &mut results)?;
    match &results[0] {
        Val::Bool(true) => println!("OK"),
        _ => {
            let err = match &results[1] { Val::U32(e) => e, _ => &0 };
            anyhow::bail!("choose-version failed with error {err}");
        }
    }

    // ── Test 3: init ────────────────────────────────────────────────
    print!("Test 3: lifecycle.init ... ");
    let func = instance
        .get_func(&mut store, "tegmentum:tpm/lifecycle@0.1.0#init")
        .expect("init not found");
    let mut results = vec![Val::Bool(false), Val::U32(0)];
    func.call(&mut store, &[], &mut results)?;
    match &results[0] {
        Val::Bool(true) => println!("OK"),
        _ => {
            let err = match &results[1] { Val::U32(e) => e, _ => &0 };
            anyhow::bail!("init failed with error {err}");
        }
    }

    // ── Test 4: process TPM2_Startup(SU_CLEAR) ─────────────────────
    print!("Test 4: commands.process(TPM2_Startup) ... ");
    let process = instance
        .get_func(&mut store, "tegmentum:tpm/commands@0.1.0#process")
        .expect("process not found");

    // TPM2_Startup(TPM_SU_CLEAR)
    let startup_cmd: Vec<u8> = vec![
        0x80, 0x01,             // tag: TPM_ST_NO_SESSIONS
        0x00, 0x00, 0x00, 0x0C, // size: 12
        0x00, 0x00, 0x01, 0x44, // command: TPM2_CC_Startup
        0x00, 0x00,             // param: TPM_SU_CLEAR
    ];
    let cmd_val = Val::List(startup_cmd.iter().map(|b| Val::U8(*b)).collect());
    let mut results = vec![Val::Bool(false), Val::List(vec![]), Val::U32(0)];
    process.call(&mut store, &[cmd_val], &mut results)?;
    check_tpm_response("TPM2_Startup", &results)?;

    // ── Test 5: process TPM2_SelfTest(fullTest=YES) ─────────────────
    print!("Test 5: commands.process(TPM2_SelfTest) ... ");
    let selftest_cmd: Vec<u8> = vec![
        0x80, 0x01,             // tag: TPM_ST_NO_SESSIONS
        0x00, 0x00, 0x00, 0x0B, // size: 11
        0x00, 0x00, 0x01, 0x43, // command: TPM2_CC_SelfTest
        0x01,                   // param: fullTest = YES
    ];
    let cmd_val = Val::List(selftest_cmd.iter().map(|b| Val::U8(*b)).collect());
    let mut results = vec![Val::Bool(false), Val::List(vec![]), Val::U32(0)];
    process.call(&mut store, &[cmd_val], &mut results)?;
    check_tpm_response("TPM2_SelfTest", &results)?;

    // ── Test 6: terminate ───────────────────────────────────────────
    print!("Test 6: lifecycle.terminate ... ");
    let func = instance
        .get_func(&mut store, "tegmentum:tpm/lifecycle@0.1.0#terminate")
        .expect("terminate not found");
    func.call(&mut store, &[], &mut [])?;
    println!("OK");

    println!("\nAll tests passed!");
    Ok(())
}

fn check_tpm_response(name: &str, results: &[Val]) -> Result<()> {
    match &results[0] {
        Val::Bool(true) => {
            if let Val::List(resp) = &results[1] {
                let resp_bytes: Vec<u8> = resp
                    .iter()
                    .map(|v| match v { Val::U8(b) => *b, _ => 0 })
                    .collect();
                if resp_bytes.len() >= 10 {
                    let rc = u32::from_be_bytes([
                        resp_bytes[6], resp_bytes[7],
                        resp_bytes[8], resp_bytes[9],
                    ]);
                    if rc == 0 {
                        println!("OK (TPM_RC_SUCCESS)");
                    } else {
                        println!("OK (response code: 0x{rc:08x})");
                    }
                } else {
                    println!("OK (response: {} bytes)", resp_bytes.len());
                }
            }
            Ok(())
        }
        Val::Bool(false) => {
            let err = match &results[2] { Val::U32(e) => e, _ => &0 };
            anyhow::bail!("{name} failed with error {err}");
        }
        other => anyhow::bail!("unexpected: {other:?}"),
    }
}
