//! Wasmtime host for the §18 hand-landmark composed ML nodes.
//!
//! Two structural siblings of
//! `text-generation-runner::host::ComposedGuestHost` — same
//! shared-Engine + shared-Component + fresh-Store-per-call
//! discipline; the only material difference is the linker
//! surface (wasi:nn primitives via `wasi-nn-native-host`
//! instead of wasi:http, and no env-var pinning).
//!
//! ## Composed guests
//!
//! * [`PalmDetectComposedHost`] hosts
//!   `dist/hand-landmark-palm-detect-litert-native-composed.wasm`
//!   (palm-detect-component + wasi-nn-litert-component).
//! * [`LandmarksModelComposedHost`] hosts
//!   `dist/hand-landmark-landmarks-model-litert-native-composed.wasm`.
//!
//! Both composed guests import `host:litert-runtime@0.1.0`
//! and `wasi:filesystem/*`; the shared linker wires
//! `wasi-nn-native-host::add_all_wasi_nn_primitives` for the
//! LiteRT satisfier and preopens the caller-provided model
//! directory at the root so the components find their
//! TFLite files at the fixed names (`palm-detect.tflite` /
//! `landmarks-model.tflite`) they read.
//!
//! ## API contract
//!
//! ```ignore
//! use cognition_hand_landmark_runner::{
//!     PalmDetectComposedHost, LandmarksModelComposedHost,
//! };
//! use cognition_vision::Image;
//!
//! let bytes = std::fs::read("dist/hand-landmark-palm-detect-litert-native-composed.wasm")?;
//! let host = PalmDetectComposedHost::new(
//!     &bytes,
//!     std::path::PathBuf::from("cognition-models/hand-landmark"),
//! )?;
//! let detections = host.detect(&image).await?;
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use cognition_vision::{
    BoundingBox, Detection, DetectionList, Image, Landmark, LandmarkList, PixelFormat,
};
use wasi_nn_native_host::{add_all_wasi_nn_primitives, build_host_state_default, HostState};
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{FsPerms, WasiCtxBuilder};

mod bindings_palm {
    // Session-2 LiteRT slice (2026-10-11): `litert-runtime-native`
    // migrated off `wasmtime::component::bindgen!`; the imported
    // `host:litert-runtime/runtime@0.1.0` is now served through the
    // sync-bridge escape hatch from `add_all_wasi_nn_primitives`.
    // Bindgen regenerates its own typed interface locally — the
    // generated types go unused but the macro still needs to emit
    // trait skeletons for the composed world shape.
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "palm-detect-composed",
        imports: { default: trappable },
        exports: { default: async },
    });
}

mod bindings_landmarks {
    // See `bindings_palm` above for the Session-2 note on dropping
    // the `with:` substitution.
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "landmarks-model-composed",
        imports: { default: trappable },
        exports: { default: async },
    });
}

use bindings_palm::PalmDetectComposed;
use bindings_landmarks::LandmarksModelComposed;

/// Bindgen namespace re-exports.  Callers who want to
/// bypass the `cognition_vision::Image` → bindgen `Image`
/// hop can `use` these directly.
pub mod palm_detect_export {
    pub use crate::bindings_palm::exports::tegmentum::cognition_vision::detect::*;
}
pub mod landmarks_export {
    pub use crate::bindings_landmarks::exports::tegmentum::cognition_vision::landmarks::*;
}
mod palm_types {
    pub use crate::bindings_palm::tegmentum::cognition_vision::types::*;
}
mod landmarks_types {
    pub use crate::bindings_landmarks::tegmentum::cognition_vision::types::*;
}

/// Shared setup — build a wasmtime Engine + compile the
/// composed component + resolve the shared Linker.  Used by
/// both `PalmDetectComposedHost::new` and
/// `LandmarksModelComposedHost::new`.
fn prepare_common(composed_wasm: &[u8]) -> Result<(Engine, Component, Linker<HostState>)> {
    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config).map_err(|e| anyhow::anyhow!("wasmtime engine: {e}"))?;

    let component = Component::from_binary(&engine, composed_wasm)
        .map_err(|e| anyhow::anyhow!("Component::from_binary: {e}"))?;

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_async::<HostState>(&mut linker)
        .map_err(|e| anyhow::anyhow!("wasmtime_wasi::p2::add_to_linker_async: {e}"))?;
    // Slice 2B signature change — `add_all_wasi_nn_primitives` now
    // takes `(engine, component, linker)` so it can bridge the
    // ADR-0029 `OpenVinoRuntimeHost` abstraction handler onto the
    // raw wasmtime linker. See the plan doc for the bridge pattern
    // rationale.
    add_all_wasi_nn_primitives(&engine, &component, &mut linker)?;

    Ok((engine, component, linker))
}

fn build_wasi_ctx(model_dir: &Path) -> Result<wasmtime_wasi::WasiCtx> {
    let mut builder = WasiCtxBuilder::new();
    builder.inherit_stdio().inherit_env();
    builder
        .preopened_dir(model_dir, "/", FsPerms::ReadOnly)
        .map_err(|e| {
            anyhow::anyhow!("preopen model dir {}: {e}", model_dir.display())
        })?;
    Ok(builder.build())
}

fn image_to_bindgen_palm(image: &Image) -> palm_types::Image {
    palm_types::Image {
        width: image.width,
        height: image.height,
        format: match image.format {
            PixelFormat::Rgb8 => palm_types::PixelFormat::Rgb8,
            PixelFormat::Rgba8 => palm_types::PixelFormat::Rgba8,
            PixelFormat::Gray8 => palm_types::PixelFormat::Gray8,
            _ => palm_types::PixelFormat::Rgb8,
        },
        data: image.data.clone(),
    }
}

fn image_to_bindgen_landmarks(image: &Image) -> landmarks_types::Image {
    landmarks_types::Image {
        width: image.width,
        height: image.height,
        format: match image.format {
            PixelFormat::Rgb8 => landmarks_types::PixelFormat::Rgb8,
            PixelFormat::Rgba8 => landmarks_types::PixelFormat::Rgba8,
            PixelFormat::Gray8 => landmarks_types::PixelFormat::Gray8,
            _ => landmarks_types::PixelFormat::Rgb8,
        },
        data: image.data.clone(),
    }
}

fn detection_list_from_bindgen(dl: palm_types::DetectionList) -> DetectionList {
    DetectionList {
        detections: dl
            .detections
            .into_iter()
            .map(|d| Detection {
                bbox: BoundingBox {
                    x: d.bbox.x,
                    y: d.bbox.y,
                    width: d.bbox.width,
                    height: d.bbox.height,
                    confidence: d.bbox.confidence,
                },
                class_id: d.class_id,
                label: d.label,
                score: d.score,
            })
            .collect(),
    }
}

fn landmark_list_from_bindgen(ll: landmarks_types::LandmarkList) -> LandmarkList {
    LandmarkList {
        landmarks: ll
            .landmarks
            .into_iter()
            .map(|l| Landmark {
                x: l.x,
                y: l.y,
                z: l.z,
                visibility: l.visibility,
            })
            .collect(),
    }
}

/// Wasmtime host for the composed `palm-detect` §18 node.
/// Cheap to clone; internal state is behind `Arc`.
#[derive(Clone)]
pub struct PalmDetectComposedHost {
    inner: Arc<PalmDetectInner>,
}

impl std::fmt::Debug for PalmDetectComposedHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PalmDetectComposedHost")
            .field("model_dir", &self.inner.model_dir)
            .finish_non_exhaustive()
    }
}

struct PalmDetectInner {
    engine: Engine,
    component: Component,
    linker: Linker<HostState>,
    model_dir: PathBuf,
}

impl PalmDetectComposedHost {
    pub fn new(composed_wasm: &[u8], model_dir: PathBuf) -> Result<Self> {
        let (engine, component, linker) = prepare_common(composed_wasm)?;
        Ok(Self {
            inner: Arc::new(PalmDetectInner {
                engine,
                component,
                linker,
                model_dir,
            }),
        })
    }

    /// Run the composed guest's `detect` export against
    /// `image`.  Loads `palm-detect.tflite` from the preopened
    /// model directory on first call (guest-side cache).
    pub async fn detect(&self, image: &Image) -> Result<DetectionList> {
        let wasi_ctx = build_wasi_ctx(&self.inner.model_dir)?;
        let state = build_host_state_default(wasi_ctx);
        let mut store = Store::new(&self.inner.engine, state);

        let instance = PalmDetectComposed::instantiate_async(
            &mut store,
            &self.inner.component,
            &self.inner.linker,
        )
        .await
        .map_err(|e| anyhow::anyhow!("instantiate palm-detect composed guest: {e}"))?;

        let bindgen_image = image_to_bindgen_palm(image);
        let dl = instance
            .tegmentum_cognition_vision_detect()
            .call_detect(&mut store, &bindgen_image)
            .await
            .map_err(|e| anyhow::anyhow!("call palm-detect.detect: {e}"))?;

        Ok(detection_list_from_bindgen(dl))
    }
}

/// Wasmtime host for the composed `landmarks-model` §18 node.
/// Cheap to clone; internal state is behind `Arc`.
#[derive(Clone)]
pub struct LandmarksModelComposedHost {
    inner: Arc<LandmarksModelInner>,
}

impl std::fmt::Debug for LandmarksModelComposedHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LandmarksModelComposedHost")
            .field("model_dir", &self.inner.model_dir)
            .finish_non_exhaustive()
    }
}

struct LandmarksModelInner {
    engine: Engine,
    component: Component,
    linker: Linker<HostState>,
    model_dir: PathBuf,
}

impl LandmarksModelComposedHost {
    pub fn new(composed_wasm: &[u8], model_dir: PathBuf) -> Result<Self> {
        let (engine, component, linker) = prepare_common(composed_wasm)?;
        Ok(Self {
            inner: Arc::new(LandmarksModelInner {
                engine,
                component,
                linker,
                model_dir,
            }),
        })
    }

    /// Run the composed guest's `landmarks` export against
    /// `image` (typically already RoI-cropped to
    /// 224x224 / normalized).
    pub async fn landmarks(&self, image: &Image) -> Result<LandmarkList> {
        let wasi_ctx = build_wasi_ctx(&self.inner.model_dir)?;
        let state = build_host_state_default(wasi_ctx);
        let mut store = Store::new(&self.inner.engine, state);

        let instance = LandmarksModelComposed::instantiate_async(
            &mut store,
            &self.inner.component,
            &self.inner.linker,
        )
        .await
        .map_err(|e| anyhow::anyhow!("instantiate landmarks-model composed guest: {e}"))?;

        let bindgen_image = image_to_bindgen_landmarks(image);
        let ll = instance
            .tegmentum_cognition_vision_landmarks()
            .call_landmarks(&mut store, &bindgen_image)
            .await
            .map_err(|e| anyhow::anyhow!("call landmarks.landmarks: {e}"))?;

        Ok(landmark_list_from_bindgen(ll))
    }
}
