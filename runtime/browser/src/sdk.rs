//! wasm-bindgen bindings to `@tegmentum/wasmos-browser`'s
//! driver surface. Session 3 lands the real bodies — this
//! module is a compilation-only stub for the Session 1
//! skeleton so the `browser-sdk` feature-on wasm32 build
//! carries the type surface downstream integration will use.

#![allow(missing_docs)] // wasm-bindgen extern blocks don't accept rustdoc

use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "@tegmentum/wasmos-browser")]
extern "C" {
    /// The `driver` object `bootRuntimeGuest` returns.
    /// Session 3 adds the real method bindings (parseComponent,
    /// registerHostProvider, instantiateWithImports, callExport).
    #[wasm_bindgen(js_name = "Driver")]
    pub type JsDriver;
}

impl std::fmt::Debug for JsDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsDriver").finish_non_exhaustive()
    }
}

impl JsDriver {
    /// Skeleton constructor — returns a placeholder that Session
    /// 3 replaces with a real `bootRuntimeGuest`-produced driver.
    /// The skeleton value is never actually reached because the
    /// Runtime trait's gated methods return CapabilityUnavailable
    /// before touching the driver.
    pub(crate) fn skeleton() -> Self {
        // wasm-bindgen extern types can be constructed from
        // JsValue::UNDEFINED for placeholder use; Session 3
        // rewires to `bootRuntimeGuest(...)`.
        JsValue::UNDEFINED.unchecked_into::<JsDriver>()
    }
}
