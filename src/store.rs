/// Implementation of store.wit
use crate::engine::Engine;
use crate::types::Error;
use std::sync::{Arc, Mutex};

pub struct Store {
    pub(crate) inner: Arc<Mutex<wasmtime::Store<()>>>,
}

impl Store {
    pub fn new(engine: &Engine) -> Self {
        let store = wasmtime::Store::new(&engine.inner, ());
        Store {
            inner: Arc::new(Mutex::new(store)),
        }
    }

    pub fn set_fuel(&self, fuel: u64) -> Result<(), Error> {
        self.inner.lock().unwrap()
            .set_fuel(fuel)
            .map_err(|e| Error {
                message: e.to_string(),
                trap_code: None,
            })
    }

    pub fn get_fuel(&self) -> Result<u64, Error> {
        self.inner.lock().unwrap()
            .get_fuel()
            .map_err(|e| Error {
                message: e.to_string(),
                trap_code: None,
            })
    }

    pub fn consume_fuel(&self, amount: u64) -> Result<u64, Error> {
        self.inner.lock().unwrap()
            .consume_fuel(amount)
            .map_err(|e| Error {
                message: e.to_string(),
                trap_code: None,
            })
    }

    pub fn set_epoch_deadline(&self, ticks: u64) {
        self.inner.lock().unwrap()
            .set_epoch_deadline(ticks);
    }

    pub fn add_fuel(&self, fuel: u64) -> Result<(), Error> {
        self.inner.lock().unwrap()
            .add_fuel(fuel)
            .map_err(|e| Error {
                message: e.to_string(),
                trap_code: None,
            })
    }

    pub fn limiter(&self, _limits: StoreLimits) {
        // Store limits would be set via StoreLimitsAsync trait
        // This is a simplified implementation
    }
}

#[derive(Debug, Clone)]
pub struct StoreLimits {
    pub max_memory_size: Option<u64>,
    pub max_table_elements: Option<u32>,
    pub max_instances: Option<u32>,
    pub max_tables: Option<u32>,
    pub max_memories: Option<u32>,
}
