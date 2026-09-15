//! Structured audit events and pluggable sinks for the FortuneCookie
//! runtime.
//!
//! Normative references:
//!
//! - FC-0010 § Audit — event shape and the five broker event kinds
//!   (`materialised`, `denied`, `rejected`, `revoked`, `expired`).
//! - FC-0005 § Failure semantics — the `authorizer-conflict` event
//!   emitted when two authorizers disagree on a constraint whose
//!   narrowing predicate has no lower bound.
//! - FC-0013 § Freshness modes — the `revocation-stale` event emitted
//!   in permissive-revocation mode when the local revocation cache
//!   has expired.
//! - FC-0009 § Provenance access — the shape of `interface-id`.
//!
//! This crate defines the Rust types for those events, canonical
//! (serde) serialisation to JSON and CBOR, and a small [`AuditSink`]
//! trait so runtimes can plug in concrete backends. A minimal
//! [`StdoutSink`], a buffered [`FileSink`], and an in-memory
//! [`MemorySink`] for tests are included; production sinks (OTLP,
//! syslog, per-cloud transports) are expected to live in follow-on
//! crates and depend on this one for the type definitions.
//!
//! # Hot-path allocation
//!
//! [`AuditSink::emit`] takes `&AuditEvent`, so a caller in the runtime
//! hot path constructs the event once and hands out a borrow. Sinks
//! that only aggregate metrics or perform counts can avoid all
//! allocation. Sinks that serialise ([`FileSink`], [`StdoutSink`])
//! allocate per emit and buffer where appropriate; a lock-free
//! background-writer sink is out of scope for this crate but is a
//! natural extension.

#![deny(missing_docs)]

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Length of a FortuneCookie cookie-id, in bytes (SHA-256 digest).
pub const COOKIE_ID_LEN: usize = 32;

// ---------------------------------------------------------------------------
// Event types
// ---------------------------------------------------------------------------

/// A single structured audit event, as defined by FC-0010 § Audit,
/// extended with FC-0005 § `authorizer-conflict` and FC-0013 §
/// `revocation-stale`.
///
/// Field names match the spec's WIT record (`event`) with Rust
/// conventions applied to the wire form: WIT `cookie-id` → Rust
/// `cookie_id`; interfaces that serialise to CBOR use the field's Rust
/// name via serde defaults. Downstream consumers that need the
/// WIT-hyphenated form on the wire can wrap this type in a bespoke
/// serialiser without changing this crate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEvent {
    /// Discriminator for the event class.
    pub kind: EventKind,
    /// POSIX time (seconds since UNIX epoch) at which the event was
    /// observed by the runtime. The audit event is stamped by the
    /// runtime, not the guest.
    pub at: i64,
    /// The cookie whose materialisation or use triggered the event.
    #[serde(with = "byte_array_32")]
    pub cookie_id: [u8; COOKIE_ID_LEN],
    /// Free-form identifier for the guest component instance in whose
    /// context the event fired. Runtimes typically encode both the
    /// component identity and an instantiation counter.
    pub instance: String,
    /// The WIT interface the event refers to.
    pub interface: InterfaceId,
    /// A minimal projection of the effective grant relevant to the
    /// event, if any. Present for `materialised`, `revoked`, and
    /// `expired`; may be absent for framing-level events like
    /// `revocation-stale`.
    pub grant: Option<EffectiveGrantSummary>,
    /// Human-readable detail. SHOULD be structured (key=value or JSON)
    /// but is not schema-checked.
    pub details: String,
}

/// The kinds of audit event a runtime can emit.
///
/// The first five are the FC-0010 baseline; the next two are
/// referenced by later specs (FC-0005 aggregation, FC-0013 revocation
/// freshness); the final four bridge FC-0029 §58 authorization-request
/// lifecycle events into the same audit stream so a single sink can
/// carry every event a conforming runtime produces. When a bridge
/// emits one of the FC-0029 variants, [`AuditEvent::details`] SHOULD
/// carry the `request-id` (and, for requirement-satisfied /
/// decision-denied, the `requirement-id` or deny `code`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventKind {
    /// A grant was converted into a live capability handed to the
    /// guest instance.
    Materialised,
    /// The broker refused a request to materialise a capability.
    Denied,
    /// An operation against a live capability was refused because it
    /// violated a constraint.
    Rejected,
    /// A live capability was invalidated (host policy change, signer
    /// revocation, delegation invalidation, or explicit revoke call).
    Revoked,
    /// An active grant reached its `expires-at`.
    Expired,
    /// Two authorizers disagreed on a constraint whose narrowing
    /// predicate has no lower bound; the broker discarded the merged
    /// grant. See FC-0005 § Aggregation.
    AuthorizerConflict,
    /// The verifier proceeded with a stale local revocation cache in
    /// permissive-revocation mode. See FC-0013 § Freshness modes.
    RevocationStale,
    /// FC-0029 §58 — a durable authorization request was created.
    /// Emitted by the authz-request → audit bridge.
    RequestCreated,
    /// FC-0029 §58 — a requirement under an authorization request
    /// was satisfied by a resolver.
    RequirementSatisfied,
    /// FC-0029 §58 — an authorization request reached the `Allowed`
    /// terminal state.
    DecisionAllowed,
    /// FC-0029 §58 — an authorization request reached the `Denied`
    /// terminal state.
    DecisionDenied,
    /// FC-0029 §58 — the manager began evaluating a fresh
    /// authorization request. Emitted from the initial `authorize`
    /// call, before any resolver is invoked.
    EvaluationStarted,
    /// FC-0029 §58 — the manager began re-evaluating a request
    /// after a resolver satisfied one of its requirements. Emitted
    /// from `submit_fact`.
    ReevaluationStarted,
    /// FC-0029 §58 — a hash-bound capability was minted for an
    /// `Allowed` request. Emitted immediately before
    /// [`EventKind::DecisionAllowed`] so audit consumers can
    /// distinguish "policy said yes" from "capability actually
    /// exists" — the pair fires together on a normal path but the
    /// separation matters when a future issuance policy defers
    /// issuance (Phase 5+).
    CapabilityIssued,
    /// FC-0029 §58 — a request reached the `Expired` terminal
    /// state because its deadline passed before all requirements
    /// were satisfied. Distinct from [`EventKind::Expired`], which
    /// covers a materialised broker grant expiring.
    RequestExpired,
    /// FC-0029 §58 — a request reached the `Cancelled` terminal
    /// state because the caller cancelled it.
    RequestCancelled,
    /// FC-0029 §23/§24 — a new requirement was manually added to
    /// an in-flight authorization request. Distinct from
    /// [`EventKind::RequestCreated`] (initial set) and from
    /// [`EventKind::RequirementSatisfied`] (resolver satisfaction).
    RequirementAdded,
    /// FC-0029 §23/§24 — a resolver dispatched a challenge for a
    /// requirement (e.g. the human resolver sent a delivery to an
    /// eligible responder). Delivery success does not imply
    /// authorization success — see FC-0030 §2.1.
    ChallengeCreated,
    /// FC-0029 §23/§24 — the response service accepted an
    /// authenticated response to a challenge.
    ResponseReceived,
}

/// The canonical WIT-interface identity carried in a grant or an
/// audit event, per FC-0009 § Provenance access.
///
/// The four fields together form a full WIT reference such as
/// `wasi:filesystem/types@0.2.0`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InterfaceId {
    /// The WIT namespace segment (e.g. `"wasi"`).
    pub namespace: String,
    /// The WIT package segment (e.g. `"filesystem"`).
    pub package: String,
    /// The WIT interface segment (e.g. `"types"`).
    pub interface: String,
    /// The semver-compatible interface version (e.g. `"0.2.0"`).
    pub version: String,
}

impl InterfaceId {
    /// Construct an [`InterfaceId`] from the four segments.
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_audit::InterfaceId;
    /// let id = InterfaceId::new("wasi", "filesystem", "types", "0.2.0");
    /// assert_eq!(id.canonical(), "wasi:filesystem/types@0.2.0");
    /// ```
    pub fn new(
        namespace: impl Into<String>,
        package: impl Into<String>,
        interface: impl Into<String>,
        version: impl Into<String>,
    ) -> Self {
        Self {
            namespace: namespace.into(),
            package: package.into(),
            interface: interface.into(),
            version: version.into(),
        }
    }

    /// Format this interface identity as the canonical WIT-reference
    /// string `namespace:package/interface@version`.
    ///
    /// This is convenient for logging and for indexing sinks that
    /// aggregate by interface identity, but the CBOR/JSON encoding of
    /// [`AuditEvent`] still uses the structured four-field record so
    /// downstream tooling does not have to parse.
    pub fn canonical(&self) -> String {
        format!(
            "{}:{}/{}@{}",
            self.namespace, self.package, self.interface, self.version
        )
    }
}

/// A minimal projection of an effective grant suitable for audit
/// logs.
///
/// The full `effective-grant` (FC-0009) can carry PII-bearing
/// constraint values; this projection keeps the interface, resource,
/// operations, delegation ancestry, and expiry — enough for an
/// offline auditor to reconstruct which grant was in scope without
/// leaking the guest's data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveGrantSummary {
    /// The interface the grant covers.
    pub interface: InterfaceId,
    /// Optional resource class within the interface (see FC-0009
    /// § Grant resources).
    pub resource: Option<String>,
    /// The operations authorised by this grant.
    pub operations: Vec<String>,
    /// The constraint keys (not values) attached to the grant. Values
    /// are omitted here because they may contain application data;
    /// keys are safe to log and are enough to recover which
    /// narrowings applied.
    pub constraint_keys: Vec<String>,
    /// The cookie that issued the grant. May differ from
    /// [`AuditEvent::cookie_id`] for delegated grants (FC-0007).
    #[serde(with = "byte_array_32")]
    pub provenance_cookie_id: [u8; COOKIE_ID_LEN],
    /// Cookie ancestry hash for delegated grants, `None` for
    /// non-delegated ones.
    #[serde(with = "opt_byte_array_32")]
    pub delegation_chain: Option<[u8; COOKIE_ID_LEN]>,
    /// POSIX time at which the grant was issued.
    pub issued_at: i64,
    /// POSIX time at which the grant expires, if it has an expiry.
    pub expires_at: Option<i64>,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Errors surfaced by the audit sink implementations in this crate.
#[derive(Debug, Error)]
pub enum AuditError {
    /// Underlying I/O error while writing to a sink.
    #[error("audit sink I/O: {0}")]
    Io(#[from] std::io::Error),
    /// Underlying JSON serialisation error.
    #[error("audit JSON encode: {0}")]
    Json(#[from] serde_json::Error),
    /// Underlying CBOR serialisation error.
    #[error("audit CBOR encode: {0}")]
    Cbor(#[from] ciborium::ser::Error<std::io::Error>),
    /// Underlying CBOR decode error.
    #[error("audit CBOR decode: {0}")]
    CborDecode(#[from] ciborium::de::Error<std::io::Error>),
}

// ---------------------------------------------------------------------------
// Sink trait & format enum
// ---------------------------------------------------------------------------

/// Serialisation format used by a sink that emits bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SinkFormat {
    /// One JSON document per event, no separator. Suitable when the
    /// consumer parses via a streaming JSON reader.
    Json,
    /// Canonical CBOR (via [`ciborium`]) — one CBOR item per event.
    /// Best when downstream indexing tooling is CBOR-aware or when
    /// the transport benefits from a compact binary encoding.
    Cbor,
    /// One JSON document per line, terminated by `\n`. This is the
    /// default file-sink format and is compatible with standard
    /// log-shipping tools (`filebeat`, `fluentd`, etc.).
    JsonLines,
}

/// A pluggable audit sink.
///
/// The trait is intentionally small: emit takes `&AuditEvent` so the
/// runtime constructs each event once and passes a borrow. A sink
/// SHOULD NOT block indefinitely; sinks that need durability (e.g.
/// OTLP) should either buffer to a bounded queue or drop with a
/// diagnostic. Errors during emit are surfaced through the trait's
/// [dropped](Self::dropped) counter and [last_error](Self::last_error)
/// snapshot — the trait is infallible so audit-log failures never
/// propagate back into the authorization decision path, but operators
/// can still observe them out-of-band.
pub trait AuditSink: Send + Sync {
    /// Record `event`. Called on the runtime hot path.
    fn emit(&self, event: &AuditEvent);

    /// Drain any buffered data to the underlying transport. The
    /// default is a no-op; buffered sinks override.
    fn flush(&self) {}

    /// Number of events this sink has failed to persist since it
    /// started. Silent audit loss is what makes an infallible
    /// [`AuditSink::emit`] dangerous, so operators poll this counter
    /// (or expose it as a metric) to know when a sink is silently
    /// discarding events.
    ///
    /// Sinks that cannot fail (e.g. [`MemorySink`]) return `0`. Sinks
    /// whose writes can fail (any I/O-backed sink) MUST override.
    fn dropped(&self) -> u64 {
        0
    }

    /// The most recent error the sink observed, formatted for logs.
    /// `None` when the sink has never observed an error since
    /// construction or since the last [`AuditSink::reset_diagnostics`].
    ///
    /// The default returns `None` — appropriate for sinks that cannot
    /// fail. I/O-backed sinks MUST override.
    fn last_error(&self) -> Option<String> {
        None
    }

    /// Clear the drop counter and last-error snapshot. Operators call
    /// this after they have acknowledged the failure state (e.g. a
    /// metric alert has fired and been paged on). The default is a
    /// no-op.
    fn reset_diagnostics(&self) {}
}

/// Serialise a single event into a byte buffer in the requested
/// [`SinkFormat`]. Used by [`FileSink`] and [`StdoutSink`]; exposed
/// so external sinks can share the same encoding.
///
/// The output is not framed: [`SinkFormat::Json`] and
/// [`SinkFormat::Cbor`] produce exactly one document/item's worth of
/// bytes; [`SinkFormat::JsonLines`] appends a single `\n`.
pub fn encode_event(event: &AuditEvent, format: SinkFormat) -> Result<Vec<u8>, AuditError> {
    match format {
        SinkFormat::Json => {
            let mut out = serde_json::to_vec(event)?;
            // No trailing newline; caller frames if needed.
            out.shrink_to_fit();
            Ok(out)
        }
        SinkFormat::JsonLines => {
            let mut out = serde_json::to_vec(event)?;
            out.push(b'\n');
            Ok(out)
        }
        SinkFormat::Cbor => {
            let mut out = Vec::new();
            ciborium::ser::into_writer(event, &mut out)?;
            Ok(out)
        }
    }
}

/// Decode a single event previously encoded with [`encode_event`].
///
/// For [`SinkFormat::JsonLines`] the trailing newline (if any) is
/// tolerated; the caller is expected to have already split the input
/// on line boundaries.
pub fn decode_event(bytes: &[u8], format: SinkFormat) -> Result<AuditEvent, AuditError> {
    match format {
        SinkFormat::Json | SinkFormat::JsonLines => {
            // serde_json tolerates the trailing newline.
            Ok(serde_json::from_slice(bytes)?)
        }
        SinkFormat::Cbor => Ok(ciborium::de::from_reader(bytes)?),
    }
}

// ---------------------------------------------------------------------------
// SinkStats — shared drop counter + last-error tracker for I/O sinks
// ---------------------------------------------------------------------------

/// Internal counter + last-error tracker embedded by any sink whose
/// writes can fail. Both fields are populated from the emit path so
/// operators can observe silent failures without any allocation on
/// the happy path.
#[derive(Debug, Default)]
struct SinkStats {
    dropped: AtomicU64,
    last_error: Mutex<Option<String>>,
}

impl SinkStats {
    fn record(&self, err: impl std::fmt::Display) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut slot) = self.last_error.lock() {
            *slot = Some(err.to_string());
        }
    }

    fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }

    fn reset(&self) {
        self.dropped.store(0, Ordering::Relaxed);
        if let Ok(mut slot) = self.last_error.lock() {
            *slot = None;
        }
    }
}

// ---------------------------------------------------------------------------
// StdoutSink
// ---------------------------------------------------------------------------

/// A sink that writes each event to standard output.
///
/// Errors from stdout (a closed pipe, disk-full underlying tty) are
/// recorded on the sink's [dropped](AuditSink::dropped) counter and
/// surfaced via [last_error](AuditSink::last_error), but never
/// propagate back into the emit call — the trait contract prohibits
/// crashing the runtime. If reliability matters, use [`FileSink`]
/// instead and monitor `dropped()`.
#[derive(Debug)]
pub struct StdoutSink {
    /// The wire format to write.
    pub format: SinkFormat,
    stats: SinkStats,
}

impl StdoutSink {
    /// Construct a new [`StdoutSink`] with the given format.
    pub fn new(format: SinkFormat) -> Self {
        Self {
            format,
            stats: SinkStats::default(),
        }
    }
}

impl Default for StdoutSink {
    fn default() -> Self {
        Self::new(SinkFormat::JsonLines)
    }
}

impl AuditSink for StdoutSink {
    fn emit(&self, event: &AuditEvent) {
        let bytes = match encode_event(event, self.format) {
            Ok(b) => b,
            Err(err) => {
                self.stats.record(err);
                return;
            }
        };
        // Deliberately swallow write errors to keep the audit path
        // infallible; the drop is recorded so an operator polling
        // `dropped()` still sees the failure.
        let stdout = std::io::stdout();
        let mut lock = stdout.lock();
        if let Err(err) = lock.write_all(&bytes) {
            self.stats.record(err);
            return;
        }
        if matches!(self.format, SinkFormat::Json | SinkFormat::Cbor) {
            // JsonLines already carries its \n. For raw JSON and CBOR
            // callers often want a terminator on a tty; add one so
            // sequential events remain visually distinct.
            if let Err(err) = lock.write_all(b"\n") {
                self.stats.record(err);
                return;
            }
        }
        if let Err(err) = lock.flush() {
            self.stats.record(err);
        }
    }

    fn flush(&self) {
        if let Err(err) = std::io::stdout().flush() {
            self.stats.record(err);
        }
    }

    fn dropped(&self) -> u64 {
        self.stats.dropped()
    }

    fn last_error(&self) -> Option<String> {
        self.stats.last_error()
    }

    fn reset_diagnostics(&self) {
        self.stats.reset();
    }
}

// ---------------------------------------------------------------------------
// FileSink
// ---------------------------------------------------------------------------

/// A buffered sink that appends serialised events to a file on disk.
///
/// The writer is guarded by an internal [`Mutex`] so the sink is safe
/// to share across threads. Events are buffered via [`BufWriter`];
/// callers that need a hard fsync boundary should invoke
/// [`AuditSink::flush`] after the relevant emit.
pub struct FileSink {
    inner: Mutex<BufWriter<File>>,
    format: SinkFormat,
    path: PathBuf,
    stats: SinkStats,
}

impl std::fmt::Debug for FileSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileSink")
            .field("path", &self.path)
            .field("format", &self.format)
            .finish()
    }
}

impl FileSink {
    /// Open (creating if absent) a file for appending audit events in
    /// the requested [`SinkFormat`].
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::Io`] if the file cannot be opened.
    pub fn append(path: impl AsRef<Path>, format: SinkFormat) -> Result<Self, AuditError> {
        let path = path.as_ref().to_path_buf();
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            inner: Mutex::new(BufWriter::new(file)),
            format,
            path,
            stats: SinkStats::default(),
        })
    }

    /// The path this sink is writing to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The format this sink is writing in.
    pub fn format(&self) -> SinkFormat {
        self.format
    }
}

impl AuditSink for FileSink {
    fn emit(&self, event: &AuditEvent) {
        let bytes = match encode_event(event, self.format) {
            Ok(b) => b,
            Err(err) => {
                self.stats.record(err);
                return;
            }
        };
        // Mutex-poisoning after a panic in another emit is not a
        // reason to lose an audit event: recover the guard and press
        // on.
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Err(err) = guard.write_all(&bytes) {
            self.stats.record(err);
            return;
        }
        if matches!(self.format, SinkFormat::Json | SinkFormat::Cbor) {
            // Match StdoutSink's terminator convention for non-lines
            // formats so consumers can split by delimiter.
            if let Err(err) = guard.write_all(b"\n") {
                self.stats.record(err);
            }
        }
    }

    fn flush(&self) {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Err(err) = guard.flush() {
            self.stats.record(err);
        }
    }

    fn dropped(&self) -> u64 {
        self.stats.dropped()
    }

    fn last_error(&self) -> Option<String> {
        self.stats.last_error()
    }

    fn reset_diagnostics(&self) {
        self.stats.reset();
    }
}

// ---------------------------------------------------------------------------
// MemorySink
// ---------------------------------------------------------------------------

/// An in-memory audit sink used for tests and dry-run tooling.
///
/// Events are recorded in insertion order. [`MemorySink::snapshot`]
/// returns a clone of the current buffer without draining it;
/// [`MemorySink::drain`] returns and clears.
#[derive(Debug, Default)]
pub struct MemorySink {
    inner: Mutex<Vec<AuditEvent>>,
}

impl MemorySink {
    /// Construct a new, empty [`MemorySink`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Return a clone of every event recorded so far, in the order
    /// they were emitted. Does not clear the sink.
    pub fn snapshot(&self) -> Vec<AuditEvent> {
        match self.inner.lock() {
            Ok(g) => g.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Return and clear every event recorded so far.
    pub fn drain(&self) -> Vec<AuditEvent> {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        std::mem::take(&mut *guard)
    }

    /// The number of events currently held by the sink.
    pub fn len(&self) -> usize {
        match self.inner.lock() {
            Ok(g) => g.len(),
            Err(poisoned) => poisoned.into_inner().len(),
        }
    }

    /// Whether the sink is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl AuditSink for MemorySink {
    fn emit(&self, event: &AuditEvent) {
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.push(event.clone());
    }
}

// ---------------------------------------------------------------------------
// Serde helpers for fixed-length byte arrays
// ---------------------------------------------------------------------------

/// Serde helper for `[u8; 32]` fields. Emits a hex string on
/// human-readable formats (JSON) and a raw byte string on binary
/// formats (CBOR), and accepts either on the wire in either
/// direction.
mod byte_array_32 {
    use super::COOKIE_ID_LEN;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        bytes: &[u8; COOKIE_ID_LEN],
        ser: S,
    ) -> Result<S::Ok, S::Error> {
        if ser.is_human_readable() {
            ser.serialize_str(&hex_encode(bytes))
        } else {
            ser.serialize_bytes(bytes)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<[u8; COOKIE_ID_LEN], D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = [u8; COOKIE_ID_LEN];

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                write!(f, "a 32-byte cookie id (bytes, hex string, or seq)")
            }

            fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Self::Value, E> {
                v.try_into().map_err(|_| E::invalid_length(v.len(), &"32"))
            }

            fn visit_byte_buf<E: serde::de::Error>(self, v: Vec<u8>) -> Result<Self::Value, E> {
                self.visit_bytes(&v)
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                hex_decode(v).map_err(E::custom)
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut out = [0u8; COOKIE_ID_LEN];
                for (i, slot) in out.iter_mut().enumerate() {
                    *slot = seq
                        .next_element()?
                        .ok_or_else(|| serde::de::Error::invalid_length(i, &"32"))?;
                }
                if seq.next_element::<u8>()?.is_some() {
                    return Err(serde::de::Error::invalid_length(COOKIE_ID_LEN + 1, &"32"));
                }
                Ok(out)
            }
        }

        de.deserialize_any(V)
    }

    pub(super) fn hex_encode(bytes: &[u8; COOKIE_ID_LEN]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
        out
    }

    pub(super) fn hex_decode(s: &str) -> Result<[u8; COOKIE_ID_LEN], String> {
        if s.len() != COOKIE_ID_LEN * 2 {
            return Err(format!(
                "hex string must be {} chars, got {}",
                COOKIE_ID_LEN * 2,
                s.len()
            ));
        }
        let mut out = [0u8; COOKIE_ID_LEN];
        for (i, chunk) in s.as_bytes().chunks(2).enumerate() {
            let hi = nibble(chunk[0])?;
            let lo = nibble(chunk[1])?;
            out[i] = (hi << 4) | lo;
        }
        Ok(out)
    }

    fn nibble(c: u8) -> Result<u8, String> {
        match c {
            b'0'..=b'9' => Ok(c - b'0'),
            b'a'..=b'f' => Ok(c - b'a' + 10),
            b'A'..=b'F' => Ok(c - b'A' + 10),
            other => Err(format!("invalid hex digit: 0x{:02x}", other)),
        }
    }
}

/// Serde helper for `Option<[u8; 32]>`.
mod opt_byte_array_32 {
    use super::{byte_array_32, COOKIE_ID_LEN};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        value: &Option<[u8; COOKIE_ID_LEN]>,
        ser: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(bytes) => {
                if ser.is_human_readable() {
                    ser.serialize_some(&byte_array_32::hex_encode(bytes))
                } else {
                    ser.serialize_some(&serde_bytes::Bytes::new(bytes))
                }
            }
            None => ser.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        de: D,
    ) -> Result<Option<[u8; COOKIE_ID_LEN]>, D::Error> {
        // Wrap the inner type so we can reuse byte_array_32's visitor
        // logic through a bridge newtype.
        #[derive(Deserialize)]
        struct Wrap(#[serde(with = "super::byte_array_32")] [u8; COOKIE_ID_LEN]);
        Ok(Option::<Wrap>::deserialize(de)?.map(|w| w.0))
    }

    /// Tiny inline "serde_bytes::Bytes" stand-in so we don't take a
    /// dependency on serde_bytes just for one call site.
    mod serde_bytes {
        use serde::{Serialize, Serializer};
        #[repr(transparent)]
        pub struct Bytes<'a>(&'a [u8]);
        impl<'a> Bytes<'a> {
            pub fn new(v: &'a [u8]) -> Self {
                Self(v)
            }
        }
        impl<'a> Serialize for Bytes<'a> {
            fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
                ser.serialize_bytes(self.0)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::sync::Arc;
    use std::thread;

    fn sample_event(kind: EventKind, seq: u32) -> AuditEvent {
        let mut cookie = [0u8; COOKIE_ID_LEN];
        cookie[0..4].copy_from_slice(&seq.to_be_bytes());
        AuditEvent {
            kind,
            at: 1_700_000_000 + seq as i64,
            cookie_id: cookie,
            instance: format!("component-{seq}"),
            interface: InterfaceId::new("wasi", "filesystem", "types", "0.2.0"),
            grant: Some(EffectiveGrantSummary {
                interface: InterfaceId::new("wasi", "filesystem", "types", "0.2.0"),
                resource: Some("dir".into()),
                operations: vec!["read".into(), "stat".into()],
                constraint_keys: vec!["path-prefix".into()],
                provenance_cookie_id: cookie,
                delegation_chain: None,
                issued_at: 1_699_000_000,
                expires_at: Some(1_800_000_000),
            }),
            details: format!("seq={seq}"),
        }
    }

    #[test]
    fn interface_id_canonical() {
        let id = InterfaceId::new("wasi", "filesystem", "types", "0.2.0");
        assert_eq!(id.canonical(), "wasi:filesystem/types@0.2.0");
    }

    #[test]
    fn event_kind_kebab_case_on_wire() {
        // FC-0010 names event kinds in kebab-case; serialising to
        // JSON must preserve that convention.
        let e = sample_event(EventKind::AuthorizerConflict, 0);
        let json = serde_json::to_string(&e).unwrap();
        assert!(
            json.contains("\"authorizer-conflict\""),
            "missing kebab-case kind: {json}"
        );
        let e2 = sample_event(EventKind::RevocationStale, 0);
        let json2 = serde_json::to_string(&e2).unwrap();
        assert!(
            json2.contains("\"revocation-stale\""),
            "missing kebab-case kind: {json2}"
        );
    }

    const ALL_KINDS: [EventKind; 19] = [
        EventKind::Materialised,
        EventKind::Denied,
        EventKind::Rejected,
        EventKind::Revoked,
        EventKind::Expired,
        EventKind::AuthorizerConflict,
        EventKind::RevocationStale,
        EventKind::RequestCreated,
        EventKind::RequirementSatisfied,
        EventKind::DecisionAllowed,
        EventKind::DecisionDenied,
        EventKind::EvaluationStarted,
        EventKind::ReevaluationStarted,
        EventKind::CapabilityIssued,
        EventKind::RequestExpired,
        EventKind::RequestCancelled,
        EventKind::RequirementAdded,
        EventKind::ChallengeCreated,
        EventKind::ResponseReceived,
    ];

    #[test]
    fn json_roundtrip() {
        for kind in ALL_KINDS {
            let e = sample_event(kind, 7);
            let bytes = encode_event(&e, SinkFormat::Json).expect("encode");
            let decoded = decode_event(&bytes, SinkFormat::Json).expect("decode");
            assert_eq!(e, decoded, "json roundtrip failed for {kind:?}");
        }
    }

    #[test]
    fn cbor_roundtrip() {
        for kind in ALL_KINDS {
            let e = sample_event(kind, 42);
            let bytes = encode_event(&e, SinkFormat::Cbor).expect("encode");
            let decoded = decode_event(&bytes, SinkFormat::Cbor).expect("decode");
            assert_eq!(e, decoded, "cbor roundtrip failed for {kind:?}");
        }
    }

    #[test]
    fn authz_request_kinds_kebab_case_on_wire() {
        // FC-0029 §58 kinds serialise using the same kebab-case
        // convention as the FC-0010 baseline so a single downstream
        // consumer can match on `kind` alone.
        for (kind, expected) in [
            (EventKind::RequestCreated, "request-created"),
            (
                EventKind::RequirementSatisfied,
                "requirement-satisfied",
            ),
            (EventKind::DecisionAllowed, "decision-allowed"),
            (EventKind::DecisionDenied, "decision-denied"),
            (EventKind::EvaluationStarted, "evaluation-started"),
            (
                EventKind::ReevaluationStarted,
                "reevaluation-started",
            ),
            (EventKind::CapabilityIssued, "capability-issued"),
            (EventKind::RequestExpired, "request-expired"),
            (EventKind::RequestCancelled, "request-cancelled"),
            (EventKind::RequirementAdded, "requirement-added"),
            (EventKind::ChallengeCreated, "challenge-created"),
            (EventKind::ResponseReceived, "response-received"),
        ] {
            let e = sample_event(kind, 0);
            let json = serde_json::to_string(&e).unwrap();
            let needle = format!("\"{expected}\"");
            assert!(
                json.contains(&needle),
                "missing kebab-case kind `{expected}`: {json}"
            );
        }
    }

    #[test]
    fn event_stream_kinds_round_trip_json_and_cbor() {
        // FC-0029 §23/§24 kinds — a distinct case from the ALL_KINDS
        // loop so a shape regression on any of the three additive
        // variants fails a purpose-built test.
        for kind in [
            EventKind::RequirementAdded,
            EventKind::ChallengeCreated,
            EventKind::ResponseReceived,
        ] {
            let e = sample_event(kind, 11);
            let json = encode_event(&e, SinkFormat::Json).unwrap();
            let via_json = decode_event(&json, SinkFormat::Json).unwrap();
            assert_eq!(via_json, e, "json roundtrip failed for {kind:?}");
            let cbor = encode_event(&e, SinkFormat::Cbor).unwrap();
            let via_cbor = decode_event(&cbor, SinkFormat::Cbor).unwrap();
            assert_eq!(via_cbor, e, "cbor roundtrip failed for {kind:?}");
        }
    }

    #[test]
    fn json_lines_carries_newline() {
        let e = sample_event(EventKind::Materialised, 1);
        let bytes = encode_event(&e, SinkFormat::JsonLines).expect("encode");
        assert_eq!(*bytes.last().expect("non-empty"), b'\n');
        // Trim the newline; the inner document must still parse.
        let decoded: AuditEvent = serde_json::from_slice(&bytes[..bytes.len() - 1]).expect("parse");
        assert_eq!(decoded, e);
    }

    #[test]
    fn cross_format_roundtrip_via_json_then_cbor() {
        let original = sample_event(EventKind::Revoked, 99);
        let json = encode_event(&original, SinkFormat::Json).unwrap();
        let via_json = decode_event(&json, SinkFormat::Json).unwrap();
        let cbor = encode_event(&via_json, SinkFormat::Cbor).unwrap();
        let via_cbor = decode_event(&cbor, SinkFormat::Cbor).unwrap();
        assert_eq!(via_cbor, original);
    }

    #[test]
    fn delegated_grant_summary_roundtrip() {
        let mut ancestry = [0u8; COOKIE_ID_LEN];
        ancestry.fill(0xab);
        let mut e = sample_event(EventKind::Materialised, 3);
        if let Some(grant) = &mut e.grant {
            grant.delegation_chain = Some(ancestry);
        }
        let json = encode_event(&e, SinkFormat::Json).unwrap();
        let via_json = decode_event(&json, SinkFormat::Json).unwrap();
        assert_eq!(via_json, e);
        let cbor = encode_event(&e, SinkFormat::Cbor).unwrap();
        let via_cbor = decode_event(&cbor, SinkFormat::Cbor).unwrap();
        assert_eq!(via_cbor, e);
    }

    #[test]
    fn default_diagnostics_are_clean() {
        // Sinks that cannot fail (or that haven't observed a failure
        // yet) start with zero drops and no last error.
        let mem = MemorySink::new();
        assert_eq!(mem.dropped(), 0);
        assert!(mem.last_error().is_none());
        mem.reset_diagnostics(); // no-op is legal

        let out = StdoutSink::default();
        assert_eq!(out.dropped(), 0);
        assert!(out.last_error().is_none());

        // Emit into the memory sink — diagnostics still clean.
        mem.emit(&sample_event(EventKind::Materialised, 0));
        assert_eq!(mem.dropped(), 0);
        assert!(mem.last_error().is_none());
    }

    #[test]
    fn file_sink_diagnostics_default_clean_then_reset_works() {
        // Build a temp file and confirm a healthy sink surfaces no
        // drops. The write path here can't reliably be forced to fail
        // in-process, so we exercise the reset semantics as the
        // observable contract: after any drops (real or synthetic),
        // reset_diagnostics clears the state.
        let tmp = tempfile::Builder::new()
            .prefix("fc-audit-")
            .suffix(".jsonl")
            .tempfile()
            .expect("tempfile");
        let sink = FileSink::append(tmp.path(), SinkFormat::JsonLines).expect("append");

        assert_eq!(sink.dropped(), 0);
        assert!(sink.last_error().is_none());

        sink.emit(&sample_event(EventKind::Materialised, 0));
        sink.flush();
        assert_eq!(sink.dropped(), 0);
        assert!(sink.last_error().is_none());

        // Synthetically prime the stats via the private helper is not
        // possible from outside the module; instead, verify reset
        // on an already-clean sink is a well-defined no-op.
        sink.reset_diagnostics();
        assert_eq!(sink.dropped(), 0);
        assert!(sink.last_error().is_none());
    }

    #[test]
    fn stdout_sink_dropped_is_default_impl_result() {
        // Regression check: the trait's default impl returns 0. We
        // exercise it via a dyn AuditSink to confirm the trait method
        // is actually reachable through dynamic dispatch (audit sinks
        // are used behind Arc<dyn AuditSink> in practice).
        let sink: Box<dyn AuditSink> = Box::new(MemorySink::new());
        assert_eq!(sink.dropped(), 0);
        assert!(sink.last_error().is_none());
    }

    #[test]
    fn memory_sink_captures_and_preserves_order() {
        let sink = MemorySink::new();
        for i in 0..16 {
            sink.emit(&sample_event(EventKind::Materialised, i));
        }
        let events = sink.snapshot();
        assert_eq!(events.len(), 16);
        for (i, e) in events.iter().enumerate() {
            assert_eq!(e.details, format!("seq={i}"));
        }
        // drain clears
        let drained = sink.drain();
        assert_eq!(drained.len(), 16);
        assert!(sink.is_empty());
    }

    #[test]
    fn memory_sink_multithreaded_captures_every_event() {
        const THREADS: usize = 8;
        const PER_THREAD: usize = 500;
        let sink = Arc::new(MemorySink::new());
        let mut handles = Vec::new();
        for t in 0..THREADS {
            let sink = Arc::clone(&sink);
            handles.push(thread::spawn(move || {
                for i in 0..PER_THREAD {
                    let seq = (t * PER_THREAD + i) as u32;
                    sink.emit(&sample_event(EventKind::Denied, seq));
                }
            }));
        }
        for h in handles {
            h.join().expect("thread joined");
        }
        let events = sink.snapshot();
        assert_eq!(events.len(), THREADS * PER_THREAD);

        // Every (thread, i) pair must appear exactly once. We recover
        // the seq from cookie_id[0..4].
        let mut seen = vec![false; THREADS * PER_THREAD];
        for e in &events {
            let seq = u32::from_be_bytes(e.cookie_id[0..4].try_into().unwrap()) as usize;
            assert!(!seen[seq], "duplicate seq: {seq}");
            seen[seq] = true;
        }
        assert!(seen.into_iter().all(|b| b));
    }

    #[test]
    fn file_sink_json_lines_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        let sink = FileSink::append(&path, SinkFormat::JsonLines).expect("open");
        let events: Vec<AuditEvent> = (0..8)
            .map(|i| sample_event(EventKind::Materialised, i))
            .collect();
        for e in &events {
            sink.emit(e);
        }
        sink.flush();
        drop(sink);

        let file = File::open(&path).unwrap();
        let reader = BufReader::new(file);
        let parsed: Vec<AuditEvent> = reader
            .lines()
            .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
            .collect();
        assert_eq!(parsed, events);
    }

    #[test]
    fn file_sink_cbor_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.cbor.log");
        let sink = FileSink::append(&path, SinkFormat::Cbor).expect("open");
        let events: Vec<AuditEvent> = (0..4)
            .map(|i| sample_event(EventKind::Rejected, i))
            .collect();
        for e in &events {
            sink.emit(e);
        }
        sink.flush();
        drop(sink);

        // The FileSink writes each CBOR item followed by '\n'. Read
        // the whole file and walk it as a CBOR stream, ignoring the
        // newline padding between items.
        let bytes = std::fs::read(&path).unwrap();
        let mut cursor = std::io::Cursor::new(&bytes);
        let mut parsed = Vec::new();
        loop {
            // Peek: are we out of items?
            let pos = cursor.position() as usize;
            if pos >= bytes.len() {
                break;
            }
            if bytes[pos] == b'\n' {
                cursor.set_position((pos + 1) as u64);
                continue;
            }
            let e: AuditEvent = ciborium::de::from_reader(&mut cursor).unwrap();
            parsed.push(e);
        }
        assert_eq!(parsed, events);
    }

    #[test]
    fn file_sink_appends_across_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");

        {
            let sink = FileSink::append(&path, SinkFormat::JsonLines).unwrap();
            sink.emit(&sample_event(EventKind::Materialised, 0));
            sink.flush();
        }
        {
            let sink = FileSink::append(&path, SinkFormat::JsonLines).unwrap();
            sink.emit(&sample_event(EventKind::Materialised, 1));
            sink.flush();
        }

        let file = File::open(&path).unwrap();
        let lines: Vec<String> = BufReader::new(file).lines().map(|l| l.unwrap()).collect();
        assert_eq!(lines.len(), 2, "sink should append, not truncate");
    }

    #[test]
    fn stdout_sink_does_not_panic() {
        // We can't easily capture stdout inside a unit test without
        // extra machinery. The contract is simply "emit does not
        // panic", so exercise every format and let the process
        // observe stdout normally.
        let sink = StdoutSink::new(SinkFormat::JsonLines);
        sink.emit(&sample_event(EventKind::Materialised, 0));
        sink.flush();

        let sink = StdoutSink::new(SinkFormat::Json);
        sink.emit(&sample_event(EventKind::Denied, 1));
        sink.flush();

        let sink = StdoutSink::new(SinkFormat::Cbor);
        sink.emit(&sample_event(EventKind::Revoked, 2));
        sink.flush();
    }

    #[test]
    fn trait_object_is_object_safe() {
        // Compile-time smoke test: AuditSink must be usable as a
        // trait object because runtimes plug in sinks at runtime.
        fn takes_dyn(_sink: &dyn AuditSink) {}
        let mem = MemorySink::new();
        takes_dyn(&mem);
        let stdout = StdoutSink::default();
        takes_dyn(&stdout);
    }

    #[test]
    fn hex_encode_decode_roundtrip() {
        let mut bytes = [0u8; COOKIE_ID_LEN];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(37);
        }
        let s = byte_array_32::hex_encode(&bytes);
        assert_eq!(s.len(), 64);
        let back = byte_array_32::hex_decode(&s).expect("decode");
        assert_eq!(back, bytes);
        // Uppercase acceptance
        let upper = s.to_uppercase();
        assert_eq!(byte_array_32::hex_decode(&upper).unwrap(), bytes);
        // Bad hex is rejected
        let mut bad = s.clone();
        bad.replace_range(0..1, "z");
        assert!(byte_array_32::hex_decode(&bad).is_err());
        // Wrong length is rejected
        assert!(byte_array_32::hex_decode("abcd").is_err());
    }

    #[test]
    fn deserialize_cookie_id_from_seq_of_numbers() {
        // Some encoders (e.g., serde_json without our helper) would
        // emit `[u8; 32]` as a JSON array. Ensure we still accept
        // that form on the deserialize side so hand-authored fixtures
        // remain readable.
        let seq_json = "[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32]";
        let wrapper: serde_json::Value = serde_json::from_str(&format!(
            r#"{{"kind":"materialised","at":0,"cookie_id":{seq_json},"instance":"x","interface":{{"namespace":"a","package":"b","interface":"c","version":"0.1"}},"grant":null,"details":""}}"#
        ))
        .unwrap();
        let e: AuditEvent = serde_json::from_value(wrapper).unwrap();
        let expected: [u8; 32] = (1..=32).collect::<Vec<u8>>().try_into().unwrap();
        assert_eq!(e.cookie_id, expected);
    }
}
