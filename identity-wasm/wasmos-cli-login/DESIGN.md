# `wasmos-cli-login` design · Campaign IX Slice 1

**Opened**: 2026-10-02 (triggered by Cobalt Campaign IX — see `~/git/cobalt/fhir-wasm/docs/security/campaign-ix-charter.md` + `~/git/cobalt/fhir-wasm/docs/security/iam-recon-2026-10-02.md`).

**Position**: Companion to `wasmos-tokens` (slice D) and `wasmos-oidc` (slice D) — this crate adds the end-to-end CLI "login" dance (loopback redirect + browser launch + PKCE orchestration + persistent token store) that the existing lower-level crates do not package.

## Slice falsifier (sharpened post-design-review · user-sealed · verbatim)

> **Can a generic non-Cobalt WasmOS CLI perform OAuth/OIDC Authorization Code + PKCE through a loopback redirect, securely persist the resulting credential using the operating system's credential facility, survive process termination, transparently refresh credentials, and correctly require reauthentication when the credential can no longer be refreshed?**

**If not, fix WasmOS.** This design asserts that the answer is YES after Slice 1 lands.

## Closure evidence table (user-sealed · must all PASS to seal Slice 1)

```
browser/loopback/PKCE             PASS
state/CSRF protection             PASS
secure durable persistence        PASS
process restart                   PASS
refresh                           PASS
terminal refresh → relogin        PASS
negative callback cases           PASS
no Cobalt dependency              PASS
no plaintext normal credential    PASS
```

**New closure criterion (user-sealed · verbatim)**:
> *No long-lived OAuth credential is persisted in plaintext by the normal login path.*

## What exists today in `identity-wasm/`

| Crate | What's there (relevant to Slice 1) |
|---|---|
| `wasmos-oidc` | `DiscoveryDocument` · `Issuer` · `Jwks` · `verify_jwt` · `HttpClient` trait · `PkceVerifier` / `PkceChallenge` / `PkceChallengeMethod` · `AuthorizationRequestBuilder` |
| `wasmos-tokens` | `AccessToken` · `TokenCacheKey` · `TokenCache` (in-memory) · `TokenEndpoint` trait (client_credentials + refresh + authorization_code + token_exchange) · `AuthorizationCodeExchange` · `AuthorizationCodeProvider` · `RefreshingProvider` · `TokenProvider` trait · `SecretString` · `Clock` |
| `wasmos-credentials` | **CRYPTOGRAPHIC** credential handles — `CredentialHandle` · `CredentialProvider` · `sign` / `public_key` / `attest`. *NOT token persistence.* Different concern. |

## What's MISSING (and this slice adds)

1. **Loopback-redirect listener** (ephemeral localhost port) that catches the OIDC `?code=...&state=...` callback.
2. **Browser launch** abstraction (default: cross-platform `open`/`webbrowser` crate; mockable for tests).
3. **PKCE + state orchestration** that ties the auth URL ↔ loopback-received code → token exchange via `wasmos-tokens::AuthorizationCodeProvider`.
4. **`CredentialStore` trait** — generalisation of `TokenCache` for durable persistence (today's `TokenCache` is in-memory only).
5. **Token-lifecycle helper** that reads persisted token, auto-refreshes via `RefreshingProvider` when expired, and re-raises "re-login required" when refresh fails.

## Design decisions

### D1 · `CredentialStore` trait lives in `wasmos-tokens`

Rationale: token persistence is `wasmos-tokens`'s territory (today's `TokenCache` is "in-memory CredentialStore"). Lifting the trait keeps the layering clean:

```
wasmos-oidc        (discovery, JWT, PKCE verifier/challenge primitives)
   │
   ▼
wasmos-tokens      (AccessToken, Providers, TokenCache,
   │                CredentialStore trait [NEW])
   │
   ▼
wasmos-cli-login   (loopback + browser + orchestration;
                    takes Arc<dyn CredentialStore>)
```

**Separate crates for platform adapters** (invariant from user: `wasmos-cli-login` MUST NOT know about Keychain/libsecret/Credential Manager):

```
wasmos-tokens::CredentialStore   trait
     │
     ├── wasmos-tokens::MemoryStore         (in-memory; today's TokenCache role)
     ├── wasmos-cli-login::FileStore        (JSON on disk; dev default)
     └── wasmos-credentials-keyring         (NEW crate; cross-platform OS keychain
                                             via the `keyring` crate)
```

Slice 1 ships `MemoryStore` + `FileStore`. The OS-keychain adapter (`wasmos-credentials-keyring`) is a **companion crate** landing in the same slice if time permits, otherwise an immediate follow-on; `FileStore` is a usable default for the CLI dev case while that lands.

### D2 · Public shape of `wasmos-cli-login` (API ergonomics refined post-review)

**User-sealed principle (verbatim)**: *"Don't expose implementation dependencies merely because tests need injection. ... Testability shouldn't make the normal consumer API ugly. Cobalt should see a product-quality WasmOS capability, not the seams of its integration-test harness."*

Public API has two layers:

**Ergonomic normal-consumer surface** (Cobalt uses this verbatim):

```rust
pub struct LoginConfig {
    pub issuer: Issuer,
    pub client_id: String,
    pub scopes: Vec<String>,
    pub audience: Option<String>,
    pub redirect_port: u16,          // 0 = ephemeral
    pub timeout: Duration,
}

/// Normal login call. Uses the real `SystemBrowserLauncher`
/// and a default `HttpClient` built from `reqwest`.
pub async fn login(
    cfg: LoginConfig,
    store: Arc<dyn CredentialStore>,
) -> Result<LoginOutcome, LoginError>;

/// Return a valid AccessToken, refreshing transparently
/// through the embedded `RefreshingProvider` if the stored
/// access token is expired. Owns the whole lifecycle:
///
///     load
///       ↓
///     access token still valid ──→ return
///       ↓ no
///     refresh token exists?
///       ↓ yes
///     refresh
///       ├── success → persist replacement → return
///       └── terminal auth failure → ReLoginRequired
///
/// Caller never needs to know why it got the bearer token.
pub async fn ensure_valid_token(
    store: Arc<dyn CredentialStore>,
    store_key: &StoreKey,
) -> Result<AccessToken, LoginError>;
```

**Builder surface for test injection** (not what Cobalt uses):

```rust
/// Full-control builder — the normal `login(cfg, store)`
/// delegates to `LoginFlow::new(cfg).run(store).await`.
pub struct LoginFlow {
    cfg: LoginConfig,
    http: Option<Arc<dyn HttpClient>>,
    browser: Option<Arc<dyn BrowserLauncher>>,
    clock: Option<Arc<dyn Clock>>,
}

impl LoginFlow {
    pub fn new(cfg: LoginConfig) -> Self;
    pub fn http(self, http: Arc<dyn HttpClient>) -> Self;
    pub fn browser(self, browser: Arc<dyn BrowserLauncher>) -> Self;
    pub fn clock(self, clock: Arc<dyn Clock>) -> Self;
    pub async fn run(self, store: Arc<dyn CredentialStore>)
        -> Result<LoginOutcome, LoginError>;
}
```

Tests use the builder; Cobalt uses `login(cfg, store)`. Both land at the same orchestration path internally. Default-when-not-overridden:
- `http` → `reqwest::Client::new()` wrapped in a `ReqwestHttpClient` adapter
- `browser` → `SystemBrowserLauncher` (which gracefully returns the auth URL on launch failure per D6)
- `clock` → `wasmos_tokens::SystemClock`

**Result + error type**:

```rust
pub struct LoginOutcome {
    pub token: AccessToken,
    pub id_token_claims: Value,
    /// Opaque key the caller passes back to
    /// `ensure_valid_token` later.
    pub store_key: StoreKey,
}

#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    #[error("http: {0}")] Http(String),
    #[error("discovery: {0}")] Discovery(String),
    #[error("listener bind: {0}")] Bind(String),
    #[error("couldn't open browser (open this URL manually: {url})")]
    BrowserLaunchFailed { url: String },
    #[error("timeout after {0:?}")] Timeout(Duration),
    #[error("state mismatch")] StateMismatch,
    #[error("duplicate callback / replay rejected")] ReplayRejected,
    #[error("authorization server error: {0}")] AsError(String),
    #[error("token: {0}")] Token(TokenError),
    #[error("store: {0}")] Store(StoreError),
    #[error("re-login required: {0}")] ReLoginRequired(String),
}
```

Note `BrowserLaunchFailed` carries the URL (D6 contract) and `ReplayRejected` is explicit (D8 new case).

### D3 · Public shape of `wasmos-tokens::CredentialStore`

**User-sealed principle (verbatim)**: *"Keep `PersistedCredential` deliberately OAuth/OIDC-generic, not CLI-shaped. It should represent the material necessary for token lifecycle, not browser-login state."*

So `PersistedCredential` carries only: issuer, client_id, scopes, access_token, token_type, expires_at, refresh_token, id_token_claims. No PKCE verifier, no state, no redirect-port — those belong only to the in-flight dance and never persist.

```rust
// in wasmos-tokens

/// Stable identifier under which a credential is persisted.
/// Chosen by the login flow (typically a hash of issuer +
/// client_id + sorted-scopes); opaque to the store.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StoreKey(pub String);

/// A persisted OAuth credential — enough to resume a session
/// without re-running the browser flow.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct PersistedCredential {
    /// Issuer URL at the time of acquisition.
    pub issuer: String,
    /// Client id used.
    pub client_id: String,
    /// Scopes granted.
    pub scopes: Vec<String>,
    /// Access token (serialised with SecretString's redacting Debug).
    pub access_token: SecretString,
    /// Access token type (usually "Bearer").
    pub token_type: TokenType,
    /// Expires-at as Unix seconds.
    pub expires_at: u64,
    /// Refresh token if the AS issued one.
    pub refresh_token: Option<SecretString>,
    /// id_token claims parsed to serde_json::Value — kept opaque
    /// so this crate doesn't dictate claim shape.
    pub id_token_claims: serde_json::Value,
}

#[async_trait]
pub trait CredentialStore: Send + Sync {
    async fn put(&self, key: &StoreKey, cred: &PersistedCredential) -> Result<(), StoreError>;
    async fn get(&self, key: &StoreKey) -> Result<Option<PersistedCredential>, StoreError>;
    async fn delete(&self, key: &StoreKey) -> Result<(), StoreError>;
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("io: {0}")] Io(String),
    #[error("serialization: {0}")] Serde(String),
    #[error("backend: {0}")] Backend(String),
}

/// In-memory CredentialStore — the role today's TokenCache
/// serves, lifted so the trait has at least one native impl
/// without pulling filesystem or keychain deps.
pub struct MemoryStore { /* HashMap<StoreKey, PersistedCredential> */ }
impl CredentialStore for MemoryStore { … }
```

### D4 · OS keychain is MANDATORY for Slice 1 closure (user-sealed revision)

**Change from the original design**: the plaintext `FileStore` is NOT the slice-default and does NOT satisfy the falsifier. Reasons (user-verbatim):

> *"If we close Slice 1 with `refresh_token → JSON file chmod 0600` we haven't actually closed that finding. We've created a temporary alternative and moved the security requirement. 0600 protects against other ordinary users. It doesn't give us the security properties of macOS Keychain, Windows Credential Manager, or an appropriate Linux secret service, and the refresh token is the credential we particularly don't want casually sitting in a file."*

Shape of persistence this slice ships:

```
CredentialStore
    ├── MemoryStore              (test / ephemeral)
    └── platform secure store    (normal durable implementation)
                 ↓
         wasmos-credentials-keyring
                 ↓
         cross-platform `keyring` crate
                 ↓
         Keychain / Secret Service / Credential Manager
```

**Companion crate `wasmos-credentials-keyring` ships in Slice 1**, not as a follow-on. It wraps the cross-platform `keyring` crate; it is the `CredentialStore` implementation the normal login path uses. If `keyring` proves unsuitable on a platform, that is useful Slice-1 evidence — fix it in WasmOS, don't paper it over.

**`FileStore` optional / discouraged**: may exist if there is a concrete need (e.g. a test fixture that doesn't want to touch the real keychain), but is NOT the default and does NOT satisfy the slice falsifier. If kept, it ships with a loud warning in its docstring + `#[deprecated]` on anything that would make it look like a production option.

**New closure criterion (user-sealed · verbatim)**:
> *No long-lived OAuth credential is persisted in plaintext by the normal login path.*

The acceptance tests enforce this: inspecting what the normal `login()` + `wasmos-credentials-keyring` writes must NOT produce a plaintext token on disk. Tests use the real keychain on CI runners that have one; CI without a keychain gets `MemoryStore` only (and tests clearly label themselves as not exercising durability on those runners).

### D5 · Loopback listener (deliberately tiny protocol contract)

Implementation: minimal `tokio::net::TcpListener` + hand-rolled HTTP/1.1 single-request parser. Only shape accepted:

```
GET /callback?... HTTP/1.1
```

**Strict bounds (every one enforced)**:

```
request-line length      ≤ 8 KiB
total header bytes       ≤ 16 KiB
query bytes              ≤ 8 KiB
number of params         ≤ 32
read timeout             10 seconds for the whole request
connection                single-shot — one connection, one request
```

Any violation → connection drop, no response body.

**Security invariants enforced in the handler**:

```
state checked BEFORE code accepted
duplicate code/state rejected (single-use listener)
code XOR error semantics (the AS returns one or the other, never both)
percent-decoding strict (reject malformed % sequences)
callback consumed exactly once
```

- Bind only to 127.0.0.1 (never 0.0.0.0 — enforced in `TcpListener::bind`).
- Timeout per `cfg.timeout` across the whole dance.
- Respond with a short HTML page "You can close this tab" + best-effort `<script>window.close()</script>`.
- Zero the authorization code in memory after exchange.

**Non-goal (deliberate)**: the parser must NOT drift toward a reusable mini HTTP stack. The moment it would want chunking, bodies, keep-alive, routing, path dispatch, etc., D5 has failed and the design should pivot to a real HTTP implementation.

### D6 · Browser launcher (abstraction + fallback-URL contract)

The abstraction isn't really "launch a browser" — it's **"present this authorization URI to the user through the normal interactive mechanism."** `BrowserLauncher` is reasonable naming for the current requirement.

Trait + two implementations:

- `SystemBrowserLauncher` — wraps the `open` crate (cross-platform: `xdg-open` on Linux, `open` on macOS, `start` on Windows).
- `MockBrowserLauncher` (test-only) — records the URL it was asked to open; a companion test helper fetches that URL + the loopback callback programmatically to simulate the full dance.

**Browser-launch failure contract (user-sealed · important)**: when the system browser cannot be launched (headless env, no DISPLAY, missing `open` command), `login()` MUST surface the authorization URL to the caller so the CLI can say *"couldn't open your browser; open this URL"*. Error shape:

```rust
pub enum LoginError {
    …
    #[error("couldn't open browser (open this URL manually: {url})")]
    BrowserLaunchFailed { url: String },
    …
}
```

The loopback listener keeps running after a browser-launch failure (within the timeout) so a user who copy-pastes the URL into any browser on the same machine still completes the dance.

### D7 · Explicit non-goals this slice

- **RFC 8628 Device Authorization Grant** — out per Campaign-IX charter.
- **Confidential clients** — RFC 8252 says CLIs are public clients; no `client_secret` support.
- **UDAP / mTLS client auth** — SMART-adjacent; orthogonal.
- **Hardware-key-bound auth** (PKCS#11, WebAuthn) — covered by `wasmos-credentials`, not Slice 1's business.
- **Token revocation (RFC 7009)** — logout is a Slice-2 Cobalt concern that composes `CredentialStore::delete`; the AS-side revocation call is a bonus not required for the slice falsifier.
- **Dynamic client registration (RFC 7591)** — assume pre-registered client_id.
- **GUI-less environments** — the `--dangerously-disable-authentication` bypass handles truly headless cases; TTY-only login is a future Device-Flow slice.

### D8 · Slice falsifier acceptance tests (expanded post-review)

End-to-end integration test living in `wasmos-cli-login/tests/`:

- Spin up a mock OIDC AS (hand-rolled in the test; the test crate owns the whole lifecycle).
- Invoke `LoginFlow::new(cfg).http(mock_http).browser(mock_browser).run(store).await`.
- Assert: `LoginOutcome` is Ok · `PersistedCredential` was written through `CredentialStore` · the `id_token_claims` contain the mock subject.
- **Assert the mock AS saw the expected `code_verifier`** in the token request body (proves PKCE actually participated in the exchange, not merely was generated).
- Drop the login process, construct a NEW `CredentialStore` handle over the same backing store, call `ensure_valid_token(store, &key)`.
- Assert: returns the still-valid token WITHOUT re-launching the browser.
- Advance mock clock past expiry; call `ensure_valid_token` again.
- Assert: refresh-token flow fires, new access token returned, store updated — all WITHOUT re-launching browser.

**Adversarial tests (expanded post-review · 3 new cases)**:

| Test | Expected error |
|---|---|
| State mismatch | `LoginError::StateMismatch` |
| Timeout | `LoginError::Timeout` |
| AS returns `error=access_denied` | `LoginError::AsError` |
| Store corrupted on disk (if `FileStore` kept as test fixture) | `LoginError::Store(StoreError::Serde(..))` |
| Refresh token rejected | `LoginError::ReLoginRequired` |
| **Authorization response missing both `code` and `state`** (NEW) | `LoginError::AsError` |
| **Duplicate callback / replay attempt** (NEW) — second request to the same loopback listener after first succeeded | listener is already torn down → connection refused OR `LoginError::ReplayRejected` depending on race |
| **PKCE verifier mismatch at token endpoint** (NEW) — AS mock rejects when `code_verifier` doesn't match the stored challenge | `LoginError::Token(TokenError::InvalidGrant)` |

**Must also pass (closure evidence table)**:
- `no_plaintext_normal_credential_test` — probes the keychain backing store after `login()` + verifies no plaintext of `access_token`/`refresh_token` lives in any inspectable file on disk under the user's expected cache dirs.

If all these pass, the Slice-1 falsifier is answered YES.

## Layering summary (reads top → bottom)

```
┌─────────────────────────────────────────────────────────────┐
│  wasmos-cli-login                                           │
│    LoginConfig / login() / ensure_valid_token()             │
│    BrowserLauncher trait + SystemBrowserLauncher            │
│    FileStore (impl CredentialStore)                         │
│    hand-rolled loopback listener + HTTP/1.1 parser          │
└─────────────────────────────────────────────────────────────┘
            │                   │                   │
            ▼                   ▼                   ▼
┌─────────────────┐   ┌───────────────────┐   ┌────────────────┐
│ wasmos-oidc     │   │ wasmos-tokens     │   │ `open` crate   │
│   Issuer        │   │  CredentialStore  │   │                │
│   Discovery     │   │   trait (NEW)     │   │                │
│   Pkce{Verifier │   │  MemoryStore      │   │                │
│    Challenge}   │   │  AuthorizationCo- │   │                │
│   HttpClient    │   │   deProvider      │   │                │
│   verify_jwt    │   │  RefreshingProv.  │   │                │
└─────────────────┘   └───────────────────┘   └────────────────┘
```

## Slice-1 shipping plan (D4-revised: keychain required for closure)

1. **`wasmos-tokens` extension**: add `CredentialStore` trait + `StoreKey` + `PersistedCredential` (OAuth-generic) + `StoreError` + `MemoryStore`. Backward-compatible — existing `TokenCache` stays as-is.
2. **`wasmos-cli-login` creation**: new crate with `LoginConfig`, `login(cfg, store)`, `LoginFlow` builder, `ensure_valid_token()`, `BrowserLauncher` trait + `SystemBrowserLauncher`, loopback listener (strict D5 bounds), unit tests. No `FileStore` as the default; may add later only if a concrete test need surfaces that `MemoryStore` can't cover.
3. **`wasmos-credentials-keyring` creation (REQUIRED FOR SLICE CLOSURE)**: new platform adapter crate wrapping the cross-platform `keyring` crate. Implements `CredentialStore` over the OS secret store (macOS Keychain / Secret Service / Windows Credential Manager).
4. **End-to-end acceptance tests**: integration test crate matching D8 — happy path + 8 adversarial cases + `no_plaintext_normal_credential_test` (D4 enforcement).
5. **README** at `~/git/wasmos/identity-wasm/wasmos-cli-login/README.md` describing the "boring consumer" pattern + explicit keychain-required stance.

## What Cobalt sees after Slice 1 (preview of Slice 2)

```rust
use wasmos_cli_login::{login, LoginConfig};
use wasmos_credentials_keyring::KeyringStore;

// cobalt login
async fn cobalt_login(server_url: &str) -> Result<(), anyhow::Error> {
    let discovery_from_server = fetch_cobalt_iam_config(server_url).await?;
    let cfg = LoginConfig {
        issuer: discovery_from_server.issuer,
        client_id: discovery_from_server.cobalt_cli_client_id,
        scopes: vec!["openid".into(), "profile".into(), "cobalt.user".into()],
        audience: Some(discovery_from_server.audience),
        redirect_port: 0,
        timeout: Duration::from_secs(120),
    };
    let store = Arc::new(KeyringStore::for_service("cobalt-cli")?);
    let _outcome = login(cfg, store).await?;
    println!("Logged in to {server_url}");
    Ok(())
}

// per-command auth transparency through CobaltClient
async fn cobalt_installed(server_url: &str) -> Result<_> {
    let client = CobaltClient::for_server(server_url).await?; // obtains token via ensure_valid_token
    client.get("/__cobalt/installed").send().await? ...
}
```

Cobalt sees the ergonomic 2-argument `login(cfg, store)` — the `LoginFlow` builder's dependencies stay invisible. `CobaltClient` wraps `reqwest::Client` + `ensure_valid_token`. Each live-server command switches from `reqwest::Client::new()` to `CobaltClient::for_server(url)`. Any new command written after Slice 2 would have to work actively to avoid the common path — invariant 7 enforced structurally.

## No code in this commit

Design-only. Next commits land the crate skeleton + impl + tests per the shipping plan.
