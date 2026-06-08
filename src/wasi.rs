/// Implementation of wasi.wit
use crate::store::Store;
use crate::linker::Linker;
use crate::types::Error;

pub struct WasiCtx {
    builder: wasmtime_wasi::WasiCtxBuilder,
}

impl WasiCtx {
    pub fn new() -> Self {
        WasiCtx {
            builder: wasmtime_wasi::WasiCtxBuilder::new(),
        }
    }

    pub fn inherit_stdin(&mut self) {
        self.builder.inherit_stdin();
    }

    pub fn inherit_stdout(&mut self) {
        self.builder.inherit_stdout();
    }

    pub fn inherit_stderr(&mut self) {
        self.builder.inherit_stderr();
    }

    pub fn inherit_stdio(&mut self) {
        self.builder.inherit_stdio();
    }

    pub fn arg(&mut self, arg: &str) {
        self.builder.arg(arg);
    }

    pub fn args(&mut self, args: &[String]) {
        self.builder.args(args);
    }

    pub fn env(&mut self, key: &str, value: &str) {
        self.builder.env(key, value);
    }

    pub fn envs(&mut self, vars: &[(String, String)]) {
        self.builder.envs(vars);
    }

    pub fn inherit_env(&mut self) {
        self.builder.inherit_env();
    }

    pub fn preopened_dir(&mut self, path: &str, guest_path: &str) -> Result<(), Error> {
        self.builder
            .preopened_dir(
                wasmtime_wasi::Dir::open_ambient_dir(path, wasmtime_wasi::ambient_authority())
                    .map_err(|e| Error {
                        message: e.to_string(),
                        trap_code: None,
                    })?,
                guest_path,
            )
            .map_err(|e| Error {
                message: e.to_string(),
                trap_code: None,
            })
    }

    pub fn build(self) -> WasiContext {
        WasiContext {
            inner: self.builder.build(),
        }
    }
}

pub struct WasiContext {
    inner: wasmtime_wasi::WasiCtx,
}

pub fn add_to_linker(_linker: &Linker, _get_ctx: u32) -> Result<(), Error> {
    // This would add WASI functions to the linker
    // Simplified stub
    Ok(())
}
