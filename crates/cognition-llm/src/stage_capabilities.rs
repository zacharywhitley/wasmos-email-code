//! §51-§52 stage capability rail — reads the OS capability
//! declarations off a stage's `PermissionSet` and answers
//! runtime `allows(request)` checks.
//!
//! # Relationship to `tool_permissions`
//!
//! [`crate::tool_permissions`] shipped the tool-call slice of
//! the same wire: a `Custom { tag: "tool", description: <name> }`
//! entry grants that tool.  This module handles every *other*
//! [`crate::tool_permissions::SerializedPermission`] variant on
//! the same `stage_permissions` blob — filesystem, network,
//! gpu, env-var, stdio.  A single stage declaration therefore
//! stops carrying only tools and starts carrying the full set
//! of OS capabilities the stage needs, per semantic-model
//! framework §51-§52.
//!
//! Because [`crate::tool_permissions::SerializedPermission`]
//! keeps a permissive `extras: BTreeMap<String, Value>` bag for
//! everything past `kind`/`tag`/`description`, we can extend
//! the wire — as upstream `cognition_manifest` grows more
//! capability kinds — without touching either the wire type or
//! this module's shape.  Unknown `kind`s simply don't produce
//! grants; every enforcement path defaults to deny.
//!
//! # Wire form
//!
//! ```json
//! {
//!   "0": {
//!     "required": [
//!       {"kind":"filesystem","path":"/data","mode":"read"},
//!       {"kind":"filesystem","path":"/tmp","mode":"read-write"},
//!       {"kind":"network","host":"api.example.com","port":443},
//!       {"kind":"gpu"},
//!       {"kind":"env","name":"OPENAI_API_KEY"}
//!     ]
//!   }
//! }
//! ```
//!
//! # Enforcement
//!
//! ```ignore
//! use cognition_llm::stage_capabilities::{
//!     CapabilityRequest, FilesystemMode, StageCapabilityView,
//! };
//! use cognition_llm::tool_permissions::StagePermissionsMap;
//!
//! let map = StagePermissionsMap::parse_json(json_bytes)?;
//! let view = StageCapabilityView::for_stage(&map, 0);
//!
//! let req = CapabilityRequest::FilesystemOpen {
//!     path: "/data/train.jsonl",
//!     mode: FilesystemMode::Read,
//! };
//! if !view.allows(&req) {
//!     // ... refuse the operation
//! }
//! ```
//!
//! Matching semantics:
//!
//! - Filesystem `path` matches if the requested path is under
//!   the declared prefix (component-wise); mode is checked
//!   with `read < read-write` widening (a grant of `read-write`
//!   satisfies a read request, but not vice versa).
//! - Network `host` matches by exact string equality; `port`
//!   matches when the grant omits `port` (any-port) or equals
//!   the requested port.
//! - `Gpu` is a boolean grant — declared or not.
//! - Env-var grants match by exact name.
//! - Stdio grants (`{"kind":"stdio","stream":"stdout"}`) match
//!   by stream name.

use crate::tool_permissions::{SerializedPermissionSet, StagePermissionsMap};
use std::collections::BTreeSet;
use std::fmt;

// ── Capability kinds ────────────────────────────────────────

/// Read / write / read-write mode carried by a filesystem
/// grant or request.  Ordering encodes the widening rule
/// (`read` ≤ `read_write`, `write` ≤ `read_write`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum FilesystemMode {
    Read,
    Write,
    ReadWrite,
}

impl FilesystemMode {
    /// Parse the wire spelling.  Accepts both the short forms
    /// (`"read"` / `"write"` / `"read-write"`) that this crate
    /// emits and the authoritative `cognition_manifest::pipeline
    /// ::FilesystemMode` spellings (`"read-only"` / `"write-only"`
    /// / `"read-write"`) so a real pipeline manifest lands
    /// here without reshaping.  Unknown spellings return `None`.
    pub fn from_wire(s: &str) -> Option<Self> {
        match s {
            "read" | "read-only" | "r" => Some(Self::Read),
            "write" | "write-only" | "w" => Some(Self::Write),
            "read-write" | "rw" | "read_write" => Some(Self::ReadWrite),
            _ => None,
        }
    }

    /// The wire spelling of this mode (canonical form —
    /// `"read"`, `"write"`, `"read-write"`).
    pub fn as_wire(&self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::ReadWrite => "read-write",
        }
    }

    /// Does a `granted` mode satisfy a `requested` mode?
    /// `read-write` satisfies everything; a bare `read` grant
    /// does not satisfy a `write` request; a bare `write`
    /// grant does not satisfy a `read` request.
    pub fn satisfies(&self, requested: FilesystemMode) -> bool {
        matches!(
            (self, requested),
            (Self::ReadWrite, _)
                | (Self::Read, Self::Read)
                | (Self::Write, Self::Write)
        )
    }
}

/// One filesystem grant on a stage — a path prefix plus a
/// mode.  Bind-style: the grant covers every path under
/// `path` at or above the declared mode.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilesystemGrant {
    pub path: String,
    pub mode: FilesystemMode,
}

/// One network grant on a stage — a host plus an optional
/// port.  A grant with no port satisfies any port on that
/// host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkGrant {
    pub host: String,
    pub port: Option<u16>,
}

/// A runtime capability request.  Compared against a
/// [`StageCapabilityView`] via [`StageCapabilityView::allows`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CapabilityRequest<'a> {
    /// Open a filesystem path at the requested mode.  Match
    /// widens through the grant list — the first prefix match
    /// whose mode `satisfies` the request wins.
    FilesystemOpen { path: &'a str, mode: FilesystemMode },
    /// Connect to `host` on `port`.  A grant with `port: None`
    /// satisfies any port on that host.
    NetworkConnect { host: &'a str, port: Option<u16> },
    /// Any GPU use — matched by presence of any
    /// `{"kind":"gpu"}` entry on the stage.
    Gpu,
    /// Read an environment variable by name.
    EnvVar(&'a str),
    /// Access a standard stream (`"stdin"` / `"stdout"` /
    /// `"stderr"`) via a `{"kind":"stdio","stream":<name>}`
    /// grant.
    Stdio(&'a str),
}

// ── StageCapabilityView ─────────────────────────────────────

/// The subset of a stage's [`SerializedPermissionSet`] that
/// concerns OS capabilities (everything except the
/// `Custom { tag: "tool", ... }` tool grants that
/// [`crate::tool_permissions`] already claims).
///
/// A view is cheap to construct (borrows the permission set)
/// and answers per-request checks via [`Self::allows`].
#[derive(Clone, Debug)]
pub struct StageCapabilityView<'a> {
    permissions: &'a SerializedPermissionSet,
}

impl<'a> StageCapabilityView<'a> {
    /// Wrap a permission set in a capability view.
    pub fn new(permissions: &'a SerializedPermissionSet) -> Self {
        Self { permissions }
    }

    /// Convenience: pull the permission set for `stage_index`
    /// out of a full stage-permissions map and wrap it.
    /// Missing stages get an empty (deny-all) view via the
    /// static reference [`EMPTY_PERMISSION_SET`].
    pub fn for_stage(map: &'a StagePermissionsMap, stage_index: usize) -> Self {
        match map.get(stage_index) {
            Some(ps) => Self::new(ps),
            None => Self::new(EMPTY_PERMISSION_SET),
        }
    }

    /// Iterate every filesystem grant on the stage in
    /// declaration order.
    pub fn filesystem_grants(&self) -> impl Iterator<Item = FilesystemGrant> + '_ {
        self.permissions
            .required
            .iter()
            .filter(|p| p.kind == "filesystem")
            .filter_map(|p| {
                let path = p.extras.get("path")?.as_str()?.to_owned();
                let mode = p
                    .extras
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .and_then(FilesystemMode::from_wire)
                    .unwrap_or(FilesystemMode::Read);
                Some(FilesystemGrant { path, mode })
            })
    }

    /// Iterate every network grant on the stage in
    /// declaration order.
    pub fn network_grants(&self) -> impl Iterator<Item = NetworkGrant> + '_ {
        self.permissions
            .required
            .iter()
            .filter(|p| p.kind == "network")
            .filter_map(|p| {
                let host = p.extras.get("host")?.as_str()?.to_owned();
                let port = p
                    .extras
                    .get("port")
                    .and_then(|v| v.as_u64())
                    .and_then(|n| u16::try_from(n).ok());
                Some(NetworkGrant { host, port })
            })
    }

    /// Every declared env-var name.
    pub fn env_vars(&self) -> BTreeSet<String> {
        self.permissions
            .required
            .iter()
            .filter(|p| p.kind == "env")
            .filter_map(|p| p.extras.get("name")?.as_str().map(str::to_owned))
            .collect()
    }

    /// Every declared stdio stream name.
    pub fn stdio_streams(&self) -> BTreeSet<String> {
        self.permissions
            .required
            .iter()
            .filter(|p| p.kind == "stdio")
            .filter_map(|p| p.extras.get("stream")?.as_str().map(str::to_owned))
            .collect()
    }

    /// True iff any `{"kind":"gpu"}` entry appears on the
    /// stage.
    pub fn has_gpu(&self) -> bool {
        self.permissions.required.iter().any(|p| p.kind == "gpu")
    }

    /// Check a single capability request against this stage's
    /// declared grants.  Returns `true` on grant, `false`
    /// otherwise.  Enforcement callers should treat `false`
    /// as a hard deny.
    pub fn allows(&self, req: &CapabilityRequest<'_>) -> bool {
        match *req {
            CapabilityRequest::FilesystemOpen { path, mode } => self
                .filesystem_grants()
                .any(|g| path_under(&g.path, path) && g.mode.satisfies(mode)),
            CapabilityRequest::NetworkConnect { host, port } => {
                self.network_grants().any(|g| {
                    g.host == host
                        && g.port.is_none_or(|granted| Some(granted) == port)
                })
            }
            CapabilityRequest::Gpu => self.has_gpu(),
            CapabilityRequest::EnvVar(name) => self
                .permissions
                .required
                .iter()
                .filter(|p| p.kind == "env")
                .any(|p| p.extras.get("name").and_then(|v| v.as_str()) == Some(name)),
            CapabilityRequest::Stdio(stream) => self
                .permissions
                .required
                .iter()
                .filter(|p| p.kind == "stdio")
                .any(|p| p.extras.get("stream").and_then(|v| v.as_str()) == Some(stream)),
        }
    }
}

/// Component-wise path prefix match — `/data` matches
/// `/data/train.jsonl` but not `/data-other/x`.  Handles the
/// exact-match case and the `path == "/"` case (grants
/// everything).
fn path_under(grant: &str, requested: &str) -> bool {
    if grant == "/" || grant == requested {
        return true;
    }
    if !requested.starts_with(grant) {
        return false;
    }
    // After the grant prefix, the requested path must continue
    // with either nothing or a path separator — otherwise
    // "/data" would match "/dataspecial" incorrectly.
    matches!(requested.as_bytes().get(grant.len()), Some(b'/') | None)
}

/// Empty permission set shared by every missing-stage view so
/// `for_stage` can hand out a borrow without allocating.
static EMPTY_PERMISSION_SET: &SerializedPermissionSet =
    &SerializedPermissionSet::EMPTY;

impl SerializedPermissionSet {
    /// Static empty set for construction sites that need to
    /// hand a `&'static SerializedPermissionSet` around
    /// without allocating.
    pub const EMPTY: SerializedPermissionSet =
        SerializedPermissionSet { required: Vec::new() };
}

// ── Violation type ──────────────────────────────────────────

/// Reasons an OS capability request was refused.  Not raised
/// on the happy path — enforcement points return a bare `bool`
/// via [`StageCapabilityView::allows`] — but callers that want
/// structured diagnostics can produce one via
/// [`StageCapabilityView::violation`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CapabilityViolation {
    FilesystemDenied { path: String, mode: FilesystemMode },
    NetworkDenied { host: String, port: Option<u16> },
    GpuDenied,
    EnvVarDenied { name: String },
    StdioDenied { stream: String },
}

impl fmt::Display for CapabilityViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FilesystemDenied { path, mode } => write!(
                f,
                "stage does not grant filesystem {:?} on {:?}",
                mode.as_wire(),
                path
            ),
            Self::NetworkDenied { host, port } => match port {
                Some(p) => write!(f, "stage does not grant network to {host}:{p}"),
                None => write!(f, "stage does not grant network to {host}"),
            },
            Self::GpuDenied => write!(f, "stage does not grant gpu"),
            Self::EnvVarDenied { name } => {
                write!(f, "stage does not grant env-var {name:?}")
            }
            Self::StdioDenied { stream } => {
                write!(f, "stage does not grant stdio stream {stream:?}")
            }
        }
    }
}

impl std::error::Error for CapabilityViolation {}

impl<'a> StageCapabilityView<'a> {
    /// Produce a structured [`CapabilityViolation`] describing
    /// why `req` would be denied.  Returns `None` if the
    /// request *is* allowed.
    pub fn violation(&self, req: &CapabilityRequest<'_>) -> Option<CapabilityViolation> {
        if self.allows(req) {
            return None;
        }
        Some(match *req {
            CapabilityRequest::FilesystemOpen { path, mode } => {
                CapabilityViolation::FilesystemDenied {
                    path: path.to_owned(),
                    mode,
                }
            }
            CapabilityRequest::NetworkConnect { host, port } => {
                CapabilityViolation::NetworkDenied {
                    host: host.to_owned(),
                    port,
                }
            }
            CapabilityRequest::Gpu => CapabilityViolation::GpuDenied,
            CapabilityRequest::EnvVar(name) => CapabilityViolation::EnvVarDenied {
                name: name.to_owned(),
            },
            CapabilityRequest::Stdio(stream) => CapabilityViolation::StdioDenied {
                stream: stream.to_owned(),
            },
        })
    }
}

// ── Tests ───────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn wire() -> &'static [u8] {
        br#"{
            "0": {
                "required": [
                    {"kind":"filesystem","path":"/data","mode":"read"},
                    {"kind":"filesystem","path":"/tmp","mode":"read-write"},
                    {"kind":"network","host":"api.example.com","port":443},
                    {"kind":"network","host":"cdn.example.com"},
                    {"kind":"gpu"},
                    {"kind":"env","name":"OPENAI_API_KEY"},
                    {"kind":"stdio","stream":"stdout"},
                    {"kind":"custom","tag":"tool","description":"summarize"}
                ]
            },
            "1": {
                "required": []
            }
        }"#
    }

    fn view() -> StagePermissionsMap {
        StagePermissionsMap::parse_json(wire()).expect("fixture parses")
    }

    #[test]
    fn filesystem_grants_are_extracted_with_modes() {
        let map = view();
        let v = StageCapabilityView::for_stage(&map, 0);
        let grants: Vec<_> = v.filesystem_grants().collect();
        assert_eq!(grants.len(), 2);
        assert_eq!(grants[0].path, "/data");
        assert_eq!(grants[0].mode, FilesystemMode::Read);
        assert_eq!(grants[1].path, "/tmp");
        assert_eq!(grants[1].mode, FilesystemMode::ReadWrite);
    }

    #[test]
    fn filesystem_prefix_match_covers_subpaths_only() {
        let map = view();
        let v = StageCapabilityView::for_stage(&map, 0);
        assert!(v.allows(&CapabilityRequest::FilesystemOpen {
            path: "/data/train.jsonl",
            mode: FilesystemMode::Read,
        }));
        // Sibling with same prefix substring must not match.
        assert!(!v.allows(&CapabilityRequest::FilesystemOpen {
            path: "/dataspecial/x",
            mode: FilesystemMode::Read,
        }));
    }

    #[test]
    fn filesystem_write_needs_write_or_readwrite_grant() {
        let map = view();
        let v = StageCapabilityView::for_stage(&map, 0);
        // /data is read-only → write is denied.
        assert!(!v.allows(&CapabilityRequest::FilesystemOpen {
            path: "/data/out",
            mode: FilesystemMode::Write,
        }));
        // /tmp is read-write → write is allowed.
        assert!(v.allows(&CapabilityRequest::FilesystemOpen {
            path: "/tmp/scratch",
            mode: FilesystemMode::Write,
        }));
    }

    #[test]
    fn network_port_less_grant_matches_any_port() {
        let map = view();
        let v = StageCapabilityView::for_stage(&map, 0);
        assert!(v.allows(&CapabilityRequest::NetworkConnect {
            host: "cdn.example.com",
            port: Some(80),
        }));
        assert!(v.allows(&CapabilityRequest::NetworkConnect {
            host: "cdn.example.com",
            port: Some(9999),
        }));
        // Different host → deny.
        assert!(!v.allows(&CapabilityRequest::NetworkConnect {
            host: "attacker.example.com",
            port: Some(443),
        }));
    }

    #[test]
    fn network_port_matches_only_when_declared() {
        let map = view();
        let v = StageCapabilityView::for_stage(&map, 0);
        assert!(v.allows(&CapabilityRequest::NetworkConnect {
            host: "api.example.com",
            port: Some(443),
        }));
        // Wrong port on a port-locked host → deny.
        assert!(!v.allows(&CapabilityRequest::NetworkConnect {
            host: "api.example.com",
            port: Some(80),
        }));
    }

    #[test]
    fn gpu_env_stdio_grants() {
        let map = view();
        let v = StageCapabilityView::for_stage(&map, 0);
        assert!(v.has_gpu());
        assert!(v.allows(&CapabilityRequest::Gpu));
        assert!(v.allows(&CapabilityRequest::EnvVar("OPENAI_API_KEY")));
        assert!(!v.allows(&CapabilityRequest::EnvVar("AWS_SECRET")));
        assert!(v.allows(&CapabilityRequest::Stdio("stdout")));
        assert!(!v.allows(&CapabilityRequest::Stdio("stderr")));
    }

    #[test]
    fn empty_and_missing_stages_deny_everything() {
        let map = view();
        let empty = StageCapabilityView::for_stage(&map, 1);
        assert!(!empty.allows(&CapabilityRequest::Gpu));
        let missing = StageCapabilityView::for_stage(&map, 99);
        assert!(!missing.allows(&CapabilityRequest::Gpu));
        assert!(!missing.allows(&CapabilityRequest::FilesystemOpen {
            path: "/data/x",
            mode: FilesystemMode::Read,
        }));
    }

    #[test]
    fn tool_permissions_do_not_leak_into_capability_view() {
        // The `Custom { tag: "tool" }` entry belongs to
        // tool_permissions, not stage_capabilities — filesystem
        // / network / gpu / env should still work but the tool
        // grant should not surface here.
        let map = view();
        let v = StageCapabilityView::for_stage(&map, 0);
        assert!(v.filesystem_grants().count() == 2);
        assert!(v.network_grants().count() == 2);
        // No capability request wraps a tool name — this is a
        // separate rail, and that's the whole design.
    }

    #[test]
    fn violation_produces_readable_diagnostics() {
        let map = view();
        let v = StageCapabilityView::for_stage(&map, 0);
        // Denied request → violation with the requested fields.
        let req = CapabilityRequest::FilesystemOpen {
            path: "/etc/passwd",
            mode: FilesystemMode::Read,
        };
        let violation = v.violation(&req).expect("denied → violation");
        let msg = violation.to_string();
        assert!(msg.contains("/etc/passwd"), "message: {msg}");
        assert!(msg.contains("read"), "message: {msg}");
        // Allowed request → no violation.
        let ok = CapabilityRequest::FilesystemOpen {
            path: "/data/x",
            mode: FilesystemMode::Read,
        };
        assert!(v.violation(&ok).is_none());
    }

    #[test]
    fn filesystem_mode_widening_matrix() {
        use FilesystemMode::*;
        assert!(ReadWrite.satisfies(Read));
        assert!(ReadWrite.satisfies(Write));
        assert!(ReadWrite.satisfies(ReadWrite));
        assert!(Read.satisfies(Read));
        assert!(!Read.satisfies(Write));
        assert!(!Read.satisfies(ReadWrite));
        assert!(Write.satisfies(Write));
        assert!(!Write.satisfies(Read));
        assert!(!Write.satisfies(ReadWrite));
    }

    #[test]
    fn filesystem_mode_wire_spellings_round_trip() {
        for m in [
            FilesystemMode::Read,
            FilesystemMode::Write,
            FilesystemMode::ReadWrite,
        ] {
            assert_eq!(FilesystemMode::from_wire(m.as_wire()), Some(m));
        }
        // Aliases still parse.
        assert_eq!(FilesystemMode::from_wire("r"), Some(FilesystemMode::Read));
        assert_eq!(FilesystemMode::from_wire("w"), Some(FilesystemMode::Write));
        assert_eq!(
            FilesystemMode::from_wire("rw"),
            Some(FilesystemMode::ReadWrite)
        );
        assert_eq!(
            FilesystemMode::from_wire("read_write"),
            Some(FilesystemMode::ReadWrite)
        );
        // Manifest-side spellings (cognition_manifest::pipeline::
        // FilesystemMode kebab-case) parse to the same variants.
        assert_eq!(
            FilesystemMode::from_wire("read-only"),
            Some(FilesystemMode::Read)
        );
        assert_eq!(
            FilesystemMode::from_wire("write-only"),
            Some(FilesystemMode::Write)
        );
        assert_eq!(FilesystemMode::from_wire("unknown"), None);
    }

    #[test]
    fn root_grant_covers_everything_under() {
        let json = br#"{"0":{"required":[{"kind":"filesystem","path":"/","mode":"read-write"}]}}"#;
        let map = StagePermissionsMap::parse_json(json).unwrap();
        let v = StageCapabilityView::for_stage(&map, 0);
        assert!(v.allows(&CapabilityRequest::FilesystemOpen {
            path: "/etc/hosts",
            mode: FilesystemMode::Read,
        }));
        assert!(v.allows(&CapabilityRequest::FilesystemOpen {
            path: "/var/log/anything",
            mode: FilesystemMode::Write,
        }));
    }
}
