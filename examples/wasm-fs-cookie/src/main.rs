//! End-to-end demo: **fuse** the FC-0004 verifier ABI with the
//! `fortunecookie:broker-fs/fs` capability import. One WebAssembly
//! component both **exports** the verifier's `verify(borrow<ctx>) ->
//! decision` and **imports** the filesystem broker's `open-primary` +
//! `restricted-directory.read-file`. The guest reads a fixture file at
//! run time and shapes its [`Decision`] based on the file's contents.
//!
//! # Why is this a separate example?
//!
//! The [`fc_runtime_wasmtime::WasmtimeExecutor`] scaffolding only wires
//! the FC-0004 verifier world and the WASI baseline — it does not yet
//! accept a per-`Store` hook for FC-0010 capability-broker composition.
//! Wiring the `fortunecookie:broker-fs/fs` import requires calling
//! [`fc_broker_fs_wasmtime::add_to_linker`] on the same
//! [`wasmtime::component::Linker`] the verifier world is linked into.
//! There is no public helper on `WasmtimeExecutor` that lets a caller
//! reach that `Linker`, so this example drives wasmtime directly.
//!
//! A future revision of `fc-runtime-wasmtime` that accepts a
//! `Fn(&mut Linker<T>)` broker-composition callback would collapse the
//! bulk of this file down to a few lines. Until then this demo is the
//! integration point.
//!
//! # Layout
//!
//! 1. Author a fusion WebAssembly Component inline via WAT +
//!    `wit_component`. The core module imports the `fs` interface and
//!    the ctx-resource drop, and exports `fortunecookie:core/verify`.
//! 2. Build a manifest embedding the component, sign it with a fixed
//!    Ed25519 seed, and verify it with real crypto — the FC-0005
//!    Phases 1-5 pipeline the other examples exercise.
//! 3. Materialise a [`RestrictedDirectory`] over a tempdir and insert
//!    it into a [`FilesystemBrokerHost`].
//! 4. Instantiate the component in a fresh [`Store`], with both the
//!    verifier world and the fs interface linked into the same linker.
//! 5. Call the guest's `verify` export. Because the guest reads
//!    `greeting.txt` and observes the "FC-OK" prefix, it returns
//!    [`Decision::Allow`].
//! 6. Repeat with a broken grant (only `stat`, no `read`). The guest's
//!    `read-file` call now surfaces `fs-error::not-authorised`, and
//!    the guest returns [`Decision::Deny`] with an empty reason.
//! 7. Demonstrate the full mutation flow host-side via
//!    [`RestrictedDirectory`] directly — a single grant with
//!    ops=[read, stat, list, write, create, remove] creates a file,
//!    writes bytes, reads them back, and unlinks it. Then a read-only
//!    sibling grant on the same tempdir is asked to write; the broker
//!    refuses with `FsBrokerError::NotAuthorised(FsOp::Write)` without
//!    touching the filesystem.
//!
//! # Determinism
//!
//! The Ed25519 seed, the manifest timestamps, and the fixture bytes
//! are all fixed. The component bytes and envelope bytes are
//! byte-stable across runs given a fixed `wit-component` + `wat`
//! version pair; the fixture file lives inside a `tempfile::tempdir()`
//! whose path is random but is never signed over, so the transcript
//! only varies in the "tempdir =" line.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use fc_artifact::component_id;
use fc_broker::{
    Constraint, EffectiveGrant, GrantProvenance, InterfaceId, SignerRef,
};
use fc_broker_fs::{
    FsBrokerError, FsOp, RestrictedDirectory, CONSTRAINT_FOLLOW_SYMLINKS, CONSTRAINT_ROOT,
    DESCRIPTOR_RESOURCE, WASI_FILESYSTEM_TYPES,
};
use fc_broker_fs_wasmtime::{
    add_to_linker as add_fs_to_linker, FilesystemBrokerContext, FilesystemBrokerHost,
};
use fc_broker_registry::{Broker, BrokerRegistry, RegistryError};
use fc_context::Decision;
use fc_manifest::{ComponentRole, Principal};
use fc_signer_software::Ed25519Signer;
use fc_testing::ManifestBuilder;
use fc_verify::Verifier as EnvelopeVerifier;

use wasmtime::component::{Component, Linker, Resource, ResourceTable};
use wasmtime::{Engine, Store};

// -------------------------------------------------------------------------
// Constants — fixed so the transcript stays deterministic.
// -------------------------------------------------------------------------

/// Fixed Ed25519 seed. Any 32-byte value is a valid RFC 8032 seed;
/// pinning it here keeps the derived key and the resulting signature
/// bytes byte-stable across runs.
const ED25519_SEED: [u8; 32] = [55u8; 32];

/// Fixed wall-clock time used by every verifier and the broker's
/// per-grant expiry check. Chosen so `issued <= now < expires`.
const NOW: i64 = 1_800_000_000;

/// Manifest `issued` timestamp. `0` is fine — the [`NOW`] above is
/// well above it and the executor pins `ctx.now()` independently.
const ISSUED: i64 = 0;

/// Jan 1 2100 00:00:00 UTC — the far-future expiry used throughout.
const YEAR_2100: i64 = 4_102_444_800;

/// Contents of the "allowed" greeting file, prefixed with the "FC-OK"
/// sentinel the guest branches on.
const GREETING: &[u8] = b"FC-OK: hello from wasm-fs-cookie";

/// Contents of the "wrong" file — same directory but the prefix does
/// not match; a guest that read this file would deny.
const WRONG: &[u8] = b"unrelated";

/// Contents of the file that lives OUTSIDE the granted directory —
/// the broker's path resolution refuses to reach it via `../secret.txt`.
const SECRET: &[u8] = b"must not be readable";

/// The component's declared name in the manifest — matches
/// `ctx.self-name()`.
const COMPONENT_NAME: &str = "fs-verifier";

fn issuer_principal() -> Principal {
    Principal::DidWeb("fusion.example.com".to_string())
}

fn signer_principal() -> Principal {
    Principal::DidWeb("signer.fusion.example.com".to_string())
}

// -------------------------------------------------------------------------
// WIT sources.
//
// Three inline packages assembled at run time into a single
// `wit_parser::Resolve`:
//
//   * `fortunecookie:core@0.1.0`        — types + context + verify
//   * `fortunecookie:broker-fs@0.1.0`   — the fs interface
//   * `fortunecookie:fusion@0.1.0`      — the fusion world referring to
//                                         imports/export from the above
//
// The guest's core module imports two functions from
// `fortunecookie:broker-fs/fs@0.1.0`, one from
// `fortunecookie:core/context@0.1.0` (the `[resource-drop]ctx`), and
// exports `fortunecookie:core/verify@0.1.0#verify`. The metadata block
// `wit_component::embed_component_metadata` writes into the core
// module tells `ComponentEncoder` how to wrap those symbols into a
// well-formed component.
// -------------------------------------------------------------------------

/// The FC-0004 verifier package — mirrors `wit/core/*.wit`, trimmed to
/// what the demo actually references.
const CORE_WIT: &str = r#"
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
"#;

/// The `fortunecookie:broker-fs/fs` package — mirrors
/// `runtime/crates/fc-broker-fs-wasmtime/wit/broker-fs.wit`. The fusion
/// guest here only imports `open-primary` + `read-file`, but the
/// interface declaration must line up with the host's — wasmtime
/// checks fs-error variant cardinality when resolving the import, so
/// missing variants surface as `expected variant of N cases, found M
/// cases` at instantiation time.
const BROKER_FS_WIT: &str = r#"
package fortunecookie:broker-fs@0.1.0;

interface fs {
    record fs-metadata {
        file-size:    u64,
        is-directory: bool,
        is-symlink:   bool,
    }
    variant fs-error {
        not-authorised(string),
        path-escape(string),
        symlink-blocked(string),
        descriptor-limit-reached(u32),
        io(string),
        body-too-large(string),
        directory-not-empty(string),
    }
    resource restricted-directory {
        read-file: func(rel-path: string) -> result<list<u8>, fs-error>;
        stat: func(rel-path: string) -> result<fs-metadata, fs-error>;
        %list: func(rel-path: string) -> result<list<string>, fs-error>;
        write-file: func(rel-path: string, bytes: list<u8>) -> result<u64, fs-error>;
        create-file: func(rel-path: string) -> result<_, fs-error>;
        remove: func(rel-path: string) -> result<_, fs-error>;
    }
    open-primary: func() -> restricted-directory;
}
"#;

/// The fusion world — a verbatim merge of the FC-0004 verifier world
/// and the `broker-fs-guest` world. Referred to by name in
/// [`wrap_fusion_component`] to select the correct target during
/// component encoding.
const FUSION_WIT: &str = r#"
package fortunecookie:fusion@0.1.0;

world fusion {
    import fortunecookie:core/types@0.1.0;
    import fortunecookie:core/context@0.1.0;
    import fortunecookie:broker-fs/fs@0.1.0;
    export fortunecookie:core/verify@0.1.0;
}
"#;

// -------------------------------------------------------------------------
// The fusion guest core WAT.
//
// Memory layout (all offsets in linear-memory bytes):
//
//   offset | size | purpose
//   -------|------|--------------------------------------------------
//        0 |   32 | reserved (Component-Model scratch / padding)
//       32 |   20 | Decision return area (discriminant + payload)
//       64 |   16 | ret_ptr for read-file (result<list<u8>, fs-error>)
//      200 |   12 | static bytes for "greeting.txt" path
//      512 |    - | bump-allocator start (used by cabi_realloc)
//
// The Decision variant lays out as:
//   +0  disc:    u8 (0 = Allow, 1 = Deny, 2 = Abstain, 3 = Challenge)
//   +4  payload: 16 bytes for Deny(deny-reason) — two (ptr, len) pairs
//
// Linear memory is zero-initialised, so the Deny payload's four i32
// slots are already `0`, which the canonical lift reads as
// `DenyReason { code: "", message: "" }`.
//
// The read-file result<list<u8>, fs-error> lays out as:
//   +0  disc:    u8 (0 = Ok, 1 = Err)
//   +4  Ok:      list<u8> = (ptr:i32, len:i32)
//   +4  Err:     fs-error variant disc:u8 at +4, payload at +8
//
// (align 4, size 16 — established by `wasmtime`'s canonical ABI.)
// -------------------------------------------------------------------------

/// WAT for the fusion guest core module.
///
/// The exported `verify` function:
///
///   1. Calls `open-primary` to fetch a restricted-directory handle.
///   2. Calls `read-file(handle, "greeting.txt", 12, ret_ptr=64)`.
///   3. Drops both resource handles (the directory it just opened and
///      the ctx borrow it was passed as an argument).
///   4. Branches on the `result` discriminant at `[64]`:
///        - If Ok, walks the returned bytes and compares the first
///          five to the ASCII sentinel "FC-OK".
///        - If Err — or if the prefix does not match — writes
///          `Decision::Deny` (discriminant `1`) at offset 32 and
///          returns pointer 32. Linear memory being zero-initialised
///          means the deny-reason payload lifts as two empty strings.
///        - If everything matches, writes `Decision::Allow`
///          (discriminant `0`) at offset 32 and returns pointer 32.
const FUSION_MODULE_WAT: &str = r#"
(module
  (import "fortunecookie:core/context@0.1.0" "[resource-drop]ctx"
    (func $drop-ctx (param i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "[resource-drop]restricted-directory"
    (func $drop-dir (param i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "open-primary"
    (func $open-primary (result i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "[method]restricted-directory.read-file"
    (func $read-file (param i32 i32 i32 i32)))

  (memory (export "memory") 1)
  ;; "greeting.txt" — 12 bytes at offset 200
  (data (i32.const 200) "greeting.txt")

  ;; Bump allocator. wit-component's canonical-ABI lowering calls
  ;; cabi_realloc when it needs a landing pad for the list<u8> the
  ;; host lifts out of read-file's return value. Start well past the
  ;; static data segment.
  (global $bump (mut i32) (i32.const 512))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)

  (func (export "fortunecookie:core/verify@0.1.0#verify") (param i32) (result i32)
    (local $handle i32)
    (local $bytes_ptr i32)
    (local $bytes_len i32)

    ;; handle = open-primary()
    call $open-primary
    local.set $handle

    ;; read-file(handle, ptr=200, len=12, ret_ptr=64)
    local.get $handle
    i32.const 200
    i32.const 12
    i32.const 64
    call $read-file

    ;; drop the directory handle we just opened
    local.get $handle
    call $drop-dir

    ;; drop the ctx borrow passed in as param 0
    local.get 0
    call $drop-ctx

    ;; Branch on result discriminant at ret_ptr+0.
    ;; If disc != 0 → Err → Deny path.
    (block $deny
      (br_if $deny (i32.load8_u (i32.const 64)))

      ;; Ok — pull (ptr, len) out of the 8-byte payload at ret_ptr+4.
      i32.const 64
      i32.load offset=4
      local.set $bytes_ptr
      i32.const 64
      i32.load offset=8
      local.set $bytes_len

      ;; Require len >= 5 (we need to read 5 sentinel bytes).
      local.get $bytes_len
      i32.const 5
      i32.lt_s
      br_if $deny

      ;; Compare bytes[0..5] to "FC-OK" == { 70, 67, 45, 79, 75 }.
      local.get $bytes_ptr
      i32.load8_u
      i32.const 70
      i32.ne
      br_if $deny

      local.get $bytes_ptr
      i32.load8_u offset=1
      i32.const 67
      i32.ne
      br_if $deny

      local.get $bytes_ptr
      i32.load8_u offset=2
      i32.const 45
      i32.ne
      br_if $deny

      local.get $bytes_ptr
      i32.load8_u offset=3
      i32.const 79
      i32.ne
      br_if $deny

      local.get $bytes_ptr
      i32.load8_u offset=4
      i32.const 75
      i32.ne
      br_if $deny

      ;; Allow path: Decision::Allow at offset 32.
      (i32.store8 (i32.const 32) (i32.const 0))
      i32.const 32
      return)

    ;; Deny path: Decision::Deny(deny-reason { code="", message="" })
    ;; at offset 32. The 16 bytes of payload at 36..51 stay at their
    ;; zero-initialised values, which lifts as two empty strings.
    (i32.store8 (i32.const 32) (i32.const 1))
    i32.const 32)

  (func (export "cabi_post_fortunecookie:core/verify@0.1.0#verify") (param i32))
)
"#;

/// Wrap the WAT core module into a real Component-Model component
/// targeting the fusion world. Uses `wit_component`'s embed/encode
/// pipeline — the same pipeline `wit-bindgen`-generated guests use.
fn wrap_fusion_component(core_wat: &str) -> Vec<u8> {
    let mut core_bytes = wat::parse_str(core_wat)
        .unwrap_or_else(|e| panic!("core WAT parse failed:\n{core_wat}\n{e}"));

    // Push all three WIT packages into a single `Resolve`. Order
    // matters: dependencies (core, broker-fs) must be pushed before
    // dependents (fusion) so `select_world` can resolve the fusion
    // world's cross-package references.
    let mut resolve = wit_parser::Resolve::default();
    resolve
        .push_str("core.wit", CORE_WIT)
        .expect("push core wit");
    resolve
        .push_str("broker-fs.wit", BROKER_FS_WIT)
        .expect("push broker-fs wit");
    let fusion_pkg = resolve
        .push_str("fusion.wit", FUSION_WIT)
        .expect("push fusion wit");

    let world = resolve
        .select_world(&[fusion_pkg], Some("fusion"))
        .expect("select fusion world");

    wit_component::embed_component_metadata(
        &mut core_bytes,
        &resolve,
        world,
        wit_component::StringEncoding::UTF8,
    )
    .expect("embed metadata");

    let mut encoder = wit_component::ComponentEncoder::default()
        .validate(true)
        .module(&core_bytes)
        .expect("encoder module");
    encoder.encode().expect("encode component")
}

// -------------------------------------------------------------------------
// Host bindings.
//
// The fusion guest imports two worlds' worth of interfaces:
//
//   * `fortunecookie:core/{types, context}` — the FC-0004 verifier
//     imports. We regenerate bindings for these here rather than
//     reaching into `fc-runtime-wasmtime`'s private `generated` module.
//   * `fortunecookie:broker-fs/fs` — the fs interface. We reuse
//     `fc-broker-fs-wasmtime`'s public `add_to_linker`, so those
//     bindings live in that crate and we do not re-bindgen them.
//
// Both binding sets attach to the same `Linker<FusionHost>` before
// instantiation.
// -------------------------------------------------------------------------

/// The store-data type carried by our wasmtime `Store`. Combines the
/// FC-0004 verifier-side state (ctx resource table + framing) with the
/// FC-0010 broker-side state ([`FilesystemBrokerHost`]).
///
/// A production runtime that wanted to attach multiple broker crates
/// would grow this struct with one field per broker crate; the
/// FC-0010 shape is one broker per interface family.
pub struct FusionHost {
    /// Resource table backing `ctx` handles surfaced through the
    /// verifier world. Isolated from `fs.table` so ctx and directory
    /// handles cannot alias.
    ctx_table: ResourceTable,
    /// SHA-256 of the manifest under verification. Surfaced to the
    /// guest through `ctx.cookie-id()`.
    cookie_id: [u8; 32],
    /// Wall-clock timestamp surfaced through `ctx.now()`.
    now: i64,
    /// Framing attributes surfaced through `ctx.get()` and `ctx.all()`.
    attributes: BTreeMap<String, fc_context::AttributeValue>,
    /// Filesystem broker host — owns the `restricted-directory`
    /// resource table and the primary-template slot.
    fs: FilesystemBrokerHost,
}

/// Host-side view of a `ctx` resource handle. Bindgen renders resource
/// methods as `fn ...(&mut self, this: Resource<Ctx>, ...) -> ...`.
pub struct Ctx {
    /// Declared name of the component this ctx belongs to (matches
    /// [`fc_manifest::ComponentDecl::name`]).
    component_name: String,
}

impl FilesystemBrokerContext for FusionHost {
    fn fs_host(&mut self) -> &mut FilesystemBrokerHost {
        &mut self.fs
    }
}

// The bindgen-generated code faults `missing_docs`; keep it in a
// private module so `#[allow(missing_docs)]` scopes to the expansion.
#[allow(missing_docs)]
mod bindings {
    wasmtime::component::bindgen!({
        world: "verifier",
        path: "wit",
        with: {
            // Same key shape `fc-runtime-wasmtime` uses:
            //   "<ns>:<pkg>/<interface>[@<version>].<resource>"
            "fortunecookie:core/context@0.1.0.ctx": super::Ctx,
        },
        imports: { default: trappable },
    });
}

use bindings::fortunecookie::core::{context as wit_context, types as wit_types};

impl wit_types::Host for FusionHost {}
impl wit_context::Host for FusionHost {}

impl wit_context::HostCtx for FusionHost {
    fn self_name(&mut self, this: Resource<Ctx>) -> wasmtime::Result<String> {
        let ctx = self.ctx_table.get(&this)?;
        Ok(ctx.component_name.clone())
    }

    fn cookie_id(&mut self, _this: Resource<Ctx>) -> wasmtime::Result<Vec<u8>> {
        Ok(self.cookie_id.to_vec())
    }

    fn now(&mut self, _this: Resource<Ctx>) -> wasmtime::Result<i64> {
        Ok(self.now)
    }

    fn get(
        &mut self,
        _this: Resource<Ctx>,
        key: String,
    ) -> wasmtime::Result<Option<wit_types::AttributeValue>> {
        Ok(self.attributes.get(&key).cloned().map(attribute_to_wit))
    }

    fn all(&mut self, _this: Resource<Ctx>) -> wasmtime::Result<wit_types::Attributes> {
        let mut entries: Vec<wit_types::Attribute> = self
            .attributes
            .iter()
            .map(|(k, v)| wit_types::Attribute {
                key: k.clone(),
                value: attribute_to_wit(v.clone()),
            })
            .collect();
        entries.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(wit_types::Attributes { entries })
    }

    fn config(
        &mut self,
        _this: Resource<Ctx>,
        _key: String,
    ) -> wasmtime::Result<Option<wit_types::AttributeValue>> {
        // The demo manifest declares no config keys, so every lookup
        // returns None — matching the canonical "config key is unset"
        // semantics FC-0011 leaves to the runtime.
        Ok(None)
    }

    fn log(
        &mut self,
        _this: Resource<Ctx>,
        _severity: wit_types::Severity,
        _message: String,
    ) -> wasmtime::Result<()> {
        // Advisory sink — matches fc-runtime-wasmtime's current
        // "discard everything" policy while the audit routing is
        // still being designed.
        Ok(())
    }

    fn drop(&mut self, this: Resource<Ctx>) -> wasmtime::Result<()> {
        let _ = self.ctx_table.delete(this)?;
        Ok(())
    }
}

fn attribute_to_wit(v: fc_context::AttributeValue) -> wit_types::AttributeValue {
    match v {
        fc_context::AttributeValue::Boolean(b) => wit_types::AttributeValue::Boolean(b),
        fc_context::AttributeValue::Integer(i) => wit_types::AttributeValue::Integer(i),
        fc_context::AttributeValue::String(s) => wit_types::AttributeValue::String(s),
        fc_context::AttributeValue::Bytes(b) => wit_types::AttributeValue::Bytes(b),
        fc_context::AttributeValue::ListString(v) => wit_types::AttributeValue::ListString(v),
    }
}

fn decision_from_wit(d: wit_types::Decision) -> Decision {
    match d {
        wit_types::Decision::Allow => Decision::Allow,
        wit_types::Decision::Deny(r) => Decision::Deny(fc_context::DenyReason {
            code: r.code,
            message: r.message,
        }),
        wit_types::Decision::Abstain => Decision::Abstain,
        wit_types::Decision::Challenge(c) => Decision::Challenge(fc_context::ChallengeRequest {
            code: c.code,
            message: c.message,
            params: c
                .params
                .into_iter()
                .map(|a| fc_context::Attribute {
                    key: a.key,
                    value: match a.value {
                        wit_types::AttributeValue::Boolean(b) => {
                            fc_context::AttributeValue::Boolean(b)
                        }
                        wit_types::AttributeValue::Integer(i) => {
                            fc_context::AttributeValue::Integer(i)
                        }
                        wit_types::AttributeValue::String(s) => {
                            fc_context::AttributeValue::String(s)
                        }
                        wit_types::AttributeValue::Bytes(b) => {
                            fc_context::AttributeValue::Bytes(b)
                        }
                        wit_types::AttributeValue::ListString(v) => {
                            fc_context::AttributeValue::ListString(v)
                        }
                    },
                })
                .collect(),
        }),
    }
}

// -------------------------------------------------------------------------
// Grant construction.
// -------------------------------------------------------------------------

/// Build an `EffectiveGrant` for the WASI filesystem interface anchored
/// at `root`, granting the operations in `ops`.
fn make_grant(root: &Path, ops: &[&str], cookie_id: [u8; 32]) -> EffectiveGrant {
    let (namespace, package, interface, version) = parse_iface(WASI_FILESYSTEM_TYPES);
    EffectiveGrant {
        interface: InterfaceId::new(namespace, package, interface, version),
        resource: Some(DESCRIPTOR_RESOURCE.into()),
        operations: ops.iter().map(|s| (*s).to_owned()).collect(),
        constraints: vec![
            Constraint::StringValue(
                CONSTRAINT_ROOT.into(),
                root.to_str()
                    .expect("tempdir path is valid UTF-8")
                    .to_string(),
            ),
            Constraint::BooleanValue(CONSTRAINT_FOLLOW_SYMLINKS.into(), false),
        ],
        expires_at: None,
        provenance: GrantProvenance {
            cookie_id,
            signers: vec![SignerRef::new("did:web", "signer.fusion.example.com")],
            delegation_chain: None,
            issued_at: ISSUED,
        },
    }
}

/// Parse `namespace:package/interface@version` — the canonical
/// [`fc_broker::InterfaceId`] form.
fn parse_iface(canonical: &str) -> (&str, &str, &str, &str) {
    let (ns_pkg, iface_ver) = canonical.split_once('/').expect("canonical iface");
    let (namespace, package) = ns_pkg.split_once(':').expect("ns:pkg");
    let (interface, version) = iface_ver.split_once('@').expect("iface@version");
    (namespace, package, interface, version)
}

// -------------------------------------------------------------------------
// Execution.
// -------------------------------------------------------------------------

/// Instantiate `bytes` in a fresh store carrying a `FusionHost` built
/// from `(directory, grant)`, link both worlds into the same linker,
/// and call the guest's `verify` export.
fn run_verify(
    engine: &Engine,
    component_bytes: &[u8],
    directory: RestrictedDirectory,
    grant: EffectiveGrant,
    cookie_id: [u8; 32],
) -> Result<Decision, wasmtime::Error> {
    // 1. Compose the store data.
    let mut host = FusionHost {
        ctx_table: ResourceTable::new(),
        cookie_id,
        now: NOW,
        attributes: framing(cookie_id),
        fs: FilesystemBrokerHost::new(),
    };
    host.fs.insert(directory, grant).expect("fs insert");
    let mut store = Store::new(engine, host);

    // 2. Compile the fusion component.
    let component = Component::new(engine, component_bytes)?;

    // 3. Build a linker and attach both binding sets.
    //
    // Both add_to_linker calls target the SAME `Linker<FusionHost>`:
    //
    //   - `bindings::Verifier::add_to_linker` registers the FC-0004
    //     `fortunecookie:core/{types, context}` imports (host functions
    //     + the `ctx` resource destructor).
    //   - `fc_broker_fs_wasmtime::add_to_linker` registers the
    //     `fortunecookie:broker-fs/fs` imports (open-primary,
    //     restricted-directory's read-file/stat/list, and the
    //     directory resource destructor).
    //
    // The wasmtime linker keys registrations by interface / resource
    // name so the two crates coexist without a name collision.
    let mut linker: Linker<FusionHost> = Linker::new(engine);
    bindings::Verifier::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)?;
    add_fs_to_linker(&mut linker).map_err(|e| wasmtime::Error::msg(e.to_string()))?;

    // 4. Seed the `ctx` resource table with a fresh Ctx handle and
    //    hand the borrowed handle to `verify`.
    let ctx = Ctx {
        component_name: COMPONENT_NAME.to_string(),
    };
    let ctx_handle = store.data_mut().ctx_table.push(ctx)?;

    // 5. Instantiate through the bindgen-generated Verifier wrapper.
    //    The linker resolves the fs import declared on the component
    //    even though it is NOT part of the verifier world — wasmtime's
    //    linker matches imports by name, so the extra registration is
    //    consumed at instantiation time.
    let verifier = bindings::Verifier::instantiate(&mut store, &component, &linker)?;

    // 6. Call the export and lift the returned Decision.
    let decision_wit = verifier
        .fortunecookie_core_verify()
        .call_verify(&mut store, ctx_handle)?;
    Ok(decision_from_wit(decision_wit))
}

/// Framing attribute bag — matches `fc-runtime-wasmtime`'s shape so a
/// guest that later branches on framing keys sees the same values.
fn framing(cookie_id: [u8; 32]) -> BTreeMap<String, fc_context::AttributeValue> {
    let mut out = BTreeMap::new();
    out.insert(
        fc_runtime_wasmtime_framing_cookie_id().to_string(),
        fc_context::AttributeValue::String(hex::encode(cookie_id)),
    );
    out.insert(
        fc_runtime_wasmtime_framing_issuer().to_string(),
        fc_context::AttributeValue::String(render_principal(&issuer_principal())),
    );
    out
}

/// Framing key surfaced through `ctx.get("fc.cookie.id")`.
fn fc_runtime_wasmtime_framing_cookie_id() -> &'static str {
    "fc.cookie.id"
}

/// Framing key surfaced through `ctx.get("fc.cookie.issuer")`.
fn fc_runtime_wasmtime_framing_issuer() -> &'static str {
    "fc.cookie.issuer"
}

fn render_principal(p: &Principal) -> String {
    match p {
        Principal::DidWeb(s) => format!("did:web:{}", s),
        Principal::DidKey(s) => format!("did:key:{}", s),
        Principal::Spiffe(s) => format!("spiffe:{}", s),
        Principal::Opaque(s) => format!("opaque:{}", s),
    }
}

// -------------------------------------------------------------------------
// Driver.
// -------------------------------------------------------------------------

fn main() {
    println!("wasm-fs-cookie — FC-0004 verifier + FC-0010 fs broker fusion");
    println!("==============================================================");
    println!();

    // ── 1. Set up a tempdir with three fixture files ──────────────────
    println!("## 1. Set up tempdir with fixture files");
    let tmp = tempfile::tempdir().expect("create tempdir");
    let allowed = tmp.path().join("allowed");
    std::fs::create_dir(&allowed).expect("mkdir allowed");
    std::fs::write(allowed.join("greeting.txt"), GREETING).expect("write greeting.txt");
    std::fs::write(allowed.join("wrong.txt"), WRONG).expect("write wrong.txt");
    std::fs::write(tmp.path().join("secret.txt"), SECRET).expect("write secret.txt");
    println!("  tempdir       = {}", tmp.path().display());
    println!("  allowed root  = {}", allowed.display());
    println!("  fixtures      = allowed/greeting.txt, allowed/wrong.txt, secret.txt");
    println!();

    // ── 2. Author the fusion component ────────────────────────────────
    println!("## 2. Author the fusion WebAssembly component");
    let component_bytes = wrap_fusion_component(FUSION_MODULE_WAT);
    let id = component_id(&component_bytes);
    println!("  component bytes  = {}", component_bytes.len());
    println!(
        "  component prefix = 0x{} ...",
        hex::encode(&component_bytes[..component_bytes.len().min(8)])
    );
    println!("  component id     = {}", hex::encode(id));
    println!();

    // ── 3. Build a manifest embedding the fusion component ────────────
    println!("## 3. Build manifest via ManifestBuilder");
    let manifest = ManifestBuilder::new(issuer_principal())
        .issued(ISSUED)
        .expires(YEAR_2100)
        .embed(COMPONENT_NAME, ComponentRole::Verify, component_bytes.clone())
        .verify_order(vec![COMPONENT_NAME.to_string()])
        .build();
    let cookie_id = manifest.cookie_id();
    println!("  cookie id      = {}", hex::encode(cookie_id));
    println!("  components     = {}", manifest.components.len());
    println!();

    // ── 4. Sign with real Ed25519 ─────────────────────────────────────
    println!("## 4. Sign envelope with real Ed25519 crypto");
    let signer = Ed25519Signer::from_seed(ED25519_SEED, signer_principal())
        .with_kid(b"wasm-fs-cookie".to_vec());
    let mut embedded: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    embedded.insert(id, component_bytes.clone());
    let envelope_bytes =
        fc_issuer::issue(&manifest, &embedded, &signer).expect("issuer accepts fusion component");
    println!("  signer         = {:?}", signer_principal());
    println!("  envelope bytes = {}", envelope_bytes.len());
    println!();

    // ── 5. Verify with real crypto ────────────────────────────────────
    println!("## 5. Verify envelope with real Ed25519 crypto");
    let verifier = EnvelopeVerifier::builder()
        .now(NOW)
        .trusted_signer_key(signer_principal(), signer.public_key())
        .build()
        .expect("verifier builder complete");
    let verification = verifier
        .verify(&envelope_bytes)
        .expect("keyed trust path accepts the real Ed25519 signature");
    println!(
        "  verified signatures = {}",
        verification.verified_signatures.len()
    );
    println!(
        "  resolved components = {}",
        verification.components.len()
    );
    assert_eq!(verification.verified_signatures.len(), 1);
    assert_eq!(verification.components.len(), 1);
    println!();

    // ── 6. Build a BrokerRegistry per FC-0015 § Migration path ───────
    //
    // A real embedder wires its filesystem broker up **once** at
    // start-up by materialising the primary [`RestrictedDirectory`],
    // registering it under [`WASI_FILESYSTEM_TYPES`], and then handing
    // the [`Arc<BrokerRegistry>`] to downstream code that consults the
    // registry on the hot path. This example follows the same shape:
    // materialise → register → lookup by interface-id → use the
    // looked-up broker to drive run 1.
    //
    // Registration takes an [`Arc<T>`] for any `T: Broker + Send + Sync
    // + 'static`. [`RestrictedDirectory`] implements
    // [`fc_broker_registry::Broker`] as a marker for registry keying;
    // the concrete surface (`read_file`, `write_file`, ...) still
    // lives on the inherent impl, so a `Clone` off the [`Arc`] is
    // enough to hand a fresh [`RestrictedDirectory`] to
    // [`FilesystemBrokerHost::insert`].
    println!("## 6. Build a BrokerRegistry, register the fs broker, look it up");
    let engine = Engine::default();
    let good_grant = make_grant(&allowed, &["read", "stat", "list"], cookie_id);
    let good_dir_broker = Arc::new(
        RestrictedDirectory::materialise(&good_grant, NOW)
            .expect("materialise directory for good grant"),
    );

    let mut registry = BrokerRegistry::new();
    registry
        .register(good_dir_broker.clone())
        .expect("register RestrictedDirectory under wasi:filesystem/types@0.2.3");
    let registry = Arc::new(registry);
    println!(
        "  known_interfaces = {:?}",
        registry
            .known_interfaces()
            .into_iter()
            .map(|i| i.canonical())
            .collect::<Vec<_>>(),
    );

    // Lookup by interface-id — the shape the runtime's hot path takes
    // to discover the concrete broker owning an [`EffectiveGrant`]'s
    // interface. The sanity assertions guard against a future refactor
    // of the constants going out of sync with what the broker's
    // `interface_id()` returns.
    let fs_iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.3");
    assert_eq!(fs_iface.canonical(), WASI_FILESYSTEM_TYPES);
    let looked_up = registry
        .get_or_error(&fs_iface)
        .expect("lookup by wasi:filesystem/types@0.2.3 must succeed");
    println!("  lookup({}) = ok", WASI_FILESYSTEM_TYPES);
    assert!(
        Arc::ptr_eq(&(good_dir_broker.clone() as Arc<dyn Broker>), &looked_up),
        "registry MUST hand back the same Arc that was registered",
    );

    // Negative lookup — an unregistered interface surfaces as
    // UnknownInterface with the sorted known list embedded. This is
    // the diagnostic FC-0015 promises operators when a grant asks
    // for a broker the runtime never wired up.
    let unregistered = InterfaceId::new("wasi", "http", "types", "0.2.0");
    match registry.get_or_error(&unregistered) {
        Ok(_) => panic!("wasi:http/types was never registered"),
        Err(RegistryError::UnknownInterface { requested, known }) => {
            println!(
                "  lookup({}) = err UnknownInterface, known = {:?}",
                requested.canonical(),
                known.into_iter().map(|i| i.canonical()).collect::<Vec<_>>(),
            );
        }
        Err(other) => panic!("expected UnknownInterface, got {other:?}"),
    }
    println!();

    // ── 7. Drive the fusion component with the looked-up broker ───────
    //
    // The grant covers the WASI filesystem interface, anchored at
    // <tempdir>/allowed, with the three read-only operations FC-0011
    // ships in fc-broker-fs. `open-primary` returns a directory over
    // that root; `read-file("greeting.txt")` succeeds and the guest
    // sees the "FC-OK" sentinel.
    println!("## 7. Run 1 — grant covers `read`, expect Decision::Allow");
    // The lookup above returned a type-erased `Arc<dyn Broker>` — the
    // registry's marker-trait shape. For the fs-broker-wasmtime host
    // insert below we need the concrete [`RestrictedDirectory`]; we
    // already own it as `good_dir_broker` (the very Arc we registered),
    // so clone the inner value off it rather than downcasting the
    // erased `Arc<dyn Broker>`. The `Arc::ptr_eq` check above proves
    // the two are the same broker instance.
    let good_dir = RestrictedDirectory::clone(&good_dir_broker);
    println!("  grant ops     = {:?}", good_grant.operations);
    println!(
        "  grant root    = {}",
        good_dir.root().display()
    );
    let decision_ok = run_verify(&engine, &component_bytes, good_dir, good_grant, cookie_id)
        .expect("run_verify with good grant succeeds");
    println!("  decision      = {:?}", decision_ok);
    assert_eq!(
        decision_ok,
        Decision::Allow,
        "guest must return Decision::Allow when it can read the greeting",
    );
    println!();

    // ── 8. Drive the fusion component with a BROKEN grant ─────────────
    //
    // Same guest bytes, same tempdir, but the grant now only carries
    // `stat`. The guest's `read-file` call surfaces
    // `fs-error::not-authorised("read")`, the read fails, the guest's
    // "FC-OK" check is skipped, and it returns Decision::Deny with an
    // empty reason.
    println!("## 8. Run 2 — grant carries only `stat`, expect Decision::Deny");
    let bad_grant = make_grant(&allowed, &["stat"], cookie_id);
    let bad_dir = RestrictedDirectory::materialise(&bad_grant, NOW)
        .expect("materialise directory for bad grant");
    println!("  grant ops     = {:?}", bad_grant.operations);
    println!(
        "  grant root    = {}",
        bad_dir.root().display()
    );
    let decision_deny = run_verify(&engine, &component_bytes, bad_dir, bad_grant, cookie_id)
        .expect("run_verify with bad grant succeeds — guest deny is NOT an error");
    println!("  decision      = {:?}", decision_deny);
    match &decision_deny {
        Decision::Deny(reason) => {
            assert_eq!(
                reason,
                &fc_context::DenyReason {
                    code: String::new(),
                    message: String::new()
                },
                "deny reason must lift as two empty strings",
            );
        }
        other => panic!("expected Decision::Deny, got {other:?}"),
    }
    println!();

    // ── 8. Host-side mutation flow ────────────────────────────────────
    //
    // Same tempdir root, but now the grant covers the full FC-0011
    // operation set. The broker materialises a RestrictedDirectory
    // that can create, write, read, list and remove. This is the
    // "authoring" flow a guest can drive over `write-file`,
    // `create-file`, `remove` once its manifest declares those
    // operations — here we exercise the pure-Rust broker directly to
    // keep the transcript focused on the semantics, not the WAT
    // layout.
    println!("## 9. Host-side mutation flow — read + write + create + remove");
    let full_grant = make_grant(
        &allowed,
        &["read", "stat", "list", "write", "create", "remove"],
        cookie_id,
    );
    let full_dir = RestrictedDirectory::materialise(&full_grant, NOW)
        .expect("materialise directory for full grant");
    println!("  grant ops     = {:?}", full_grant.operations);
    println!("  grant root    = {}", full_dir.root().display());

    let new_rel = Path::new("scratch.txt");
    full_dir
        .create_file(new_rel)
        .expect("create_file with create op");
    println!("  create_file   = ok ({})", new_rel.display());

    let payload: &[u8] = b"authored-by-the-broker";
    let written = full_dir
        .write_file(new_rel, payload)
        .expect("write_file with write op");
    println!("  write_file    = ok, bytes-written = {written}");
    assert_eq!(written as usize, payload.len());

    let round_trip = full_dir.read_file(new_rel).expect("read_file");
    println!(
        "  read_file     = ok, {} bytes, prefix = {:?}",
        round_trip.len(),
        std::str::from_utf8(&round_trip[..round_trip.len().min(24)]).unwrap_or("<non-utf8>"),
    );
    assert_eq!(round_trip, payload);

    full_dir.remove(new_rel).expect("remove with remove op");
    println!("  remove        = ok, file no longer present on disk");
    assert!(!allowed.join(new_rel).exists());
    println!();

    // ── 9. Read-only sibling grant refuses to write ───────────────────
    //
    // A grant carrying only `read` on the same root cannot be coerced
    // into a mutation — `write_file` is refused up front with
    // `FsBrokerError::NotAuthorised(FsOp::Write)`, before any bytes
    // touch the disk. The RestrictedDirectory does not need to open
    // the target file to enforce this: authorisation is a grant-time
    // check, and the operation set is baked into the materialised
    // handle.
    println!("## 10. Read-only sibling grant refuses to write");
    let read_only_grant = make_grant(&allowed, &["read", "stat", "list"], cookie_id);
    let read_only_dir = RestrictedDirectory::materialise(&read_only_grant, NOW)
        .expect("materialise read-only directory");
    println!(
        "  grant ops     = {:?}",
        read_only_grant.operations
    );
    let attempt = read_only_dir.write_file(Path::new("nope.txt"), b"should be refused");
    match attempt {
        Err(FsBrokerError::NotAuthorised(op)) => {
            assert_eq!(op, FsOp::Write);
            println!("  write_file    = refused: NotAuthorised({:?})", op);
        }
        other => panic!(
            "expected NotAuthorised(Write) from a read-only grant, got {other:?}"
        ),
    }
    assert!(!allowed.join("nope.txt").exists());
    let remove_attempt = read_only_dir.remove(Path::new("greeting.txt"));
    match remove_attempt {
        Err(FsBrokerError::NotAuthorised(op)) => {
            assert_eq!(op, FsOp::Remove);
            println!("  remove        = refused: NotAuthorised({:?})", op);
        }
        other => panic!(
            "expected NotAuthorised(Remove) from a read-only grant, got {other:?}"
        ),
    }
    // The original greeting is intact.
    assert!(allowed.join("greeting.txt").exists());
    println!();

    println!("All runs completed as expected — wasm-fs-cookie demo done.");
}
