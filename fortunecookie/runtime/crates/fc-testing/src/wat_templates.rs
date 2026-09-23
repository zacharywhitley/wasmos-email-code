//! Canonical-ABI-aware WAT scaffolding for FC-0005 Phase 6 role guests.
//!
//! Downstream test authors and example authors used to hand-roll the
//! same core-module WAT + `wit-component` embed / encode pipeline for
//! every Phase 6 role guest they wanted to build. This module lifts
//! that pattern into a single set of helpers keyed off Rust-native
//! value types ([`fc_context::AttributeValue`], [`Explanation`], and
//! this module's [`DelegationResult`]) so callers only ever hand in
//! the payload they want the guest to return.
//!
//! # What lives here
//!
//! * [`PHASE6_WIT`] — a self-contained WIT text declaring the FC-0004
//!   vocabulary plus narrow single-role worlds (`verify-guest`,
//!   `produce-guest`, `explain-guest`, `delegate-guest`, `no-role-guest`).
//!   Every Phase 6 helper wraps its emitted core module under one of
//!   these worlds. Keeping the WIT in-crate matches the choice already
//!   made for [`crate::VERIFIER_WIT`]: fc-testing must not depend on
//!   `fc-runtime-wasmtime-v48` (that would create a dev-dep cycle at test
//!   time) and must stay wasmtime-free.
//! * [`MemLayout`] — an internal allocator that materialises canonical
//!   ABI bytes into a linear-memory image. Every field, string, list,
//!   variant, and option is written into the same
//!   [`Vec<u8>`](std::vec::Vec) starting at offset [`RETURN_AREA_BASE`],
//!   and the emitted WAT installs the whole image via a single `data`
//!   directive.
//! * [`DelegationResult`] and its constituent value types
//!   ([`GuestPrincipal`], [`GuestConstraint`], [`GuestScopeHint`],
//!   [`GuestConfigOverride`]) — Rust-native mirrors of the WIT
//!   `delegation-result` record. Owned by fc-testing so `delegate_ok`
//!   has a stable public input type without pulling
//!   `fc-runtime-wasmtime-v48` into the dependency graph.
//!
//! # ABI conventions
//!
//! Every helper emits a core module whose Phase 6 export writes its
//! return area into a data section at offset [`RETURN_AREA_BASE`] and
//! returns that pointer. The return type dictates the layout:
//!
//! | Role     | Return type                                 | Align  |
//! | -------- | ------------------------------------------- | ------ |
//! | produce  | `result<list<attribute>, explanation>`      | 4      |
//! | explain  | `result<explanation, explanation>`          | 4      |
//! | delegate | `result<delegation-result, explanation>`    | 8      |
//!
//! [`RETURN_AREA_BASE`] is `64` (a multiple of `8`, so any of the three
//! layouts fits without re-aligning); [`MemLayout::alloc`] rounds
//! subsequent allocations up to the requested alignment.
//!
//! The layout matches wit-bindgen's byte-for-byte encoding — the same
//! encoding the runtime's Phase 6 lift path (`attribute_from_wit`,
//! `explanation_from_wit`, `DelegationResult`) reads back — so the
//! bytes produced here are indistinguishable from what a wit-bindgen
//! guest would emit.

use fc_context::{AttributeValue, Explanation, ExplanationDetail, Severity};

/// Byte offset where every Phase 6 helper installs the return area for
/// its role's export. `64` is aligned to `8`, which is the widest
/// alignment any Phase 6 return type demands (`delegation-result`
/// contains `option<s64>`).
pub(crate) const RETURN_AREA_BASE: usize = 64;

/// Self-contained WIT declaring the FC-0004 vocabulary plus narrow
/// single-role worlds so each Phase 6 guest opts into exactly one
/// export (or none). Mirrors the shape `runtime/crates/fc-runtime-wasmtime-v48/tests/phase6_exports.rs`
/// hand-rolled inline; consolidating it here removes the boilerplate
/// from every downstream fixture author who wants to build a Phase 6
/// guest.
pub(crate) const PHASE6_WIT: &str = r#"
package fortunecookie:core@0.1.0;

interface types {
    type name = string;
    type attribute-key = string;
    type component-id = list<u8>;
    type posix-time = s64;

    variant attribute-value {
        boolean(bool),
        integer(s64),
        %string(string),
        bytes(list<u8>),
        list-string(list<string>),
    }
    record attribute { key: attribute-key, value: attribute-value }
    record attributes { entries: list<attribute> }
    variant decision {
        allow,
        deny(deny-reason),
        abstain,
        challenge(challenge-request),
    }
    record deny-reason { code: string, message: string }
    record challenge-request {
        code: string,
        message: string,
        params: list<attribute>,
    }
    enum severity { info, warning, error }
    record explanation-detail {
        component: string,
        severity:  severity,
        message:   string,
    }
    record explanation {
        summary: string,
        details: list<explanation-detail>,
    }
}

interface context {
    use types.{name, attribute-key, attribute-value, attributes, posix-time, component-id, severity};
    resource ctx {
        self-name: func() -> name;
        cookie-id: func() -> component-id;
        now: func() -> posix-time;
        get: func(key: attribute-key) -> option<attribute-value>;
        all: func() -> attributes;
        config: func(key: string) -> option<attribute-value>;
        log: func(severity: severity, message: string);
    }
}

interface verify {
    use types.{decision};
    use context.{ctx};
    verify: func(c: borrow<ctx>) -> decision;
}

interface produce {
    use types.{attribute, explanation};
    use context.{ctx};
    produce: func(c: borrow<ctx>) -> result<list<attribute>, explanation>;
}

interface explain {
    use types.{explanation};
    use context.{ctx};
    explain: func(c: borrow<ctx>) -> result<explanation, explanation>;
}

interface delegate {
    use types.{explanation, component-id, attribute-value, posix-time};
    use context.{ctx};
    record delegation-result {
        permitted-signers: list<principal>,
        permitted-constraint-additions: list<constraint>,
        permitted-depth: u32,
        permitted-scope-hints: list<scope-hint>,
        additional-components: list<component-id>,
        config-overrides: list<config-override>,
        expires-at: option<posix-time>,
    }
    record config-override {
        component: string,
        key:       string,
        value:     attribute-value,
    }
    variant principal {
        did-web(string),
        did-key(string),
        spiffe(string),
        opaque(string),
    }
    variant constraint {
        string-value(tuple<string, string>),
        bytes-value(tuple<string, list<u8>>),
        integer-value(tuple<string, s64>),
        boolean-value(tuple<string, bool>),
        list-string-value(tuple<string, list<string>>),
    }
    enum scope-hint { in-graph, same-host, cross-host, offline }
    delegate: func(c: borrow<ctx>) -> result<delegation-result, explanation>;
}

world verify-guest {
    import types;
    import context;
    export verify;
}

world produce-guest {
    import types;
    import context;
    export produce;
}

world explain-guest {
    import types;
    import context;
    export explain;
}

world delegate-guest {
    import types;
    import context;
    export delegate;
}

world no-role-guest {
    import types;
    import context;
}

/// The wave-11 widened FC-0009 `authorize` role. `authorize` now takes
/// `borrow<ctx>` (matching every other role export), and
/// `requested-grant` grew a leading `component-id` field naming which
/// component instance in the executing manifest the grant applies to.
///
/// The world imports a sibling `authorize-ctx` interface that declares
/// the ctx resource structurally so the exported `authorizer` interface
/// can take `borrow<ctx>` without either (a) importing the world's
/// exported interface directly — which wit-component rejects at
/// guest-embed time — or (b) closing a `fortunecookie:core →
/// fortunecookie:authorization → fortunecookie:core` cycle. This mirrors
/// the pattern `runtime/crates/fc-runtime-wasmtime-v48/tests/phase6_exports.rs`
/// uses for its own inline authorize-guest world.
world authorize-guest {
    import types;
    import context;
    import fortunecookie:authorization/authorize-ctx@0.1.0;
    export fortunecookie:authorization/authorizer@0.1.0;
}

package fortunecookie:authorization@0.1.0 {
    /// Sibling interface that redeclares the FC-0004 ctx resource
    /// structurally so the exported `authorizer` interface can take
    /// `borrow<ctx>` without pulling `use fortunecookie:core/context.{ctx}`
    /// (which would close the fortunecookie:core → fortunecookie:authorization
    /// package cycle wit-parser rejects). The resource shape mirrors
    /// the FC-0004 ctx; the runtime linker aliases the same host-side
    /// [`Ctx`] under this instance path.
    interface authorize-ctx {
        type name = string;
        type attribute-key = string;
        type component-id = list<u8>;
        type posix-time = s64;
        variant attribute-value {
            boolean(bool),
            integer(s64),
            %string(string),
            bytes(list<u8>),
            list-string(list<string>),
        }
        record attribute { key: attribute-key, value: attribute-value }
        record attributes { entries: list<attribute> }
        enum severity { info, warning, error }
        resource ctx {
            self-name: func() -> name;
            cookie-id: func() -> component-id;
            now: func() -> posix-time;
            get: func(key: attribute-key) -> option<attribute-value>;
            all: func() -> attributes;
            config: func(key: string) -> option<attribute-value>;
            log: func(severity: severity, message: string);
        }
    }

    interface authorizer {
        // Structurally-identical inlined copies of the FC-0004 vocabulary
        // — matches the ABI shape of `fortunecookie:core/types.explanation`
        // and `fortunecookie:core/types.posix-time` without introducing
        // a dependency cycle between this WIT's `fortunecookie:core`
        // package (which world-exports `authorizer`) and the
        // `fortunecookie:authorization` package (which the export
        // resolves against).
        use authorize-ctx.{ctx, component-id};
        type posix-time = s64;
        enum severity { info, warning, error }
        record explanation-detail {
            component: string,
            severity:  severity,
            message:   string,
        }
        record explanation {
            summary: string,
            details: list<explanation-detail>,
        }
        record interface-id {
            namespace: string,
            %package:   string,
            %interface: string,
            version:   string,
        }
        variant constraint {
            string-value(tuple<string, string>),
            bytes-value(tuple<string, list<u8>>),
            integer-value(tuple<string, s64>),
            boolean-value(tuple<string, bool>),
            list-string-value(tuple<string, list<string>>),
        }
        /// Wave-11 widened shape: `component-id` leads, naming the
        /// component the grant applies to; every prior field shifts
        /// forward by the 8-byte `list<u8>` header.
        record requested-grant {
            component-id: component-id,
            %interface:  interface-id,
            %resource:   option<string>,
            operations:  list<string>,
            constraints: list<constraint>,
            expires-at:  option<posix-time>,
        }
        variant authorize-result {
            ok(list<requested-grant>),
            deny(explanation),
        }
        /// Wave-11 widened signature — `borrow<ctx>` matches every
        /// other role export.
        authorize: func(c: borrow<ctx>) -> authorize-result;
    }
}
"#;

// ─── Delegation-result mirror types ─────────────────────────────────────

/// A logical issuer identity — mirror of the `principal` variant in
/// [`PHASE6_WIT`]'s `delegate` interface. Owned by fc-testing so
/// [`DelegationResult`] does not have to reach into the runtime crate
/// for its input type.
///
/// Case names match the WIT one-for-one; wire encoding is settled by
/// [`Phase6GuestBuilder::delegate_ok`], not by this enum's derives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestPrincipal {
    /// `did:web:<host>` identifier.
    DidWeb(String),
    /// `did:key:<multibase>` identifier.
    DidKey(String),
    /// `spiffe://<trust-domain>/<workload>` identifier.
    Spiffe(String),
    /// Runtime-specific opaque identifier.
    Opaque(String),
}

/// A typed constraint payload — mirror of the `constraint` variant in
/// [`PHASE6_WIT`]'s `delegate` interface. Every case is a
/// `(key, value)` tuple whose value dimension matches the case name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestConstraint {
    /// String-valued constraint: `(key, value)`.
    StringValue(String, String),
    /// Bytes-valued constraint: `(key, value)`.
    BytesValue(String, Vec<u8>),
    /// Integer-valued constraint: `(key, value)`.
    IntegerValue(String, i64),
    /// Boolean-valued constraint: `(key, value)`.
    BooleanValue(String, bool),
    /// List-of-string-valued constraint: `(key, value)`.
    ListStringValue(String, Vec<String>),
}

/// Attenuation strategies a parent authorises for a child — mirror of
/// the `scope-hint` enum in [`PHASE6_WIT`]'s `delegate` interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestScopeHint {
    /// Sub-tool executes within the same execution graph as the caller.
    InGraph,
    /// Sibling cell on the same host.
    SameHost,
    /// Sibling cell on a different host.
    CrossHost,
    /// Cookie will be stored, transported, or used out-of-band.
    Offline,
}

/// A single `(component, key, value)` config override that a delegate
/// component authorises for the child cookie's per-component config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestConfigOverride {
    /// Declared component name to override (matches
    /// `component-decl.name`).
    pub component: String,
    /// Config key to override.
    pub key: String,
    /// Config value to write.
    pub value: AttributeValue,
}

// ─── Authorize-result mirror types ──────────────────────────────────────

/// Canonical WIT identity of an interface — mirror of the `interface-id`
/// record in [`PHASE6_WIT`]'s `authorizer` interface (`namespace`,
/// `package`, `interface`, `version`).
///
/// The four fields concatenate into the canonical
/// `namespace:package/interface@version` form (see
/// [`fc_broker::InterfaceId::canonical`]). Owned by fc-testing so the
/// authorize-fixture surface does not depend on `fc-broker`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InterfaceIdSpec {
    /// e.g. `"wasi"`.
    pub namespace: String,
    /// e.g. `"filesystem"`.
    pub package: String,
    /// e.g. `"types"`.
    pub interface: String,
    /// e.g. `"0.2.6"`.
    pub version: String,
}

impl InterfaceIdSpec {
    /// Construct an [`InterfaceIdSpec`] from four string slices — matches
    /// the [`fc_broker::InterfaceId::new`] ergonomics.
    pub fn new(namespace: &str, package: &str, interface: &str, version: &str) -> Self {
        Self {
            namespace: namespace.to_string(),
            package: package.to_string(),
            interface: interface.to_string(),
            version: version.to_string(),
        }
    }
}

/// FC-0009 wave-11 `requested-grant` record — the payload one entry of
/// an `authorize`-role guest's `ok(list<requested-grant>)` branch.
///
/// Mirror of the WIT `requested-grant` record in [`PHASE6_WIT`]'s
/// `authorizer` interface. Every field maps one-to-one to the WIT
/// counterpart. Owned by fc-testing so `authorize_ok` has a stable
/// public input type without pulling `fc-broker` into the dependency
/// graph.
///
/// The wave-11 widening added [`Self::component_id`] as the first
/// field — an FC-0002 canonical 32-byte component id naming WHICH
/// component instance in the executing manifest the grant applies to.
/// The runtime's `component_id_from_wit(_, "authorize.component-id")`
/// guard rejects any other length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestedGrantSpec {
    /// FC-0002 canonical 32-byte component id naming the component the
    /// grant applies to.
    pub component_id: [u8; 32],
    /// The WIT interface the grant covers.
    pub interface: InterfaceIdSpec,
    /// Optional resource class within the interface.
    pub resource: Option<String>,
    /// Operations authorised by this grant, e.g. `["read", "stat"]`.
    pub operations: Vec<String>,
    /// Constraints narrowing the grant.
    pub constraints: Vec<GuestConstraint>,
    /// Optional POSIX-time expiry.
    pub expires_at: Option<i64>,
}

impl Default for RequestedGrantSpec {
    fn default() -> Self {
        Self {
            component_id: [0u8; 32],
            interface: InterfaceIdSpec::default(),
            resource: None,
            operations: Vec::new(),
            constraints: Vec::new(),
            expires_at: None,
        }
    }
}

/// FC-0009 wave-11 `requested-grant` record — the RAW guard-test variant.
///
/// Structurally identical to [`RequestedGrantSpec`] but with `component`
/// stored as a `Vec<u8>` so callers can hand the layout writer bytes of
/// ANY length — including the wrong-length payloads the runtime's
/// `component_id_from_wit(_, "authorize.component-id")` guard is supposed
/// to reject.
///
/// # For GUARD tests only
///
/// Production authorize guests must emit canonical FC-0002 32-byte
/// component ids and should reach for [`RequestedGrantSpec`] +
/// [`crate::Phase6GuestBuilder::authorize_ok`]. This raw form exists so
/// tests that pin the runtime's length-guard behaviour can build guests
/// whose grants declare a 16-byte, 40-byte, or otherwise-non-canonical
/// component id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestedGrantSpecRaw {
    /// Raw bytes emitted verbatim as the `component-id: list<u8>` field.
    /// Whatever length the caller supplies is what the guest emits — no
    /// runtime clamp, no padding. A production authorize guest should use
    /// [`RequestedGrantSpec::component_id`] instead; this field exists so
    /// tests can trip the runtime's length guard.
    pub component: Vec<u8>,
    /// The WIT interface the grant covers.
    pub interface: InterfaceIdSpec,
    /// Optional resource class within the interface.
    pub resource: Option<String>,
    /// Operations authorised by this grant, e.g. `["read", "stat"]`.
    pub operations: Vec<String>,
    /// Constraints narrowing the grant.
    pub constraints: Vec<GuestConstraint>,
    /// Optional POSIX-time expiry.
    pub expires_at: Option<i64>,
}

impl Default for RequestedGrantSpecRaw {
    fn default() -> Self {
        Self {
            component: Vec::new(),
            interface: InterfaceIdSpec::default(),
            resource: None,
            operations: Vec::new(),
            constraints: Vec::new(),
            expires_at: None,
        }
    }
}

/// FC-0007 v0.2 `delegation-result` record — the payload a
/// `delegate`-role guest returns on the `ok` branch.
///
/// This is a Rust-native mirror of the WIT record in [`PHASE6_WIT`]'s
/// `delegate` interface; every field maps one-to-one. Owning the type
/// in fc-testing avoids a dev-dep cycle to `fc-runtime-wasmtime-v48`.
///
/// # Defaults
///
/// [`Default`] yields an empty result: no permitted signers, no
/// constraint additions, zero depth, no scope hints, no components, no
/// overrides, and no `expires-at` clamp. Per FC-0007 § Delegation
/// timing an empty `permitted-signers` list means the runtime treats
/// the delegation as `parent-not-permitted` — a useful "no-op"
/// baseline for tests exercising the runtime's rejection path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DelegationResult {
    /// Downstream signer identities the parent authorises.
    pub permitted_signers: Vec<GuestPrincipal>,
    /// Extra narrowing constraints the parent authorises.
    pub permitted_constraint_additions: Vec<GuestConstraint>,
    /// Maximum additional delegation depth the parent permits.
    pub permitted_depth: u32,
    /// Attenuation strategies the parent authorises for the child.
    pub permitted_scope_hints: Vec<GuestScopeHint>,
    /// Additional components (content-addressed ids) to include in
    /// the child cookie.
    pub additional_components: Vec<Vec<u8>>,
    /// Additional constraint config overrides for the child cookie.
    pub config_overrides: Vec<GuestConfigOverride>,
    /// Optional stricter `expires` (POSIX seconds) for the child
    /// cookie. `None` leaves the child's `expires` field to the
    /// runtime's default clamp.
    pub expires_at: Option<i64>,
}

// ─── Memory-layout allocator ────────────────────────────────────────────

/// A tiny bump-allocator that materialises canonical-ABI-lowered bytes
/// into a flat `Vec<u8>` for embedding in a WAT `data` section.
///
/// Every allocation is bump-forward — no fragmentation, no free — which
/// matches the way a wit-bindgen guest lays out its return area at the
/// start of a call. Allocations respect alignment via
/// [`MemLayout::alloc`], and typed writes ([`MemLayout::write_u32_at`]
/// / [`MemLayout::write_i64_at`] / [`MemLayout::write_u8_at`]) commit
/// bytes at any absolute offset the caller has already reserved.
///
/// The whole image ships to the guest via
/// [`Self::wat_data_literal`], which hex-escapes every byte so the
/// resulting WAT parses under `wat = "1"` without any post-processing.
pub(crate) struct MemLayout {
    bytes: Vec<u8>,
    /// Next byte offset that has not yet been handed out. Starts at
    /// [`RETURN_AREA_BASE`] so allocations do not collide with data
    /// the guest's cabi_realloc scratchpad might use.
    next: usize,
}

impl MemLayout {
    /// Fresh layout, pre-reserved so the first allocation lands at
    /// [`RETURN_AREA_BASE`].
    pub(crate) fn new() -> Self {
        Self {
            bytes: vec![0u8; RETURN_AREA_BASE],
            next: RETURN_AREA_BASE,
        }
    }

    /// Reserve `size` bytes at an offset aligned up to `align`.
    /// Returns the resulting u32 pointer (the offset).
    pub(crate) fn alloc(&mut self, size: usize, align: usize) -> u32 {
        debug_assert!(align.is_power_of_two(), "align must be a power of two");
        let aligned = (self.next + align - 1) & !(align - 1);
        let end = aligned + size;
        if self.bytes.len() < end {
            self.bytes.resize(end, 0);
        }
        self.next = end;
        aligned as u32
    }

    /// Copy `bytes` into the layout at absolute offset `off`.
    pub(crate) fn write_at(&mut self, off: u32, bytes: &[u8]) {
        let off = off as usize;
        if self.bytes.len() < off + bytes.len() {
            self.bytes.resize(off + bytes.len(), 0);
        }
        self.bytes[off..off + bytes.len()].copy_from_slice(bytes);
    }

    /// Little-endian u32 at absolute offset `off`.
    pub(crate) fn write_u32_at(&mut self, off: u32, v: u32) {
        self.write_at(off, &v.to_le_bytes());
    }

    /// Little-endian i64 at absolute offset `off`.
    pub(crate) fn write_i64_at(&mut self, off: u32, v: i64) {
        self.write_at(off, &v.to_le_bytes());
    }

    /// One byte at absolute offset `off`.
    pub(crate) fn write_u8_at(&mut self, off: u32, v: u8) {
        self.write_at(off, &[v]);
    }

    /// Read a little-endian u32 back from the built image at absolute
    /// offset `off`. Used by the `authorize_ok_uses_cookie_id` fixture
    /// path to discover where the layout writer parked the first
    /// grant's `component-id` payload — the guest WAT then overwrites
    /// exactly that region at runtime with the bytes it read from
    /// `ctx.cookie-id()`.
    pub(crate) fn read_u32_at(&self, off: u32) -> u32 {
        let off = off as usize;
        let mut buf = [0u8; 4];
        buf.copy_from_slice(&self.bytes[off..off + 4]);
        u32::from_le_bytes(buf)
    }

    /// Copy a byte slice into memory, returning `(ptr, len)`. Uses
    /// align 1 — every string / bytes payload lives at byte alignment
    /// in the canonical ABI.
    pub(crate) fn write_str(&mut self, s: &str) -> (u32, u32) {
        self.write_bytes(s.as_bytes())
    }

    /// Copy raw bytes into memory, returning `(ptr, len)`.
    pub(crate) fn write_bytes(&mut self, b: &[u8]) -> (u32, u32) {
        let ptr = self.alloc(b.len(), 1);
        self.write_at(ptr, b);
        (ptr, b.len() as u32)
    }

    /// Escape every byte in the layout as a `\XX` hex literal so the
    /// resulting string can be dropped into a WAT `(data (i32.const 0)
    /// "...")` directive verbatim. Hex-only escaping keeps the encoder
    /// simple and avoids WAT-parser edge cases around printable-ASCII
    /// escape semantics.
    pub(crate) fn wat_data_literal(&self) -> String {
        let mut s = String::with_capacity(self.bytes.len() * 4);
        for &b in &self.bytes {
            s.push_str(&format!("\\{:02x}", b));
        }
        s
    }
}

// ─── Canonical-ABI writers ──────────────────────────────────────────────

/// Layout of the `attribute-value` variant: `disc` at offset 0, payload
/// at offset 8 (align 8; the widest case is `integer(s64)` at align 8).
///
/// Every case writes bytes into `mem` at the payload offset; string /
/// bytes / list-string cases additionally allocate their payload
/// bytes elsewhere in memory and record the resulting `(ptr, len)`
/// pair in the variant slot.
fn write_attribute_value(mem: &mut MemLayout, off: u32, v: &AttributeValue) {
    match v {
        AttributeValue::Boolean(b) => {
            mem.write_u8_at(off, 0);
            mem.write_u8_at(off + 8, u8::from(*b));
        }
        AttributeValue::Integer(i) => {
            mem.write_u8_at(off, 1);
            mem.write_i64_at(off + 8, *i);
        }
        AttributeValue::String(s) => {
            mem.write_u8_at(off, 2);
            let (ptr, len) = mem.write_str(s);
            mem.write_u32_at(off + 8, ptr);
            mem.write_u32_at(off + 12, len);
        }
        AttributeValue::Bytes(b) => {
            mem.write_u8_at(off, 3);
            let (ptr, len) = mem.write_bytes(b);
            mem.write_u32_at(off + 8, ptr);
            mem.write_u32_at(off + 12, len);
        }
        AttributeValue::ListString(v) => {
            mem.write_u8_at(off, 4);
            // Reserve the string slot array first so its pointer is
            // stable while we then allocate each string's bytes.
            let slots = mem.alloc(v.len() * 8, 4);
            mem.write_u32_at(off + 8, slots);
            mem.write_u32_at(off + 12, v.len() as u32);
            for (i, s) in v.iter().enumerate() {
                let (ptr, len) = mem.write_str(s);
                mem.write_u32_at(slots + (i as u32) * 8, ptr);
                mem.write_u32_at(slots + (i as u32) * 8 + 4, len);
            }
        }
    }
}

/// Write an `attribute` record (24 bytes at align 8) at absolute
/// offset `off`. `key` is stored inline as a string; `value` is
/// written via [`write_attribute_value`].
fn write_attribute(mem: &mut MemLayout, off: u32, key: &str, value: &AttributeValue) {
    let (key_ptr, key_len) = mem.write_str(key);
    mem.write_u32_at(off, key_ptr);
    mem.write_u32_at(off + 4, key_len);
    write_attribute_value(mem, off + 8, value);
}

/// Reserve an attribute-array (align 8, `24 * count` bytes) and return
/// the base pointer. The caller writes the elements in sequence.
fn alloc_attribute_array(mem: &mut MemLayout, count: usize) -> u32 {
    // Attribute record size is 24 bytes (0..8 key, 8..24 value).
    mem.alloc(count * 24, 8)
}

/// Write an `explanation-detail` record (20 bytes at align 4) at
/// absolute offset `off`.
fn write_explanation_detail(mem: &mut MemLayout, off: u32, d: &ExplanationDetail) {
    let (comp_ptr, comp_len) = mem.write_str(&d.component);
    mem.write_u32_at(off, comp_ptr);
    mem.write_u32_at(off + 4, comp_len);
    let sev = match d.severity {
        Severity::Info => 0u8,
        Severity::Warning => 1u8,
        Severity::Error => 2u8,
    };
    mem.write_u8_at(off + 8, sev);
    // 3 bytes padding between severity and the message string.
    let (msg_ptr, msg_len) = mem.write_str(&d.message);
    mem.write_u32_at(off + 12, msg_ptr);
    mem.write_u32_at(off + 16, msg_len);
}

/// Write an `explanation` record (16 bytes at align 4) at absolute
/// offset `off`. The `details` list is allocated separately.
fn write_explanation(mem: &mut MemLayout, off: u32, e: &Explanation) {
    let (summary_ptr, summary_len) = mem.write_str(&e.summary);
    mem.write_u32_at(off, summary_ptr);
    mem.write_u32_at(off + 4, summary_len);
    if e.details.is_empty() {
        mem.write_u32_at(off + 8, 0);
        mem.write_u32_at(off + 12, 0);
    } else {
        // explanation-detail is align 4, size 20.
        let details_arr = mem.alloc(e.details.len() * 20, 4);
        mem.write_u32_at(off + 8, details_arr);
        mem.write_u32_at(off + 12, e.details.len() as u32);
        for (i, d) in e.details.iter().enumerate() {
            write_explanation_detail(mem, details_arr + (i as u32) * 20, d);
        }
    }
}

// ─── delegation-result writers ──────────────────────────────────────────

/// Layout for the `principal` variant: `disc` (1 byte) + 3 bytes
/// padding to align 4 + payload `string(ptr, len)` (8 bytes at
/// align 4) = 12 bytes at align 4.
///
/// The variant's payloads are all strings, which have align 4 and
/// size 8, so the outer variant has align 4 and size
/// `1 + 3 padding + 8 = 12`.
const PRINCIPAL_SIZE: u32 = 12;
const PRINCIPAL_ALIGN: usize = 4;

/// Write one `principal` variant at absolute offset `off`.
fn write_principal(mem: &mut MemLayout, off: u32, p: &GuestPrincipal) {
    let (disc, s) = match p {
        GuestPrincipal::DidWeb(s) => (0u8, s.as_str()),
        GuestPrincipal::DidKey(s) => (1u8, s.as_str()),
        GuestPrincipal::Spiffe(s) => (2u8, s.as_str()),
        GuestPrincipal::Opaque(s) => (3u8, s.as_str()),
    };
    mem.write_u8_at(off, disc);
    let (ptr, len) = mem.write_str(s);
    mem.write_u32_at(off + 4, ptr);
    mem.write_u32_at(off + 8, len);
}

/// Layout for the `constraint` variant. Every case is `tuple<string,
/// T>` where `T`'s alignment / size varies:
///
/// | case              | T           | payload align | payload size |
/// | ----------------- | ----------- | ------------- | ------------ |
/// | string-value      | string      | 4             | 16 (8 + 8)   |
/// | bytes-value       | list<u8>    | 4             | 16 (8 + 8)   |
/// | integer-value     | s64         | 8             | 16 (8 + 8)   |
/// | boolean-value     | bool        | 4             | 12 (8 + 4)   |
/// | list-string-value | list<string>| 4             | 16 (8 + 8)   |
///
/// The widest align is 8 (integer-value), and the widest payload size
/// is 16. So the outer variant has align 8, size `1 + 7 padding + 16
/// = 24`.
const CONSTRAINT_SIZE: u32 = 24;
const CONSTRAINT_ALIGN: usize = 8;

/// Write one `constraint` variant at absolute offset `off`.
fn write_constraint(mem: &mut MemLayout, off: u32, c: &GuestConstraint) {
    // Payload starts 8 bytes after the disc to satisfy align 8.
    let payload = off + 8;
    // For every tuple<string, T> case the first element is the key
    // string (ptr, len) at align 4 = 8 bytes. T follows.
    match c {
        GuestConstraint::StringValue(k, v) => {
            mem.write_u8_at(off, 0);
            let (kp, kl) = mem.write_str(k);
            mem.write_u32_at(payload, kp);
            mem.write_u32_at(payload + 4, kl);
            let (vp, vl) = mem.write_str(v);
            mem.write_u32_at(payload + 8, vp);
            mem.write_u32_at(payload + 12, vl);
        }
        GuestConstraint::BytesValue(k, v) => {
            mem.write_u8_at(off, 1);
            let (kp, kl) = mem.write_str(k);
            mem.write_u32_at(payload, kp);
            mem.write_u32_at(payload + 4, kl);
            let (vp, vl) = mem.write_bytes(v);
            mem.write_u32_at(payload + 8, vp);
            mem.write_u32_at(payload + 12, vl);
        }
        GuestConstraint::IntegerValue(k, v) => {
            mem.write_u8_at(off, 2);
            let (kp, kl) = mem.write_str(k);
            mem.write_u32_at(payload, kp);
            mem.write_u32_at(payload + 4, kl);
            // s64 at align 8 lives at payload + 8.
            mem.write_i64_at(payload + 8, *v);
        }
        GuestConstraint::BooleanValue(k, v) => {
            mem.write_u8_at(off, 3);
            let (kp, kl) = mem.write_str(k);
            mem.write_u32_at(payload, kp);
            mem.write_u32_at(payload + 4, kl);
            mem.write_u8_at(payload + 8, u8::from(*v));
        }
        GuestConstraint::ListStringValue(k, v) => {
            mem.write_u8_at(off, 4);
            let (kp, kl) = mem.write_str(k);
            mem.write_u32_at(payload, kp);
            mem.write_u32_at(payload + 4, kl);
            let slots = mem.alloc(v.len() * 8, 4);
            mem.write_u32_at(payload + 8, slots);
            mem.write_u32_at(payload + 12, v.len() as u32);
            for (i, s) in v.iter().enumerate() {
                let (sp, sl) = mem.write_str(s);
                mem.write_u32_at(slots + (i as u32) * 8, sp);
                mem.write_u32_at(slots + (i as u32) * 8 + 4, sl);
            }
        }
    }
}

/// `scope-hint` is a plain enum with four cases, laid out as a
/// single u8 with align 1.
const SCOPE_HINT_SIZE: u32 = 1;
const SCOPE_HINT_ALIGN: usize = 1;

fn scope_hint_disc(h: GuestScopeHint) -> u8 {
    match h {
        GuestScopeHint::InGraph => 0,
        GuestScopeHint::SameHost => 1,
        GuestScopeHint::CrossHost => 2,
        GuestScopeHint::Offline => 3,
    }
}

/// `component-id` is `list<u8>` = `(ptr, len)` at align 4, size 8.
const COMPONENT_ID_SIZE: u32 = 8;
const COMPONENT_ID_ALIGN: usize = 4;

/// `config-override` record: two strings + one `attribute-value`.
///
/// Layout:
///
/// * `component`: string at align 4, size 8 (offset 0)
/// * `key`: string at align 4, size 8 (offset 8)
/// * `value`: attribute-value at align 8, size 16 (offset 16)
///
/// Total: 32 bytes at align 8.
const CONFIG_OVERRIDE_SIZE: u32 = 32;
const CONFIG_OVERRIDE_ALIGN: usize = 8;

fn write_config_override(mem: &mut MemLayout, off: u32, o: &GuestConfigOverride) {
    let (cp, cl) = mem.write_str(&o.component);
    mem.write_u32_at(off, cp);
    mem.write_u32_at(off + 4, cl);
    let (kp, kl) = mem.write_str(&o.key);
    mem.write_u32_at(off + 8, kp);
    mem.write_u32_at(off + 12, kl);
    write_attribute_value(mem, off + 16, &o.value);
}

/// Write the full `delegation-result` record at absolute offset `off`.
///
/// The record's layout (per canonical ABI — fields laid out in
/// declaration order, each field aligned up to its own alignment):
///
/// | offset | field                              | size |
/// | ------ | ---------------------------------- | ---- |
/// |   0    | `permitted-signers` (ptr, len)     | 8    |
/// |   8    | `permitted-constraint-additions`   | 8    |
/// |  16    | `permitted-depth` (u32)            | 4    |
/// |  20    | `permitted-scope-hints` (ptr, len) | 8    |
/// |  28    | `additional-components` (ptr, len) | 8    |
/// |  36    | `config-overrides` (ptr, len)      | 8    |
/// |  44    | padding to align 8                 | 4    |
/// |  48    | `expires-at` disc                  | 1    |
/// |  49    | padding                            | 7    |
/// |  56    | `expires-at` payload (s64)         | 8    |
///
/// Total: 64 bytes at align 8 (align inherited from the trailing
/// `option<posix-time>` field). Every list field has align 4 (the
/// canonical-ABI `list<T>` header is a pair of u32 pointers), so the
/// three consecutive list slots pack tight — no per-field padding
/// between them; padding only appears at offset 44 to lift the trailing
/// `option<s64>` up to its own align 8.
///
/// This exact set of offsets matches the ground-truth layout the
/// runtime's bindgen lift path expects, cross-checked against
/// `runtime/crates/fc-runtime-wasmtime-v48/tests/phase6_exports.rs`'s
/// `delegate_guest_bad_component_id` fixture (which drops the outer
/// `additional-components` list header at offset `64 + 8 + 28` = `100`
/// — i.e. `RETURN_AREA_BASE + result_payload_offset + 28`).
fn write_delegation_result(mem: &mut MemLayout, off: u32, dr: &DelegationResult) {
    // permitted-signers: list<principal>
    if dr.permitted_signers.is_empty() {
        mem.write_u32_at(off, 0);
        mem.write_u32_at(off + 4, 0);
    } else {
        let arr = mem.alloc(
            dr.permitted_signers.len() * PRINCIPAL_SIZE as usize,
            PRINCIPAL_ALIGN,
        );
        mem.write_u32_at(off, arr);
        mem.write_u32_at(off + 4, dr.permitted_signers.len() as u32);
        for (i, p) in dr.permitted_signers.iter().enumerate() {
            write_principal(mem, arr + (i as u32) * PRINCIPAL_SIZE, p);
        }
    }

    // permitted-constraint-additions: list<constraint>
    if dr.permitted_constraint_additions.is_empty() {
        mem.write_u32_at(off + 8, 0);
        mem.write_u32_at(off + 12, 0);
    } else {
        let arr = mem.alloc(
            dr.permitted_constraint_additions.len() * CONSTRAINT_SIZE as usize,
            CONSTRAINT_ALIGN,
        );
        mem.write_u32_at(off + 8, arr);
        mem.write_u32_at(off + 12, dr.permitted_constraint_additions.len() as u32);
        for (i, c) in dr.permitted_constraint_additions.iter().enumerate() {
            write_constraint(mem, arr + (i as u32) * CONSTRAINT_SIZE, c);
        }
    }

    // permitted-depth: u32
    mem.write_u32_at(off + 16, dr.permitted_depth);

    // permitted-scope-hints: list<scope-hint> — list<T> is align 4, so
    // no padding follows the preceding u32 (also align 4).
    if dr.permitted_scope_hints.is_empty() {
        mem.write_u32_at(off + 20, 0);
        mem.write_u32_at(off + 24, 0);
    } else {
        let arr = mem.alloc(
            dr.permitted_scope_hints.len() * SCOPE_HINT_SIZE as usize,
            SCOPE_HINT_ALIGN,
        );
        mem.write_u32_at(off + 20, arr);
        mem.write_u32_at(off + 24, dr.permitted_scope_hints.len() as u32);
        for (i, h) in dr.permitted_scope_hints.iter().enumerate() {
            mem.write_u8_at(arr + (i as u32) * SCOPE_HINT_SIZE, scope_hint_disc(*h));
        }
    }

    // additional-components: list<list<u8>>
    if dr.additional_components.is_empty() {
        mem.write_u32_at(off + 28, 0);
        mem.write_u32_at(off + 32, 0);
    } else {
        let arr = mem.alloc(
            dr.additional_components.len() * COMPONENT_ID_SIZE as usize,
            COMPONENT_ID_ALIGN,
        );
        mem.write_u32_at(off + 28, arr);
        mem.write_u32_at(off + 32, dr.additional_components.len() as u32);
        for (i, id) in dr.additional_components.iter().enumerate() {
            let (ptr, len) = mem.write_bytes(id);
            mem.write_u32_at(arr + (i as u32) * COMPONENT_ID_SIZE, ptr);
            mem.write_u32_at(arr + (i as u32) * COMPONENT_ID_SIZE + 4, len);
        }
    }

    // config-overrides: list<config-override>
    if dr.config_overrides.is_empty() {
        mem.write_u32_at(off + 36, 0);
        mem.write_u32_at(off + 40, 0);
    } else {
        let arr = mem.alloc(
            dr.config_overrides.len() * CONFIG_OVERRIDE_SIZE as usize,
            CONFIG_OVERRIDE_ALIGN,
        );
        mem.write_u32_at(off + 36, arr);
        mem.write_u32_at(off + 40, dr.config_overrides.len() as u32);
        for (i, o) in dr.config_overrides.iter().enumerate() {
            write_config_override(mem, arr + (i as u32) * CONFIG_OVERRIDE_SIZE, o);
        }
    }

    // padding at offset 44..48 stays zero (aligns expires-at up to 8).

    // expires-at: option<s64> — align 8, size 16.
    match dr.expires_at {
        None => {
            mem.write_u8_at(off + 48, 0);
            // padding at 49..56 stays zero; payload at 56..64 stays zero.
        }
        Some(t) => {
            mem.write_u8_at(off + 48, 1);
            mem.write_i64_at(off + 56, t);
        }
    }
}

// ─── Return-area builders (one per role, ok/err branch) ─────────────────

/// Lay out the return area for `produce`'s `ok(list<attribute>)`
/// branch. Returns the resulting memory image ready to be spliced
/// into a WAT `data` directive.
pub(crate) fn produce_ok_layout(attrs: &[(&str, AttributeValue)]) -> MemLayout {
    let mut mem = MemLayout::new();
    // result<list<attribute>, explanation> — align 4, size:
    // disc(1) + pad(3) + payload_max(16 = explanation) = 20 bytes.
    let ret = mem.alloc(20, 4);
    debug_assert_eq!(ret as usize, RETURN_AREA_BASE);
    mem.write_u8_at(ret, 0); // disc = ok
                             // ok payload: list<attribute> at offset ret + 4 (align 4).
    if attrs.is_empty() {
        mem.write_u32_at(ret + 4, 0);
        mem.write_u32_at(ret + 8, 0);
    } else {
        let arr = alloc_attribute_array(&mut mem, attrs.len());
        mem.write_u32_at(ret + 4, arr);
        mem.write_u32_at(ret + 8, attrs.len() as u32);
        for (i, (k, v)) in attrs.iter().enumerate() {
            write_attribute(&mut mem, arr + (i as u32) * 24, k, v);
        }
    }
    mem
}

/// Lay out the return area for the `err(explanation)` branch of any
/// role whose result type is aligned at 4 (`produce` and `explain`).
pub(crate) fn err_layout_align_4(explanation: &Explanation) -> MemLayout {
    let mut mem = MemLayout::new();
    // disc(1) + pad(3) + payload(16) = 20 bytes at align 4.
    let ret = mem.alloc(20, 4);
    mem.write_u8_at(ret, 1); // disc = err
    write_explanation(&mut mem, ret + 4, explanation);
    mem
}

/// Lay out the return area for `explain`'s `ok(explanation)` branch.
pub(crate) fn explain_ok_layout(summary: &str, detail: Option<ExplanationDetail>) -> MemLayout {
    let mut mem = MemLayout::new();
    let ret = mem.alloc(20, 4);
    mem.write_u8_at(ret, 0); // disc = ok
    let e = Explanation {
        summary: summary.to_string(),
        details: detail.into_iter().collect(),
    };
    write_explanation(&mut mem, ret + 4, &e);
    mem
}

/// Lay out the return area for `delegate`'s `ok(delegation-result)`
/// branch. Alignment is 8 because `delegation-result` contains an
/// `option<s64>`.
pub(crate) fn delegate_ok_layout(dr: &DelegationResult) -> MemLayout {
    let mut mem = MemLayout::new();
    // disc(1) + pad(7) + payload(64) = 72 bytes at align 8.
    let ret = mem.alloc(72, 8);
    debug_assert_eq!(ret as usize, RETURN_AREA_BASE);
    mem.write_u8_at(ret, 0); // disc = ok
    write_delegation_result(&mut mem, ret + 8, dr);
    mem
}

/// Lay out the return area for `delegate`'s `err(explanation)` branch.
pub(crate) fn delegate_err_layout(explanation: &Explanation) -> MemLayout {
    let mut mem = MemLayout::new();
    // Result align 8 (because ok payload is align 8), so:
    // disc(1) + pad(7) + payload(64) = 72 bytes.
    let ret = mem.alloc(72, 8);
    mem.write_u8_at(ret, 1); // disc = err
    write_explanation(&mut mem, ret + 8, explanation);
    mem
}

// ─── requested-grant + authorize-result writers ─────────────────────────

/// Write an `interface-id` record (four inlined `string` headers) at
/// absolute offset `off`. The record is 32 bytes at align 4.
fn write_interface_id(mem: &mut MemLayout, off: u32, iface: &InterfaceIdSpec) {
    let (ns_p, ns_l) = mem.write_str(&iface.namespace);
    mem.write_u32_at(off, ns_p);
    mem.write_u32_at(off + 4, ns_l);
    let (pk_p, pk_l) = mem.write_str(&iface.package);
    mem.write_u32_at(off + 8, pk_p);
    mem.write_u32_at(off + 12, pk_l);
    let (if_p, if_l) = mem.write_str(&iface.interface);
    mem.write_u32_at(off + 16, if_p);
    mem.write_u32_at(off + 20, if_l);
    let (v_p, v_l) = mem.write_str(&iface.version);
    mem.write_u32_at(off + 24, v_p);
    mem.write_u32_at(off + 28, v_l);
}

/// Size of the `requested-grant` record, in bytes. Align is 8 because
/// the trailing `expires-at: option<posix-time>` field brings an align-8
/// payload.
///
/// Layout (per FC-0009 wave-11 widened WIT):
///
/// | offset | field                          | size |
/// | ------ | ------------------------------ | ---- |
/// |   0    | `component-id: list<u8>`       | 8    |
/// |   8    | `interface: interface-id`      | 32   |
/// |  40    | `resource: option<string>`     | 12   |
/// |  52    | `operations: list<string>`     | 8    |
/// |  60    | `constraints: list<constraint>`| 8    |
/// |  68    | padding to align 8             | 4    |
/// |  72    | `expires-at: option<s64>`      | 16   |
///
/// Total: 88 bytes at align 8.
const REQUESTED_GRANT_SIZE: u32 = 88;
const REQUESTED_GRANT_ALIGN: usize = 8;

/// Write the full `requested-grant` record at absolute offset `off`.
fn write_requested_grant(mem: &mut MemLayout, off: u32, g: &RequestedGrantSpec) {
    // component-id: list<u8> at offset 0 — every FC-0002 id is exactly
    // 32 bytes so the runtime's `component_id_from_wit(_,
    // "authorize.component-id")` guard passes for any spec produced by
    // this helper. Callers who want to exercise the length-guard path
    // should reach for `WasmFixture::from_wat_and_wit` directly.
    let (cid_ptr, cid_len) = mem.write_bytes(&g.component_id);
    mem.write_u32_at(off, cid_ptr);
    mem.write_u32_at(off + 4, cid_len);

    // interface: interface-id at offset 8, 32 bytes.
    write_interface_id(mem, off + 8, &g.interface);

    // resource: option<string> at offset 40, 12 bytes.
    match &g.resource {
        None => {
            mem.write_u8_at(off + 40, 0);
            // payload zeroed
        }
        Some(s) => {
            mem.write_u8_at(off + 40, 1);
            let (p, l) = mem.write_str(s);
            mem.write_u32_at(off + 44, p);
            mem.write_u32_at(off + 48, l);
        }
    }

    // operations: list<string> at offset 52, 8 bytes.
    if g.operations.is_empty() {
        mem.write_u32_at(off + 52, 0);
        mem.write_u32_at(off + 56, 0);
    } else {
        // Each `string` header is 8 bytes at align 4.
        let slots = mem.alloc(g.operations.len() * 8, 4);
        mem.write_u32_at(off + 52, slots);
        mem.write_u32_at(off + 56, g.operations.len() as u32);
        for (i, op) in g.operations.iter().enumerate() {
            let (p, l) = mem.write_str(op);
            mem.write_u32_at(slots + (i as u32) * 8, p);
            mem.write_u32_at(slots + (i as u32) * 8 + 4, l);
        }
    }

    // constraints: list<constraint> at offset 60, 8 bytes.
    if g.constraints.is_empty() {
        mem.write_u32_at(off + 60, 0);
        mem.write_u32_at(off + 64, 0);
    } else {
        let arr = mem.alloc(
            g.constraints.len() * CONSTRAINT_SIZE as usize,
            CONSTRAINT_ALIGN,
        );
        mem.write_u32_at(off + 60, arr);
        mem.write_u32_at(off + 64, g.constraints.len() as u32);
        for (i, c) in g.constraints.iter().enumerate() {
            write_constraint(mem, arr + (i as u32) * CONSTRAINT_SIZE, c);
        }
    }

    // padding at offset 68..72 stays zero.

    // expires-at: option<s64> at offset 72, 16 bytes at align 8.
    match g.expires_at {
        None => {
            mem.write_u8_at(off + 72, 0);
        }
        Some(t) => {
            mem.write_u8_at(off + 72, 1);
            mem.write_i64_at(off + 80, t);
        }
    }
}

/// Lay out the return area for `authorize`'s `ok(list<requested-grant>)`
/// branch. `grants` is written out contiguously as an array of
/// `requested-grant` records at align 8.
///
/// Result total = disc(1) + pad(3) + payload(16) = 20 bytes at align 4
/// (the payload's `list<requested-grant>` header is 8 bytes at align 4;
/// the `deny(explanation)` sibling is 16 bytes at align 4, which sets
/// the payload max size).
pub(crate) fn authorize_ok_layout(grants: &[RequestedGrantSpec]) -> MemLayout {
    let mut mem = MemLayout::new();
    let ret = mem.alloc(20, 4);
    debug_assert_eq!(ret as usize, RETURN_AREA_BASE);
    mem.write_u8_at(ret, 0); // disc = ok
    if grants.is_empty() {
        mem.write_u32_at(ret + 4, 0);
        mem.write_u32_at(ret + 8, 0);
    } else {
        let arr = mem.alloc(
            grants.len() * REQUESTED_GRANT_SIZE as usize,
            REQUESTED_GRANT_ALIGN,
        );
        mem.write_u32_at(ret + 4, arr);
        mem.write_u32_at(ret + 8, grants.len() as u32);
        for (i, g) in grants.iter().enumerate() {
            write_requested_grant(&mut mem, arr + (i as u32) * REQUESTED_GRANT_SIZE, g);
        }
    }
    mem
}

/// Write the full `requested-grant` record at absolute offset `off` from
/// a [`RequestedGrantSpecRaw`] whose `component` field may be ANY length.
///
/// The layout is byte-identical to [`write_requested_grant`] except that
/// the leading `component-id: list<u8>` header points at a slab of
/// exactly `g.component.len()` raw bytes rather than the canonical 32.
/// A short slab drives the runtime's `component_id_from_wit(_,
/// "authorize.component-id")` guard down the `Err` branch; a long slab
/// does the same on the opposite side of the boundary. Everything past
/// the `component-id` list header (interface, resource, operations,
/// constraints, expires-at) lives at the exact same canonical-ABI
/// offsets [`write_requested_grant`] uses, so a well-formed grant with a
/// misshapen component id still lifts up to the point the guard fires.
fn write_requested_grant_raw(mem: &mut MemLayout, off: u32, g: &RequestedGrantSpecRaw) {
    // component-id: list<u8> at offset 0 — WHATEVER length the caller
    // supplied. The runtime's `component_id_from_wit(_,
    // "authorize.component-id")` guard rejects anything but 32 bytes;
    // this helper is the only path callers have to drive that guard from
    // fc-testing.
    let (cid_ptr, cid_len) = mem.write_bytes(&g.component);
    mem.write_u32_at(off, cid_ptr);
    mem.write_u32_at(off + 4, cid_len);

    // interface: interface-id at offset 8, 32 bytes.
    write_interface_id(mem, off + 8, &g.interface);

    // resource: option<string> at offset 40, 12 bytes.
    match &g.resource {
        None => {
            mem.write_u8_at(off + 40, 0);
        }
        Some(s) => {
            mem.write_u8_at(off + 40, 1);
            let (p, l) = mem.write_str(s);
            mem.write_u32_at(off + 44, p);
            mem.write_u32_at(off + 48, l);
        }
    }

    // operations: list<string> at offset 52, 8 bytes.
    if g.operations.is_empty() {
        mem.write_u32_at(off + 52, 0);
        mem.write_u32_at(off + 56, 0);
    } else {
        let slots = mem.alloc(g.operations.len() * 8, 4);
        mem.write_u32_at(off + 52, slots);
        mem.write_u32_at(off + 56, g.operations.len() as u32);
        for (i, op) in g.operations.iter().enumerate() {
            let (p, l) = mem.write_str(op);
            mem.write_u32_at(slots + (i as u32) * 8, p);
            mem.write_u32_at(slots + (i as u32) * 8 + 4, l);
        }
    }

    // constraints: list<constraint> at offset 60, 8 bytes.
    if g.constraints.is_empty() {
        mem.write_u32_at(off + 60, 0);
        mem.write_u32_at(off + 64, 0);
    } else {
        let arr = mem.alloc(
            g.constraints.len() * CONSTRAINT_SIZE as usize,
            CONSTRAINT_ALIGN,
        );
        mem.write_u32_at(off + 60, arr);
        mem.write_u32_at(off + 64, g.constraints.len() as u32);
        for (i, c) in g.constraints.iter().enumerate() {
            write_constraint(mem, arr + (i as u32) * CONSTRAINT_SIZE, c);
        }
    }

    // padding at offset 68..72 stays zero.

    // expires-at: option<s64> at offset 72, 16 bytes at align 8.
    match g.expires_at {
        None => {
            mem.write_u8_at(off + 72, 0);
        }
        Some(t) => {
            mem.write_u8_at(off + 72, 1);
            mem.write_i64_at(off + 80, t);
        }
    }
}

/// Lay out the return area for `authorize`'s `ok(list<requested-grant>)`
/// branch using [`RequestedGrantSpecRaw`] entries — the RAW guard-test
/// variant of [`authorize_ok_layout`].
///
/// The list header and each grant's non-`component-id` fields land at
/// the exact same canonical-ABI offsets as [`authorize_ok_layout`]; only
/// the leading `component-id: list<u8>` payload length varies with the
/// caller-supplied `component` bytes. This is deliberate: the runtime's
/// bindgen lift path reads the header at the fixed offset, and only the
/// runtime's downstream `component_id_from_wit(_,
/// "authorize.component-id")` guard cares whether the reported length is
/// 32.
pub(crate) fn authorize_ok_layout_raw(grants: &[RequestedGrantSpecRaw]) -> MemLayout {
    let mut mem = MemLayout::new();
    let ret = mem.alloc(20, 4);
    debug_assert_eq!(ret as usize, RETURN_AREA_BASE);
    mem.write_u8_at(ret, 0); // disc = ok
    if grants.is_empty() {
        mem.write_u32_at(ret + 4, 0);
        mem.write_u32_at(ret + 8, 0);
    } else {
        let arr = mem.alloc(
            grants.len() * REQUESTED_GRANT_SIZE as usize,
            REQUESTED_GRANT_ALIGN,
        );
        mem.write_u32_at(ret + 4, arr);
        mem.write_u32_at(ret + 8, grants.len() as u32);
        for (i, g) in grants.iter().enumerate() {
            write_requested_grant_raw(&mut mem, arr + (i as u32) * REQUESTED_GRANT_SIZE, g);
        }
    }
    mem
}

/// Lay out the return area for `authorize`'s `deny(explanation)` branch.
pub(crate) fn authorize_deny_layout(explanation: &Explanation) -> MemLayout {
    let mut mem = MemLayout::new();
    // disc(1) + pad(3) + payload(16) = 20 bytes at align 4.
    let ret = mem.alloc(20, 4);
    mem.write_u8_at(ret, 1); // disc = deny
    write_explanation(&mut mem, ret + 4, explanation);
    mem
}

// ─── Core WAT scaffolds ─────────────────────────────────────────────────

/// Build the core-module WAT for a Phase 6 role guest.
///
/// * `interface_name` — `"produce"` / `"explain"` / `"delegate"`. The
///   emitted export name is
///   `fortunecookie:core/<interface_name>@0.1.0#<interface_name>`.
/// * `layout` — the pre-populated memory image that will be installed
///   via a `data` directive starting at offset `0`. The guest's
///   `<role>` export returns `RETURN_AREA_BASE` (the pointer where
///   `layout`'s return area starts).
pub(crate) fn role_module_wat(interface_name: &str, layout: &MemLayout) -> String {
    let data_literal = layout.wat_data_literal();
    format!(
        r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "{data}")
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 65536)
  (func (export "fortunecookie:core/{iface}@0.1.0#{iface}") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    i32.const {ret})
  (func (export "cabi_post_fortunecookie:core/{iface}@0.1.0#{iface}") (param i32))
)
"#,
        data = data_literal,
        iface = interface_name,
        ret = RETURN_AREA_BASE,
    )
}

/// Build the core-module WAT for a Phase 6 authorize-role guest.
///
/// The wave-11 widened FC-0009 signature:
///
/// * takes `borrow<ctx>` — canonical ABI lowers to `(param i32)` and
///   the guest MUST drop the handle via `[resource-drop]ctx` before
///   returning, matching every other role export.
/// * exports `fortunecookie:authorization/authorizer@0.1.0#authorize`
///   (the exported interface name lives in the authorization package,
///   not `fortunecookie:core`, so this scaffold cannot piggy-back on
///   [`role_module_wat`]).
///
/// The `[resource-drop]ctx` import comes from
/// `fortunecookie:authorization/authorize-ctx@0.1.0` — the sibling
/// interface [`PHASE6_WIT`]'s `authorize-guest` world imports for the
/// same "no reaching into the world's exported interface" reason
/// documented on the world declaration.
pub(crate) fn authorize_module_wat(layout: &MemLayout) -> String {
    let data_literal = layout.wat_data_literal();
    format!(
        r#"
(module
  (import "fortunecookie:authorization/authorize-ctx@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "{data}")
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 65536)
  (func (export "fortunecookie:authorization/authorizer@0.1.0#authorize")
    (param i32) (result i32)
    local.get 0
    call $drop-ctx
    i32.const {ret})
  (func (export "cabi_post_fortunecookie:authorization/authorizer@0.1.0#authorize")
    (param i32))
)
"#,
        data = data_literal,
        ret = RETURN_AREA_BASE,
    )
}

/// Build the core-module WAT for an `authorize` guest that calls
/// `ctx.cookie-id()` and overwrites the emitted grant's `component-id`
/// field with the returned 32 bytes.
///
/// * `layout` — a pre-built [`authorize_ok_layout`] image whose FIRST
///   (and only) grant's `component-id` list header lives at `arr + 0`
///   and points at [`cid_ptr`]. The layout image is installed via a
///   `data` directive; at runtime the guest overwrites the 32 bytes at
///   `cid_ptr` in linear memory with the `ctx.cookie-id()` payload.
/// * `cid_ptr` — the absolute linear-memory offset the caller wants
///   the guest to copy 32 bytes into. Discovered by peeking at the
///   built layout image via [`MemLayout::read_u32_at`] — the pointer
///   the layout writer stashed at the grant's `component-id` list
///   header.
///
/// # ABI layout
///
/// The guest calls `ctx.cookie-id()` with an out-pointer at scratch
/// offset 32 (in the zero-filled prefix below [`RETURN_AREA_BASE`], so
/// the write does not corrupt the layout image). The host writes
/// `(payload_ptr, 32)` at offset 32; the payload bytes themselves land
/// at whatever address the bump `cabi_realloc` handed out. The guest
/// then bulk-copies 32 bytes from `payload_ptr` to `cid_ptr` via
/// `memory.copy`.
pub(crate) fn authorize_module_wat_uses_cookie_id(layout: &MemLayout, cid_ptr: u32) -> String {
    let data_literal = layout.wat_data_literal();
    format!(
        r#"
(module
  (import "fortunecookie:authorization/authorize-ctx@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (import "fortunecookie:authorization/authorize-ctx@0.1.0" "[method]ctx.cookie-id"
    (func $cookie-id (param i32 i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "{data}")
  ;; Bump allocator for `cabi_realloc`. Starts well past the data
  ;; section end so cookie-id's 32-byte payload allocation cannot
  ;; collide with the pre-baked return-area image.
  (global $bump (mut i32) (i32.const 4096))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3    ;; new_size
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "fortunecookie:authorization/authorizer@0.1.0#authorize")
    (param i32) (result i32)
    ;; Ask ctx.cookie-id() to write (payload_ptr, len) at scratch offset
    ;; 32 (well inside the zero-filled prefix below RETURN_AREA_BASE=64,
    ;; so nothing in the pre-baked layout image is clobbered).
    local.get 0
    i32.const 32
    call $cookie-id
    ;; Copy 32 bytes from payload_ptr into the emitted grant's
    ;; component-id area at `cid_ptr`. `payload_ptr` lives in the u32
    ;; the host just wrote at offset 32.
    (memory.copy
      (i32.const {cid_ptr})              ;; dest — grant.component-id area
      (i32.load (i32.const 32))          ;; src  — payload_ptr the host wrote
      (i32.const 32))                    ;; len  — FC-0002 cookie id width
    ;; Drop the borrowed ctx handle per canonical-ABI ownership rules
    ;; for `borrow<T>` params, then return the pre-baked return-area
    ;; pointer.
    local.get 0
    call $drop-ctx
    i32.const {ret})
  (func (export "cabi_post_fortunecookie:authorization/authorizer@0.1.0#authorize")
    (param i32))
)
"#,
        data = data_literal,
        ret = RETURN_AREA_BASE,
        cid_ptr = cid_ptr,
    )
}

/// Discover the absolute linear-memory offset where
/// [`authorize_ok_layout`] parked the first grant's `component-id`
/// payload bytes.
///
/// The layout writer allocates the grant array at `ret + 4`'s
/// destination, and within each grant the leading `component-id`
/// list header points at a separately-allocated 32-byte slab.
/// `authorize_ok_uses_cookie_id`'s guest needs that slab's address
/// so it can overwrite the bytes in place at runtime.
pub(crate) fn first_grant_component_id_ptr(mem: &MemLayout) -> u32 {
    // result-variant discriminant lives at RETURN_AREA_BASE; ok's
    // payload (list<requested-grant> header) starts at
    // RETURN_AREA_BASE + 4 → (arr_ptr, arr_len).
    let arr = mem.read_u32_at(RETURN_AREA_BASE as u32 + 4);
    // First grant's component-id list header is at arr + 0 →
    // (cid_ptr, cid_len).
    mem.read_u32_at(arr)
}

/// Emit a core WAT for a `verify` guest whose export always returns
/// `Decision::Allow`.
///
/// `Decision::Allow` is the zero variant with no payload, so the return
/// area is a single discriminant byte at offset [`RETURN_AREA_BASE`].
pub(crate) fn verify_allow_wat() -> String {
    format!(
        r#"
(module
  (import "fortunecookie:types/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 65536)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    (i32.store8 (i32.const {ret}) (i32.const 0))
    i32.const {ret})
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#,
        ret = RETURN_AREA_BASE,
    )
}

/// Emit a core WAT for a `verify` guest wrapped under the WIDE
/// `verifier` world (`wit/core/world.wit`).
///
/// # Why this is not [`verify_allow_wat`]
///
/// The wide `verifier` world declares four `fortunecookie:core/*` role
/// exports (`verify`, `produce`, `explain`, `delegate`) plus the FC-0009
/// authorize export. wit-component's `validate(true)` pass will reject
/// a core module whose exports don't cover the world's export surface,
/// so a guest targeting the wide world MUST implement all five as core
/// exports even if only `verify` returns anything meaningful.
///
/// The four Phase 6 stubs plus the authorize stub return `i32.const 0`
/// with no valid canonical-ABI payload behind them — the runtime's lift
/// path treats a `Ok(None)` on a role the caller does not invoke, so
/// nothing reads the stub's return area. Only `verify` writes a real
/// `Decision::Allow` discriminant into linear memory at
/// [`RETURN_AREA_BASE`].
///
/// # ctx import path
///
/// The wide world imports the ctx resource from the
/// `fortunecookie:types` sibling package (`wit/types/context.wit`),
/// not from `fortunecookie:core/context`. See the wide-world declaration
/// in `wit/core/world.wit` and the shared-vocabulary factoring note on
/// its docstring. This differs from the crate-local [`PHASE6_WIT`]
/// helpers, which use the fixture-local `fortunecookie:core/context`
/// interface for the same purpose.
pub(crate) fn verify_wide_allow_wat() -> String {
    format!(
        r#"
(module
  (import "fortunecookie:types/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 65536)
  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    (i32.store8 (i32.const {ret}) (i32.const 0))
    i32.const {ret})
  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
  (func (export "fortunecookie:core/produce@0.1.0#produce") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    i32.const 0)
  (func (export "cabi_post_fortunecookie:core/produce@0.1.0#produce") (param i32))
  (func (export "fortunecookie:core/explain@0.1.0#explain") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    i32.const 0)
  (func (export "cabi_post_fortunecookie:core/explain@0.1.0#explain") (param i32))
  (func (export "fortunecookie:core/delegate@0.1.0#delegate") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    i32.const 0)
  (func (export "cabi_post_fortunecookie:core/delegate@0.1.0#delegate") (param i32))
  (func (export "fortunecookie:authorization/authorizer@0.1.0#authorize") (param i32) (result i32)
    local.get 0
    call $drop-ctx
    i32.const 0)
  (func (export "cabi_post_fortunecookie:authorization/authorizer@0.1.0#authorize") (param i32))
)
"#,
        ret = RETURN_AREA_BASE,
    )
}

/// Emit a core WAT for the no-role guest — a component that exports
/// none of the four role exports. `cabi_realloc` stays exported so
/// wit-component's validate step still passes.
pub(crate) fn no_role_wat() -> String {
    r#"
(module
  (memory (export "memory") 1)
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    i32.const 65536)
)
"#
    .to_string()
}
