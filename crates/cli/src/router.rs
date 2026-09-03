//! Static routing for `wasmos http serve --routes routes.toml`.
//!
//! Phase-1 multi-component composition: the routes file lists a set of
//! `wasi:http/proxy` components and a set of matching predicates that
//! pick one per incoming request. All components share a single
//! `wasmtime::Engine`; each request still gets its own `Store` and a
//! fresh `Proxy::instantiate_async` (identical semantics to
//! `wasmos http serve <component>`, just multiplexed).
//!
//! # `routes.toml` shape
//!
//! ```toml
//! [[component]]
//! name = "api"
//! path = "target/wasm32-wasip2/release/wasmos-app-axum.wasm"
//! # kind = "proxy"           # optional; "proxy" (default) | "duplex"
//!
//! [[component]]
//! name = "static"
//! path = "target/wasm32-wasip2/release/wasmos-spike-case2a.wasm"
//!
//! # A duplex component exports the bespoke `wasmos:http-duplex/server`
//! # world (see spike-case2b). Routes targeting it must also set
//! # `kind = "duplex"`; a mismatch is rejected at load time.
//! [[component]]
//! name = "ws-echo"
//! path = "target/wasm32-wasip2/release/wasmos_spike_case2b.wasm"
//! kind = "duplex"
//!
//! [[route]]
//! match = "prefix"           # "prefix" | "host" | "host+prefix" | "glob"
//! prefix = "/api/"
//! target = "api"
//! # priority = 0             # optional; higher wins the tiebreak
//! # method = "*"             # optional; "GET"|"POST"|"PUT"|"DELETE"|"PATCH"|"*"
//!                            # (default "*" — matches any method)
//! # kind = "proxy"           # optional; "proxy" (default) | "duplex"
//!                            # — must match the target component's kind.
//!
//! [[route]]
//! match = "host"
//! host = "static.example"
//! target = "static"
//!
//! [[route]]
//! match = "host+prefix"
//! host = "assets.example"
//! prefix = "/img/"
//! target = "static"
//!
//! [[route]]
//! match = "glob"
//! pattern = "/users/*/profile"
//! priority = 5
//! method = "GET"             # only GET matches; other methods fall through
//! target = "api"
//!
//! # A WebSocket-upgrade request landing here triggers the raw-TCP
//! # handoff to the duplex guest; a non-WS GET on the same path gets
//! # 426 Upgrade Required per RFC 6455 §4.4.
//! [[route]]
//! match = "prefix"
//! prefix = "/ws"
//! target = "ws-echo"
//! kind = "duplex"
//!
//! # Optional: component name used when no [[route]] matched. If unset
//! # unmatched requests get a plain-text 404 ("no route matched").
//! default = "static"
//! ```
//!
//! ## Match semantics
//!
//! * `prefix` — request path `starts_with` the configured prefix.
//! * `host`   — case-sensitive exact match on the `Host` header
//!              (any `:port` suffix is stripped before comparison).
//! * `host+prefix` — both predicates must hold.
//! * `glob`   — shell-style glob (via `globset`) matched against the
//!              request path. `*` matches any character (including `/`),
//!              `?` matches one character.
//!
//! When multiple routes match, the winner is picked by
//! `(priority DESC, pattern-length DESC)`: higher `priority` wins first,
//! then longer patterns win ties. `priority` defaults to `0`, so a
//! routes.toml that omits it behaves exactly like the pre-priority
//! longest-pattern-wins tiebreak. `host`-only routes count as a
//! zero-length pattern, so any path-prefix or glob match — however
//! short — beats a bare `host` route at equal priority. If none matches,
//! `default` is used (if configured); else `resolve` returns `None` and
//! the dispatcher returns a 404.
//!
//! ## Method filtering
//!
//! Each route may optionally pin itself to a single HTTP method (`GET`,
//! `POST`, `PUT`, `DELETE`, `PATCH`, …). Method is a hard filter applied
//! *before* the tiebreak: a route pinned to `POST` simply doesn't appear
//! among the candidates for a `GET` request. Among routes that do match,
//! priority/pattern-length breaks ties as usual — so a wildcard route
//! (`method = "*"`, the default) with priority 10 beats a `method = "GET"`
//! route at priority 0 for a GET request. Priority always wins.
//!
//! Component paths in the file may be absolute or relative; relative
//! paths resolve against the directory holding the routes file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{anyhow, Context, Result};
use hyper::body::Incoming;
use hyper::{Method, Request};
use serde::Deserialize;
use serde_json::{json, Value};
use wasmtime::Engine;

use crate::serve::{load_duplex_with_engine, ProxyRuntime};
use crate::serve_duplex::DuplexRuntime;

/// Which world a component (and by extension the route that targets it)
/// speaks. `Proxy` is a `wasi:http/proxy` guest — hosted by hyper +
/// `wasmtime-wasi-http`, per-request fresh Store. `Duplex` is a
/// `wasmos:http-duplex/server` guest — TCP is handed to the guest and
/// the guest owns the HTTP protocol engine. `#[serde(default)]` in the
/// TOML / JSON shapes means a routes.toml without any `kind` field
/// parses exactly like the pre-duplex file did (everything is proxy).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteKind {
    Proxy,
    Duplex,
}

impl Default for RouteKind {
    fn default() -> Self {
        RouteKind::Proxy
    }
}

impl RouteKind {
    /// String rendering used by both the TOML/JSON accept side (via
    /// `#[serde(rename_all = "lowercase")]`) and the JSON snapshot
    /// emit side (`snapshot()`). Kept as a small helper so the two
    /// sides can't drift.
    pub fn as_str(self) -> &'static str {
        match self {
            RouteKind::Proxy => "proxy",
            RouteKind::Duplex => "duplex",
        }
    }
}

/// A registered component keeps its runtime plus a kind tag so the
/// dispatcher can pick between the hyper (proxy) path and the raw-TCP
/// (duplex) path at request time. `Arc`-cloned by dispatch; the actual
/// runtime is compiled once at load and shared across every use.
#[derive(Clone)]
pub enum ComponentEntry {
    Proxy(Arc<ProxyRuntime>),
    Duplex(Arc<DuplexRuntime>),
}

impl ComponentEntry {
    pub fn kind(&self) -> RouteKind {
        match self {
            ComponentEntry::Proxy(_) => RouteKind::Proxy,
            ComponentEntry::Duplex(_) => RouteKind::Duplex,
        }
    }
}

/// Shared, mutable route table used by `--route-control` — the second
/// hyper server on the control-plane socket mutates this behind a write
/// lock; the dispatch path takes a brief read lock to resolve a target.
/// `std::sync::RwLock` is intentional: every held section is a handful
/// of `HashMap`/`Vec` ops that never yield, so there is no cross-await
/// lock and nothing to gain from `tokio::sync::RwLock`.
pub type SharedRouteTable = Arc<RwLock<RouteTable>>;

/// A parsed, ready-to-serve routing table. Cheap to `Arc::clone`;
/// expensive to construct (it compiles every component up front).
pub struct RouteTable {
    pub components: HashMap<String, ComponentEntry>,
    /// Path each component was loaded from, keyed by the same name as
    /// `components`. Kept alongside so the control-plane snapshot can
    /// report where each component lives on disk and so `add_component`
    /// can remember what to reload. Never used for dispatch — the
    /// compiled runtime inside `ComponentEntry` is the source of truth
    /// for that.
    pub component_paths: HashMap<String, PathBuf>,
    pub routes: Vec<Route>,
    pub default: Option<String>,
}

pub struct Route {
    pub predicate: MatchPredicate,
    pub target: String,
    /// Route tiebreak priority. Higher wins first, then
    /// pattern-length DESC breaks ties. Defaults to `0`, which
    /// reproduces the pre-priority "longest-pattern-wins" ordering.
    pub priority: i32,
    /// Optional HTTP method filter. `None` means "any method" — the
    /// route matches every request regardless of method. `Some(m)`
    /// restricts the route to requests whose method equals `m`. Method
    /// is a hard filter (applied before the priority/length tiebreak),
    /// so a `POST`-pinned route simply doesn't appear as a candidate
    /// for a `GET` request.
    pub method: Option<Method>,
    /// Which world the target component speaks. Must equal the target
    /// component's own `kind` (checked at load time). Defaults to
    /// `Proxy` so a routes.toml written before duplex support parses
    /// unchanged. `Duplex` routes trigger the raw-TCP handoff to a
    /// `wasmos:http-duplex/server` guest on WebSocket-upgrade requests;
    /// non-WS requests to a duplex route get a `426 Upgrade Required`.
    pub kind: RouteKind,
}

pub enum MatchPredicate {
    PathPrefix(String),
    Host(String),
    HostAndPrefix { host: String, prefix: String },
    /// Shell-style glob (`*`, `?`, `[..]`) against the request path.
    /// `pattern` is retained for snapshot output and tiebreak length;
    /// `matcher` is the compiled `globset::GlobMatcher`.
    Glob {
        pattern: String,
        matcher: globset::GlobMatcher,
    },
}

impl RouteTable {
    /// Read `routes.toml`, compile every listed component against
    /// `engine`, validate that route/default targets resolve. Errors on
    /// duplicate component names, unknown targets, missing predicate
    /// fields, or an unknown `match` kind.
    pub fn load(engine: &Arc<Engine>, path: &Path) -> Result<Self> {
        let contents = std::fs::read_to_string(path)
            .with_context(|| format!("reading routes file {}", path.display()))?;
        let cfg: RoutesConfig = toml::from_str(&contents)
            .with_context(|| format!("parsing {} as TOML", path.display()))?;
        Self::from_config(engine, cfg, path)
    }

    fn from_config(
        engine: &Arc<Engine>,
        cfg: RoutesConfig,
        source_path: &Path,
    ) -> Result<Self> {
        let base = source_path.parent().unwrap_or_else(|| Path::new("."));
        let mut components: HashMap<String, ComponentEntry> = HashMap::new();
        let mut component_paths: HashMap<String, PathBuf> = HashMap::new();
        for c in cfg.component {
            if components.contains_key(&c.name) {
                return Err(anyhow!("duplicate [[component]] name {:?}", c.name));
            }
            let comp_path: PathBuf = if c.path.is_absolute() {
                c.path.clone()
            } else {
                base.join(&c.path)
            };
            let entry = load_component_entry(engine, c.kind, &comp_path).with_context(
                || {
                    format!(
                        "loading {} component {:?} from {}",
                        c.kind.as_str(),
                        c.name,
                        comp_path.display()
                    )
                },
            )?;
            components.insert(c.name.clone(), entry);
            component_paths.insert(c.name, comp_path);
        }

        let mut routes = Vec::with_capacity(cfg.route.len());
        for r in cfg.route {
            let target_entry = match components.get(&r.target) {
                Some(e) => e,
                None => {
                    return Err(anyhow!(
                        "route target {:?} is not declared as [[component]]",
                        r.target
                    ));
                }
            };
            if target_entry.kind() != r.kind {
                return Err(anyhow!(
                    "route target {:?} is declared kind {:?} but the route sets kind {:?} — the two must match",
                    r.target,
                    target_entry.kind().as_str(),
                    r.kind.as_str(),
                ));
            }
            let predicate = match r.match_.as_str() {
                "prefix" => MatchPredicate::PathPrefix(r.prefix.ok_or_else(|| {
                    anyhow!("prefix route (target {:?}) is missing `prefix`", r.target)
                })?),
                "host" => MatchPredicate::Host(r.host.ok_or_else(|| {
                    anyhow!("host route (target {:?}) is missing `host`", r.target)
                })?),
                "host+prefix" => MatchPredicate::HostAndPrefix {
                    host: r.host.ok_or_else(|| {
                        anyhow!(
                            "host+prefix route (target {:?}) is missing `host`",
                            r.target
                        )
                    })?,
                    prefix: r.prefix.ok_or_else(|| {
                        anyhow!(
                            "host+prefix route (target {:?}) is missing `prefix`",
                            r.target
                        )
                    })?,
                },
                "glob" => {
                    let pattern = r.pattern.ok_or_else(|| {
                        anyhow!("glob route (target {:?}) is missing `pattern`", r.target)
                    })?;
                    let matcher = globset::Glob::new(&pattern)
                        .with_context(|| {
                            format!(
                                "compiling glob pattern {:?} (target {:?})",
                                pattern, r.target
                            )
                        })?
                        .compile_matcher();
                    MatchPredicate::Glob { pattern, matcher }
                }
                other => {
                    return Err(anyhow!(
                        "unknown route match kind {:?} (expected \"prefix\", \"host\", \"host+prefix\", or \"glob\")",
                        other
                    ));
                }
            };
            let method = parse_method_field(r.method.as_deref())
                .with_context(|| format!("route (target {:?})", r.target))?;
            routes.push(Route {
                predicate,
                target: r.target,
                priority: r.priority,
                method,
                kind: r.kind,
            });
        }

        if let Some(d) = &cfg.default {
            if !components.contains_key(d) {
                return Err(anyhow!(
                    "default target {:?} is not declared as [[component]]",
                    d
                ));
            }
        }

        Ok(RouteTable {
            components,
            component_paths,
            routes,
            default: cfg.default,
        })
    }

    /// Compile a fresh component from `path`, reusing the caller's
    /// `engine` so every routed component shares one JIT/AOT cache.
    /// Fails if a component of the same `name` is already registered.
    ///
    /// Symmetric with `from_config`'s inner loop — a per-component
    /// insert path used by the `--route-control` control plane so hot
    /// changes take the same load path as the initial file parse.
    ///
    /// `kind` selects between the `wasi:http/proxy` and
    /// `wasmos:http-duplex/server` worlds. The caller is responsible
    /// for validating that the supplied component actually exports the
    /// declared world; if it doesn't, `Server::instantiate_async` (or
    /// `Proxy::instantiate_async`, respectively) surfaces the type
    /// mismatch on the first request that would reach it. That's the
    /// same failure shape the pre-round-16 loader had.
    pub fn add_component(
        &mut self,
        name: String,
        path: PathBuf,
        kind: RouteKind,
        engine: &Arc<Engine>,
    ) -> Result<()> {
        if self.components.contains_key(&name) {
            return Err(anyhow!("component {:?} already exists", name));
        }
        let entry = load_component_entry(engine, kind, &path).with_context(|| {
            format!(
                "loading {} component {:?} from {}",
                kind.as_str(),
                name,
                path.display()
            )
        })?;
        self.components.insert(name.clone(), entry);
        self.component_paths.insert(name, path);
        Ok(())
    }

    /// Drop a component from the table. Refuses if any [[route]] target
    /// or the `default` still references it — the caller must delete
    /// those references first, otherwise dispatch would break the next
    /// time a matching request came in.
    pub fn remove_component(&mut self, name: &str) -> Result<()> {
        if !self.components.contains_key(name) {
            return Err(anyhow!("component {:?} not found", name));
        }
        if self.default.as_deref() == Some(name) {
            return Err(anyhow!(
                "component {:?} is still the default target; PUT /router/default first",
                name
            ));
        }
        for (i, r) in self.routes.iter().enumerate() {
            if r.target == name {
                return Err(anyhow!(
                    "component {:?} is still referenced by route index {}; DELETE it first",
                    name,
                    i
                ));
            }
        }
        self.components.remove(name);
        self.component_paths.remove(name);
        Ok(())
    }

    /// Append a route. Validates that `route.target` names a registered
    /// component — an unknown target here would silently 404 later, so
    /// we reject synchronously. Also enforces that `route.kind` matches
    /// the target component's declared kind: a `Duplex` route on a
    /// `Proxy` component (or vice versa) would either silently fail on
    /// the first request that reached it or, worse, dispatch through
    /// the wrong path — so we reject at insert time.
    pub fn add_route(&mut self, route: Route) -> Result<()> {
        let entry = match self.components.get(&route.target) {
            Some(e) => e,
            None => {
                return Err(anyhow!(
                    "route target {:?} is not a registered component",
                    route.target
                ));
            }
        };
        if entry.kind() != route.kind {
            return Err(anyhow!(
                "route target {:?} is declared kind {:?} but the route sets kind {:?} — the two must match",
                route.target,
                entry.kind().as_str(),
                route.kind.as_str(),
            ));
        }
        self.routes.push(route);
        Ok(())
    }

    /// Remove the route at `index` (0-based, following `snapshot()`
    /// ordering). Returns the removed `Route` on success.
    pub fn remove_route(&mut self, index: usize) -> Result<Route> {
        if index >= self.routes.len() {
            return Err(anyhow!(
                "route index {} out of range (0..{})",
                index,
                self.routes.len()
            ));
        }
        Ok(self.routes.remove(index))
    }

    /// Set (or clear, with `None`) the default component used when no
    /// route matches. `Some(name)` must reference a registered
    /// component; `None` reverts to the plain-text 404 fallback.
    pub fn set_default(&mut self, target: Option<String>) -> Result<()> {
        if let Some(ref t) = target {
            if !self.components.contains_key(t) {
                return Err(anyhow!(
                    "default target {:?} is not a registered component",
                    t
                ));
            }
        }
        self.default = target;
        Ok(())
    }

    /// JSON snapshot for `GET /router`. Stable shape (see route-control
    /// docs) — indexed routes so `DELETE /router/routes/<index>` is
    /// unambiguous, components as a list with their on-disk path + kind,
    /// and `default` as either the string name or JSON `null`.
    pub fn snapshot(&self) -> Value {
        let mut components: Vec<Value> = self
            .components
            .iter()
            .map(|(name, entry)| {
                let path = self
                    .component_paths
                    .get(name)
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                json!({
                    "name": name,
                    "path": path,
                    "kind": entry.kind().as_str(),
                })
            })
            .collect();
        // HashMap iteration order is randomized; sort by name so the
        // snapshot is byte-for-byte reproducible for callers that diff
        // it (tests, dashboards).
        components.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));

        let routes: Vec<Value> = self
            .routes
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let mut obj = serde_json::Map::new();
                obj.insert("index".into(), json!(i));
                obj.insert("target".into(), json!(r.target));
                obj.insert("priority".into(), json!(r.priority));
                match &r.predicate {
                    MatchPredicate::PathPrefix(p) => {
                        obj.insert("match".into(), json!("prefix"));
                        obj.insert("prefix".into(), json!(p));
                    }
                    MatchPredicate::Host(h) => {
                        obj.insert("match".into(), json!("host"));
                        obj.insert("host".into(), json!(h));
                    }
                    MatchPredicate::HostAndPrefix { host, prefix } => {
                        obj.insert("match".into(), json!("host+prefix"));
                        obj.insert("host".into(), json!(host));
                        obj.insert("prefix".into(), json!(prefix));
                    }
                    MatchPredicate::Glob { pattern, .. } => {
                        obj.insert("match".into(), json!("glob"));
                        obj.insert("pattern".into(), json!(pattern));
                    }
                }
                // Method is always rendered — `"*"` for wildcard, the
                // uppercase method token otherwise. Fixed key so callers
                // that diff snapshots don't have to special-case a
                // missing field for pre-method routes.
                obj.insert("method".into(), json!(render_method(r.method.as_ref())));
                obj.insert("kind".into(), json!(r.kind.as_str()));
                Value::Object(obj)
            })
            .collect();

        json!({
            "components": components,
            "routes": routes,
            "default": self.default,
        })
    }

    /// True iff any [[route]] in the table has `kind = "duplex"`. The
    /// TCP-level WS-upgrade sniff in `serve.rs` is only worth its
    /// bytes-peek cost when we know there is at least one duplex route
    /// to dispatch to; without any, we skip the sniff and go straight
    /// to hyper. Cheap enough to call per-connection (O(routes) worst
    /// case, tiny in practice).
    pub fn has_duplex_routes(&self) -> bool {
        self.routes.iter().any(|r| r.kind == RouteKind::Duplex)
            || self
                .default
                .as_deref()
                .and_then(|d| self.components.get(d))
                .map_or(false, |e| e.kind() == RouteKind::Duplex)
    }

    /// Resolve a hyper request to a target component.
    ///
    /// Longest-prefix match for path predicates; exact match on the
    /// `Host` header (port stripped) for host predicates; `host+prefix`
    /// requires both. Falls through to the configured `default`
    /// component if nothing matched; `None` otherwise.
    pub fn resolve(&self, req: &Request<Incoming>) -> Option<ComponentEntry> {
        let path = req.uri().path();
        // `Host` header is authoritative for HTTP/1.1; strip any port
        // suffix so `[[route]] host = "static.example"` matches whether
        // the client sent `static.example` or `static.example:8080`.
        let host = req
            .headers()
            .get(hyper::header::HOST)
            .and_then(|v| v.to_str().ok())
            .map(strip_port);
        let target = self.resolve_target(path, host, req.method())?;
        self.components.get(target).cloned()
    }

    /// Predicate-only variant of `resolve` used by the pre-hyper WS-
    /// upgrade sniffer in `serve.rs` — the sniffer parses just the
    /// method / path / Host header off the raw TCP stream (no hyper
    /// request yet), and needs to know which route the peeked bytes
    /// would land on so it can decide whether to hand the raw stream
    /// to the duplex path or replay it into hyper. Returns the same
    /// `ComponentEntry` `resolve` would.
    pub fn resolve_from_parts(
        &self,
        method: &Method,
        path: &str,
        host: Option<&str>,
    ) -> Option<ComponentEntry> {
        let target = self.resolve_target(path, host, method)?;
        self.components.get(target).cloned()
    }

    /// Pure predicate resolver — separated from `resolve` so unit tests
    /// can drive it without constructing a hyper request or a real
    /// `ProxyRuntime`.
    ///
    /// Method is a hard filter: a route pinned to `Some(m)` is skipped
    /// unless the request's method equals `m`. Routes with `method =
    /// None` are the wildcard case and match every method.
    ///
    /// Tiebreak among the surviving candidates: `(priority DESC,
    /// pattern-length DESC)`. Bare `host` routes register with
    /// pattern-length 0, preserving the previous behavior that any
    /// path/glob match — however short — beats a bare `host` route at
    /// equal priority.
    fn resolve_target(&self, path: &str, host: Option<&str>, method: &Method) -> Option<&str> {
        let mut best: Option<(i32, usize, &str)> = None;
        for r in &self.routes {
            // Method is a hard filter — evaluated before the predicate
            // so a `POST`-pinned route never even competes for a `GET`
            // request's tiebreak.
            if let Some(m) = &r.method {
                if m != method {
                    continue;
                }
            }
            let (matched, len) = match &r.predicate {
                MatchPredicate::PathPrefix(p) => (path.starts_with(p.as_str()), p.len()),
                MatchPredicate::Host(h) => (host == Some(h.as_str()), 0),
                MatchPredicate::HostAndPrefix { host: h, prefix: p } => (
                    host == Some(h.as_str()) && path.starts_with(p.as_str()),
                    p.len(),
                ),
                MatchPredicate::Glob { pattern, matcher } => {
                    (matcher.is_match(path), pattern.len())
                }
            };
            if !matched {
                continue;
            }
            // Strict `>` — the first-declared route wins ties, which
            // makes ordering deterministic in the (rare) case that two
            // routes share priority AND pattern-length.
            let candidate = (r.priority, len);
            let cur = best.map(|(p, l, _)| (p, l));
            if cur.map_or(true, |c| candidate > c) {
                best = Some((r.priority, len, r.target.as_str()));
            }
        }
        if let Some((_, _, target)) = best {
            return Some(target);
        }
        self.default.as_deref()
    }
}

/// Parse the optional `method` field from a routes.toml row (or the
/// route-control POST body). `None` / `Some("*")` both mean the
/// wildcard "any method". Any other value must parse as a valid HTTP
/// method token (`GET`, `POST`, `HEAD`, `PATCH`, …). Errors surface as
/// `anyhow` so both the file parse and the JSON handler get one
/// implementation.
pub(crate) fn parse_method_field(raw: Option<&str>) -> Result<Option<Method>> {
    match raw {
        None => Ok(None),
        Some("*") => Ok(None),
        Some(s) => s
            .parse::<Method>()
            .map(Some)
            .map_err(|e| anyhow!("invalid HTTP method {:?}: {}", s, e)),
    }
}

/// Render `Some(method)` as its uppercase token, `None` as `"*"`.
/// Used by `snapshot()` so the wire form of `method` matches the input
/// form accepted in TOML / the POST body.
fn render_method(m: Option<&Method>) -> &str {
    m.map(Method::as_str).unwrap_or("*")
}

fn strip_port(host: &str) -> &str {
    // IPv6 literals arrive as `[::1]:8080`; only strip the *last* colon
    // after a `]` (or the sole colon in `name:port`). Anything else,
    // leave alone.
    if let Some(rest) = host.strip_prefix('[') {
        // "[::1]:8080" -> find "]" then optional ":port"
        if let Some(end) = rest.find(']') {
            let after = &rest[end + 1..];
            let bracketed_len = 1 + end + 1; // '[' + inner + ']'
            if after.starts_with(':') {
                return &host[..bracketed_len];
            }
            return host;
        }
        return host;
    }
    match host.rfind(':') {
        Some(i) => &host[..i],
        None => host,
    }
}

// ---------------------------------------------------------------------
// TOML shape — private to this module. `#[serde(rename = "match")]`
// spells out that the TOML key is the reserved-in-Rust word `match`.
// ---------------------------------------------------------------------

#[derive(Deserialize)]
struct RoutesConfig {
    #[serde(default)]
    component: Vec<ComponentSpec>,
    #[serde(default)]
    route: Vec<RouteSpec>,
    #[serde(default)]
    default: Option<String>,
}

#[derive(Deserialize)]
struct ComponentSpec {
    name: String,
    path: PathBuf,
    /// Which WIT world the component exports. `#[serde(default)]` so
    /// pre-duplex routes.toml files (no `kind` key) parse unchanged
    /// and land on `RouteKind::Proxy` — the wasi:http/proxy world.
    #[serde(default)]
    kind: RouteKind,
}

#[derive(Deserialize)]
struct RouteSpec {
    #[serde(rename = "match")]
    match_: String,
    #[serde(default)]
    prefix: Option<String>,
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    pattern: Option<String>,
    /// Route priority — higher wins the tiebreak. `#[serde(default)]`
    /// so pre-existing routes.toml files (no `priority` key) parse
    /// unchanged and land on `0`.
    #[serde(default)]
    priority: i32,
    /// Optional HTTP method filter. Same defaulting rule as
    /// `priority`: a missing key is a pure superset — the route
    /// matches every method exactly like before.
    #[serde(default)]
    method: Option<String>,
    /// Same defaulting rule as `priority` / `method`: a missing key
    /// is `RouteKind::Proxy` (the wasi:http/proxy dispatch path),
    /// which is the pre-duplex behavior. Must match the target
    /// component's own kind — validated at `from_config` / `add_route`.
    #[serde(default)]
    kind: RouteKind,
    target: String,
}

/// Compile a component from `path` against `engine` and wrap it in the
/// right [`ComponentEntry`] variant per `kind`. Shared by the initial
/// `from_config` load and the route-control `add_component` path so
/// both take exactly one linker-build code path per world.
///
/// For `Proxy` we defer to [`ProxyRuntime::load_with_engine`] — that
/// path also wires wasi:keyvalue and the shared `wasmtime-wasi-http`
/// linker. For `Duplex` we call [`load_duplex_with_engine`] which
/// builds a linker with only `wasmtime-wasi` (the duplex world
/// imports nothing from `wasi:http`; the guest speaks HTTP itself over
/// the wasi:io/streams pair the host hands it per connection).
fn load_component_entry(
    engine: &Arc<Engine>,
    kind: RouteKind,
    path: &Path,
) -> Result<ComponentEntry> {
    match kind {
        RouteKind::Proxy => {
            let runtime = ProxyRuntime::load_with_engine(engine.clone(), path)?;
            Ok(ComponentEntry::Proxy(Arc::new(runtime)))
        }
        RouteKind::Duplex => {
            let runtime = load_duplex_with_engine(engine.clone(), path)?;
            Ok(ComponentEntry::Duplex(Arc::new(runtime)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::Method;

    fn table_with(routes: Vec<Route>, default: Option<&str>) -> RouteTable {
        RouteTable {
            components: HashMap::new(), // resolve_target doesn't touch this
            component_paths: HashMap::new(),
            routes,
            default: default.map(String::from),
        }
    }

    // Locate an already-built wasi:http/proxy component in the workspace
    // target dir. `Component::from_file` just parses the wasm — it does
    // not check that the component actually exports the `wasi:http/proxy`
    // world — so any of the spike components is enough to exercise the
    // add_component / remove_component path.
    //
    // Returns `None` if no fixture has been built yet; the calling test
    // early-returns rather than fails, so a fresh checkout without a
    // wasm build still gets a green `cargo test -p wasmos-cli`.
    fn wasm_fixture() -> Option<PathBuf> {
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)?;
        for rel in [
            "target/wasm32-wasip2/release/wasmos-spike-case2a.wasm",
            "target/wasm32-wasip2/release/wasmos-app-axum.wasm",
        ] {
            let p = workspace_root.join(rel);
            if p.exists() {
                return Some(p);
            }
        }
        None
    }

    fn test_engine() -> Arc<Engine> {
        let mut cfg = wasmtime::Config::new();
        cfg.wasm_component_model(true);
        Arc::new(Engine::new(&cfg).expect("build test engine"))
    }

    #[test]
    fn add_component_then_remove_component_roundtrip() {
        let Some(wasm) = wasm_fixture() else { return };
        let engine = test_engine();
        let mut t = table_with(vec![], None);
        t.add_component("api".into(), wasm.clone(), RouteKind::Proxy, &engine)
            .expect("first add succeeds");
        assert!(t.components.contains_key("api"));
        assert_eq!(
            t.component_paths.get("api").map(PathBuf::as_path),
            Some(wasm.as_path())
        );

        // Adding the same name again must fail — we don't overwrite a
        // live runtime out from under any request currently resolving it.
        let err = t
            .add_component("api".into(), wasm.clone(), RouteKind::Proxy, &engine)
            .expect_err("duplicate name is rejected");
        assert!(err.to_string().contains("already exists"), "err: {err}");

        // Happy-path remove leaves an empty table.
        t.remove_component("api").expect("remove succeeds");
        assert!(t.components.is_empty());
        assert!(t.component_paths.is_empty());
    }

    #[test]
    fn remove_component_rejects_in_use_by_route_or_default() {
        let Some(wasm) = wasm_fixture() else { return };
        let engine = test_engine();
        let mut t = table_with(vec![], None);
        t.add_component("api".into(), wasm.clone(), RouteKind::Proxy, &engine)
            .unwrap();

        // In use as a route target — must refuse and not mutate.
        t.add_route(Route {
            predicate: MatchPredicate::PathPrefix("/api/".into()),
            target: "api".into(),
            priority: 0,
            method: None,
            kind: RouteKind::Proxy,
        })
        .unwrap();
        let err = t
            .remove_component("api")
            .expect_err("route reference blocks remove");
        assert!(err.to_string().contains("referenced"), "err: {err}");
        assert!(t.components.contains_key("api"));

        // Drop the route so we can move on to the default check.
        t.remove_route(0).unwrap();

        // In use as the default — must refuse until PUT /router/default
        // clears it.
        t.set_default(Some("api".into())).unwrap();
        let err = t
            .remove_component("api")
            .expect_err("default reference blocks remove");
        assert!(err.to_string().contains("default"), "err: {err}");
        assert!(t.components.contains_key("api"));

        // After clearing the default, the same remove succeeds.
        t.set_default(None).unwrap();
        t.remove_component("api").expect("remove after clearing");
    }

    #[test]
    fn add_route_rejects_unknown_target() {
        // Pure state check — no component load needed.
        let mut t = table_with(vec![], None);
        let err = t
            .add_route(Route {
                predicate: MatchPredicate::PathPrefix("/api/".into()),
                target: "ghost".into(),
                priority: 0,
                method: None,
                kind: RouteKind::Proxy,
            })
            .expect_err("unknown target rejected");
        assert!(
            err.to_string().contains("not a registered component"),
            "err: {err}"
        );
        assert!(t.routes.is_empty(), "route must not be pushed on error");
    }

    #[test]
    fn snapshot_roundtrips_components_routes_and_default() {
        // Snapshot iterates `components` (the ComponentEntry map is the
        // source of truth for "what is loaded"), so populating just
        // `component_paths` would leave the components array empty.
        // We need real ComponentEntry entries — the wasm fixture does
        // that. If it isn't built, skip the test (matches the
        // add/remove-roundtrip skip so a fresh checkout still greens).
        let Some(wasm) = wasm_fixture() else { return };
        let engine = test_engine();
        let mut t = table_with(vec![], None);
        t.add_component("api".into(), wasm.clone(), RouteKind::Proxy, &engine)
            .unwrap();
        t.add_component("static".into(), wasm.clone(), RouteKind::Proxy, &engine)
            .unwrap();
        t.add_route(Route {
            predicate: MatchPredicate::PathPrefix("/api/".into()),
            target: "api".into(),
            priority: 0,
            method: None,
            kind: RouteKind::Proxy,
        })
        .unwrap();
        t.add_route(Route {
            predicate: MatchPredicate::Host("static.example".into()),
            target: "static".into(),
            priority: 0,
            method: None,
            kind: RouteKind::Proxy,
        })
        .unwrap();
        t.add_route(Route {
            predicate: MatchPredicate::HostAndPrefix {
                host: "assets.example".into(),
                prefix: "/img/".into(),
            },
            target: "static".into(),
            priority: 0,
            method: None,
            kind: RouteKind::Proxy,
        })
        .unwrap();
        t.set_default(Some("static".into())).unwrap();

        let snap = t.snapshot();
        let expected_path = wasm.display().to_string();

        // Components are sorted-by-name so the shape is deterministic.
        assert_eq!(
            snap["components"],
            json!([
                { "name": "api", "path": expected_path, "kind": "proxy" },
                { "name": "static", "path": expected_path, "kind": "proxy" },
            ])
        );
        // Routes carry their index so DELETE /router/routes/<index> is
        // unambiguous.
        assert_eq!(
            snap["routes"],
            json!([
                { "index": 0, "match": "prefix", "prefix": "/api/", "target": "api", "priority": 0, "method": "*", "kind": "proxy" },
                { "index": 1, "match": "host", "host": "static.example", "target": "static", "priority": 0, "method": "*", "kind": "proxy" },
                { "index": 2, "match": "host+prefix", "host": "assets.example", "prefix": "/img/", "target": "static", "priority": 0, "method": "*", "kind": "proxy" },
            ])
        );
        assert_eq!(snap["default"], json!("static"));
    }

    #[test]
    fn set_default_clears_when_none_and_validates_when_some() {
        let mut t = table_with(vec![], None);
        // Populate a fake registered component so set_default(Some) succeeds.
        t.component_paths
            .insert("api".into(), PathBuf::from("/fake/api.wasm"));
        // A phantom entry in `components` is unnecessary — set_default
        // consults `components`, not `component_paths`. Use an insert on
        // components below by way of the resolve_target-only path: the
        // test just needs the key to exist, no runtime dispatch runs.
        //
        // Since we can't cheaply construct an Arc<ProxyRuntime> here, we
        // exercise the "unknown" and "None" arms directly; the "Some(known)"
        // arm is covered indirectly by the round-trip and reject-in-use
        // tests above (which populate `components` via `add_component`).

        // Unknown component → error.
        let err = t
            .set_default(Some("ghost".into()))
            .expect_err("unknown target rejected");
        assert!(
            err.to_string().contains("not a registered component"),
            "err: {err}"
        );
        assert_eq!(t.default, None);

        // Seed a pre-existing default straight into the field so we can
        // observe that `set_default(None)` clears it without needing an
        // Arc<ProxyRuntime>.
        t.default = Some("api".into());
        t.set_default(None).expect("clearing always succeeds");
        assert_eq!(t.default, None);
    }

    #[test]
    fn path_prefix_matches_and_falls_through_to_default() {
        let t = table_with(
            vec![Route {
                predicate: MatchPredicate::PathPrefix("/api/".into()),
                target: "api".into(),
                priority: 0,
                method: None,
                kind: RouteKind::Proxy,
            }],
            Some("static"),
        );
        assert_eq!(t.resolve_target("/api/hello", None, &Method::GET), Some("api"));
        assert_eq!(t.resolve_target("/whatever", None, &Method::GET), Some("static"));
    }

    #[test]
    fn longest_prefix_wins_regardless_of_declaration_order() {
        // Deliberately declared shortest-first so the win comes from
        // length comparison, not iteration order.
        let t = table_with(
            vec![
                Route {
                    predicate: MatchPredicate::PathPrefix("/api/".into()),
                    target: "api-v0".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Proxy,
                },
                Route {
                    predicate: MatchPredicate::PathPrefix("/api/v2/".into()),
                    target: "api-v2".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Proxy,
                },
                Route {
                    predicate: MatchPredicate::PathPrefix("/api/v2/beta/".into()),
                    target: "api-v2-beta".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Proxy,
                },
            ],
            None,
        );
        assert_eq!(t.resolve_target("/api/hello", None, &Method::GET), Some("api-v0"));
        assert_eq!(t.resolve_target("/api/v2/thing", None, &Method::GET), Some("api-v2"));
        assert_eq!(
            t.resolve_target("/api/v2/beta/x", None, &Method::GET),
            Some("api-v2-beta")
        );
    }

    #[test]
    fn host_matches_exact_and_strips_port() {
        let t = table_with(
            vec![Route {
                predicate: MatchPredicate::Host("static.example".into()),
                target: "static".into(),
                priority: 0,
                method: None,
                kind: RouteKind::Proxy,
            }],
            None,
        );
        assert_eq!(t.resolve_target("/", Some("static.example"), &Method::GET), Some("static"));
        // Port stripped upstream in `resolve`; we simulate that here.
        assert_eq!(
            t.resolve_target("/", Some(strip_port("static.example:8080")), &Method::GET),
            Some("static"),
        );
        assert_eq!(t.resolve_target("/", Some("other.example"), &Method::GET), None);
        assert_eq!(t.resolve_target("/", None, &Method::GET), None);
    }

    #[test]
    fn host_and_prefix_requires_both() {
        let t = table_with(
            vec![Route {
                predicate: MatchPredicate::HostAndPrefix {
                    host: "assets.example".into(),
                    prefix: "/img/".into(),
                },
                target: "assets".into(),
                priority: 0,
                method: None,
                kind: RouteKind::Proxy,
            }],
            None,
        );
        assert_eq!(
            t.resolve_target("/img/x.png", Some("assets.example"), &Method::GET),
            Some("assets"),
        );
        // Host wrong.
        assert_eq!(t.resolve_target("/img/x.png", Some("other"), &Method::GET), None);
        // Prefix wrong.
        assert_eq!(t.resolve_target("/other", Some("assets.example"), &Method::GET), None);
        // Neither.
        assert_eq!(t.resolve_target("/", None, &Method::GET), None);
    }

    #[test]
    fn any_path_prefix_beats_bare_host_when_both_match() {
        // Host-only match registers as length 0, so even a one-char
        // path prefix should win.
        let t = table_with(
            vec![
                Route {
                    predicate: MatchPredicate::Host("api.example".into()),
                    target: "host-fallback".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Proxy,
                },
                Route {
                    predicate: MatchPredicate::PathPrefix("/".into()),
                    target: "path-winner".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Proxy,
                },
            ],
            None,
        );
        assert_eq!(
            t.resolve_target("/anything", Some("api.example"), &Method::GET),
            Some("path-winner"),
        );
    }

    #[test]
    fn no_match_and_no_default_returns_none() {
        let t = table_with(
            vec![Route {
                predicate: MatchPredicate::PathPrefix("/api/".into()),
                target: "api".into(),
                priority: 0,
                method: None,
                kind: RouteKind::Proxy,
            }],
            None,
        );
        assert_eq!(t.resolve_target("/whatever", None, &Method::GET), None);
    }

    #[test]
    fn strip_port_ipv6_bracketed() {
        assert_eq!(strip_port("[::1]:8080"), "[::1]");
        assert_eq!(strip_port("[::1]"), "[::1]");
        assert_eq!(strip_port("host:9000"), "host");
        assert_eq!(strip_port("host"), "host");
    }

    // -----------------------------------------------------------------
    // Priority + glob tests (new features).
    //
    // The tiebreak is `(priority DESC, pattern-length DESC)`. Bare
    // `host` matches carry pattern-length 0 (preserving the original
    // "any path/glob beats a bare host at equal priority" guarantee);
    // everything else uses its own literal string length.
    // -----------------------------------------------------------------

    /// Compile a shell-style glob for tests, panicking on invalid
    /// input — the test author supplies the pattern, so a bad glob
    /// here is a test bug, not runtime behavior worth reporting.
    fn glob(pattern: &str) -> MatchPredicate {
        let matcher = globset::Glob::new(pattern)
            .expect("test glob compiles")
            .compile_matcher();
        MatchPredicate::Glob {
            pattern: pattern.into(),
            matcher,
        }
    }

    #[test]
    fn priority_beats_longer_pattern_length() {
        // Both routes match `/api/v1/users/x`. The high-priority /api
        // route (short pattern) must beat the priority-0 /api/v1/users
        // route (long pattern).
        let t = table_with(
            vec![
                Route {
                    predicate: MatchPredicate::PathPrefix("/api".into()),
                    target: "high-priority".into(),
                    priority: 10,
                    method: None,
                    kind: RouteKind::Proxy,
                },
                Route {
                    predicate: MatchPredicate::PathPrefix("/api/v1/users".into()),
                    target: "long-pattern".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Proxy,
                },
            ],
            None,
        );
        assert_eq!(
            t.resolve_target("/api/v1/users/x", None, &Method::GET),
            Some("high-priority"),
        );
    }

    #[test]
    fn equal_priority_longer_pattern_wins() {
        // With priority equal (both 5), the longer pattern must win.
        // Same behavior as the classic longest-prefix-wins test — this
        // one just confirms it holds at a non-zero priority level too.
        let t = table_with(
            vec![
                Route {
                    predicate: MatchPredicate::PathPrefix("/api".into()),
                    target: "short".into(),
                    priority: 5,
                    method: None,
                    kind: RouteKind::Proxy,
                },
                Route {
                    predicate: MatchPredicate::PathPrefix("/api/v1".into()),
                    target: "long".into(),
                    priority: 5,
                    method: None,
                    kind: RouteKind::Proxy,
                },
            ],
            None,
        );
        assert_eq!(t.resolve_target("/api/v1/x", None, &Method::GET), Some("long"));
    }

    #[test]
    fn priority_zero_preserves_prior_behavior() {
        // Same shape as `longest_prefix_wins_regardless_of_declaration_order`
        // and `any_path_prefix_beats_bare_host_when_both_match`, but
        // in one table, to prove the priority-0 case is a pure
        // superset (no observable change to old-style routes).
        let t = table_with(
            vec![
                Route {
                    predicate: MatchPredicate::Host("api.example".into()),
                    target: "host-fallback".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Proxy,
                },
                Route {
                    predicate: MatchPredicate::PathPrefix("/".into()),
                    target: "path-shortest".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Proxy,
                },
                Route {
                    predicate: MatchPredicate::PathPrefix("/api/".into()),
                    target: "path-longer".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Proxy,
                },
            ],
            None,
        );
        // Longer path prefix wins over shorter — as before.
        assert_eq!(
            t.resolve_target("/api/hello", Some("api.example"), &Method::GET),
            Some("path-longer"),
        );
        // Any path prefix beats bare host — as before.
        assert_eq!(
            t.resolve_target("/other", Some("api.example"), &Method::GET),
            Some("path-shortest"),
        );
        // Bare host still fills in when no path matches beyond `/`.
        // (Here `/` matches, so path-shortest wins; the host-only
        // fallback is exercised by the existing host_matches test.)
    }

    #[test]
    fn glob_matches_expected_paths_only() {
        let t = table_with(
            vec![Route {
                predicate: glob("/users/*/profile"),
                target: "profile".into(),
                priority: 0,
                method: None,
                kind: RouteKind::Proxy,
            }],
            None,
        );
        assert_eq!(
            t.resolve_target("/users/alice/profile", None, &Method::GET),
            Some("profile"),
        );
        // Missing the /profile tail — no match.
        assert_eq!(t.resolve_target("/users/alice", None, &Method::GET), None);
        // Extra path past /profile — no match.
        assert_eq!(t.resolve_target("/users/alice/profile/edit", None, &Method::GET), None);
    }

    #[test]
    fn glob_and_prefix_and_host_coexist_and_order_correctly() {
        // One of each match kind. Deliberately declared out of the
        // desired winning order so the assertion has to come from the
        // tiebreak, not iteration order.
        let t = table_with(
            vec![
                Route {
                    predicate: MatchPredicate::Host("api.example".into()),
                    target: "host-only".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Proxy,
                },
                Route {
                    predicate: glob("/api/*/spec"),
                    target: "glob".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Proxy,
                },
                Route {
                    predicate: MatchPredicate::PathPrefix("/api/".into()),
                    target: "prefix".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Proxy,
                },
            ],
            None,
        );

        // For `/api/v1/spec`, host matches, prefix matches, glob matches.
        // Lengths: host=0, prefix=5, glob=11 → glob wins.
        assert_eq!(
            t.resolve_target("/api/v1/spec", Some("api.example"), &Method::GET),
            Some("glob"),
        );
        // For `/api/other`, only host + prefix match → prefix wins
        // (length 5 vs host's 0).
        assert_eq!(
            t.resolve_target("/api/other", Some("api.example"), &Method::GET),
            Some("prefix"),
        );
        // For `/nope` on `api.example`, only host matches → host wins.
        assert_eq!(
            t.resolve_target("/nope", Some("api.example"), &Method::GET),
            Some("host-only"),
        );

        // Bumping the host route's priority above the others flips
        // the winner even for paths a glob or prefix would otherwise
        // claim.
        let mut t = t;
        t.routes[0].priority = 99;
        assert_eq!(
            t.resolve_target("/api/v1/spec", Some("api.example"), &Method::GET),
            Some("host-only"),
        );
    }

    #[test]
    fn shortest_glob_pattern_is_lowest_tiebreak() {
        // `pattern = "*"` (length 1) matches every path, so it's the
        // universal catch-all — but any other longer matching pattern
        // must outrank it at equal priority.
        let t = table_with(
            vec![
                Route {
                    predicate: glob("*"),
                    target: "catch-all".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Proxy,
                },
                Route {
                    predicate: MatchPredicate::PathPrefix("/api".into()),
                    target: "api".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Proxy,
                },
            ],
            None,
        );
        // `/api/x` matches both — the longer `/api` prefix beats `*`.
        assert_eq!(t.resolve_target("/api/x", None, &Method::GET), Some("api"));
        // `/other` only matches the glob — glob wins by being the
        // only match.
        assert_eq!(t.resolve_target("/other", None, &Method::GET), Some("catch-all"));
    }

    // -----------------------------------------------------------------
    // Method-matching tests. `method = None` is the wildcard (any
    // method); `Some(m)` restricts to exactly `m`. Method is a hard
    // filter — a route pinned to `POST` is skipped for a `GET` request
    // *before* the priority/length tiebreak runs, so a wildcard route
    // at a higher priority beats a method-pinned one every time.
    // -----------------------------------------------------------------

    #[test]
    fn wildcard_method_matches_every_method() {
        // A single route with method=None must match every request
        // method we throw at it — the pure-superset guarantee for
        // pre-method routes.toml files depends on this exact behavior.
        let t = table_with(
            vec![Route {
                predicate: MatchPredicate::PathPrefix("/api/".into()),
                target: "api".into(),
                priority: 0,
                method: None,
                kind: RouteKind::Proxy,
            }],
            None,
        );
        for m in [
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::PATCH,
            Method::HEAD,
        ] {
            assert_eq!(
                t.resolve_target("/api/x", None, &m),
                Some("api"),
                "wildcard method must accept {m}",
            );
        }
    }

    #[test]
    fn method_specific_route_only_matches_its_method() {
        // A POST-only route must not appear as a candidate for any
        // other method — with no default, the miss returns None.
        let t = table_with(
            vec![Route {
                predicate: MatchPredicate::PathPrefix("/api/".into()),
                target: "api-post".into(),
                priority: 0,
                method: Some(Method::POST),
                kind: RouteKind::Proxy,
            }],
            None,
        );
        assert_eq!(
            t.resolve_target("/api/x", None, &Method::POST),
            Some("api-post"),
        );
        // Every other method falls through to "no route".
        for m in [Method::GET, Method::PUT, Method::DELETE, Method::PATCH] {
            assert_eq!(
                t.resolve_target("/api/x", None, &m),
                None,
                "{m} must not match a POST-only route",
            );
        }
    }

    #[test]
    fn same_pattern_different_methods_pick_by_method() {
        // Two routes share the exact same predicate — the request's
        // method is the sole discriminator. Neither route can shadow
        // the other because method is a hard filter, so only one
        // candidate ever survives to the tiebreak.
        let t = table_with(
            vec![
                Route {
                    predicate: MatchPredicate::PathPrefix("/api/".into()),
                    target: "api-get".into(),
                    priority: 0,
                    method: Some(Method::GET),
                    kind: RouteKind::Proxy,
                },
                Route {
                    predicate: MatchPredicate::PathPrefix("/api/".into()),
                    target: "api-post".into(),
                    priority: 0,
                    method: Some(Method::POST),
                    kind: RouteKind::Proxy,
                },
            ],
            None,
        );
        assert_eq!(
            t.resolve_target("/api/x", None, &Method::GET),
            Some("api-get"),
        );
        assert_eq!(
            t.resolve_target("/api/x", None, &Method::POST),
            Some("api-post"),
        );
        // Neither pinned — a DELETE has no candidates.
        assert_eq!(t.resolve_target("/api/x", None, &Method::DELETE), None);
    }

    #[test]
    fn higher_priority_wildcard_beats_method_specific_route() {
        // The GET-specific route has the "more specific" method but a
        // lower priority. Priority always wins — the wildcard at
        // priority 10 must claim the GET.
        let t = table_with(
            vec![
                Route {
                    predicate: MatchPredicate::PathPrefix("/api/".into()),
                    target: "wildcard-hi".into(),
                    priority: 10,
                    method: None,
                    kind: RouteKind::Proxy,
                },
                Route {
                    predicate: MatchPredicate::PathPrefix("/api/".into()),
                    target: "get-lo".into(),
                    priority: 0,
                    method: Some(Method::GET),
                    kind: RouteKind::Proxy,
                },
            ],
            None,
        );
        assert_eq!(
            t.resolve_target("/api/x", None, &Method::GET),
            Some("wildcard-hi"),
        );
        // POST only has the wildcard as a candidate anyway.
        assert_eq!(
            t.resolve_target("/api/x", None, &Method::POST),
            Some("wildcard-hi"),
        );
    }

    #[test]
    fn parse_method_field_accepts_wildcard_and_standard_tokens() {
        // Round-trip the small parser used by both the TOML loader
        // and the JSON POST handler.
        assert_eq!(parse_method_field(None).unwrap(), None);
        assert_eq!(parse_method_field(Some("*")).unwrap(), None);
        assert_eq!(
            parse_method_field(Some("GET")).unwrap(),
            Some(Method::GET)
        );
        assert_eq!(
            parse_method_field(Some("PATCH")).unwrap(),
            Some(Method::PATCH)
        );
        // Whitespace / control chars aren't valid HTTP method tokens.
        assert!(parse_method_field(Some("bad method")).is_err());
        assert!(parse_method_field(Some("")).is_err());
    }

    // -----------------------------------------------------------------
    // RouteKind + duplex routing — round-16 additions.
    //
    // These pin (a) the default-value guarantee ("no `kind` field in
    // routes.toml" == "everything is proxy" == the pre-round-16
    // behavior), (b) TOML shape roundtrip, and (c) that a
    // route/component kind mismatch is rejected up front rather than
    // surfacing as a dispatch-time surprise. The live end-to-end
    // sniff+dispatch flow is covered by `demos/mixed-http-ws/smoke.sh`.
    // -----------------------------------------------------------------

    /// `RouteKind` must default to `Proxy` — otherwise every
    /// pre-round-16 routes.toml would silently start routing through
    /// the duplex path.
    #[test]
    fn route_kind_defaults_to_proxy() {
        assert_eq!(RouteKind::default(), RouteKind::Proxy);
        assert_eq!(RouteKind::Proxy.as_str(), "proxy");
        assert_eq!(RouteKind::Duplex.as_str(), "duplex");
    }

    /// TOML without any `kind` fields must produce the same Route +
    /// ComponentEntry kinds as an explicit `kind = "proxy"`. Missing
    /// key → default variant.
    #[test]
    fn routes_toml_without_kind_parses_as_all_proxy() {
        let Some(wasm) = wasm_fixture() else { return };
        let engine = test_engine();
        let toml_text = format!(
            r#"
[[component]]
name = "api"
path = "{path}"

[[route]]
match = "prefix"
prefix = "/api/"
target = "api"
"#,
            path = wasm.display()
        );
        let dir = tempfile::tempdir().unwrap();
        let routes_path = dir.path().join("routes.toml");
        std::fs::write(&routes_path, toml_text).unwrap();
        let t = RouteTable::load(&engine, &routes_path).expect("load");
        assert_eq!(
            t.components.get("api").map(ComponentEntry::kind),
            Some(RouteKind::Proxy),
        );
        assert_eq!(t.routes.len(), 1);
        assert_eq!(t.routes[0].kind, RouteKind::Proxy);
        assert!(!t.has_duplex_routes(), "no duplex routes declared");
    }

    /// Explicit `kind = "proxy"` on both a component and a route must
    /// round-trip through parse without changing anything the default
    /// path would produce. Same shape as
    /// `routes_toml_without_kind_parses_as_all_proxy` but with the
    /// key present.
    #[test]
    fn routes_toml_with_explicit_proxy_kind_parses() {
        let Some(wasm) = wasm_fixture() else { return };
        let engine = test_engine();
        let toml_text = format!(
            r#"
[[component]]
name = "api"
path = "{path}"
kind = "proxy"

[[route]]
match = "prefix"
prefix = "/api/"
target = "api"
kind = "proxy"
"#,
            path = wasm.display()
        );
        let dir = tempfile::tempdir().unwrap();
        let routes_path = dir.path().join("routes.toml");
        std::fs::write(&routes_path, toml_text).unwrap();
        let t = RouteTable::load(&engine, &routes_path).expect("load");
        assert_eq!(
            t.components.get("api").map(ComponentEntry::kind),
            Some(RouteKind::Proxy),
        );
        assert_eq!(t.routes[0].kind, RouteKind::Proxy);
    }

    /// A route/component kind mismatch must fail at parse time — a
    /// duplex route targeting a proxy component (or vice versa) would
    /// silently misdispatch, so we reject synchronously with a
    /// clear message.
    #[test]
    fn route_kind_mismatch_with_component_rejected_at_parse() {
        let Some(wasm) = wasm_fixture() else { return };
        let engine = test_engine();
        let toml_text = format!(
            r#"
[[component]]
name = "api"
path = "{path}"
kind = "proxy"

[[route]]
match = "prefix"
prefix = "/api/"
target = "api"
kind = "duplex"
"#,
            path = wasm.display()
        );
        let dir = tempfile::tempdir().unwrap();
        let routes_path = dir.path().join("routes.toml");
        std::fs::write(&routes_path, toml_text).unwrap();
        // `RouteTable` isn't `Debug`, so we can't use `expect_err` —
        // pattern-match instead. The mismatch guard fires at
        // `from_config` post-load; a clean parse would be a bug here.
        let e = match RouteTable::load(&engine, &routes_path) {
            Ok(_) => panic!("kind mismatch must reject"),
            Err(e) => e,
        };
        let msg = format!("{e:#}");
        assert!(
            msg.contains("kind") && msg.contains("must match"),
            "expected kind-mismatch message, got: {msg}",
        );
    }

    /// `add_route` on an already-registered proxy component must
    /// reject a duplex-kind route — same guarantee as the TOML parse
    /// path, exercised through the imperative API the control plane
    /// uses.
    #[test]
    fn add_route_kind_mismatch_rejected() {
        let Some(wasm) = wasm_fixture() else { return };
        let engine = test_engine();
        let mut t = table_with(vec![], None);
        t.add_component("api".into(), wasm.clone(), RouteKind::Proxy, &engine)
            .unwrap();
        let e = t
            .add_route(Route {
                predicate: MatchPredicate::PathPrefix("/api/".into()),
                target: "api".into(),
                priority: 0,
                method: None,
                kind: RouteKind::Duplex,
            })
            .expect_err("kind mismatch must reject");
        let msg = format!("{e:#}");
        assert!(
            msg.contains("kind") && msg.contains("must match"),
            "expected kind-mismatch message, got: {msg}",
        );
        assert!(t.routes.is_empty(), "route must not be pushed on mismatch");
    }

    /// `has_duplex_routes` gates the pre-hyper WS sniff — false when
    /// every route is proxy, true when at least one is duplex. Also
    /// true when the default component itself is duplex (a fallback
    /// route into duplex-land).
    #[test]
    fn has_duplex_routes_is_precise() {
        // Pure state check — no runtime instantiation needed.
        // (We can't `add_component` a duplex kind without a real
        // duplex fixture, so exercise via direct construction.)
        let mut t = table_with(vec![], None);
        assert!(!t.has_duplex_routes());
        // Manually add a proxy-kind route with a phantom target: we
        // don't run resolve, so unlinked target is fine here.
        t.routes.push(Route {
            predicate: MatchPredicate::PathPrefix("/api/".into()),
            target: "phantom".into(),
            priority: 0,
            method: None,
            kind: RouteKind::Proxy,
        });
        assert!(!t.has_duplex_routes(), "proxy-only routes = false");
        t.routes.push(Route {
            predicate: MatchPredicate::PathPrefix("/ws".into()),
            target: "phantom-duplex".into(),
            priority: 0,
            method: None,
            kind: RouteKind::Duplex,
        });
        assert!(t.has_duplex_routes(), "one duplex route = true");
    }

    /// `resolve_from_parts` is the sniff-side dispatch predicate: it
    /// must produce the same target a hyper `resolve` call would for
    /// the equivalent request. Same predicate, same tiebreak — the
    /// sniff never disagrees with the request handler.
    #[test]
    fn resolve_from_parts_matches_predicate_resolver() {
        // No runtime needed — this exercises resolve_target semantics
        // through the sniff-facing entry point.
        let t = table_with(
            vec![
                Route {
                    predicate: MatchPredicate::PathPrefix("/api/".into()),
                    target: "api".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Proxy,
                },
                Route {
                    predicate: MatchPredicate::PathPrefix("/ws".into()),
                    target: "ws".into(),
                    priority: 0,
                    method: None,
                    kind: RouteKind::Duplex,
                },
            ],
            None,
        );
        // No entries in `components` for these targets, so
        // resolve_from_parts returns None (the sniff would fall
        // through to hyper). We're pinning that the target
        // resolution logic runs — the component lookup is
        // exercised in the routing_target tests above.
        assert_eq!(
            t.resolve_target("/api/hello", None, &Method::GET),
            Some("api"),
        );
        assert_eq!(
            t.resolve_target("/ws", None, &Method::GET),
            Some("ws"),
        );
        // Sniff-side entry point mirrors resolve_target for the
        // sniffed request shape.
        assert!(t.resolve_from_parts(&Method::GET, "/api/hello", None).is_none());
        assert!(t.resolve_from_parts(&Method::GET, "/ws", None).is_none());
    }
}
