//! OpenRouter as a first-class Cognition LLM provider.
//!
//! # What this crate is
//!
//! [OpenRouter](https://openrouter.ai) fronts 100+ LLMs
//! across dozens of providers behind a single
//! OpenAI-compatible endpoint plus a per-model catalog +
//! provider routing surface. This crate treats it as a
//! **first-class primitive** rather than "just another
//! OpenAI-compat endpoint pointed at by
//! `OpenAiTransport::new("https://openrouter.ai/api/v1")`".
//!
//! Two layers:
//!
//! - The **chat/embed** path reuses
//!   [`cognition_remote_adapter::OpenAiTransport`] verbatim —
//!   OpenRouter is OpenAI-compat at `/v1/chat/completions`
//!   and `/v1/embeddings`. Zero new machinery there.
//! - The **catalog** path is OpenRouter-specific:
//!   `/api/v1/models` returns per-model metadata (context
//!   length, pricing, upstream providers, capability flags).
//!   [`OpenRouterCatalog`] fetches + caches this so callers
//!   can rank plans using real numbers.
//!
//! # Why not "just use OpenAiTransport"?
//!
//! You can — this crate builds on it. But the pure-OpenAiTransport
//! path loses:
//!
//! 1. **Model catalog**: which models exist, what they
//!    charge, which upstream providers back them, whether
//!    they support tools / vision / structured output.
//! 2. **Provider routing**: OpenRouter's
//!    `provider.allow` / `provider.deny` / `provider.order`
//!    request-body fields let a caller pin or ban specific
//!    upstream providers for the same logical model.
//! 3. **Native fallback**: OpenRouter has
//!    `models: [...]` fallback across logical models — a
//!    second-class superset of Cognition's §52 `FallbackChain`
//!    that runs upstream-side.
//! 4. **Identification headers**: `HTTP-Referer` + `X-Title`
//!    surface the app name in OpenRouter's dashboards for
//!    per-app rate limiting + attribution.
//!
//! # Layering with the rest of Cognition
//!
//! ```text
//!   application
//!         │  cognition_llm::Cognition
//!         ▼
//!   Registry (LlmEngine + Resolver)
//!         │
//!   OpenRouterEngine
//!         │
//!         ├── OpenRouterCatalog (metadata, cached)
//!         │      /api/v1/models
//!         │
//!         └── RemoteEngine<OpenAiTransport>
//!                /v1/chat/completions
//!                /v1/embeddings
//! ```
//!
//! # Not shipped here
//!
//! - Streaming through the catalog (WebSocket-driven catalog
//!   updates). OpenRouter's catalog is stable enough for a
//!   startup-time pull + periodic refresh.
//! - Actual provider-header injection into the request body.
//!   That requires `OpenAiTransport` to grow either
//!   `.with_extra_request_body_fields` or `.with_extra_headers`.
//!   [`OpenRouterOptions`] captures the shape; wiring is a
//!   follow-on that pushes a small upstream change.
//! - Cost-based planner ranking. The catalog metadata is
//!   exposed via `LlmEngine::inspect()`-adjacent surfaces;
//!   consumption is a §38 planner concern, not this crate's.

use std::sync::{Arc, RwLock};

use cognition_llm::{
    DeviceKind, EngineError, EngineFeature, EngineInfo, EngineModel, ExecutionRequirements,
    LlmEngine, LoadOptions, ModelRef, SupportDetail, SupportReason, SupportResult, Task,
};
use cognition_remote_adapter::RemoteEngine;
use serde::{Deserialize, Serialize};

/// OpenRouter's public API base URL. Override with
/// [`OpenRouterConfig::with_base_url`] for staging /
/// self-hosted endpoints.
pub const DEFAULT_BASE_URL: &str = "https://openrouter.ai/api/v1";

// ── Config + engine surface ────────────────────────────────

#[derive(Clone, Debug)]
pub struct OpenRouterConfig {
    /// API base URL. Trailing slash tolerated.
    pub base_url: String,
    /// OpenRouter API key. Required for real usage; `None`
    /// permitted for local test / mock scenarios.
    pub api_key: Option<String>,
    /// Value for `HTTP-Referer` header — surfaces the app in
    /// OpenRouter's dashboards for per-app rate limiting +
    /// attribution.
    pub site_url: Option<String>,
    /// Value for `X-Title` header — human-readable app name
    /// shown in OpenRouter's rankings / analytics.
    pub app_name: Option<String>,
    /// Per-request timeout for chat/embed calls. Catalog
    /// fetch uses a separate shorter timeout (see
    /// [`OpenRouterCatalog::fetch`]).
    pub request_timeout: std::time::Duration,
}

impl Default for OpenRouterConfig {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_BASE_URL.into(),
            api_key: None,
            site_url: None,
            app_name: None,
            request_timeout: std::time::Duration::from_secs(120),
        }
    }
}

impl OpenRouterConfig {
    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }
    pub fn with_api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }
    pub fn with_site_url(mut self, url: impl Into<String>) -> Self {
        self.site_url = Some(url.into());
        self
    }
    pub fn with_app_name(mut self, name: impl Into<String>) -> Self {
        self.app_name = Some(name.into());
        self
    }
    pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    fn base_url_trimmed(&self) -> &str {
        self.base_url.trim_end_matches('/')
    }
}

/// Cheap struct capturing the OpenRouter-catalog-derived
/// static estimates for a model — the numbers a planner
/// would use to compare candidates before it has real
/// empirical measurements. Pass to
/// [`OpenRouterEngine::catalog_derived_estimate`].
///
/// Bridges the catalog with cognition's §40 PerfDatabase:
/// callers construct a `PerfKey` + `PerfMeasurement` from
/// these fields, then insert into the DB so subsequent
/// planner runs rank models with the OpenRouter-advertised
/// pricing + context-length numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogDerivedEstimate {
    pub model_id: String,
    /// Max context tokens the model advertises.
    pub context_length: Option<u32>,
    /// USD per input token.
    pub prompt_usd_per_token: Option<f64>,
    /// USD per output token.
    pub completion_usd_per_token: Option<f64>,
    /// Which upstream provider OpenRouter reports serving
    /// this model — useful for splitting perf observations
    /// by provider even though they share a model_id.
    pub top_provider_moderated: Option<bool>,
}

/// OpenRouter engine — bundles the OpenAI-compat transport
/// pointing at OpenRouter's endpoint with the model catalog.
///
/// Implements [`cognition_llm::LlmEngine`] by delegating to
/// an internal [`RemoteEngine<OpenAiTransport>`] for
/// load/inspect/supports, with:
///
/// - `inspect().id` = `"cognition.remote/openrouter"`
///   (distinguishable from a bare `cognition.remote/openai`)
/// - `supports()` consults the catalog: a request for a
///   model that appears in the cached catalog scores higher
///   than an unknown model, and unknowns still score
///   positive (OpenRouter may add the model later; refusing
///   to serve unknown ids would be over-restrictive).
/// - `load()` treats the artifact bytes as a UTF-8 model id
///   (e.g. `anthropic/claude-3.5-sonnet`), same as
///   [`RemoteEngine`]'s convention.
pub struct OpenRouterEngine {
    config: OpenRouterConfig,
    catalog: Arc<OpenRouterCatalog>,
    transport: cognition_remote_adapter::openai::OpenAiTransport,
    /// The RemoteEngine LlmEngine impl we delegate load /
    /// session-creation to. Constructed from the same
    /// transport so per-request extras (headers + body)
    /// flow through.
    inner_engine: RemoteEngine<cognition_remote_adapter::openai::OpenAiTransport>,
}

impl std::fmt::Debug for OpenRouterEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenRouterEngine")
            .field("base_url", &self.config.base_url)
            .field("catalog_size", &self.catalog.len())
            .finish_non_exhaustive()
    }
}

impl OpenRouterEngine {
    /// Build from a config. The catalog starts empty; call
    /// [`Self::refresh_catalog`] to populate it against a
    /// live OpenRouter endpoint.
    ///
    /// The wrapped `OpenAiTransport` gets pre-decorated with
    /// OpenRouter's identification headers (`HTTP-Referer` +
    /// `X-Title`) when the config carries them — so every
    /// `/v1/chat/completions` request surfaces the app in
    /// OpenRouter's dashboards without additional wiring.
    pub fn new(config: OpenRouterConfig) -> Self {
        let mut transport = cognition_remote_adapter::openai::OpenAiTransport::new(
            config.base_url_trimmed().to_string(),
        )
        .with_timeout(config.request_timeout);
        if let Some(key) = &config.api_key {
            transport = transport.with_api_key(key.clone());
        }
        if let Some(site) = &config.site_url {
            transport = transport.with_extra_header("HTTP-Referer", site.clone());
        }
        if let Some(app) = &config.app_name {
            transport = transport.with_extra_header("X-Title", app.clone());
        }
        let inner_engine = RemoteEngine::new(transport.clone());
        Self {
            catalog: Arc::new(OpenRouterCatalog::empty()),
            transport,
            config,
            inner_engine,
        }
    }

    /// Return a fresh `OpenAiTransport` decorated with
    /// per-request OpenRouter routing options
    /// ([`OpenRouterOptions`]) on top of this engine's
    /// baseline. Useful for one-shot calls that need
    /// different provider preferences than the engine's
    /// default. The engine's own `transport()` is unchanged.
    pub fn transport_with_options(
        &self,
        options: &OpenRouterOptions,
    ) -> cognition_remote_adapter::openai::OpenAiTransport {
        let mut t = self.transport.clone();
        // Serialize the routing options into the request
        // body under OpenRouter's schema:
        //   provider: { allow, deny, order, require_parameters }
        //   models:   [...]  (top-level model-fallback list)
        let mut provider = serde_json::Map::new();
        if !options.allow.is_empty() {
            provider.insert(
                "allow".into(),
                serde_json::Value::Array(
                    options.allow.iter().map(|s| serde_json::Value::String(s.clone())).collect(),
                ),
            );
        }
        if !options.deny.is_empty() {
            provider.insert(
                "deny".into(),
                serde_json::Value::Array(
                    options.deny.iter().map(|s| serde_json::Value::String(s.clone())).collect(),
                ),
            );
        }
        if !options.order.is_empty() {
            provider.insert(
                "order".into(),
                serde_json::Value::Array(
                    options.order.iter().map(|s| serde_json::Value::String(s.clone())).collect(),
                ),
            );
        }
        if options.require_parameters {
            provider.insert("require_parameters".into(), serde_json::Value::Bool(true));
        }
        let mut body_extras = serde_json::Map::new();
        if !provider.is_empty() {
            body_extras.insert("provider".into(), serde_json::Value::Object(provider));
        }
        if !options.models.is_empty() {
            body_extras.insert(
                "models".into(),
                serde_json::Value::Array(
                    options.models.iter().map(|s| serde_json::Value::String(s.clone())).collect(),
                ),
            );
        }
        if !body_extras.is_empty() {
            t = t.with_extra_body(serde_json::Value::Object(body_extras));
        }
        t
    }

    pub fn config(&self) -> &OpenRouterConfig {
        &self.config
    }

    pub fn catalog(&self) -> Arc<OpenRouterCatalog> {
        Arc::clone(&self.catalog)
    }

    /// The wrapped Transport — for callers who want to build
    /// their own [`cognition_remote_adapter::RemoteEngine`]
    /// directly rather than reach for the convenience
    /// wrapper.
    pub fn transport(&self) -> &cognition_remote_adapter::openai::OpenAiTransport {
        &self.transport
    }

    /// Fetch OpenRouter's `/api/v1/models` and populate the
    /// catalog. Returns the count of models parsed. Errors
    /// are surfaced as [`OpenRouterError`]; the catalog is
    /// left untouched on failure.
    pub fn refresh_catalog(&self) -> Result<usize, OpenRouterError> {
        let raw = OpenRouterCatalog::fetch(&self.config)?;
        let count = raw.len();
        self.catalog.replace_with(raw);
        Ok(count)
    }

    /// On-demand refresh with a max-age gate — only actually
    /// hits the wire if the catalog is stale (never fetched,
    /// or last fetch older than `max_age`). Returns
    /// `Ok(Some(count))` on a real refresh, `Ok(None)` when
    /// the cached catalog is still fresh enough.
    ///
    /// Cognition doesn't ship a general-purpose background
    /// scheduler, so this is the intended pattern: callers
    /// invoke it before a decision point (e.g. planner
    /// ranking) or on a fixed tick from their own event loop.
    pub fn refresh_if_stale(
        &self,
        max_age: std::time::Duration,
    ) -> Result<Option<usize>, OpenRouterError> {
        let should = {
            let guard = self.catalog.last_refreshed.read().expect("stamp poisoned");
            match *guard {
                None => true,
                Some(instant) => instant.elapsed() >= max_age,
            }
        };
        if !should {
            return Ok(None);
        }
        let count = self.refresh_catalog()?;
        // Stamp the fresh-cache boundary.
        *self.catalog.last_refreshed.write().expect("stamp poisoned") =
            Some(std::time::Instant::now());
        Ok(Some(count))
    }

    /// Distill the catalog's static metadata for a model
    /// into a [`CatalogDerivedEstimate`] suitable for feeding
    /// into a `PerfDatabase` observation. Returns `None` if
    /// the catalog doesn't know the model (or if the catalog
    /// is empty).
    ///
    /// Handles both bare OpenRouter ids
    /// (`"anthropic/claude-3.5-sonnet"`) and TRI-prefixed
    /// ids (`"tg:model/anthropic/claude-3.5-sonnet"`) via
    /// the same prefix-stripping used in `supports()`.
    pub fn catalog_derived_estimate(&self, model_id: &str) -> Option<CatalogDerivedEstimate> {
        let model = self.catalog.find(model_id)
            .or_else(|| self.catalog.find(strip_tri_prefix(model_id)))?;
        Some(CatalogDerivedEstimate {
            model_id: model.id.clone(),
            context_length: model.context_length,
            prompt_usd_per_token: model
                .pricing
                .as_ref()
                .and_then(|p| p.prompt_usd_per_token()),
            completion_usd_per_token: model
                .pricing
                .as_ref()
                .and_then(|p| p.completion_usd_per_token()),
            top_provider_moderated: model
                .top_provider
                .as_ref()
                .and_then(|tp| tp.is_moderated),
        })
    }
}

impl LlmEngine for OpenRouterEngine {
    fn inspect(&self) -> EngineInfo {
        let inner = self.inner_engine.inspect();
        // Retag the engine id so a planner can distinguish
        // OpenRouter from a bare "point OpenAiTransport at
        // any openai-compat endpoint" configuration.
        EngineInfo {
            id: "cognition.remote/openrouter".into(),
            // Report catalog model ids as advertised
            // architectures so a caller iterating
            // `inspect().architectures` sees what's actually
            // reachable. If the catalog is empty, fall back
            // to whatever the transport's own advertised_models
            // returned (usually empty on OpenRouter without
            // the catalog fetched).
            architectures: {
                let cat: Vec<String> =
                    self.catalog.all().into_iter().map(|m| m.id).collect();
                if cat.is_empty() {
                    inner.architectures
                } else {
                    cat
                }
            },
            ..inner
        }
    }

    fn supports(&self, model: &ModelRef, requirements: &ExecutionRequirements) -> SupportResult {
        // Task check + local-device policy match
        // RemoteEngine's shape verbatim.
        match requirements.task {
            Task::Chat | Task::TextGeneration | Task::Embedding => {}
            _ => return SupportResult::Unsupported(vec![SupportReason::UnsupportedTask]),
        }
        if requirements.require_device {
            if let Some(dev) = requirements.device_preference {
                if dev != DeviceKind::Remote {
                    return SupportResult::Unsupported(vec![SupportReason::UnsupportedDevice]);
                }
            }
        }
        // Catalog-aware scoring: known models score higher
        // than unknown so the planner prefers a route we
        // KNOW OpenRouter can serve. Unknown models still
        // score positive — OpenRouter's catalog updates in
        // real time, and refusing to serve an id we don't
        // know about is over-restrictive.
        let known = self.catalog.find(&model.tri).is_some()
            || self.catalog.find(strip_tri_prefix(&model.tri)).is_some();
        let base_score = if known { 85 } else { 50 };
        SupportResult::Supported(SupportDetail {
            score: base_score,
            device: DeviceKind::Remote,
            estimated_memory: Some(0),
            features: vec![
                EngineFeature::Streaming,
                EngineFeature::Cancellation,
                EngineFeature::StructuredOutput,
                EngineFeature::ToolCalls,
            ],
        })
    }

    fn load(
        &self,
        artifact: &[u8],
        options: &LoadOptions,
    ) -> Result<Box<dyn EngineModel>, EngineError> {
        // Delegate to RemoteEngine. It treats non-empty UTF-8
        // artifact bytes as the model id.
        self.inner_engine.load(artifact, options)
    }
}

/// Strip a leading `tg:model/` prefix from a TRI-shaped id,
/// leaving OpenRouter's `vendor/name` shape. Passthrough for
/// ids that don't start with a TRI prefix.
fn strip_tri_prefix(id: &str) -> &str {
    id.strip_prefix("tg:model/")
        .or_else(|| id.strip_prefix("teg:model/"))
        .unwrap_or(id)
}

// ── Catalog data model ─────────────────────────────────────

/// One entry in OpenRouter's `/api/v1/models` response.
/// Fields intentionally match OpenRouter's public schema so
/// serde round-trips.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenRouterModel {
    /// Model id in OpenRouter's namespace — e.g.
    /// `anthropic/claude-3.5-sonnet`, `openai/gpt-4o`.
    pub id: String,
    /// Human-readable model name.
    #[serde(default)]
    pub name: String,
    /// Max context window in tokens.
    #[serde(default)]
    pub context_length: Option<u32>,
    /// Per-token pricing in USD.
    #[serde(default)]
    pub pricing: Option<OpenRouterPricing>,
    /// Supported modalities / features. OpenRouter documents
    /// e.g. `["text"]` or `["text","image"]` on `input_modalities`.
    #[serde(default)]
    pub input_modalities: Vec<String>,
    #[serde(default)]
    pub output_modalities: Vec<String>,
    /// OpenRouter's `top_provider` field. Represents the
    /// upstream currently serving requests. When routing
    /// with `provider.only`, the caller may pin here.
    #[serde(default)]
    pub top_provider: Option<OpenRouterTopProvider>,
    /// Architecture summary (family + parameter count where
    /// known). OpenRouter puts this at
    /// `architecture.instruct_type` etc.
    #[serde(default)]
    pub architecture: Option<serde_json::Value>,
    /// Anything else in OpenRouter's response we don't model
    /// explicitly. Preserves forward-compatibility.
    #[serde(flatten, default)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Pricing block. Amounts are USD-per-token as strings in
/// OpenRouter's response (they use decimal strings to avoid
/// float precision issues on tiny values like $0.000003 per
/// token).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenRouterPricing {
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub completion: Option<String>,
    #[serde(default)]
    pub request: Option<String>,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub web_search: Option<String>,
    #[serde(default)]
    pub internal_reasoning: Option<String>,
}

impl OpenRouterPricing {
    /// Parse the prompt-token USD-per-token as f64.
    /// Returns None if the field is missing or unparseable.
    pub fn prompt_usd_per_token(&self) -> Option<f64> {
        self.prompt.as_deref().and_then(|s| s.parse().ok())
    }
    /// Parse the completion-token USD-per-token as f64.
    pub fn completion_usd_per_token(&self) -> Option<f64> {
        self.completion.as_deref().and_then(|s| s.parse().ok())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenRouterTopProvider {
    #[serde(default)]
    pub context_length: Option<u32>,
    #[serde(default)]
    pub max_completion_tokens: Option<u32>,
    #[serde(default)]
    pub is_moderated: Option<bool>,
}

/// Provider routing preferences a caller can express on a
/// per-request basis. Not yet wired into the request body —
/// requires `OpenAiTransport` to grow either
/// `.with_extra_request_body_fields` or an equivalent hook.
/// Captured here so the shape is defined.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OpenRouterOptions {
    /// If set, OpenRouter routes ONLY to these upstream
    /// providers (whitelist). Order = preference.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    /// Upstream providers to NEVER route to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<String>,
    /// Preferred order — earlier entries are tried first;
    /// unset providers may still be reached unless `allow`
    /// or `deny` restricts them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    /// Set true to require the upstream provider to support
    /// the request's shape (tools, vision, etc.). OpenRouter
    /// otherwise silently downgrades.
    #[serde(default)]
    pub require_parameters: bool,
    /// Fallback models — OpenRouter tries each in order if
    /// the primary is unavailable. This is a SUPERSET of
    /// Cognition's §52 FallbackChain, which composes engines;
    /// this is upstream-side model-level fallback.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
}

/// The catalog — a keyed store of [`OpenRouterModel`] with a
/// simple RwLock-guarded replace-in-place refresh model.
pub struct OpenRouterCatalog {
    inner: RwLock<Vec<OpenRouterModel>>,
    /// When the catalog was last populated by a successful
    /// `fetch`. Consulted by
    /// [`OpenRouterEngine::refresh_if_stale`] to decide
    /// whether to hit the wire. `None` when never fetched.
    last_refreshed: RwLock<Option<std::time::Instant>>,
}

impl std::fmt::Debug for OpenRouterCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenRouterCatalog")
            .field("size", &self.len())
            .finish()
    }
}

impl OpenRouterCatalog {
    pub fn empty() -> Self {
        Self {
            inner: RwLock::new(Vec::new()),
            last_refreshed: RwLock::new(None),
        }
    }

    pub fn from_models(models: Vec<OpenRouterModel>) -> Self {
        Self {
            inner: RwLock::new(models),
            last_refreshed: RwLock::new(None),
        }
    }

    /// When the catalog was last populated by a successful
    /// refresh. `None` until the first refresh completes.
    pub fn last_refreshed(&self) -> Option<std::time::Instant> {
        *self.last_refreshed.read().expect("stamp poisoned")
    }

    pub fn len(&self) -> usize {
        self.inner.read().expect("catalog poisoned").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn all(&self) -> Vec<OpenRouterModel> {
        self.inner.read().expect("catalog poisoned").clone()
    }

    pub fn find(&self, id: &str) -> Option<OpenRouterModel> {
        self.inner
            .read()
            .expect("catalog poisoned")
            .iter()
            .find(|m| m.id == id)
            .cloned()
    }

    /// Filter by upstream provider substring in the `id`
    /// prefix — e.g. `by_provider("anthropic")` returns every
    /// model whose id starts with `anthropic/`. Convenient
    /// for planner-side ranking.
    pub fn by_provider(&self, provider: &str) -> Vec<OpenRouterModel> {
        let prefix = format!("{provider}/");
        self.inner
            .read()
            .expect("catalog poisoned")
            .iter()
            .filter(|m| m.id.starts_with(&prefix))
            .cloned()
            .collect()
    }

    fn replace_with(&self, new: Vec<OpenRouterModel>) {
        *self.inner.write().expect("catalog poisoned") = new;
    }

    /// Fetch the catalog from OpenRouter's `/api/v1/models`.
    /// Uses a 30s timeout independent of the chat/embed
    /// timeout — catalog is startup-critical but the payload
    /// is bounded (a few hundred KB).
    pub fn fetch(config: &OpenRouterConfig) -> Result<Vec<OpenRouterModel>, OpenRouterError> {
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|e| OpenRouterError::Transport(format!("client build: {e}")))?;
        let url = format!("{}/models", config.base_url_trimmed());
        let mut req = client.get(&url);
        if let Some(key) = &config.api_key {
            req = req.header("Authorization", format!("Bearer {key}"));
        }
        if let Some(site) = &config.site_url {
            req = req.header("HTTP-Referer", site);
        }
        if let Some(app) = &config.app_name {
            req = req.header("X-Title", app);
        }
        let resp = req
            .send()
            .map_err(|e| OpenRouterError::Transport(format!("send: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().unwrap_or_default();
            return Err(OpenRouterError::HttpStatus {
                status: status.as_u16(),
                body,
            });
        }
        let body: CatalogResponse = resp
            .json()
            .map_err(|e| OpenRouterError::Decode(format!("catalog json: {e}")))?;
        Ok(body.data)
    }
}

#[derive(Debug, Deserialize)]
struct CatalogResponse {
    data: Vec<OpenRouterModel>,
}

// ── Errors ─────────────────────────────────────────────────

#[derive(Debug, thiserror::Error)]
pub enum OpenRouterError {
    #[error("openrouter transport: {0}")]
    Transport(String),
    #[error("openrouter http {status}: {body}")]
    HttpStatus { status: u16, body: String },
    #[error("openrouter response decode: {0}")]
    Decode(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use httpmock::prelude::*;

    fn sample_catalog_json() -> serde_json::Value {
        serde_json::json!({
            "data": [
                {
                    "id": "anthropic/claude-3.5-sonnet",
                    "name": "Anthropic: Claude 3.5 Sonnet",
                    "context_length": 200000,
                    "pricing": {
                        "prompt": "0.000003",
                        "completion": "0.000015"
                    },
                    "input_modalities": ["text", "image"],
                    "output_modalities": ["text"],
                    "top_provider": {
                        "context_length": 200000,
                        "max_completion_tokens": 8192,
                        "is_moderated": false
                    },
                    "created": 1717027200
                },
                {
                    "id": "openai/gpt-4o",
                    "name": "OpenAI: GPT-4o",
                    "context_length": 128000,
                    "pricing": {
                        "prompt": "0.0000025",
                        "completion": "0.00001"
                    },
                    "input_modalities": ["text", "image"],
                    "output_modalities": ["text"]
                }
            ]
        })
    }

    #[test]
    fn catalog_deserializes_openrouter_schema() {
        let body: CatalogResponse = serde_json::from_value(sample_catalog_json()).unwrap();
        assert_eq!(body.data.len(), 2);
        assert_eq!(body.data[0].id, "anthropic/claude-3.5-sonnet");
        assert_eq!(body.data[0].context_length, Some(200000));
        let p = body.data[0].pricing.as_ref().unwrap();
        assert!((p.prompt_usd_per_token().unwrap() - 3e-6).abs() < 1e-12);
        assert!((p.completion_usd_per_token().unwrap() - 1.5e-5).abs() < 1e-12);
        assert_eq!(body.data[0].input_modalities, vec!["text", "image"]);
    }

    #[test]
    fn catalog_preserves_unknown_fields_via_extra() {
        // The sample carries `created` which we don't model
        // explicitly. It must round-trip through `extra`.
        let body: CatalogResponse = serde_json::from_value(sample_catalog_json()).unwrap();
        assert!(body.data[0].extra.contains_key("created"));
    }

    #[test]
    fn engine_starts_with_empty_catalog() {
        let e = OpenRouterEngine::new(
            OpenRouterConfig::default().with_api_key("test-key"),
        );
        assert_eq!(e.catalog().len(), 0);
    }

    #[test]
    fn refresh_catalog_populates_from_mock_endpoint() {
        let server = MockServer::start();
        let _mock = server.mock(|when, then| {
            when.method(GET).path("/models");
            then.status(200)
                .header("content-type", "application/json")
                .json_body(sample_catalog_json());
        });
        let engine = OpenRouterEngine::new(
            OpenRouterConfig::default()
                .with_base_url(server.base_url())
                .with_api_key("test-key"),
        );
        let count = engine.refresh_catalog().expect("fetch");
        assert_eq!(count, 2);
        assert_eq!(engine.catalog().len(), 2);
        let m = engine.catalog().find("openai/gpt-4o").unwrap();
        assert_eq!(m.context_length, Some(128000));
    }

    #[test]
    fn refresh_catalog_surfaces_http_error() {
        let server = MockServer::start();
        let _mock = server.mock(|when, then| {
            when.method(GET).path("/models");
            then.status(401).body("unauthorized");
        });
        let engine = OpenRouterEngine::new(
            OpenRouterConfig::default().with_base_url(server.base_url()),
        );
        let err = engine.refresh_catalog().unwrap_err();
        match err {
            OpenRouterError::HttpStatus { status, body } => {
                assert_eq!(status, 401);
                assert!(body.contains("unauthorized"));
            }
            other => panic!("expected HttpStatus, got {other:?}"),
        }
    }

    #[test]
    fn refresh_catalog_leaves_previous_catalog_intact_on_failure() {
        let server = MockServer::start();
        // First call succeeds; second call fails.
        let mut ok_mock = server.mock(|when, then| {
            when.method(GET).path("/models");
            then.status(200).json_body(sample_catalog_json());
        });
        let engine = OpenRouterEngine::new(
            OpenRouterConfig::default().with_base_url(server.base_url()),
        );
        engine.refresh_catalog().unwrap();
        assert_eq!(engine.catalog().len(), 2);
        // Repoint the mock to 500. Drop the OK mock cleanly.
        ok_mock.delete();
        server.mock(|when, then| {
            when.method(GET).path("/models");
            then.status(500).body("boom");
        });
        let err = engine.refresh_catalog().unwrap_err();
        assert!(matches!(err, OpenRouterError::HttpStatus { status: 500, .. }));
        // Catalog should still hold the previous 2 entries.
        assert_eq!(engine.catalog().len(), 2, "prior catalog must survive failed refresh");
    }

    #[test]
    fn by_provider_filters_by_id_prefix() {
        let catalog = OpenRouterCatalog::from_models(vec![
            OpenRouterModel {
                id: "anthropic/claude-3.5-sonnet".into(),
                name: "".into(),
                context_length: None,
                pricing: None,
                input_modalities: vec![],
                output_modalities: vec![],
                top_provider: None,
                architecture: None,
                extra: Default::default(),
            },
            OpenRouterModel {
                id: "openai/gpt-4o".into(),
                name: "".into(),
                context_length: None,
                pricing: None,
                input_modalities: vec![],
                output_modalities: vec![],
                top_provider: None,
                architecture: None,
                extra: Default::default(),
            },
        ]);
        let anth = catalog.by_provider("anthropic");
        assert_eq!(anth.len(), 1);
        assert_eq!(anth[0].id, "anthropic/claude-3.5-sonnet");
        let none = catalog.by_provider("meta");
        assert!(none.is_empty());
    }

    #[test]
    fn config_builder_composes() {
        let c = OpenRouterConfig::default()
            .with_base_url("https://example.com/api/v1")
            .with_api_key("sk-x")
            .with_site_url("https://myapp.example")
            .with_app_name("MyApp")
            .with_timeout(std::time::Duration::from_secs(30));
        assert_eq!(c.base_url, "https://example.com/api/v1");
        assert_eq!(c.api_key.as_deref(), Some("sk-x"));
        assert_eq!(c.site_url.as_deref(), Some("https://myapp.example"));
        assert_eq!(c.app_name.as_deref(), Some("MyApp"));
        assert_eq!(c.request_timeout.as_secs(), 30);
    }

    #[test]
    fn engine_transport_carries_identification_headers() {
        let engine = OpenRouterEngine::new(
            OpenRouterConfig::default()
                .with_api_key("sk-x")
                .with_site_url("https://myapp.example")
                .with_app_name("MyApp"),
        );
        let headers = engine.transport().extra_headers();
        let names: Vec<&str> = headers.iter().map(|(k, _)| k.as_str()).collect();
        assert!(names.contains(&"HTTP-Referer"), "site_url must become HTTP-Referer: {names:?}");
        assert!(names.contains(&"X-Title"), "app_name must become X-Title: {names:?}");
        // Site + app values propagated.
        assert!(headers
            .iter()
            .any(|(k, v)| k == "HTTP-Referer" && v == "https://myapp.example"));
        assert!(headers.iter().any(|(k, v)| k == "X-Title" && v == "MyApp"));
    }

    #[test]
    fn engine_transport_omits_headers_when_config_lacks_them() {
        let engine = OpenRouterEngine::new(OpenRouterConfig::default().with_api_key("sk"));
        assert!(engine.transport().extra_headers().is_empty());
    }

    #[test]
    fn transport_with_options_encodes_provider_block() {
        let engine = OpenRouterEngine::new(OpenRouterConfig::default().with_api_key("sk"));
        let opts = OpenRouterOptions {
            allow: vec!["Anthropic".into(), "OpenAI".into()],
            deny: vec!["Google".into()],
            order: vec!["Anthropic".into()],
            require_parameters: true,
            models: vec![
                "anthropic/claude-3.5-sonnet".into(),
                "openai/gpt-4o".into(),
            ],
        };
        let t = engine.transport_with_options(&opts);
        let extra = t.extra_body().expect("extra body populated");
        let provider = extra.get("provider").expect("provider block");
        assert_eq!(provider["allow"][0], "Anthropic");
        assert_eq!(provider["deny"][0], "Google");
        assert_eq!(provider["order"][0], "Anthropic");
        assert_eq!(provider["require_parameters"], true);
        let models = extra.get("models").expect("models fallback list");
        assert_eq!(models[0], "anthropic/claude-3.5-sonnet");
        assert_eq!(models[1], "openai/gpt-4o");
    }

    #[test]
    fn transport_with_empty_options_leaves_extra_body_unset() {
        let engine = OpenRouterEngine::new(OpenRouterConfig::default());
        let t = engine.transport_with_options(&OpenRouterOptions::default());
        assert!(t.extra_body().is_none());
    }

    #[test]
    fn transport_with_options_preserves_engine_headers() {
        let engine = OpenRouterEngine::new(
            OpenRouterConfig::default()
                .with_site_url("https://s.example")
                .with_app_name("A"),
        );
        let t = engine.transport_with_options(&OpenRouterOptions {
            allow: vec!["OnlyThis".into()],
            ..Default::default()
        });
        let names: Vec<&str> = t.extra_headers().iter().map(|(k, _)| k.as_str()).collect();
        assert!(names.contains(&"HTTP-Referer"), "engine-level headers survive per-request opts");
    }

    // ── LlmEngine trait impl ────────────────────────────

    #[test]
    fn inspect_reports_openrouter_engine_id() {
        let engine = OpenRouterEngine::new(OpenRouterConfig::default().with_api_key("sk"));
        let info = engine.inspect();
        assert_eq!(info.id, "cognition.remote/openrouter");
        assert_eq!(info.devices, vec![DeviceKind::Remote]);
        assert!(info.features.contains(&EngineFeature::Streaming));
        assert!(info.features.contains(&EngineFeature::ToolCalls));
    }

    #[test]
    fn inspect_architectures_reflects_populated_catalog() {
        let engine = OpenRouterEngine::new(OpenRouterConfig::default());
        engine.catalog.replace_with(vec![
            OpenRouterModel {
                id: "anthropic/claude-3.5-sonnet".into(),
                name: "".into(),
                context_length: None,
                pricing: None,
                input_modalities: vec![],
                output_modalities: vec![],
                top_provider: None,
                architecture: None,
                extra: Default::default(),
            },
            OpenRouterModel {
                id: "openai/gpt-4o".into(),
                name: "".into(),
                context_length: None,
                pricing: None,
                input_modalities: vec![],
                output_modalities: vec![],
                top_provider: None,
                architecture: None,
                extra: Default::default(),
            },
        ]);
        let info = engine.inspect();
        assert!(info.architectures.contains(&"anthropic/claude-3.5-sonnet".to_string()));
        assert!(info.architectures.contains(&"openai/gpt-4o".to_string()));
    }

    #[test]
    fn supports_scores_known_models_higher_than_unknown() {
        let engine = OpenRouterEngine::new(OpenRouterConfig::default());
        engine.catalog.replace_with(vec![OpenRouterModel {
            id: "anthropic/claude-3.5-sonnet".into(),
            name: "".into(),
            context_length: None,
            pricing: None,
            input_modalities: vec![],
            output_modalities: vec![],
            top_provider: None,
            architecture: None,
            extra: Default::default(),
        }]);
        let req = ExecutionRequirements { task: Task::Chat, ..Default::default() };
        let known = ModelRef { tri: "anthropic/claude-3.5-sonnet".into() };
        let unknown = ModelRef { tri: "meta/llama-super-secret-99b".into() };
        let s_known = engine.supports(&known, &req);
        let s_unknown = engine.supports(&unknown, &req);
        let score_of = |r: &SupportResult| match r {
            SupportResult::Supported(d) => d.score,
            _ => 0,
        };
        assert!(score_of(&s_known) > score_of(&s_unknown));
        // Both are Supported — unknown still positive so a
        // planner doesn't refuse to try it.
        assert!(matches!(s_known, SupportResult::Supported(_)));
        assert!(matches!(s_unknown, SupportResult::Supported(_)));
    }

    #[test]
    fn supports_recognizes_tri_prefix_stripping() {
        let engine = OpenRouterEngine::new(OpenRouterConfig::default());
        engine.catalog.replace_with(vec![OpenRouterModel {
            id: "anthropic/claude-3.5-sonnet".into(),
            name: "".into(),
            context_length: None,
            pricing: None,
            input_modalities: vec![],
            output_modalities: vec![],
            top_provider: None,
            architecture: None,
            extra: Default::default(),
        }]);
        let req = ExecutionRequirements { task: Task::Chat, ..Default::default() };
        // Requester passes a TRI-shaped id — the catalog holds
        // the OpenRouter-shape (vendor/name). supports() must
        // find the match by stripping the tg:model/ prefix.
        let tri = ModelRef {
            tri: "tg:model/anthropic/claude-3.5-sonnet".into(),
        };
        match engine.supports(&tri, &req) {
            SupportResult::Supported(d) => {
                assert_eq!(d.score, 85, "TRI-prefixed known model must score as known");
            }
            other => panic!("expected Supported, got {other:?}"),
        }
    }

    #[test]
    fn supports_rejects_non_chat_tasks() {
        let engine = OpenRouterEngine::new(OpenRouterConfig::default());
        let req = ExecutionRequirements {
            task: Task::Classification,
            ..Default::default()
        };
        let r = engine.supports(&ModelRef { tri: "x".into() }, &req);
        assert!(matches!(r, SupportResult::Unsupported(_)));
    }

    #[test]
    fn supports_rejects_required_non_remote_device() {
        let engine = OpenRouterEngine::new(OpenRouterConfig::default());
        let req = ExecutionRequirements {
            task: Task::Chat,
            device_preference: Some(DeviceKind::Gpu),
            require_device: true,
            ..Default::default()
        };
        let r = engine.supports(&ModelRef { tri: "x".into() }, &req);
        assert!(matches!(r, SupportResult::Unsupported(_)));
    }

    #[test]
    fn load_delegates_to_inner_remote_engine() {
        let engine = OpenRouterEngine::new(OpenRouterConfig::default());
        // Empty artifact + no default model → error path.
        let err = engine
            .load(b"", &LoadOptions::default())
            .unwrap_err();
        assert!(matches!(err, EngineError::InvalidInput(_)));
        // Non-empty artifact = model id → returns a model.
        let model = engine
            .load(b"anthropic/claude-3.5-sonnet", &LoadOptions::default())
            .expect("load must accept UTF-8 model id");
        // The returned EngineModel is opaque; just prove it's
        // reachable.
        assert!(!format!("{:?}", model.memory_usage()).is_empty());
    }

    #[test]
    fn refresh_if_stale_skips_when_fresh() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET).path("/models");
            then.status(200).json_body(sample_catalog_json());
        });
        let engine = OpenRouterEngine::new(
            OpenRouterConfig::default().with_base_url(server.base_url()),
        );
        // First call fetches — no prior stamp.
        let n1 = engine
            .refresh_if_stale(std::time::Duration::from_secs(3600))
            .unwrap();
        assert_eq!(n1, Some(2), "first call must fetch");
        assert_eq!(mock.hits(), 1);
        // Second call within the max-age window skips.
        let n2 = engine
            .refresh_if_stale(std::time::Duration::from_secs(3600))
            .unwrap();
        assert_eq!(n2, None, "fresh cache must skip fetch");
        assert_eq!(mock.hits(), 1, "no additional wire call");
    }

    #[test]
    fn refresh_if_stale_re_fetches_when_max_age_zero() {
        let server = MockServer::start();
        let mock = server.mock(|when, then| {
            when.method(GET).path("/models");
            then.status(200).json_body(sample_catalog_json());
        });
        let engine = OpenRouterEngine::new(
            OpenRouterConfig::default().with_base_url(server.base_url()),
        );
        engine
            .refresh_if_stale(std::time::Duration::from_secs(0))
            .unwrap();
        engine
            .refresh_if_stale(std::time::Duration::from_secs(0))
            .unwrap();
        // With max_age=0 EVERY call is "stale enough" — both
        // hit the wire.
        assert_eq!(mock.hits(), 2);
    }

    #[test]
    fn last_refreshed_stamps_on_success() {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(GET).path("/models");
            then.status(200).json_body(sample_catalog_json());
        });
        let engine = OpenRouterEngine::new(
            OpenRouterConfig::default().with_base_url(server.base_url()),
        );
        assert!(engine.catalog().last_refreshed().is_none());
        engine
            .refresh_if_stale(std::time::Duration::from_secs(3600))
            .unwrap();
        assert!(engine.catalog().last_refreshed().is_some());
    }

    #[test]
    fn catalog_derived_estimate_returns_pricing_and_context() {
        let engine = OpenRouterEngine::new(OpenRouterConfig::default());
        engine.catalog.replace_with(vec![OpenRouterModel {
            id: "anthropic/claude-3.5-sonnet".into(),
            name: "".into(),
            context_length: Some(200000),
            pricing: Some(OpenRouterPricing {
                prompt: Some("0.000003".into()),
                completion: Some("0.000015".into()),
                request: None,
                image: None,
                web_search: None,
                internal_reasoning: None,
            }),
            input_modalities: vec![],
            output_modalities: vec![],
            top_provider: Some(OpenRouterTopProvider {
                context_length: Some(200000),
                max_completion_tokens: Some(8192),
                is_moderated: Some(false),
            }),
            architecture: None,
            extra: Default::default(),
        }]);
        // Bare id.
        let est = engine
            .catalog_derived_estimate("anthropic/claude-3.5-sonnet")
            .expect("known model");
        assert_eq!(est.context_length, Some(200000));
        assert!((est.prompt_usd_per_token.unwrap() - 3e-6).abs() < 1e-12);
        assert!((est.completion_usd_per_token.unwrap() - 1.5e-5).abs() < 1e-12);
        assert_eq!(est.top_provider_moderated, Some(false));
        // TRI-prefixed id — same result via prefix stripping.
        let est_tri = engine
            .catalog_derived_estimate("tg:model/anthropic/claude-3.5-sonnet")
            .expect("known via TRI");
        assert_eq!(est_tri, est);
    }

    #[test]
    fn catalog_derived_estimate_returns_none_for_unknown() {
        let engine = OpenRouterEngine::new(OpenRouterConfig::default());
        assert!(engine.catalog_derived_estimate("meta/nonexistent").is_none());
    }

    #[test]
    fn strip_tri_prefix_handles_tg_and_teg_variants() {
        assert_eq!(strip_tri_prefix("tg:model/anthropic/x"), "anthropic/x");
        assert_eq!(strip_tri_prefix("teg:model/anthropic/x"), "anthropic/x");
        assert_eq!(strip_tri_prefix("anthropic/x"), "anthropic/x");
    }

    #[test]
    fn options_serialize_only_populated_fields() {
        let opts = OpenRouterOptions {
            allow: vec!["Anthropic".into()],
            deny: vec![],
            order: vec![],
            require_parameters: true,
            models: vec![],
        };
        let s = serde_json::to_string(&opts).unwrap();
        assert!(s.contains("allow"));
        assert!(!s.contains("deny"), "empty vec must be skipped");
        assert!(s.contains("require_parameters"));
    }
}
