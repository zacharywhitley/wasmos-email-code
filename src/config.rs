/// Implementation of config.wit
use crate::types::Error;

pub struct EngineConfig {
    inner: wasmtime::Config,
}

impl EngineConfig {
    pub fn new() -> Self {
        EngineConfig {
            inner: wasmtime::Config::new(),
        }
    }

    pub fn debug_info(&mut self, enable: bool) {
        self.inner.debug_info(enable);
    }

    pub fn parallel_compilation(&mut self, enable: bool) {
        self.inner.parallel_compilation(enable);
    }

    pub fn optimization_level(&mut self, level: &str) -> Result<(), Error> {
        match level {
            "none" => {
                self.inner.cranelift_opt_level(wasmtime::OptLevel::None);
                Ok(())
            }
            "speed" => {
                self.inner.cranelift_opt_level(wasmtime::OptLevel::Speed);
                Ok(())
            }
            "speed_and_size" => {
                self.inner.cranelift_opt_level(wasmtime::OptLevel::SpeedAndSize);
                Ok(())
            }
            _ => Err(Error {
                message: format!("Unknown optimization level: {}", level),
                trap_code: None,
            }),
        }
    }

    pub fn cranelift_flag_enable(&mut self, flag: &str) -> Result<(), Error> {
        self.inner.cranelift_flag_enable(flag)
            .map_err(|e| Error {
                message: e.to_string(),
                trap_code: None,
            })
    }

    pub fn cranelift_flag_set(&mut self, name: &str, value: &str) -> Result<(), Error> {
        self.inner.cranelift_flag_set(name, value)
            .map_err(|e| Error {
                message: e.to_string(),
                trap_code: None,
            })
    }

    pub fn wasm_reference_types(&mut self, enable: bool) {
        self.inner.wasm_reference_types(enable);
    }

    pub fn wasm_multi_value(&mut self, enable: bool) {
        self.inner.wasm_multi_value(enable);
    }

    pub fn wasm_bulk_memory(&mut self, enable: bool) {
        self.inner.wasm_bulk_memory(enable);
    }

    pub fn wasm_simd(&mut self, enable: bool) {
        self.inner.wasm_simd(enable);
    }

    pub fn wasm_multi_memory(&mut self, enable: bool) {
        self.inner.wasm_multi_memory(enable);
    }

    pub fn wasm_memory64(&mut self, enable: bool) {
        self.inner.wasm_memory64(enable);
    }

    pub fn wasm_threads(&mut self, enable: bool) {
        self.inner.wasm_threads(enable);
    }

    pub fn wasm_component_model(&mut self, enable: bool) {
        self.inner.wasm_component_model(enable);
    }

    pub fn max_wasm_stack(&mut self, size: u64) {
        self.inner.max_wasm_stack(size as usize);
    }

    pub fn async_support(&mut self, enable: bool) {
        self.inner.async_support(enable);
    }

    pub fn epoch_interruption(&mut self, enable: bool) {
        self.inner.epoch_interruption(enable);
    }

    pub fn static_memory_maximum_size(&mut self, size: u64) {
        self.inner.static_memory_maximum_size(size);
    }

    pub fn static_memory_forced(&mut self, enable: bool) {
        self.inner.static_memory_forced(enable);
    }

    pub fn static_memory_guard_size(&mut self, size: u64) {
        self.inner.static_memory_guard_size(size);
    }

    pub fn dynamic_memory_guard_size(&mut self, size: u64) {
        self.inner.dynamic_memory_guard_size(size);
    }

    pub fn pooling_allocation_strategy(&mut self, config: PoolingAllocationConfig) -> Result<(), Error> {
        let mut pooling_config = wasmtime::PoolingAllocationConfig::default();
        pooling_config.total_component_instances(config.max_instances);
        pooling_config.max_memories_per_component(config.max_memories_per_instance);
        pooling_config.max_tables_per_component(config.max_tables_per_instance);
        pooling_config.linear_memory_keep_resident(config.max_memory_size as usize);

        self.inner.allocation_strategy(wasmtime::InstanceAllocationStrategy::Pooling(pooling_config));
        Ok(())
    }

    pub fn memory_init_cow(&mut self, enable: bool) {
        self.inner.memory_init_cow(enable);
    }

    pub fn into_inner(self) -> wasmtime::Config {
        self.inner
    }
}

#[derive(Debug, Clone)]
pub struct PoolingAllocationConfig {
    pub max_instances: u32,
    pub max_memories_per_instance: u32,
    pub max_tables_per_instance: u32,
    pub max_memory_size: u64,
}
