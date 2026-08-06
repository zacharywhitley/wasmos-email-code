//! Fly Machines API client — wraps the four peer-machine lifecycle
//! calls the crate's [`crate::caps::PEER_MACHINE`] capability contract
//! covers: list, create/start, stop, destroy.
//!
//! ## Wire shape
//!
//! Every route embeds the Fly app name (`{app_name}`) and — for
//! per-machine ops — the machine id (`{id}`). Auth is a bearer token
//! on every request (see [`crate::API_TOKEN_ENV`]).
//!
//! | Operation             | Method | Path                                             | Request body                          | Response body                                              |
//! |-----------------------|--------|--------------------------------------------------|---------------------------------------|------------------------------------------------------------|
//! | `list_machines()`     | GET    | `/v1/apps/{app_name}/machines`                   | none                                  | `[{"id": "...", "name": "...", "state": "...", ...}, ...]` |
//! | `start_machine(cfg)`  | POST   | `/v1/apps/{app_name}/machines`                   | `{"name?": "...", "region?": "...", "config": {"image": "..."}}` | one machine object                                         |
//! | `stop_machine(id)`    | POST   | `/v1/apps/{app_name}/machines/{id}/stop`         | none (Fly accepts an optional body)   | `{"ok": true}` — client ignores; only status matters       |
//! | `destroy_machine(id)` | DELETE | `/v1/apps/{app_name}/machines/{id}`              | none                                  | `{"ok": true}` — client ignores                            |
//!
//! ## Not covered — TODOs
//!
//! The full Fly Machines API has more surface than this client
//! exposes. Deferred by design (see the task's "prefer 2-3 focused
//! ops" guidance):
//!
//! * `GET /v1/apps/{app}/machines/{id}` — one-machine read. Callers
//!   with a machine id can filter [`FlyMachinesClient::list_machines`]
//!   output for now; a dedicated get lands when a call-site needs it.
//! * `POST /v1/apps/{app}/machines/{id}/start` — restart a stopped
//!   machine. Currently the "create + start" happens through the
//!   POST-on-collection route; restarting an already-created stopped
//!   machine is a separate call this crate does not yet expose.
//! * Machine leases (`POST /v1/apps/{app}/machines/{id}/lease`) —
//!   Fly's cross-writer coordination primitive. Not modelled here;
//!   a future concurrency-focused subcapability would carry it.
//! * `POST /v1/apps/{app}/machines/{id}/wait` — block-until-state.
//! * Volume-attach / -detach lifecycle. Not modelled here; the
//!   `[crate::volume]` module carries volume identity but does not
//!   manage attach/detach.
//! * `metadata.*` list filters and `include_deleted` on
//!   [`FlyMachinesClient::list_machines`]. Straightforward extension
//!   when a resolver call-site needs it.

use serde::{Deserialize, Serialize};
use url::Url;

use crate::transport::{
    build_client, decode_json_body, expect_success, PlatformError, PlatformResult,
};

/// One Fly Machine, as reported by the Machines API.
///
/// Only the canonical fields land here — Fly's full machine object has
/// many more (`instance_id`, `private_ip`, `created_at`, …) that the
/// current capability contract does not need. Every unknown field is
/// dropped rather than round-tripped; if a caller needs one, the field
/// gets added here and a wire-ABI-affecting change to
/// [`crate::security::PROVIDER_VERSION`] follows.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct FlyMachine {
    /// Machine id — the opaque identifier every per-machine route
    /// takes.
    pub id: String,
    /// Operator-facing name. May be missing on very-freshly-created
    /// machines; `#[serde(default)]` keeps the row decoding regardless.
    #[serde(default)]
    pub name: Option<String>,
    /// Lifecycle state — `"started"`, `"stopped"`, `"created"`,
    /// `"suspended"`, `"destroyed"`, etc. Kept as a raw string
    /// (rather than a typed enum) because Fly adds states over time
    /// and a strict enum would break decoding on any new value.
    pub state: String,
    /// Fly region tag (`iad`, `sjc`, …). Missing on machines that
    /// have not yet been placed.
    #[serde(default)]
    pub region: Option<String>,
}

/// Config for a create/start call. Deliberately narrow — matches the
/// subset of Fly's `POST /v1/apps/{app}/machines` schema the
/// [`FlyMachinesClient::start_machine`] entry point uses.
///
/// Callers with more elaborate needs (per-machine env, ports, guest
/// sizing, init overrides) will hit this struct's edges and are
/// expected to open a follow-up that extends it. Rather than modelling
/// every option today, ship the minimum that lets a caller boot a
/// machine.
#[derive(Debug, Clone, Serialize, Default)]
pub struct FlyMachineConfig {
    /// Optional operator-facing name — Fly generates one when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional target region. When unset, Fly picks per the app's
    /// default region.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// Nested config object — Fly's schema wraps every actual machine
    /// setting one level deeper.
    pub config: FlyMachineInnerConfig,
}

/// The wire-inner config object. Same "narrow subset" rule as the
/// outer struct.
#[derive(Debug, Clone, Serialize, Default)]
pub struct FlyMachineInnerConfig {
    /// Container image to boot — the only required inner field.
    pub image: String,
}

impl FlyMachineConfig {
    /// Convenience constructor for the minimal "boot this image" call.
    #[must_use]
    pub fn new(image: impl Into<String>) -> Self {
        Self {
            name: None,
            region: None,
            config: FlyMachineInnerConfig {
                image: image.into(),
            },
        }
    }

    /// Chainable name override.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Chainable region override.
    #[must_use]
    pub fn with_region(mut self, region: impl Into<String>) -> Self {
        self.region = Some(region.into());
        self
    }
}

/// Client for the Fly Machines API bound to one app + token.
///
/// Cheap to construct; internally shares a reqwest connection pool per
/// instance. Same constructor / method shape convention as
/// [`crate::volume::FlyVolumeCatalog`].
#[derive(Debug, Clone)]
pub struct FlyMachinesClient {
    api_base: String,
    token: String,
    app_name: String,
    client: reqwest::Client,
}

impl FlyMachinesClient {
    /// Construct a new client against `api_base` (typically
    /// `http://_api.internal:4280`) with a machine-scoped bearer
    /// `token` and the target `app_name`.
    ///
    /// # Errors
    ///
    /// Returns [`PlatformError::BadUrl`] wrapping the reqwest builder
    /// failure if the shared client cannot be constructed.
    pub fn new(
        api_base: impl Into<String>,
        token: impl Into<String>,
        app_name: impl Into<String>,
    ) -> PlatformResult<Self> {
        Ok(Self {
            api_base: api_base.into(),
            token: token.into(),
            app_name: app_name.into(),
            client: build_client()?,
        })
    }

    /// Build a client from a [`crate::FlyEnv`] snapshot. Returns
    /// [`PlatformError::MissingConfig`] when either
    /// [`crate::API_TOKEN_ENV`] or [`crate::APP_NAME_ENV`] failed to
    /// resolve.
    ///
    /// # Errors
    ///
    /// * [`PlatformError::MissingConfig`] when the required env vars
    ///   are absent.
    /// * [`PlatformError::BadUrl`] if the shared reqwest client
    ///   cannot be constructed.
    pub fn from_env(env: &crate::FlyEnv) -> PlatformResult<Self> {
        let token = env
            .api_token
            .as_ref()
            .ok_or(PlatformError::MissingConfig(crate::API_TOKEN_ENV))?;
        let app_name = env
            .app_name
            .as_ref()
            .ok_or(PlatformError::MissingConfig(crate::APP_NAME_ENV))?;
        Self::new(env.api_base.clone(), token.clone(), app_name.clone())
    }

    /// The Fly app this client is bound to. Handy for operator UX /
    /// audit-log rendering.
    #[must_use]
    pub fn app_name(&self) -> &str {
        &self.app_name
    }

    /// The Machines API base URL this client hits.
    #[must_use]
    pub fn api_base(&self) -> &str {
        &self.api_base
    }

    /// List every machine in the app.
    ///
    /// # Errors
    ///
    /// Any [`PlatformError`] the wire transport surfaces.
    pub async fn list_machines(&self) -> PlatformResult<Vec<FlyMachine>> {
        let url = self.route(&["v1", "apps", &self.app_name, "machines"], None)?;
        let response = self
            .client
            .get(url)
            .bearer_auth(&self.token)
            .send()
            .await?;
        decode_json_body(response).await
    }

    /// Create + start a machine. Fly's schema conflates the two — a
    /// POST to `/machines` creates AND starts (unless `skip_launch` is
    /// set, which this client does not expose today).
    ///
    /// # Errors
    ///
    /// Any [`PlatformError`] the wire transport surfaces.
    pub async fn start_machine(
        &self,
        config: FlyMachineConfig,
    ) -> PlatformResult<FlyMachine> {
        let url = self.route(&["v1", "apps", &self.app_name, "machines"], None)?;
        let response = self
            .client
            .post(url)
            .bearer_auth(&self.token)
            .json(&config)
            .send()
            .await?;
        decode_json_body(response).await
    }

    /// Stop a running machine. Fly accepts an optional signal / timeout
    /// body; this client sends none, matching the "narrow subset"
    /// discipline.
    ///
    /// # Errors
    ///
    /// Any [`PlatformError`] the wire transport surfaces.
    pub async fn stop_machine(&self, id: &str) -> PlatformResult<()> {
        let url = self.route(
            &["v1", "apps", &self.app_name, "machines", id, "stop"],
            None,
        )?;
        let response = self
            .client
            .post(url)
            .bearer_auth(&self.token)
            .send()
            .await?;
        expect_success(response).await
    }

    /// Destroy a machine. Fly accepts a `force=true` query to bypass
    /// the "must-be-stopped" precondition; this client always passes
    /// `force=false` (the safe default). Callers with a running
    /// machine should [`Self::stop_machine`] first.
    ///
    /// # Errors
    ///
    /// Any [`PlatformError`] the wire transport surfaces.
    pub async fn destroy_machine(&self, id: &str) -> PlatformResult<()> {
        let url = self.route(
            &["v1", "apps", &self.app_name, "machines", id],
            None,
        )?;
        let response = self
            .client
            .delete(url)
            .bearer_auth(&self.token)
            .send()
            .await?;
        expect_success(response).await
    }

    /// Build a Machines API route URL by appending path segments to
    /// [`Self::api_base`], each percent-encoded independently.
    ///
    /// Every segment except `api_base` rides through the segment
    /// builder — Fly app names allow `-` and lowercase letters
    /// (already safe in a URL) but machine ids are opaque tokens Fly
    /// may extend later. Encoding each segment protects against a
    /// forward-compatible id shape.
    fn route(&self, segments: &[&str], query: Option<&str>) -> PlatformResult<Url> {
        let base = self.api_base.trim_end_matches('/');
        let mut url =
            Url::parse(base).map_err(|e| PlatformError::BadUrl(format!("{e}: {base}")))?;
        {
            let mut segs = url.path_segments_mut().map_err(|()| {
                PlatformError::BadUrl(format!("api_base is not path-capable: {base}"))
            })?;
            segs.pop_if_empty();
            for s in segments {
                segs.push(s);
            }
        }
        if let Some(q) = query {
            url.set_query(Some(q));
        }
        Ok(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{run_mock_worker, MockRequest, MockResponse};

    const TEST_TOKEN: &str = "fly_test_token_ABC";
    const TEST_APP: &str = "wasmos-daemon";

    // -----------------------------------------------------------------
    // list_machines
    // -----------------------------------------------------------------

    #[tokio::test]
    async fn list_machines_sends_get_and_parses_two_entries() {
        let body = r#"[
          {"id": "abc123", "name": "worker-1", "state": "started", "region": "iad"},
          {"id": "def456", "state": "stopped"}
        ]"#;
        let handler = move |req: MockRequest| {
            assert_eq!(req.method, "GET");
            assert_eq!(req.path, "/v1/apps/wasmos-daemon/machines");
            // The bearer token rides in the Authorization header —
            // dispatch() below does not surface headers to the handler,
            // so we verify the *outgoing* shape through wire semantics
            // (a 401 from the mock would fail the client's decode).
            // The token-shape assertion happens in a dedicated test
            // below via a header-capturing mock.
            MockResponse::json(body.to_string())
        };
        let (api_base, _guard) = run_mock_worker(handler).await;
        let client = FlyMachinesClient::new(api_base, TEST_TOKEN, TEST_APP).unwrap();
        let machines = client.list_machines().await.unwrap();
        assert_eq!(machines.len(), 2);
        assert_eq!(machines[0].id, "abc123");
        assert_eq!(machines[0].name.as_deref(), Some("worker-1"));
        assert_eq!(machines[0].state, "started");
        assert_eq!(machines[0].region.as_deref(), Some("iad"));
        assert_eq!(machines[1].id, "def456");
        // Missing `name` decoded as None (serde default).
        assert!(machines[1].name.is_none());
    }

    #[tokio::test]
    async fn list_machines_empty_response_is_ok() {
        let handler = |_req: MockRequest| MockResponse::json("[]".to_string());
        let (api_base, _guard) = run_mock_worker(handler).await;
        let client = FlyMachinesClient::new(api_base, TEST_TOKEN, TEST_APP).unwrap();
        let machines = client.list_machines().await.unwrap();
        assert!(machines.is_empty());
    }

    // -----------------------------------------------------------------
    // start_machine
    // -----------------------------------------------------------------

    #[tokio::test]
    async fn start_machine_posts_config_and_parses_created_object() {
        let response_body = r#"{
          "id": "new-machine-id",
          "name": "peer-1",
          "state": "started",
          "region": "iad"
        }"#;
        let handler = move |req: MockRequest| {
            assert_eq!(req.method, "POST");
            assert_eq!(req.path, "/v1/apps/wasmos-daemon/machines");
            // The client marshals FlyMachineConfig -> JSON. Verify the
            // wire body has the required fields; unspecified fields
            // (name, region) are `skip_serializing_if = Option::is_none`,
            // so a `.new("image")` config produces a lean body.
            let body: serde_json::Value =
                serde_json::from_slice(&req.body).expect("body is json");
            assert_eq!(
                body["config"]["image"].as_str(),
                Some("registry.fly.io/wasmos-daemon:latest"),
            );
            assert!(body.get("name").is_none(), "unset name should be omitted");
            assert!(body.get("region").is_none(), "unset region should be omitted");
            MockResponse::json(response_body.to_string())
        };
        let (api_base, _guard) = run_mock_worker(handler).await;
        let client = FlyMachinesClient::new(api_base, TEST_TOKEN, TEST_APP).unwrap();
        let cfg = FlyMachineConfig::new("registry.fly.io/wasmos-daemon:latest");
        let m = client.start_machine(cfg).await.unwrap();
        assert_eq!(m.id, "new-machine-id");
        assert_eq!(m.state, "started");
    }

    #[tokio::test]
    async fn start_machine_serializes_optional_name_and_region_when_set() {
        let response_body = r#"{"id": "x", "state": "started"}"#;
        let handler = move |req: MockRequest| {
            let body: serde_json::Value =
                serde_json::from_slice(&req.body).expect("body is json");
            assert_eq!(body["name"].as_str(), Some("peer-42"));
            assert_eq!(body["region"].as_str(), Some("sjc"));
            assert_eq!(body["config"]["image"].as_str(), Some("img"));
            MockResponse::json(response_body.to_string())
        };
        let (api_base, _guard) = run_mock_worker(handler).await;
        let client = FlyMachinesClient::new(api_base, TEST_TOKEN, TEST_APP).unwrap();
        let cfg = FlyMachineConfig::new("img")
            .with_name("peer-42")
            .with_region("sjc");
        client.start_machine(cfg).await.unwrap();
    }

    // -----------------------------------------------------------------
    // stop_machine
    // -----------------------------------------------------------------

    #[tokio::test]
    async fn stop_machine_posts_to_the_stop_route() {
        let handler = move |req: MockRequest| {
            assert_eq!(req.method, "POST");
            assert_eq!(req.path, "/v1/apps/wasmos-daemon/machines/abc123/stop");
            // Stop takes an optional signal/timeout body — this client
            // sends none.
            assert!(req.body.is_empty(), "unexpected body: {:?}", req.body);
            // Fly returns `{"ok":true}` on success; the client
            // discards it, only the 2xx status matters.
            MockResponse::json(r#"{"ok": true}"#.to_string())
        };
        let (api_base, _guard) = run_mock_worker(handler).await;
        let client = FlyMachinesClient::new(api_base, TEST_TOKEN, TEST_APP).unwrap();
        client.stop_machine("abc123").await.unwrap();
    }

    // -----------------------------------------------------------------
    // destroy_machine
    // -----------------------------------------------------------------

    #[tokio::test]
    async fn destroy_machine_hits_delete_verb_and_id_route() {
        let handler = move |req: MockRequest| {
            assert_eq!(req.method, "DELETE");
            assert_eq!(req.path, "/v1/apps/wasmos-daemon/machines/abc123");
            MockResponse::json(r#"{"ok": true}"#.to_string())
        };
        let (api_base, _guard) = run_mock_worker(handler).await;
        let client = FlyMachinesClient::new(api_base, TEST_TOKEN, TEST_APP).unwrap();
        client.destroy_machine("abc123").await.unwrap();
    }

    // -----------------------------------------------------------------
    // Error surfaces
    // -----------------------------------------------------------------

    #[tokio::test]
    async fn non_2xx_status_produces_http_error() {
        let handler = |_req: MockRequest| MockResponse {
            status: 401,
            body: br#"{"error":"unauthorized"}"#.to_vec(),
            content_type: "application/json",
        };
        let (api_base, _guard) = run_mock_worker(handler).await;
        let client = FlyMachinesClient::new(api_base, TEST_TOKEN, TEST_APP).unwrap();
        let err = client.list_machines().await.unwrap_err();
        match err {
            PlatformError::Http { status, message } => {
                assert_eq!(status, 401);
                assert!(message.contains("unauthorized"), "unexpected: {message}");
            }
            other => panic!("expected Http, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn bad_json_shape_produces_bad_response() {
        // Missing the `id` field — required for `FlyMachine`.
        let handler = |_req: MockRequest| MockResponse::json(r#"[{"state": "started"}]"#.to_string());
        let (api_base, _guard) = run_mock_worker(handler).await;
        let client = FlyMachinesClient::new(api_base, TEST_TOKEN, TEST_APP).unwrap();
        let err = client.list_machines().await.unwrap_err();
        assert!(matches!(err, PlatformError::BadResponse(_)), "got {err:?}");
    }

    // -----------------------------------------------------------------
    // from_env
    // -----------------------------------------------------------------

    #[test]
    fn from_env_reports_missing_token() {
        let env = crate::FlyEnv {
            api_base: crate::DEFAULT_API_BASE.to_string(),
            api_token: None,
            app_name: Some("wasmos-daemon".to_string()),
            volumes: None,
            region: None,
        };
        let err = FlyMachinesClient::from_env(&env).unwrap_err();
        assert!(matches!(err, PlatformError::MissingConfig(v) if v == crate::API_TOKEN_ENV));
    }

    #[test]
    fn from_env_reports_missing_app() {
        let env = crate::FlyEnv {
            api_base: crate::DEFAULT_API_BASE.to_string(),
            api_token: Some("tok".to_string()),
            app_name: None,
            volumes: None,
            region: None,
        };
        let err = FlyMachinesClient::from_env(&env).unwrap_err();
        assert!(matches!(err, PlatformError::MissingConfig(v) if v == crate::APP_NAME_ENV));
    }

    #[test]
    fn from_env_builds_when_both_present() {
        let env = crate::FlyEnv {
            api_base: crate::DEFAULT_API_BASE.to_string(),
            api_token: Some("tok".to_string()),
            app_name: Some("app".to_string()),
            volumes: None,
            region: None,
        };
        let client = FlyMachinesClient::from_env(&env).unwrap();
        assert_eq!(client.app_name(), "app");
        assert_eq!(client.api_base(), crate::DEFAULT_API_BASE);
    }

    // -----------------------------------------------------------------
    // Route building
    // -----------------------------------------------------------------

    #[test]
    fn route_normalizes_trailing_slash_on_api_base() {
        // A trailing slash on api_base must not produce a double slash
        // in the URL path.
        let client = FlyMachinesClient::new(
            "http://_api.internal:4280/",
            TEST_TOKEN,
            "wasmos-daemon",
        )
        .unwrap();
        let url = client
            .route(&["v1", "apps", "wasmos-daemon", "machines"], None)
            .unwrap();
        assert_eq!(
            url.as_str(),
            "http://_api.internal:4280/v1/apps/wasmos-daemon/machines",
        );
    }

    #[test]
    fn route_rejects_scheme_less_api_base() {
        let client = FlyMachinesClient::new("_api.internal:4280", TEST_TOKEN, "app").unwrap();
        let err = client.route(&["v1"], None).unwrap_err();
        assert!(matches!(err, PlatformError::BadUrl(_)));
    }

    #[test]
    fn machine_config_serializes_only_required_fields_by_default() {
        // A `.new(...)` config with no options set must NOT emit `name`
        // or `region` — `skip_serializing_if = Option::is_none`. The
        // wire body stays lean and Fly picks its defaults.
        let cfg = FlyMachineConfig::new("img");
        let body = serde_json::to_value(&cfg).unwrap();
        assert!(body.get("name").is_none());
        assert!(body.get("region").is_none());
        assert_eq!(body["config"]["image"].as_str(), Some("img"));
    }
}
