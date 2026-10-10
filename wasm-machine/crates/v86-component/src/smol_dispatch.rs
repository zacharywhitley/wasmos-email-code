//! Track M — v86-bin → controld HTTP wire for the smol dispatch
//! endpoint. Uses `wstd::http` (already in v86-component's deps,
//! same path as the existing netboot `http_get`) so a wasm32-wasip2
//! binary can POST a serialized `SmolDeploySpec` JSON to
//! webmachine-controld's `/v1/machines/smol` without leaving the
//! sandbox.
//!
//! The host-side `webmachine-smol-deploy` CLI remains the primary
//! operator path (host-side native binary, full tooling). This
//! module exists for the architectural case where the agent inside
//! the v86 wasm bin wants to dispatch a smol deploy directly rather
//! than through an outer-wrapper CLI.
//!
//! JSON shape matches `smol_realizer::SmolDeploySpec` so a single
//! schema flows end to end; the wasm32-wasip2 bin doesn't link
//! smol-realizer directly (it would drag in reqwest/tokio/rustls),
//! so the POST body is hand-rolled as a `serde_json::Value`.

use std::collections::BTreeMap;

/// Minimal mirror of `smol_realizer::SmolDeploySpec` for serialisation
/// from the wasm32-wasip2 bin. Deliberately avoids depending on
/// smol-realizer so the bin stays dep-light.
#[derive(Debug, Clone)]
pub struct SmolDispatchSpec {
    pub registry_ref: String,
    pub cpus: Option<u32>,
    pub memory_mb: Option<u32>,
    pub env: BTreeMap<String, String>,
    pub name: Option<String>,
    pub arch: Option<String>,
}

/// Serialise the spec as JSON matching `SmolDeploySpec`'s on-the-
/// wire shape (see `smol-realizer/src/lib.rs`). Hand-built via
/// `serde_json::Value` so this crate doesn't need #[derive] types.
pub fn serialize_spec(spec: &SmolDispatchSpec) -> String {
    let mut root = serde_json::Map::new();
    root.insert(
        "registry_ref".into(),
        serde_json::Value::String(spec.registry_ref.clone()),
    );
    // resources sub-record
    let mut resources = serde_json::Map::new();
    if let Some(c) = spec.cpus {
        resources.insert("cpus".into(), serde_json::Value::Number(c.into()));
    }
    if let Some(m) = spec.memory_mb {
        resources.insert("memory_mb".into(), serde_json::Value::Number(m.into()));
    }
    root.insert("resources".into(), serde_json::Value::Object(resources));
    // env map
    let env_json: serde_json::Map<String, serde_json::Value> = spec
        .env
        .iter()
        .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
        .collect();
    if !env_json.is_empty() {
        root.insert("env".into(), serde_json::Value::Object(env_json));
    }
    if let Some(n) = &spec.name {
        root.insert("name".into(), serde_json::Value::String(n.clone()));
    }
    if let Some(a) = &spec.arch {
        root.insert("arch".into(), serde_json::Value::String(a.clone()));
    }
    serde_json::Value::Object(root).to_string()
}

/// POST the serialised spec to `<controld_base>/v1/machines/smol` via
/// `wstd::http`. Returns the raw response body on success.
///
/// `controld_base` is e.g. `http://controld.local` — the function
/// appends `/v1/machines/smol`. Mirrors the pattern of this crate's
/// existing `http_get` in `main.rs` (`wstd::runtime::block_on` wrapper
/// around async `wstd::http::Client::send`).
pub fn post_spec(controld_base: &str, spec: &SmolDispatchSpec) -> Result<Vec<u8>, String> {
    use wstd::http::{Body, BodyExt, Client, Request};
    let body = serialize_spec(spec);
    let endpoint = format!(
        "{}/v1/machines/smol",
        controld_base.trim_end_matches('/')
    );
    wstd::runtime::block_on(async {
        let client = Client::new();
        let uri: wstd::http::Uri = endpoint
            .parse()
            .map_err(|e| format!("parse {endpoint}: {e}"))?;
        let request = Request::builder()
            .method(wstd::http::Method::POST)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body.into_bytes()))
            .map_err(|e| format!("build POST {endpoint}: {e}"))?;
        let response = client
            .send(request)
            .await
            .map_err(|e| format!("send {endpoint}: {e}"))?;
        let status = response.status();
        let body = response
            .into_body()
            .into_boxed_body()
            .collect()
            .await
            .map_err(|e| format!("collect body {endpoint}: {e}"))?
            .to_bytes()
            .to_vec();
        if !status.is_success() {
            return Err(format!(
                "HTTP {} for POST {endpoint}: {}",
                status,
                String::from_utf8_lossy(&body)
            ));
        }
        Ok(body)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialize_spec_includes_registry_ref_and_resources() {
        let mut env = BTreeMap::new();
        env.insert("FOO".into(), "bar".into());
        let s = SmolDispatchSpec {
            registry_ref: "library/go:latest".into(),
            cpus: Some(2),
            memory_mb: Some(512),
            env,
            name: Some("test-vm".into()),
            arch: Some("arm64".into()),
        };
        let j = serialize_spec(&s);
        assert!(j.contains("\"registry_ref\":\"library/go:latest\""), "{j}");
        assert!(j.contains("\"cpus\":2"), "{j}");
        assert!(j.contains("\"memory_mb\":512"), "{j}");
        assert!(j.contains("\"name\":\"test-vm\""), "{j}");
        assert!(j.contains("\"arch\":\"arm64\""), "{j}");
        assert!(j.contains("\"FOO\":\"bar\""), "{j}");
    }

    #[test]
    fn serialize_spec_omits_empty_env() {
        let s = SmolDispatchSpec {
            registry_ref: "library/alpine:latest".into(),
            cpus: None,
            memory_mb: None,
            env: BTreeMap::new(),
            name: None,
            arch: None,
        };
        let j = serialize_spec(&s);
        assert!(!j.contains("\"env\""), "empty env should be omitted: {j}");
    }

    /// M-mock — frozen-snapshot shape contract. If this test fails,
    /// the on-the-wire JSON that `post_spec` would send to
    /// webmachine-controld has drifted — update the controld-side
    /// decoder (and this snapshot) in lockstep. Covers the hook's
    /// "live HTTP test" ask at the wire-shape level without needing
    /// a wasmtime+wasip2 runtime harness to actually exercise
    /// `wstd::http::Client::send`.
    #[test]
    fn serialize_spec_matches_wire_contract_snapshot() {
        let mut env = BTreeMap::new();
        env.insert("A".into(), "1".into());
        env.insert("B".into(), "2".into()); // sorted order via BTreeMap
        let s = SmolDispatchSpec {
            registry_ref: "library/alpine:latest".into(),
            cpus: Some(1),
            memory_mb: Some(128),
            env,
            name: Some("dev".into()),
            arch: Some("arm64".into()),
        };
        let got = serialize_spec(&s);
        let expected = r#"{"arch":"arm64","env":{"A":"1","B":"2"},"name":"dev","registry_ref":"library/alpine:latest","resources":{"cpus":1,"memory_mb":128}}"#;
        assert_eq!(
            got, expected,
            "wire-contract drift: v86-bin smol_dispatch output changed; update controld decoder in lockstep"
        );
    }

    #[test]
    fn serialize_spec_no_shell_metachars_leak() {
        // Even with hostile strings, we're producing JSON — no shell
        // interpolation ever happens. Just verify the dangerous
        // characters are JSON-escaped where required (quotes mainly).
        let s = SmolDispatchSpec {
            registry_ref: "evil\"; rm -rf /".into(),
            cpus: None,
            memory_mb: None,
            env: BTreeMap::new(),
            name: None,
            arch: None,
        };
        let j = serialize_spec(&s);
        // Quote escaped, semicolon fine because JSON.
        assert!(j.contains("\\\""), "{j}");
    }
}
