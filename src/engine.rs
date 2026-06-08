/// Implementation of engine.wit
use crate::config::EngineConfig;
use std::sync::Arc;

pub struct Engine {
    pub(crate) inner: Arc<wasmtime::Engine>,
}

impl Engine {
    pub fn new() -> Self {
        Engine {
            inner: Arc::new(wasmtime::Engine::default()),
        }
    }

    pub fn from_config(config: EngineConfig) -> Self {
        Engine {
            inner: Arc::new(wasmtime::Engine::new(&config.into_inner()).unwrap()),
        }
    }

    pub fn increment_epoch(&self) {
        self.inner.increment_epoch();
    }

    pub fn inner(&self) -> &Arc<wasmtime::Engine> {
        &self.inner
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}
