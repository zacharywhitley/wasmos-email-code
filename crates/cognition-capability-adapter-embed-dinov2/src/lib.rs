//! First image-modality implementer of
//! [`Cognition::embed`](cognition_capability_api::Cognition::embed).
//!
//! Sibling of `cognition-capability-adapter-embed-composed` (text
//! lane, spec §9).  Where the text lane covers
//! `EmbedRequest { input: Value::Text, .. }`, this lane covers
//! `EmbedRequest { input: Value::Image | Value::Tensor, .. }` and
//! stamps the returned CLS-token feature vector with a DINOv2
//! [`EmbeddingSpace`].
//!
//! # Trait shape
//!
//! No trait / WIT extension required.  `EmbedRequest.input` is a
//! [`Value`] enum whose `Image` / `Tensor` arms have always been
//! part of the shipped capability-API; the previously-shipped
//! text embed adapter simply chose to reject them.  This crate
//! is the first in-tree consumer to route image input through
//! `Cognition::embed` end to end.
//!
//! # Shape
//!
//! ```no_run
//! use std::path::PathBuf;
//! use cognition_capability_adapter_embed_dinov2::{
//!     Dinov2EmbedAdapter, dinov2_small_space,
//! };
//! use cognition_capability_api::{prelude::*, value::{Buffer, ColorSpace, PixelFormat, Image}};
//!
//! # #[cfg(feature = "dinov2-stub")]
//! # fn _example() -> Result<(), CapabilityError> {
//! let adapter = Dinov2EmbedAdapter::new(
//!     Box::new(cognition_capability_adapter_embed_dinov2::StubBackend::zeros(384)),
//!     dinov2_small_space("sha256:…".into()),
//! );
//! let img = Image {
//!     data: Buffer::from_vec(vec![0u8; 224 * 224 * 3]),
//!     format: PixelFormat::Rgb8,
//!     width: 224,
//!     height: 224,
//!     channels: 3,
//!     color_space: ColorSpace::SRgb,
//! };
//! let out = adapter.embed(EmbedRequest {
//!     input: Value::Image(img),
//!     model: None,
//!     options: InvocationOptions::default(),
//!     space: None,
//! })?;
//! assert_eq!(out.vector.shape, vec![384]);
//! # Ok(()) }
//! ```
//!
//! # Invariants enforced
//!
//! * Non-`Value::Image` / non-`Value::Tensor` input →
//!   [`CapabilityError::InputMismatch`].
//! * `Value::Image` with a pixel format the adapter can't hand to
//!   the backend (currently supported: `Rgb8`, `Rgba8`, `Gray8`)
//!   → [`CapabilityError::InputMismatch`].
//! * `Value::Image` whose declared `width * height * bpp` doesn't
//!   match its data length → [`CapabilityError::InputMismatch`].
//! * `Value::Tensor` with non-`f32` dtype or with a shape whose
//!   trailing dims aren't `(3, H, W)` or `(H, W, 3)` →
//!   [`CapabilityError::InputMismatch`].
//! * `EmbedRequest.space` set but incompatible with the adapter's
//!   declared space → [`CapabilityError::Invariant`] (spec §9).
//! * Backend returns a vector whose length doesn't match the
//!   declared `dimension` → [`CapabilityError::Invariant`] — the
//!   [`EmbeddingSpace`] is load-bearing and we refuse to stamp a
//!   mismatched space onto a returned vector.
//!
//! # Options parameters read
//!
//! * `"target-dimension"` — u32, truncation dim for downstream
//!   matryoshka-style consumers.  Default: full-width vector.
//!
//! DINOv2 does not carry the query/document task distinction the
//! text-embedding heads do, so [`EmbedRequest.options`] currently
//! ignores `"task"`.  Callers who need it can extend the backend
//! trait; the adapter shell will happily forward.
//!
//! # Bundle discovery
//!
//! The real ONNX-Runtime backend (follow-up work) reads the model
//! bundle path from the `DINOV2_BUNDLE_DIR` environment variable —
//! same convention `wasi-nn-embed-smoke` uses for its embed
//! smokes.  The reference bundles live at:
//!
//! * `Xenova/dinov2-small`  — 384-dim CLS features
//! * `Xenova/dinov2-base`   — 768-dim CLS features
//! * `Xenova/dinov2-large`  — 1024-dim CLS features
//!
//! (`facebook/dinov2-*` upstream + Xenova's HF ONNX exports.)

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use cognition_capability_api::{
    request::EmbedRequest,
    result::{Embedding, EmbeddingSpace, Normalization},
    value::{Buffer, Image, PixelFormat, Tensor, Value},
    CapabilityError, Cognition, Result,
};

// ── Public constants ────────────────────────────────────────────

/// Declared feature dimension of `facebook/dinov2-small`.
pub const DINOV2_SMALL_DIM: u32 = 384;
/// Declared feature dimension of `facebook/dinov2-base`.
pub const DINOV2_BASE_DIM: u32 = 768;
/// Declared feature dimension of `facebook/dinov2-large`.
pub const DINOV2_LARGE_DIM: u32 = 1024;

/// TRI (registry) for the reference small bundle.
pub const DINOV2_SMALL_MODEL: &str = "teg:model/facebook/dinov2-small";
/// TRI (registry) for the reference base bundle.
pub const DINOV2_BASE_MODEL: &str = "teg:model/facebook/dinov2-base";
/// TRI (registry) for the reference large bundle.
pub const DINOV2_LARGE_MODEL: &str = "teg:model/facebook/dinov2-large";

/// Convenience constructor — the [`EmbeddingSpace`] stamped onto
/// every DINOv2-small [`Embedding`] this adapter emits.
pub fn dinov2_small_space(revision: String) -> EmbeddingSpace {
    EmbeddingSpace {
        model: DINOV2_SMALL_MODEL.into(),
        revision,
        dimension: DINOV2_SMALL_DIM,
        // DINOv2 CLS features are not L2-normalized upstream; the
        // adapter surfaces the raw feature vector.  Consumers who
        // want cosine similarity normalise downstream.
        normalization: Normalization::None,
    }
}

/// Convenience constructor for the DINOv2-base space.
pub fn dinov2_base_space(revision: String) -> EmbeddingSpace {
    EmbeddingSpace {
        model: DINOV2_BASE_MODEL.into(),
        revision,
        dimension: DINOV2_BASE_DIM,
        normalization: Normalization::None,
    }
}

/// Convenience constructor for the DINOv2-large space.
pub fn dinov2_large_space(revision: String) -> EmbeddingSpace {
    EmbeddingSpace {
        model: DINOV2_LARGE_MODEL.into(),
        revision,
        dimension: DINOV2_LARGE_DIM,
        normalization: Normalization::None,
    }
}

// ── Backend surface ────────────────────────────────────────────

/// Zero-copy view of the caller-supplied image bytes handed to an
/// [`ImageEmbedBackend`].  The adapter owns the underlying storage;
/// the backend borrows for the duration of one `run` call.
///
/// When the incoming `Value` was a pre-decoded `Tensor(f32)` the
/// adapter still wraps it as a [`BackendImage`] — pixel bytes are
/// the flat little-endian encoding of the `f32` payload and
/// [`format`](BackendImage::format) is `PixelFormat::Rgb32F` or
/// `PixelFormat::Gray32F` accordingly.  Backends free to
/// bytemuck::cast the borrow.
#[derive(Debug, Clone, Copy)]
pub struct BackendImage<'a> {
    /// Raw pixel bytes, row-major, no padding.
    pub data: &'a [u8],
    /// Pixel layout of `data`.
    pub format: PixelFormat,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
}

/// The concrete image-embedding substrate behind
/// [`Dinov2EmbedAdapter`].  Extracted as a trait so unit tests can
/// drive the adapter's type-marshalling + coordinate-space +
/// parameter-parsing paths without producing an ONNX runtime + model
/// bundle on disk.
///
/// A backend that dispatches through `cognition-ort-inference-engine`
/// against a `DINOV2_BUNDLE_DIR` bundle is scoped as follow-up work
/// (a `Dinov2OrtBackend` type behind a `ort-native` feature).  The
/// adapter shell + trait ship first because they exercise the
/// only capability-API surface downstream consumers depend on.
pub trait ImageEmbedBackend: Send + Sync {
    /// Run the embedding.  Returns the raw f32 vector — the adapter
    /// wraps this in an [`Embedding`] with the declared
    /// [`EmbeddingSpace`].
    fn run(
        &self,
        image: BackendImage<'_>,
        target_dim: Option<u32>,
    ) -> core::result::Result<Vec<f32>, String>;
}

// ── Adapter ─────────────────────────────────────────────────────

/// Adapter that implements [`Cognition::embed`] against a
/// pluggable [`ImageEmbedBackend`] producing a DINOv2 feature
/// vector.
pub struct Dinov2EmbedAdapter {
    backend: Box<dyn ImageEmbedBackend>,
    space: EmbeddingSpace,
}

impl Dinov2EmbedAdapter {
    /// Construct the adapter from a caller-supplied backend + the
    /// [`EmbeddingSpace`] this adapter emits into.
    pub fn new(backend: Box<dyn ImageEmbedBackend>, space: EmbeddingSpace) -> Self {
        Self { backend, space }
    }

    /// The [`EmbeddingSpace`] this adapter stamps onto every
    /// returned [`Embedding`].
    pub fn space(&self) -> &EmbeddingSpace {
        &self.space
    }
}

impl Cognition for Dinov2EmbedAdapter {
    fn embed(&self, req: EmbedRequest) -> Result<Embedding> {
        if let Some(requested) = &req.space {
            if !requested.is_compatible(&self.space) {
                return Err(CapabilityError::Invariant(format!(
                    "requested EmbeddingSpace {{ model: {:?}, revision: {:?}, dim: {}, norm: {:?} }} \
                     incompatible with adapter's declared space {{ model: {:?}, revision: {:?}, \
                     dim: {}, norm: {:?} }}",
                    requested.model,
                    requested.revision,
                    requested.dimension,
                    requested.normalization,
                    self.space.model,
                    self.space.revision,
                    self.space.dimension,
                    self.space.normalization,
                )));
            }
        }

        let target_dim = parse_target_dim_param(&req.options.parameters)?;

        // Route Value::Image and Value::Tensor into a single
        // BackendImage view.  Anything else is a modality mismatch.
        let owned = OwnedBackendImage::from_value(req.input)?;
        let vector = self
            .backend
            .run(owned.view(), target_dim)
            .map_err(CapabilityError::Runtime)?;

        let declared_dim = target_dim.unwrap_or(self.space.dimension);
        if vector.len() as u32 != declared_dim {
            return Err(CapabilityError::Invariant(format!(
                "backend returned {} floats, expected {} \
                 (space.dimension={}, target-dim={:?}) — refusing to stamp mismatched space",
                vector.len(),
                declared_dim,
                self.space.dimension,
                target_dim
            )));
        }

        let mut bytes = Vec::with_capacity(vector.len() * 4);
        for f in &vector {
            bytes.extend_from_slice(&f.to_le_bytes());
        }

        Ok(Embedding {
            vector: Tensor {
                data: Buffer::from_vec(bytes),
                dtype: "f32".into(),
                shape: vec![vector.len() as u64],
            },
            space: self.space.clone(),
        })
    }
}

// ── Input marshalling ───────────────────────────────────────────

/// Owned intermediate that keeps the caller-supplied pixel bytes
/// alive for the duration of one backend call.  When the caller
/// hands a `Value::Image` the adapter borrows straight from the
/// `Buffer::Bytes`; when the caller hands a `Value::Tensor(f32)`
/// the adapter re-labels the tensor's byte payload as a synthetic
/// `Rgb32F` / `Gray32F` image and borrows from that.
enum OwnedBackendImage {
    /// Image whose `data.as_bytes()` we borrow directly.  The
    /// `Image` value lives here for the duration of the run.
    Image(Image),
    /// Tensor whose byte payload we reinterpret.  Layout metadata
    /// is precomputed from the tensor's shape.
    Tensor {
        data: Vec<u8>,
        format: PixelFormat,
        width: u32,
        height: u32,
    },
}

impl OwnedBackendImage {
    fn from_value(v: Value) -> Result<Self> {
        match v {
            Value::Image(img) => {
                require_encodable_pixel_format(img.format)?;
                require_matching_buffer_size(&img)?;
                // Verify the buffer resolves to host bytes.  We
                // don't strictly need to hold the bytes ourselves
                // — `Buffer::Bytes` is `Bytes`-backed and cheap to
                // re-borrow — but we do reject `Buffer::External`
                // up front because the adapter can't resolve it.
                if img.data.as_bytes().is_none() {
                    return Err(CapabilityError::InputMismatch(
                        "embed(dinov2) requires host-buffer Value::Image data; \
                         Buffer::External is not resolvable from the adapter"
                            .into(),
                    ));
                }
                Ok(OwnedBackendImage::Image(img))
            }
            Value::Tensor(t) => image_view_from_tensor(t),
            other => Err(CapabilityError::InputMismatch(format!(
                "embed(dinov2) requires Value::Image or Value::Tensor; got {:?}",
                other.modality()
            ))),
        }
    }

    fn view(&self) -> BackendImage<'_> {
        match self {
            OwnedBackendImage::Image(img) => BackendImage {
                data: img
                    .data
                    .as_bytes()
                    .expect("checked in from_value"),
                format: img.format,
                width: img.width,
                height: img.height,
            },
            OwnedBackendImage::Tensor {
                data,
                format,
                width,
                height,
            } => BackendImage {
                data,
                format: *format,
                width: *width,
                height: *height,
            },
        }
    }
}

/// Interpret a raw `Value::Tensor` as a pixel view.
///
/// Supported layouts (all f32):
///   * `[3, H, W]`  — CHW, adapter feeds as `Rgb32F` (H, W)
///   * `[1, 3, H, W]` — NCHW with N=1
///   * `[H, W, 3]`  — HWC, adapter feeds as `Rgb32F` (H, W)
///   * `[1, H, W]` / `[H, W]` — grayscale, `Gray32F`
fn image_view_from_tensor(t: Tensor) -> Result<OwnedBackendImage> {
    if t.dtype != "f32" {
        return Err(CapabilityError::InputMismatch(format!(
            "embed(dinov2): tensor dtype must be f32; got {:?}",
            t.dtype
        )));
    }
    let shape = &t.shape;
    let (format, width, height) = match shape.as_slice() {
        [3, h, w] => (PixelFormat::Rgb32F, *w as u32, *h as u32),
        [1, 3, h, w] => (PixelFormat::Rgb32F, *w as u32, *h as u32),
        [h, w, 3] => (PixelFormat::Rgb32F, *w as u32, *h as u32),
        [1, h, w] | [h, w] => (PixelFormat::Gray32F, *w as u32, *h as u32),
        other => {
            return Err(CapabilityError::InputMismatch(format!(
                "embed(dinov2): tensor shape {other:?} not one of \
                 [3,H,W] / [1,3,H,W] / [H,W,3] / [1,H,W] / [H,W]"
            )));
        }
    };
    let bytes = t.data.as_bytes().ok_or_else(|| {
        CapabilityError::InputMismatch(
            "embed(dinov2) requires host-buffer Value::Tensor data; \
             Buffer::External is not resolvable from the adapter"
                .into(),
        )
    })?;
    let bpp = match format {
        PixelFormat::Rgb32F => 12,
        PixelFormat::Gray32F => 4,
        _ => unreachable!(),
    };
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(bpp))
        .ok_or_else(|| {
            CapabilityError::InputMismatch(format!(
                "embed(dinov2): tensor dims {width} x {height} overflow usize"
            ))
        })?;
    if bytes.len() != expected {
        return Err(CapabilityError::InputMismatch(format!(
            "embed(dinov2): tensor byte length {} does not match \
             declared shape {shape:?} (expected {expected} bytes)",
            bytes.len(),
        )));
    }
    Ok(OwnedBackendImage::Tensor {
        data: bytes.to_vec(),
        format,
        width,
        height,
    })
}

fn require_encodable_pixel_format(fmt: PixelFormat) -> Result<()> {
    match fmt {
        PixelFormat::Rgb8 | PixelFormat::Rgba8 | PixelFormat::Gray8 => Ok(()),
        other => Err(CapabilityError::InputMismatch(format!(
            "embed(dinov2): pixel format {other:?} is not supported by this adapter; \
             supported: rgb8, rgba8, gray8 (for pre-decoded float pixels pass Value::Tensor)"
        ))),
    }
}

fn require_matching_buffer_size(image: &Image) -> Result<()> {
    let bpp = match image.format {
        PixelFormat::Rgb8 => 3,
        PixelFormat::Rgba8 => 4,
        PixelFormat::Gray8 => 1,
        _ => return Ok(()), // rejected earlier
    };
    let expected = (image.width as usize)
        .checked_mul(image.height as usize)
        .and_then(|n| n.checked_mul(bpp))
        .ok_or_else(|| {
            CapabilityError::InputMismatch(format!(
                "embed(dinov2): image dims {} x {} overflow usize",
                image.width, image.height
            ))
        })?;
    match image.data.len() {
        Some(actual) if actual == expected => Ok(()),
        Some(actual) => Err(CapabilityError::InputMismatch(format!(
            "embed(dinov2): image data length {actual} does not match \
             width * height * bpp = {} * {} * {} = {expected}",
            image.width, image.height, bpp,
        ))),
        None => Err(CapabilityError::InputMismatch(
            "embed(dinov2): image data is External; cannot verify length".into(),
        )),
    }
}

fn parse_target_dim_param(
    params: &serde_json::Map<String, serde_json::Value>,
) -> Result<Option<u32>> {
    cognition_capability_adapter_core::parse_optional_u32(params, "target-dimension")
}

// ── Stub backend for tests + downstream integration harnesses ──

/// Deterministic in-process backend that returns a caller-supplied
/// vector for every `run` call.  Ships in the public API so
/// downstream integration crates can wire the adapter against a
/// synthetic backend without pulling ORT + a bundle on disk.
pub struct StubBackend {
    vector: Vec<f32>,
}

impl StubBackend {
    /// Backend that returns a zero-filled vector of length `dim`.
    pub fn zeros(dim: usize) -> Self {
        Self {
            vector: vec![0.0; dim],
        }
    }

    /// Backend that returns the caller-supplied vector verbatim.
    pub fn fixed(vector: Vec<f32>) -> Self {
        Self { vector }
    }
}

impl ImageEmbedBackend for StubBackend {
    fn run(
        &self,
        _image: BackendImage<'_>,
        _target_dim: Option<u32>,
    ) -> core::result::Result<Vec<f32>, String> {
        Ok(self.vector.clone())
    }
}

// ── Native ORT backend (feature-gated) ─────────────────────────

/// Native ONNX Runtime backend for DINOv2 image embeddings.
///
/// Feature-gated behind `--features ort-native` so the default
/// `cargo check` on this crate stays lean (adapter shell +
/// [`StubBackend`] only).  Turn it on to pull the ORT dylib in
/// and get a real image → CLS-embedding path.
///
/// # Model shape
///
/// The reference bundles are the Xenova / facebook DINOv2 ONNX
/// exports.  All three variants expose the same graph:
///
/// * input  `pixel_values` — `[1, 3, 224, 224] f32`, RGB, CHW,
///   ImageNet-normalized (`mean=[0.485, 0.456, 0.406]`,
///   `std=[0.229, 0.224, 0.225]`, values in `[0, 1]`).
/// * outputs — `last_hidden_state: [1, num_tokens, dim] f32` on
///   the Xenova exports; some upstream exports also carry a
///   `pooler_output: [1, dim] f32`.  The backend prefers
///   `pooler_output` when present, otherwise pulls the CLS slice
///   (`last_hidden_state[:, 0, :]`) — that's the canonical DINOv2
///   feature vector.
///
/// # Convenience
///
/// The paired constructor [`Dinov2EmbedAdapter::ort_native`]
/// stamps the corresponding [`EmbeddingSpace`] onto every
/// returned [`Embedding`]:
///
/// * `dim = 384`  → [`dinov2_small_space`]
/// * `dim = 768`  → [`dinov2_base_space`]
/// * `dim = 1024` → [`dinov2_large_space`]
#[cfg(feature = "ort-native")]
pub mod ort_native {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use ort::session::{Session, SessionInputValue};
    use ort::value::{DynValue, Tensor as OrtTensor};

    use super::{BackendImage, ImageEmbedBackend};
    use cognition_capability_api::value::PixelFormat;

    /// Fixed model input side length — every DINOv2 variant is
    /// exported at 224 × 224.
    pub const DINOV2_INPUT_SIDE: u32 = 224;

    /// Canonical ImageNet normalisation constants (shared with
    /// `depth-estimate-component` + `wasi-nn-image-classify-smoke`).
    const IMAGENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
    const IMAGENET_STD: [f32; 3] = [0.229, 0.224, 0.225];

    /// Native ONNX Runtime implementer of
    /// [`ImageEmbedBackend`](super::ImageEmbedBackend).
    ///
    /// Session state is Mutex-wrapped because `ort::Session::run`
    /// takes `&mut Session` in the 2.0-rc.10 line — same pattern
    /// [`cognition-ort-adapter`] uses.
    pub struct Dinov2OrtBackend {
        session: Mutex<Session>,
        dim: usize,
        input_name: String,
        pooler_name: String,
        last_hidden_name: String,
    }

    impl Dinov2OrtBackend {
        /// Load a DINOv2 ONNX model from disk.  `dim` must match
        /// the export's feature dimension — 384 (small), 768
        /// (base), or 1024 (large).
        ///
        /// Errors:
        /// * `dim` not one of 384 / 768 / 1024.
        /// * ORT `commit_from_file` fails (file missing,
        ///   corrupt, or not an ONNX artifact).
        pub fn new(model_path: PathBuf, dim: usize) -> Result<Self, String> {
            if !matches!(dim, 384 | 768 | 1024) {
                return Err(format!(
                    "Dinov2OrtBackend::new: unsupported dim {dim}; \
                     expected 384 (small) / 768 (base) / 1024 (large)"
                ));
            }
            let session = Session::builder()
                .and_then(|b| b.commit_from_file(&model_path))
                .map_err(|e| {
                    format!(
                        "Dinov2OrtBackend::new: ORT commit_from_file {}: {e}",
                        model_path.display()
                    )
                })?;
            Ok(Self {
                session: Mutex::new(session),
                dim,
                input_name: "pixel_values".to_string(),
                pooler_name: "pooler_output".to_string(),
                last_hidden_name: "last_hidden_state".to_string(),
            })
        }

        /// Override the graph input name.  Default is
        /// `pixel_values` (matches HF's canonical export).
        pub fn with_input_name(mut self, name: impl Into<String>) -> Self {
            self.input_name = name.into();
            self
        }

        /// Override the pooled-output name (checked first).
        /// Default is `pooler_output`.
        pub fn with_pooler_name(mut self, name: impl Into<String>) -> Self {
            self.pooler_name = name.into();
            self
        }

        /// Override the last-hidden-state output name (fallback
        /// when `pooler_output` is absent).  Default is
        /// `last_hidden_state`.
        pub fn with_last_hidden_name(mut self, name: impl Into<String>) -> Self {
            self.last_hidden_name = name.into();
            self
        }

        /// Declared feature dimension (matches the DINOv2 space
        /// this backend targets).
        pub fn dim(&self) -> usize {
            self.dim
        }
    }

    impl ImageEmbedBackend for Dinov2OrtBackend {
        fn run(
            &self,
            image: BackendImage<'_>,
            target_dim: Option<u32>,
        ) -> Result<Vec<f32>, String> {
            // 1. Decode-agnostic RGB8 view.
            let (rgb, src_w, src_h) = to_rgb8(image)?;
            // 2. Bilinear resize to 224x224.
            let resized = resize_bilinear(
                &rgb,
                src_w,
                src_h,
                DINOV2_INPUT_SIDE,
                DINOV2_INPUT_SIDE,
            )?;
            // 3. ImageNet-normalize → NCHW f32.
            let chw = normalise_to_chw(
                &resized,
                DINOV2_INPUT_SIDE,
                DINOV2_INPUT_SIDE,
            );
            // 4. Build the [1, 3, 224, 224] pixel tensor.
            let shape: Vec<i64> = vec![1, 3, DINOV2_INPUT_SIDE as i64, DINOV2_INPUT_SIDE as i64];
            let tensor = OrtTensor::from_array((shape, chw))
                .map_err(|e| format!("Dinov2OrtBackend: build pixel tensor: {e}"))?;
            let inputs: Vec<(std::borrow::Cow<'static, str>, SessionInputValue<'static>)> = vec![(
                std::borrow::Cow::Owned(self.input_name.clone()),
                SessionInputValue::from(DynValue::from(tensor)),
            )];
            // 5. Run the session.
            let mut session = self
                .session
                .lock()
                .map_err(|e| format!("Dinov2OrtBackend: session mutex poisoned: {e}"))?;
            let outputs = session
                .run(inputs)
                .map_err(|e| format!("Dinov2OrtBackend: ORT session run: {e}"))?;
            // 6. Prefer pooler_output; fall back to CLS slice of
            //    last_hidden_state.
            let vector: Vec<f32> = if let Some(v) = outputs.get(self.pooler_name.as_str()) {
                let (shape, data) = v
                    .try_extract_tensor::<f32>()
                    .map_err(|e| format!("Dinov2OrtBackend: extract {}: {e}", self.pooler_name))?;
                let shape_v: Vec<i64> = (*shape).to_vec();
                if shape_v.len() != 2 || shape_v[0] != 1 {
                    return Err(format!(
                        "Dinov2OrtBackend: {} shape {:?}, expected [1, {}]",
                        self.pooler_name, shape_v, self.dim,
                    ));
                }
                data.to_vec()
            } else if let Some(v) = outputs.get(self.last_hidden_name.as_str()) {
                let (shape, data) = v.try_extract_tensor::<f32>().map_err(|e| {
                    format!("Dinov2OrtBackend: extract {}: {e}", self.last_hidden_name)
                })?;
                let shape_v: Vec<i64> = (*shape).to_vec();
                if shape_v.len() != 3 || shape_v[0] != 1 {
                    return Err(format!(
                        "Dinov2OrtBackend: {} shape {:?}, expected [1, N, {}]",
                        self.last_hidden_name, shape_v, self.dim,
                    ));
                }
                let dim = shape_v[2] as usize;
                if data.len() < dim {
                    return Err(format!(
                        "Dinov2OrtBackend: {} too short: got {} floats, need >= {}",
                        self.last_hidden_name,
                        data.len(),
                        dim,
                    ));
                }
                // CLS token is the first `dim` floats.
                data[..dim].to_vec()
            } else {
                let names: Vec<String> =
                    outputs.iter().map(|(n, _)| n.to_string()).collect();
                return Err(format!(
                    "Dinov2OrtBackend: session produced no `{}` or `{}` output; \
                     available: {names:?}",
                    self.pooler_name, self.last_hidden_name,
                ));
            };
            // 7. Enforce declared dim + optional matryoshka
            //    truncation.  The adapter shell rechecks the
            //    returned length against `space.dimension`.
            if vector.len() != self.dim {
                return Err(format!(
                    "Dinov2OrtBackend: model returned {} floats, expected {}",
                    vector.len(),
                    self.dim,
                ));
            }
            let out = match target_dim {
                Some(k) if (k as usize) < vector.len() => vector[..k as usize].to_vec(),
                _ => vector,
            };
            Ok(out)
        }
    }

    // ── Preprocessing helpers ─────────────────────────────────

    /// Decode any [`BackendImage`] format the adapter shell
    /// forwards into a contiguous RGB8 buffer.  The shell has
    /// already validated `data.len() == width * height * bpp`.
    fn to_rgb8(image: BackendImage<'_>) -> Result<(Vec<u8>, u32, u32), String> {
        let w = image.width;
        let h = image.height;
        let n = (w as usize)
            .checked_mul(h as usize)
            .ok_or_else(|| format!("to_rgb8: dims {w}x{h} overflow usize"))?;
        match image.format {
            PixelFormat::Rgb8 => Ok((image.data.to_vec(), w, h)),
            PixelFormat::Rgba8 => {
                let mut out = Vec::with_capacity(n * 3);
                for i in 0..n {
                    out.push(image.data[i * 4]);
                    out.push(image.data[i * 4 + 1]);
                    out.push(image.data[i * 4 + 2]);
                }
                Ok((out, w, h))
            }
            PixelFormat::Gray8 => {
                let mut out = Vec::with_capacity(n * 3);
                for i in 0..n {
                    out.push(image.data[i]);
                    out.push(image.data[i]);
                    out.push(image.data[i]);
                }
                Ok((out, w, h))
            }
            PixelFormat::Rgb32F => {
                // `Value::Tensor(f32)` arrives as `Rgb32F`;
                // treat values as in `[0, 1]` (torchvision
                // convention) and scale to uint8 for the shared
                // resize path.
                let mut out = Vec::with_capacity(n * 3);
                for i in 0..(n * 3) {
                    let base = i * 4;
                    let bytes = [
                        image.data[base],
                        image.data[base + 1],
                        image.data[base + 2],
                        image.data[base + 3],
                    ];
                    let v = f32::from_le_bytes(bytes);
                    out.push((v * 255.0).round().clamp(0.0, 255.0) as u8);
                }
                Ok((out, w, h))
            }
            PixelFormat::Gray32F => {
                let mut out = Vec::with_capacity(n * 3);
                for i in 0..n {
                    let base = i * 4;
                    let bytes = [
                        image.data[base],
                        image.data[base + 1],
                        image.data[base + 2],
                        image.data[base + 3],
                    ];
                    let v = f32::from_le_bytes(bytes);
                    let u = (v * 255.0).round().clamp(0.0, 255.0) as u8;
                    out.push(u);
                    out.push(u);
                    out.push(u);
                }
                Ok((out, w, h))
            }
            other => Err(format!(
                "Dinov2OrtBackend: unsupported pixel format {other:?} \
                 (supported: rgb8, rgba8, gray8, rgb32f, gray32f)"
            )),
        }
    }

    /// Bilinear resize (RGB8 → RGB8).  Mirrors the pure-Rust
    /// implementation in `depth-estimate-component` — no `image`
    /// crate dep needed.  Half-pixel centering matches PyTorch's
    /// `align_corners=False`.
    fn resize_bilinear(
        rgb: &[u8],
        src_w: u32,
        src_h: u32,
        target_w: u32,
        target_h: u32,
    ) -> Result<Vec<u8>, String> {
        if src_w == 0 || src_h == 0 {
            return Err(format!("resize_bilinear: zero src dim {src_w}x{src_h}"));
        }
        if target_w == 0 || target_h == 0 {
            return Err(format!("resize_bilinear: zero target dim {target_w}x{target_h}"));
        }
        let expected = (src_w as usize) * (src_h as usize) * 3;
        if rgb.len() != expected {
            return Err(format!(
                "resize_bilinear: rgb buffer len {} != {src_w}*{src_h}*3 = {expected}",
                rgb.len(),
            ));
        }
        let scale_x = src_w as f32 / target_w as f32;
        let scale_y = src_h as f32 / target_h as f32;
        let mut out = vec![0u8; (target_w as usize) * (target_h as usize) * 3];
        for y in 0..target_h {
            let sy = (y as f32 + 0.5) * scale_y - 0.5;
            let sy0 = sy.floor().max(0.0) as u32;
            let sy1 = (sy0 + 1).min(src_h - 1);
            let ty = (sy - sy0 as f32).clamp(0.0, 1.0);
            for x in 0..target_w {
                let sx = (x as f32 + 0.5) * scale_x - 0.5;
                let sx0 = sx.floor().max(0.0) as u32;
                let sx1 = (sx0 + 1).min(src_w - 1);
                let tx = (sx - sx0 as f32).clamp(0.0, 1.0);
                let a = pixel(rgb, src_w, sx0, sy0);
                let b = pixel(rgb, src_w, sx1, sy0);
                let c = pixel(rgb, src_w, sx0, sy1);
                let d = pixel(rgb, src_w, sx1, sy1);
                let dst_idx = ((y * target_w + x) * 3) as usize;
                for ch in 0..3 {
                    let top = a[ch] as f32 * (1.0 - tx) + b[ch] as f32 * tx;
                    let bot = c[ch] as f32 * (1.0 - tx) + d[ch] as f32 * tx;
                    let v = top * (1.0 - ty) + bot * ty;
                    out[dst_idx + ch] = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        Ok(out)
    }

    fn pixel(rgb: &[u8], stride_w: u32, x: u32, y: u32) -> [u8; 3] {
        let idx = ((y * stride_w + x) * 3) as usize;
        [rgb[idx], rgb[idx + 1], rgb[idx + 2]]
    }

    /// RGB8 (interleaved) → CHW f32 with `(v/255 - mean) / std`
    /// per channel.
    fn normalise_to_chw(rgb: &[u8], width: u32, height: u32) -> Vec<f32> {
        let n = (width as usize) * (height as usize);
        let mut out: Vec<f32> = Vec::with_capacity(3 * n);
        // Emit each plane in turn so the layout is C, H, W.
        for c in 0..3 {
            for i in 0..n {
                let v = rgb[i * 3 + c] as f32 / 255.0;
                out.push((v - IMAGENET_MEAN[c]) / IMAGENET_STD[c]);
            }
        }
        out
    }

    #[cfg(test)]
    mod preprocessing_tests {
        use super::*;

        #[test]
        fn resize_identity_when_dims_match() {
            let rgb: Vec<u8> = (0..(4u32 * 4 * 3)).map(|i| i as u8).collect();
            let out = resize_bilinear(&rgb, 4, 4, 4, 4).unwrap();
            assert_eq!(out, rgb);
        }

        #[test]
        fn resize_produces_expected_output_size() {
            let rgb = vec![128u8; 8 * 8 * 3];
            let out = resize_bilinear(&rgb, 8, 8, 224, 224).unwrap();
            assert_eq!(out.len(), 224 * 224 * 3);
        }

        #[test]
        fn resize_rejects_zero_dims() {
            assert!(resize_bilinear(&[], 0, 0, 4, 4).is_err());
            assert!(resize_bilinear(&[0u8; 12], 2, 2, 0, 4).is_err());
        }

        #[test]
        fn resize_rejects_size_mismatch() {
            let err = resize_bilinear(&[0u8; 5], 2, 2, 4, 4).unwrap_err();
            assert!(err.contains("buffer len"), "{err}");
        }

        #[test]
        fn normalise_chw_shape_is_3hw() {
            let rgb = vec![0u8; 3 * 5 * 7];
            let out = normalise_to_chw(&rgb, 7, 5);
            assert_eq!(out.len(), 3 * 5 * 7);
        }

        #[test]
        fn normalise_chw_applies_imagenet_stats_per_channel() {
            // One pixel, RGB = (255, 0, 0) → per-channel:
            //   R: (1.0 - 0.485) / 0.229 ≈  2.2489
            //   G: (0.0 - 0.456) / 0.224 ≈ -2.0357
            //   B: (0.0 - 0.406) / 0.225 ≈ -1.8044
            // Layout is C, H, W — three floats for a 1x1 image.
            let rgb = vec![255u8, 0, 0];
            let out = normalise_to_chw(&rgb, 1, 1);
            assert_eq!(out.len(), 3);
            assert!((out[0] - 2.2489).abs() < 1e-3, "R plane {}", out[0]);
            assert!((out[1] + 2.0357).abs() < 1e-3, "G plane {}", out[1]);
            assert!((out[2] + 1.8044).abs() < 1e-3, "B plane {}", out[2]);
        }
    }
}

#[cfg(feature = "ort-native")]
impl Dinov2EmbedAdapter {
    /// Construct the adapter with a native ORT backend paired to
    /// the matching DINOv2 [`EmbeddingSpace`]:
    ///
    /// * `dim = 384`  → [`dinov2_small_space`]
    /// * `dim = 768`  → [`dinov2_base_space`]
    /// * `dim = 1024` → [`dinov2_large_space`]
    ///
    /// The stamped `revision` is empty (`""`) — the caller
    /// tracks the model file's content hash out-of-band.  Bump
    /// it after construction if the surrounding system needs a
    /// specific pin.
    pub fn ort_native(
        model_path: std::path::PathBuf,
        dim: usize,
    ) -> core::result::Result<Self, String> {
        let space = match dim {
            384 => dinov2_small_space(String::new()),
            768 => dinov2_base_space(String::new()),
            1024 => dinov2_large_space(String::new()),
            other => {
                return Err(format!(
                    "Dinov2EmbedAdapter::ort_native: unsupported dim {other}; \
                     expected 384 (small) / 768 (base) / 1024 (large)"
                ));
            }
        };
        let backend = ort_native::Dinov2OrtBackend::new(model_path, dim)?;
        Ok(Self::new(Box::new(backend), space))
    }
}

#[cfg(all(test, feature = "ort-native"))]
mod ort_native_construction_tests {
    use super::*;
    use std::path::PathBuf;

    /// Helper — the backend / adapter types don't implement
    /// `Debug`, so `.unwrap_err()` won't compile.  Match by
    /// hand and panic on unexpected `Ok`.
    fn expect_err<T>(r: core::result::Result<T, String>) -> String {
        match r {
            Ok(_) => panic!("expected Err, got Ok"),
            Err(e) => e,
        }
    }

    #[test]
    fn ort_backend_rejects_bad_dim_before_touching_disk() {
        // A bogus dim short-circuits before ORT tries to open
        // the (non-existent) file — the error message is the
        // dim-validation one, not a filesystem one.
        let err = expect_err(ort_native::Dinov2OrtBackend::new(
            PathBuf::from("/does/not/exist/dinov2.onnx"),
            999,
        ));
        assert!(
            err.contains("unsupported dim"),
            "expected dim error, got: {err}"
        );
    }

    #[test]
    fn ort_backend_returns_clean_error_on_missing_file() {
        // Valid dim + non-existent path — ORT reports a load
        // failure surfaced as a plain `Result<_, String>`.  No
        // panic, no partial state.
        let path = PathBuf::from("/definitely/not/a/real/dinov2.onnx");
        let err = expect_err(ort_native::Dinov2OrtBackend::new(path.clone(), 384));
        // The formatted error names both the operation and the
        // path so operators can diagnose it without a stack trace.
        assert!(
            err.contains("commit_from_file"),
            "expected commit_from_file in error, got: {err}"
        );
        assert!(
            err.contains(&path.display().to_string()),
            "expected path in error, got: {err}"
        );
    }

    #[test]
    fn ort_native_convenience_rejects_bad_dim() {
        let err = expect_err(Dinov2EmbedAdapter::ort_native(
            PathBuf::from("/tmp/dinov2.onnx"),
            42,
        ));
        assert!(
            err.contains("unsupported dim"),
            "expected dim error, got: {err}"
        );
    }

    #[test]
    fn ort_native_convenience_maps_384_to_small_space() {
        // Small variant + missing file — we should reach ORT
        // load with a valid dim (so the failing step is the
        // filesystem load, not the dim guard).
        let err = expect_err(Dinov2EmbedAdapter::ort_native(
            PathBuf::from("/definitely/not/a/real/dinov2.onnx"),
            384,
        ));
        assert!(
            err.contains("commit_from_file"),
            "expected commit_from_file error, got: {err}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability_api::{
        invoke::InvocationOptions,
        request::ClassifyRequest,
        value::{Audio, ColorSpace, Image, Text},
    };

    // ── Test fixtures ─────────────────────────────────────────

    fn small_space() -> EmbeddingSpace {
        dinov2_small_space("sha256:aa".into())
    }

    fn image_rgb8(width: u32, height: u32) -> Image {
        let bytes = vec![0u8; (width * height * 3) as usize];
        Image {
            data: Buffer::from_vec(bytes),
            format: PixelFormat::Rgb8,
            width,
            height,
            channels: 3,
            color_space: ColorSpace::SRgb,
        }
    }

    fn embed_req(v: Value) -> EmbedRequest {
        EmbedRequest {
            input: v,
            model: None,
            options: InvocationOptions::default(),
            space: None,
        }
    }

    // A recording stub the tests use when they need to peek at
    // what the adapter actually passed the backend.
    struct RecordingStub {
        vector: Vec<f32>,
        last: std::sync::Arc<
            std::sync::Mutex<Option<(u32, u32, PixelFormat, usize, Option<u32>)>>,
        >,
    }

    impl RecordingStub {
        fn new(vector: Vec<f32>) -> (
            Self,
            std::sync::Arc<
                std::sync::Mutex<Option<(u32, u32, PixelFormat, usize, Option<u32>)>>,
            >,
        ) {
            let log = std::sync::Arc::new(std::sync::Mutex::new(None));
            (
                Self {
                    vector,
                    last: log.clone(),
                },
                log,
            )
        }
    }

    impl ImageEmbedBackend for RecordingStub {
        fn run(
            &self,
            image: BackendImage<'_>,
            target_dim: Option<u32>,
        ) -> core::result::Result<Vec<f32>, String> {
            *self.last.lock().unwrap() = Some((
                image.width,
                image.height,
                image.format,
                image.data.len(),
                target_dim,
            ));
            Ok(self.vector.clone())
        }
    }

    // ── Core scaffolding ──────────────────────────────────────

    #[test]
    fn declared_dims_match_meta_spec() {
        // DINOv2 published feature dims (facebook/dinov2-*):
        //   small  = 384, base = 768, large = 1024.
        // If any of these change the fixture bundles no longer
        // match and downstream `revision` pins are wrong.
        assert_eq!(DINOV2_SMALL_DIM, 384);
        assert_eq!(DINOV2_BASE_DIM, 768);
        assert_eq!(DINOV2_LARGE_DIM, 1024);
    }

    #[test]
    fn adapter_constructs_and_stamps_declared_space() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(384)),
            small_space(),
        );
        assert_eq!(adapter.space().dimension, 384);
        assert_eq!(adapter.space().model, DINOV2_SMALL_MODEL);
    }

    #[test]
    fn embed_image_returns_384_shape_for_dinov2_small() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(384)),
            small_space(),
        );
        let out = adapter
            .embed(embed_req(Value::Image(image_rgb8(224, 224))))
            .unwrap();
        assert_eq!(out.vector.shape, vec![384]);
        assert_eq!(out.vector.dtype, "f32");
        assert_eq!(out.vector.data.len(), Some(384 * 4));
        assert_eq!(out.space, small_space());
    }

    #[test]
    fn embed_forwards_image_dims_and_bytes_to_backend() {
        let (stub, log) = RecordingStub::new(vec![0.0; 384]);
        let adapter = Dinov2EmbedAdapter::new(Box::new(stub), small_space());
        adapter
            .embed(embed_req(Value::Image(image_rgb8(224, 224))))
            .unwrap();
        let (w, h, fmt, bytes_len, target_dim) = log.lock().unwrap().clone().unwrap();
        assert_eq!(w, 224);
        assert_eq!(h, 224);
        assert_eq!(fmt, PixelFormat::Rgb8);
        assert_eq!(bytes_len, 224 * 224 * 3);
        assert_eq!(target_dim, None);
    }

    #[test]
    fn embed_reads_target_dimension_from_options_parameters() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(256)),
            small_space(),
        );
        let mut req = embed_req(Value::Image(image_rgb8(224, 224)));
        req.options = req
            .options
            .with_param("target-dimension", serde_json::Value::from(256));
        let out = adapter.embed(req).unwrap();
        assert_eq!(out.vector.shape, vec![256]);
    }

    #[test]
    fn embed_accepts_pre_decoded_chw_tensor() {
        let (stub, log) = RecordingStub::new(vec![0.0; 384]);
        let adapter = Dinov2EmbedAdapter::new(Box::new(stub), small_space());

        // [3, 224, 224] f32 tensor.
        let n = 3 * 224 * 224;
        let mut bytes = Vec::with_capacity(n * 4);
        for _ in 0..n {
            bytes.extend_from_slice(&0.0f32.to_le_bytes());
        }
        let t = Tensor {
            data: Buffer::from_vec(bytes),
            dtype: "f32".into(),
            shape: vec![3, 224, 224],
        };
        let out = adapter.embed(embed_req(Value::Tensor(t))).unwrap();
        assert_eq!(out.vector.shape, vec![384]);

        let (w, h, fmt, bytes_len, _) = log.lock().unwrap().clone().unwrap();
        assert_eq!(w, 224);
        assert_eq!(h, 224);
        assert_eq!(fmt, PixelFormat::Rgb32F);
        assert_eq!(bytes_len, 3 * 224 * 224 * 4);
    }

    #[test]
    fn embed_accepts_nchw_tensor_with_leading_batch() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(384)),
            small_space(),
        );
        let n = 3 * 32 * 32;
        let mut bytes = Vec::with_capacity(n * 4);
        for _ in 0..n {
            bytes.extend_from_slice(&0.0f32.to_le_bytes());
        }
        let t = Tensor {
            data: Buffer::from_vec(bytes),
            dtype: "f32".into(),
            shape: vec![1, 3, 32, 32],
        };
        let out = adapter.embed(embed_req(Value::Tensor(t))).unwrap();
        assert_eq!(out.vector.shape, vec![384]);
    }

    // ── Rejection paths ───────────────────────────────────────

    #[test]
    fn embed_rejects_text_input() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(384)),
            small_space(),
        );
        let err = adapter
            .embed(embed_req(Value::Text(Text {
                content: "hello".into(),
                language: None,
            })))
            .unwrap_err();
        assert!(
            matches!(err, CapabilityError::InputMismatch(_)),
            "got {err:?}"
        );
    }

    #[test]
    fn embed_rejects_audio_input() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(384)),
            small_space(),
        );
        let err = adapter
            .embed(embed_req(Value::Audio(Audio {
                data: Buffer::from_vec(vec![]),
                sample_rate: 16_000,
                channels: 1,
                sample_format: "f32".into(),
            })))
            .unwrap_err();
        assert!(
            matches!(err, CapabilityError::InputMismatch(_)),
            "got {err:?}"
        );
    }

    #[test]
    fn embed_rejects_unsupported_pixel_format() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(384)),
            small_space(),
        );
        let mut img = image_rgb8(32, 32);
        img.format = PixelFormat::Rgb32F;
        img.data = Buffer::from_vec(vec![0u8; 32 * 32 * 3 * 4]);
        let err = adapter.embed(embed_req(Value::Image(img))).unwrap_err();
        assert!(
            matches!(err, CapabilityError::InputMismatch(_)),
            "got {err:?}"
        );
    }

    #[test]
    fn embed_rejects_wrong_buffer_length() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(384)),
            small_space(),
        );
        let mut img = image_rgb8(64, 64);
        img.data = Buffer::from_vec(vec![0u8; 16]);
        let err = adapter.embed(embed_req(Value::Image(img))).unwrap_err();
        assert!(
            matches!(err, CapabilityError::InputMismatch(_)),
            "got {err:?}"
        );
    }

    #[test]
    fn embed_rejects_bad_tensor_dtype() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(384)),
            small_space(),
        );
        let t = Tensor {
            data: Buffer::from_vec(vec![0u8; 8]),
            dtype: "i32".into(),
            shape: vec![3, 1, 1],
        };
        let err = adapter.embed(embed_req(Value::Tensor(t))).unwrap_err();
        assert!(
            matches!(err, CapabilityError::InputMismatch(_)),
            "got {err:?}"
        );
    }

    #[test]
    fn embed_rejects_bad_tensor_shape() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(384)),
            small_space(),
        );
        let t = Tensor {
            data: Buffer::from_vec(vec![0u8; 4 * 5]),
            dtype: "f32".into(),
            shape: vec![5],
        };
        let err = adapter.embed(embed_req(Value::Tensor(t))).unwrap_err();
        assert!(
            matches!(err, CapabilityError::InputMismatch(_)),
            "got {err:?}"
        );
    }

    #[test]
    fn embed_rejects_mismatched_requested_space_dimension() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(384)),
            small_space(),
        );
        let mut req = embed_req(Value::Image(image_rgb8(224, 224)));
        req.space = Some(EmbeddingSpace {
            dimension: 768,
            ..small_space()
        });
        let err = adapter.embed(req).unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }

    #[test]
    fn embed_rejects_mismatched_requested_space_revision() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(384)),
            small_space(),
        );
        let mut req = embed_req(Value::Image(image_rgb8(224, 224)));
        req.space = Some(EmbeddingSpace {
            revision: "sha256:bb".into(),
            ..small_space()
        });
        let err = adapter.embed(req).unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }

    #[test]
    fn embed_matching_requested_space_passes_through() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(384)),
            small_space(),
        );
        let mut req = embed_req(Value::Image(image_rgb8(224, 224)));
        req.space = Some(small_space());
        let out = adapter.embed(req).unwrap();
        assert_eq!(out.space, small_space());
    }

    #[test]
    fn embed_rejects_backend_dim_mismatch() {
        // backend returns 512 floats but declared space is 384.
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(512)),
            small_space(),
        );
        let err = adapter
            .embed(embed_req(Value::Image(image_rgb8(224, 224))))
            .unwrap_err();
        assert!(matches!(err, CapabilityError::Invariant(_)), "got {err:?}");
    }

    #[test]
    fn embed_backend_runtime_error_becomes_capability_runtime_error() {
        struct FailingBackend;
        impl ImageEmbedBackend for FailingBackend {
            fn run(
                &self,
                _image: BackendImage<'_>,
                _target_dim: Option<u32>,
            ) -> core::result::Result<Vec<f32>, String> {
                Err("simulated dinov2 failure".into())
            }
        }
        let adapter = Dinov2EmbedAdapter::new(Box::new(FailingBackend), small_space());
        let err = adapter
            .embed(embed_req(Value::Image(image_rgb8(64, 64))))
            .unwrap_err();
        match err {
            CapabilityError::Runtime(msg) => {
                assert!(msg.contains("simulated dinov2 failure"), "got {msg:?}")
            }
            other => panic!("expected Runtime, got {other:?}"),
        }
    }

    #[test]
    fn embed_rejects_bad_target_dimension_type() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(384)),
            small_space(),
        );
        let mut req = embed_req(Value::Image(image_rgb8(224, 224)));
        req.options = req
            .options
            .with_param(
                "target-dimension",
                serde_json::Value::String("not-a-u32".into()),
            );
        let err = adapter.embed(req).unwrap_err();
        assert!(
            matches!(err, CapabilityError::InputMismatch(_)),
            "got {err:?}"
        );
    }

    #[test]
    fn embed_rejects_external_buffer_image() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(384)),
            small_space(),
        );
        let mut img = image_rgb8(32, 32);
        img.data = Buffer::External("gpu:1/tensor-3".into());
        let err = adapter.embed(embed_req(Value::Image(img))).unwrap_err();
        assert!(
            matches!(err, CapabilityError::InputMismatch(_)),
            "got {err:?}"
        );
    }

    // ── Trait-shape hygiene ───────────────────────────────────

    #[test]
    fn other_operations_still_return_no_match() {
        let adapter = Dinov2EmbedAdapter::new(
            Box::new(StubBackend::zeros(384)),
            small_space(),
        );
        let err = adapter
            .classify(ClassifyRequest {
                input: Value::Image(image_rgb8(224, 224)),
                model: None,
                options: InvocationOptions::default(),
            })
            .unwrap_err();
        assert!(matches!(err, CapabilityError::NoMatch(_)), "got {err:?}");
    }
}
