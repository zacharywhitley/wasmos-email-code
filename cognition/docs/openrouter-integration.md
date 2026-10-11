# OpenRouter integration

**Status:** All five originally-deferred follow-ons shipped. `cognition-openrouter-adapter` is a full `LlmEngine`; identification headers + provider routing reach the wire; catalog has on-demand auto-refresh; catalog-derived estimates cross-reference with the perf DB.

**Related:** `docs/spec/cognition-llm-runtime.md` §25 (Remote backend), §26 (vLLM integration), §38 (Runtime selection policy), §40 (Performance database), §52 (Recovery / fallback).

---

## Why this crate exists

Retrospective observation (2026-08-31): the Phase 5 remote-adapter design assumed each downstream provider gets its own `Transport` impl. That's fine for endpoints with distinctive wire shapes, but it loses the value [OpenRouter](https://openrouter.ai) provides — a unified catalog + provider routing surface on top of OpenAI-compat.

Two failure modes of "just point `OpenAiTransport` at `openrouter.ai/api/v1`":

1. **Model catalog is invisible.** OpenRouter's `/api/v1/models` returns per-model context length, pricing, upstream providers, capability flags. Without consuming it, we hard-code assumptions or query providers individually.
2. **Provider routing is unreachable.** OpenRouter accepts request-body fields like `provider.allow` / `provider.deny` / `provider.order` / `models[]` to control which upstream serves a request. `OpenAiTransport` alone can't emit those.

`cognition-openrouter-adapter` treats OpenRouter as a first-class primitive with a catalog surface, while reusing `OpenAiTransport` verbatim for the actual `/v1/chat/completions` and `/v1/embeddings` round-trips.

---

## Layering

```
application
    │
    ▼
cognition_llm::Cognition
    │
    ▼
Registry (LlmEngine + Resolver)
    │
    ▼
OpenRouterEngine
    ├── OpenRouterCatalog     ── /api/v1/models (cached)
    │                            OpenRouterModel {
    │                              id, context_length,
    │                              pricing, top_provider,
    │                              modalities, ...
    │                            }
    │
    └── RemoteEngine<OpenAiTransport>  ── /v1/chat/completions
                                          /v1/embeddings
```

`OpenRouterEngine` is not itself an `LlmEngine` yet — Phase-0 shipping is the catalog + config + transport wiring. Turning it into a full `LlmEngine` that consults the catalog for `supports()` decisions is the biggest follow-on (see §Follow-ons).

---

## What ships in the scaffold

- **`OpenRouterConfig`** — API key, base URL, `HTTP-Referer` (site URL), `X-Title` (app name), request timeout.
- **`OpenRouterEngine::new(config)`** — constructs the engine with an empty catalog.
- **`OpenRouterEngine::refresh_catalog()`** — pulls `/api/v1/models`, replaces the cached catalog atomically. Failure leaves the previous catalog intact.
- **`OpenRouterCatalog`** — `all()`, `find(id)`, `by_provider(prefix)`. `RwLock`-guarded.
- **`OpenRouterModel`** — full schema for OpenRouter's `/models` entries. Unknown fields survive via `#[serde(flatten)] extra`.
- **`OpenRouterPricing`** — USD-per-token as decimal strings (matches OpenRouter's wire; avoids f64 precision issues on `0.000003` values). Parse helpers surface `f64`.
- **`OpenRouterOptions`** — routing preferences (`allow` / `deny` / `order` / `require_parameters` / `models`). Data structure exists; wiring into the outgoing request is a follow-on.
- **`OpenRouterError`** — `Transport`, `HttpStatus`, `Decode`.

9 tests: catalog schema round-trip, forward-compat via `extra`, mock-server fetch, HTTP error surfacing, previous-catalog-intact-on-failure, provider filter, config builder, options-serialization.

---

## What does NOT ship (with reasons)

- **`LlmEngine` implementation on `OpenRouterEngine`.** This crate provides the primitives; connecting them to Cognition's `LlmEngine::supports() / load()` is a design decision that couples with §38 planner work. Callers using the current scaffold construct a `RemoteEngine<OpenAiTransport>` themselves via `engine.transport()`.
- **Identification headers on chat requests.** `HTTP-Referer` + `X-Title` are added to `/models` fetches; adding them to `/v1/chat/completions` requires either (a) an upstream `OpenAiTransport::with_extra_headers` method or (b) wrapping in a decorator Transport. Small; deferred to keep this scaffold uncluttered.
- **Provider routing headers / body fields.** `OpenRouterOptions` captures the schema; injection needs the same header/body-extension surface as above. Follow-on.
- **Cost-based planner ranking.** Catalog metadata is captured; consuming it for `supports().score` requires §38 planner work.
- **Streaming catalog updates.** OpenRouter's catalog is stable enough for a startup pull + periodic refresh — no WebSocket-driven push needed today.

---

## Follow-on plan (ordered by dependency) — ALL SHIPPED

All five items below have landed. The follow-on section is preserved to document the dependency ordering + design rationale that led to each landing.

1. **`OpenAiTransport::with_extra_header(name, value)` + `with_extra_body(json)`** — SHIPPED (commit `5ba02b9`). Extra headers apply AFTER `Authorization: Bearer` so an intentional override wins. Extra body shallow-merges into the standard request; non-object extras are no-ops so a misconfigured extra can't corrupt the body. 3 integration tests via `httpmock` verify extras reach the wire; a regression test verifies bare transport emits neither.
2. Same commit — bundled with #1 since both flow through the same internal `decorate(req)` helper.
3. **`OpenRouterEngine: LlmEngine`** — SHIPPED. Delegates `load()` to an internal `RemoteEngine<OpenAiTransport>`. `inspect().id = "cognition.remote/openrouter"` (distinguishable from a bare OpenAI-compat pointing at OpenRouter). `supports()` consults the catalog — known models score 85, unknowns score 50 (positive, so a planner still tries them). TRI-prefixed ids (`tg:model/anthropic/claude-3.5-sonnet`) transparently strip to catalog-shape (`anthropic/claude-3.5-sonnet`).
4. **Auto-refresh** — SHIPPED as `refresh_if_stale(max_age)`. On-demand policy: only hits the wire if the catalog is stale (never fetched OR last fetch older than `max_age`). Returns `Ok(Some(count))` on real refresh, `Ok(None)` when the cached copy is fresh. Cognition doesn't ship a general background scheduler; callers invoke this before a decision point or on a fixed tick from their own loop.
5. **Catalog + `PerfDatabase` cross-reference** — SHIPPED as `catalog_derived_estimate(model_id) -> Option<CatalogDerivedEstimate>`. Distills static catalog metadata (context length, USD/token in + out, provider moderation flag) into a struct a caller feeds directly into a `PerfKey.configuration` field or a `PerfMeasurement`. Empirical latency numbers still get populated by actual runs; this bridges the static advertised numbers.

Related upstream extensions ready to graduate:
- `with_extra_header` + `with_extra_body` are usable outside OpenRouter too — Azure's `api-version`, vLLM's `guided_json`, custom tenant-routing headers, etc.
- `CatalogDerivedEstimate` is OpenRouter-shaped today; a `cognition-llm::PricingEstimate` trait would let TVM / other remote engines that expose per-model pricing feed the same PerfDB shape.

---

## Comparison with the existing Phase 5 remote path

| Concern | `OpenAiTransport` alone | `OpenRouterEngine` |
|---------|-------------------------|--------------------|
| Endpoint | Any OpenAI-compat | OpenRouter specifically |
| Model catalog | None (caller-supplied) | Live from `/api/v1/models` |
| Provider routing | Not surfaced | `OpenRouterOptions` (routing shape captured; wiring is follow-on) |
| Fallback | Cognition-side `FallbackChain` composes engines | OpenRouter-native `models[]` — model-level fallback upstream |
| Identification | None | `HTTP-Referer` + `X-Title` |
| Cost visibility | None | `pricing.prompt` / `pricing.completion` per token in USD |
| Multi-provider auth | Per-provider keys | One OpenRouter key |

Both paths compose via §52 `FallbackChain` — the engines are peers.

---

## Recipe: use OpenRouter TODAY via `OpenAiTransport` (interim)

For callers who need OpenRouter access before the full `OpenRouterEngine: LlmEngine` follow-on lands:

```rust
use cognition_remote_adapter::{openai::OpenAiTransport, RemoteEngine};

let transport = OpenAiTransport::new("https://openrouter.ai/api/v1")
    .with_api_key(std::env::var("OPENROUTER_API_KEY")?);
let engine = RemoteEngine::new(transport)
    .with_default_model("anthropic/claude-3.5-sonnet");
```

That loses catalog + routing but is functional today. Migrate to `OpenRouterEngine` once the `LlmEngine` implementation lands.
