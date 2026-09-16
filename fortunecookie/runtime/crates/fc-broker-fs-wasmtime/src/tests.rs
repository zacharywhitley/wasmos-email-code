//! Integration tests for the `fortunecookie:broker-fs/fs` interface.
//!
//! Every guest here is a real WebAssembly Component authored at test time
//! from a hand-written core WAT module + WIT world using the
//! `wit-component` embed/encode pipeline — the same pipeline used by
//! `fc-runtime-wasmtime` and by real-world `wit-bindgen` guests. No
//! `build.rs`, no pre-built `.wasm` fixtures — everything runs from `str`
//! literals compiled at test time.
//!
//! ## Return convention for the `run` export
//!
//! Every test guest exports `run: func() -> s32` with the following
//! encoding:
//!
//! | value | meaning                                       |
//! |-------|-----------------------------------------------|
//! | `0`   | Underlying WIT call returned `result::ok`     |
//! | `1`   | `fs-error::not-authorised(_)`                 |
//! | `2`   | `fs-error::path-escape(_)`                    |
//! | `3`   | `fs-error::symlink-blocked(_)`                |
//! | `4`   | `fs-error::descriptor-limit-reached(_)`       |
//! | `5`   | `fs-error::io(_)`                             |
//! | `6`   | `fs-error::body-too-large(_)`                 |
//! | `7`   | `fs-error::directory-not-empty(_)`            |
//!
//! The encoding maps directly to the variant discriminant order in the
//! WIT `fs-error` — `variant_disc + 1`, with `0` reserved for the
//! success branch. Tests assert on this integer rather than lifting the
//! full error payload.

use std::collections::BTreeMap;
use std::path::Path;

use fc_broker::{
    Constraint, EffectiveGrant, GrantProvenance, InterfaceId, SignerRef, COOKIE_ID_LEN,
};
use fc_broker_fs::{
    RestrictedDirectory, CONSTRAINT_FOLLOW_SYMLINKS, CONSTRAINT_MAX_OPEN_DESCRIPTORS,
    CONSTRAINT_ROOT, DESCRIPTOR_RESOURCE, WASI_FILESYSTEM_TYPES,
};
use tempfile::TempDir;
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};

use super::{add_to_linker, fs_error_to_wit, BrokerFsGuest, FilesystemBrokerHost, WitFsError};

// -------------------------------------------------------------------------
// Grant + directory fixture helpers.
// -------------------------------------------------------------------------

fn parse_iface(canonical: &str) -> InterfaceId {
    // Parse `namespace:package/interface@version` — canonical form is
    // documented in fc_broker::InterfaceId::canonical.
    let (ns_pkg, iface_ver) = canonical.split_once('/').expect("canonical iface");
    let (namespace, package) = ns_pkg.split_once(':').expect("ns:pkg");
    let (interface, version) = iface_ver.split_once('@').expect("iface@version");
    InterfaceId::new(namespace, package, interface, version)
}

fn provenance() -> GrantProvenance {
    GrantProvenance {
        cookie_id: [0x11; COOKIE_ID_LEN],
        signers: vec![SignerRef::new("did:web", "test.example.com")],
        delegation_chain: None,
        issued_at: 1_800_000_000,
    }
}

/// Build an EffectiveGrant + materialise a RestrictedDirectory over the
/// tempdir. `ops` is a subset of {"read", "stat", "list"}. `descriptor_cap`
/// optionally sets `max-open-descriptors`; `None` means unlimited.
fn make_dir_and_grant(
    dir: &Path,
    ops: &[&str],
    descriptor_cap: Option<i64>,
) -> (RestrictedDirectory, EffectiveGrant) {
    let mut constraints = vec![
        Constraint::StringValue(CONSTRAINT_ROOT.into(), dir.to_string_lossy().into_owned()),
        Constraint::BooleanValue(CONSTRAINT_FOLLOW_SYMLINKS.into(), false),
    ];
    if let Some(cap) = descriptor_cap {
        constraints.push(Constraint::IntegerValue(
            CONSTRAINT_MAX_OPEN_DESCRIPTORS.into(),
            cap,
        ));
    }
    let grant = EffectiveGrant {
        interface: parse_iface(WASI_FILESYSTEM_TYPES),
        resource: Some(DESCRIPTOR_RESOURCE.into()),
        operations: ops.iter().map(|s| (*s).to_owned()).collect(),
        constraints,
        expires_at: None,
        provenance: provenance(),
        capability_ref: None,
    };
    let restricted =
        RestrictedDirectory::materialise(&grant, 0).expect("materialise RestrictedDirectory");
    (restricted, grant)
}

fn make_dir() -> TempDir {
    tempfile::tempdir().expect("tempdir")
}

// -------------------------------------------------------------------------
// wit-component wrapper.
// -------------------------------------------------------------------------

/// WIT text the embed pipeline consumes at test time. Must stay
/// structurally in sync with `../wit/broker-fs.wit`; both are the
/// FC-0011 filesystem-broker slice.
const EMBED_WIT: &str = r#"
package fortunecookie:broker-fs@0.1.0;

interface fs {
    record fs-metadata {
        file-size: u64,
        is-directory: bool,
        is-symlink: bool,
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
    record effective-grant {
        interface-namespace: string,
        interface-package:   string,
        interface-name:      string,
        interface-version:   string,
        resource-name:       option<string>,
        operations:          list<string>,
        root:                string,
        follow-symlinks:     bool,
        max-open-descriptors: option<u32>,
        max-body-bytes:      option<u64>,
        expires-at:          option<s64>,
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
    grant-directory: func(grant: effective-grant, now: s64)
        -> result<restricted-directory, fs-error>;
}

world broker-fs-guest {
    import fs;
    export run: func() -> s32;
}
"#;

/// Wrap a caller-supplied core WAT module into a component targeting
/// the `broker-fs-guest` world. Uses `wit-component`'s embed/encode
/// pipeline so the resulting bytes are byte-equivalent to what a
/// `wit-bindgen`-generated guest would produce.
fn wrap_guest_module(core_wat: &str) -> Vec<u8> {
    let mut core_bytes = wat::parse_str(core_wat)
        .unwrap_or_else(|e| panic!("core WAT parse failed:\n{core_wat}\n{e}"));

    let mut resolve = wit_parser::Resolve::default();
    let pkg = resolve
        .push_str("broker-fs.wit", EMBED_WIT)
        .expect("push wit");
    let world = resolve
        .select_world(&[pkg], Some("broker-fs-guest"))
        .expect("select world");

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
// Core-module templates.
//
// Each template imports the fs interface, drops a fixed rel-path bytes
// into the linear memory as a `data` segment, calls one of read-file /
// stat / list on the primary directory, and encodes the outcome as an
// s32 following the return convention documented above.
//
// Return-area layouts:
//   read-file  → result<list<u8>, fs-error> — align 4, size 16
//                disc at ret_ptr+0, err variant disc at ret_ptr+4
//   stat       → result<fs-metadata, fs-error> — align 8, size 24
//                disc at ret_ptr+0, err variant disc at ret_ptr+8
//   list       → result<list<string>, fs-error> — align 4, size 16
//                disc at ret_ptr+0, err variant disc at ret_ptr+4
//
// Aligning ret_ptr to 8 (128) works for every layout above.
// -------------------------------------------------------------------------

/// Escape a path so it can be embedded in a WAT `data` string literal.
/// Every byte is emitted as `\XX` — safe for arbitrary bytes and keeps
/// the WAT text readable when the path is ASCII.
fn wat_bytes(path: &str) -> String {
    let mut s = String::with_capacity(path.len() * 4);
    for b in path.bytes() {
        s.push_str(&format!("\\{:02x}", b));
    }
    s
}

/// Build a guest that calls `read-file(rel-path)`, encodes the outcome,
/// and returns it. See return convention in the module docs.
fn read_file_guest(rel_path: &str) -> Vec<u8> {
    let len = rel_path.len();
    let bytes = wat_bytes(rel_path);
    let module = format!(
        r#"
(module
  (import "fortunecookie:broker-fs/fs@0.1.0" "[resource-drop]restricted-directory"
    (func $drop-dir (param i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "open-primary"
    (func $open-primary (result i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "[method]restricted-directory.read-file"
    (func $read-file (param i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (data (i32.const 200) "{bytes}")
  (global $bump (mut i32) (i32.const 256))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "run") (result i32)
    (local $handle i32)
    (local $result i32)
    call $open-primary
    local.set $handle
    ;; read-file(handle, ptr=200, len={len}, ret_ptr=128)
    local.get $handle
    i32.const 200
    i32.const {len}
    i32.const 128
    call $read-file
    ;; disc at [128]. Ok -> 0, Err -> variant_disc + 1 (variant disc at [132]).
    (block $done (result i32)
      (block $err
        (br_if $err (i32.load8_u (i32.const 128)))
        i32.const 0
        br $done)
      i32.const 132
      i32.load8_u
      i32.const 1
      i32.add)
    local.set $result
    local.get $handle
    call $drop-dir
    local.get $result)
)
"#
    );
    wrap_guest_module(&module)
}

/// Build a guest that calls `stat(rel-path)`.
fn stat_guest(rel_path: &str) -> Vec<u8> {
    let len = rel_path.len();
    let bytes = wat_bytes(rel_path);
    let module = format!(
        r#"
(module
  (import "fortunecookie:broker-fs/fs@0.1.0" "[resource-drop]restricted-directory"
    (func $drop-dir (param i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "open-primary"
    (func $open-primary (result i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "[method]restricted-directory.stat"
    (func $stat (param i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (data (i32.const 200) "{bytes}")
  (global $bump (mut i32) (i32.const 256))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "run") (result i32)
    (local $handle i32)
    (local $result i32)
    call $open-primary
    local.set $handle
    ;; stat(handle, ptr=200, len={len}, ret_ptr=128)
    local.get $handle
    i32.const 200
    i32.const {len}
    i32.const 128
    call $stat
    ;; disc at [128]. Ok -> 0, Err -> variant_disc + 1 (variant disc at [136]).
    (block $done (result i32)
      (block $err
        (br_if $err (i32.load8_u (i32.const 128)))
        i32.const 0
        br $done)
      i32.const 136
      i32.load8_u
      i32.const 1
      i32.add)
    local.set $result
    local.get $handle
    call $drop-dir
    local.get $result)
)
"#
    );
    wrap_guest_module(&module)
}

/// Encode `bytes` as a WAT string literal (`\XX` per byte). The
/// per-byte hex-escape form is safe for arbitrary binary data — every
/// byte round-trips regardless of whether it is a printable ASCII
/// character, which matters when the data is a laid-out canonical-ABI
/// record rather than a UTF-8 string.
fn wat_data_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 4);
    for &b in bytes {
        s.push_str(&format!("\\{:02x}", b));
    }
    s
}

/// A guest-authored view of `fc_broker::EffectiveGrant` used by the
/// grant-directory tests. Splits the WIT `effective-grant` record's
/// four `interface-*` string fields, its `option<string>`
/// resource-name, and the FC-0011 constraints (root, follow-symlinks,
/// max-open-descriptors, max-body-bytes) into a flat struct the WAT
/// builder can consume.
struct WitGrant<'a> {
    interface_namespace: &'a str,
    interface_package: &'a str,
    interface_name: &'a str,
    interface_version: &'a str,
    resource_name: Option<&'a str>,
    operations: Vec<&'a str>,
    root: String,
    follow_symlinks: bool,
    max_open_descriptors: Option<u32>,
    max_body_bytes: Option<u64>,
    expires_at: Option<i64>,
}

/// A well-formed grant matching the wasi:filesystem/types@0.2.6 shape,
/// with the tempdir path as root and the given ops. Used as a base for
/// the grant-directory tests; individual tests mutate one field to
/// probe a specific failure mode.
fn ok_wit_grant<'a>(root: &Path, ops: Vec<&'a str>) -> WitGrant<'a> {
    WitGrant {
        interface_namespace: "wasi",
        interface_package: "filesystem",
        interface_name: "types",
        interface_version: "0.2.6",
        resource_name: Some("descriptor"),
        operations: ops,
        root: root.to_string_lossy().into_owned(),
        follow_symlinks: false,
        max_open_descriptors: None,
        max_body_bytes: None,
        expires_at: None,
    }
}

/// Absolute address of the params record for `grant-directory`. The
/// canonical ABI passes the (grant, now) tuple by pointer when its
/// flat form exceeds `MAX_FLAT_PARAMS = 16`; here we pre-place the
/// entire laid-out record at a fixed address so the WAT can just pass
/// `i32.const PARAMS_BASE` as the params pointer.
const PARAMS_BASE: u32 = 256;

/// Encode the `(grant, now)` params tuple as a byte buffer starting at
/// `PARAMS_BASE`.
///
/// Layout (all little-endian). The record's outer alignment is 8 (from
/// the `option<s64>` and `option<u64>` fields), so `now` starts at the
/// end of the record with no additional padding.
///
/// - `0..8`     interface-namespace: (ptr, len)
/// - `8..16`    interface-package: (ptr, len)
/// - `16..24`   interface-name: (ptr, len)
/// - `24..32`   interface-version: (ptr, len)
/// - `32..44`   resource-name: option<string> (disc, pad, ptr, len)
/// - `44..52`   operations: list<string> (ptr-to-tuple-array, len)
/// - `52..60`   root: (ptr, len)
/// - `60`       follow-symlinks: bool
/// - `61..64`   padding
/// - `64..72`   max-open-descriptors: option<u32> (disc, pad, value)
/// - `72..88`   max-body-bytes: option<u64> (disc, 7-byte pad, value)
/// - `88..104`  expires-at: option<s64> (disc, 7-byte pad, value)
/// - `104..112` now: s64
/// - `112..`    bump area (string bytes + list<string> tuple array),
///              aligned to 4 for the tuple entries
fn encode_grant_params_bytes(g: &WitGrant<'_>, now: i64) -> Vec<u8> {
    const RECORD_SIZE: usize = 112;
    let extra_base = PARAMS_BASE + RECORD_SIZE as u32;
    let mut extra: Vec<u8> = Vec::new();

    fn place(s: &str, extra: &mut Vec<u8>, extra_base: u32) -> (u32, u32) {
        let ptr = extra_base + extra.len() as u32;
        extra.extend_from_slice(s.as_bytes());
        (ptr, s.len() as u32)
    }

    let ns = place(g.interface_namespace, &mut extra, extra_base);
    let pkg = place(g.interface_package, &mut extra, extra_base);
    let name = place(g.interface_name, &mut extra, extra_base);
    let version = place(g.interface_version, &mut extra, extra_base);
    let resource_placement = g.resource_name.map(|s| place(s, &mut extra, extra_base));
    let op_placements: Vec<(u32, u32)> = g
        .operations
        .iter()
        .map(|op| place(op, &mut extra, extra_base))
        .collect();
    let root = place(&g.root, &mut extra, extra_base);

    // Pad to 4 for the tuple-array alignment.
    while extra.len() % 4 != 0 {
        extra.push(0);
    }
    let tuple_start = extra_base + extra.len() as u32;
    for (ptr, len) in &op_placements {
        extra.extend_from_slice(&ptr.to_le_bytes());
        extra.extend_from_slice(&len.to_le_bytes());
    }

    let mut record = vec![0u8; RECORD_SIZE];
    record[0..4].copy_from_slice(&ns.0.to_le_bytes());
    record[4..8].copy_from_slice(&ns.1.to_le_bytes());
    record[8..12].copy_from_slice(&pkg.0.to_le_bytes());
    record[12..16].copy_from_slice(&pkg.1.to_le_bytes());
    record[16..20].copy_from_slice(&name.0.to_le_bytes());
    record[20..24].copy_from_slice(&name.1.to_le_bytes());
    record[24..28].copy_from_slice(&version.0.to_le_bytes());
    record[28..32].copy_from_slice(&version.1.to_le_bytes());
    match resource_placement {
        Some((ptr, len)) => {
            record[32] = 1;
            record[36..40].copy_from_slice(&ptr.to_le_bytes());
            record[40..44].copy_from_slice(&len.to_le_bytes());
        }
        None => {
            record[32] = 0;
        }
    }
    record[44..48].copy_from_slice(&tuple_start.to_le_bytes());
    record[48..52].copy_from_slice(&(g.operations.len() as u32).to_le_bytes());
    record[52..56].copy_from_slice(&root.0.to_le_bytes());
    record[56..60].copy_from_slice(&root.1.to_le_bytes());
    record[60] = u8::from(g.follow_symlinks);
    match g.max_open_descriptors {
        Some(cap) => {
            record[64] = 1;
            record[68..72].copy_from_slice(&cap.to_le_bytes());
        }
        None => {
            record[64] = 0;
        }
    }
    match g.max_body_bytes {
        Some(cap) => {
            record[72] = 1;
            record[80..88].copy_from_slice(&cap.to_le_bytes());
        }
        None => {
            record[72] = 0;
        }
    }
    match g.expires_at {
        Some(t) => {
            record[88] = 1;
            record[96..104].copy_from_slice(&t.to_le_bytes());
        }
        None => {
            record[88] = 0;
        }
    }
    record[104..112].copy_from_slice(&now.to_le_bytes());

    let mut all = record;
    all.extend_from_slice(&extra);
    all
}

/// Build a guest that calls `grant-directory(grant, now)` and returns
/// the encoded outcome without touching the returned handle for any
/// I/O. On success the handle is dropped and `0` is returned; on
/// error the fs-error variant discriminant `+1` is returned per the
/// module-level return convention.
fn grant_directory_only_guest(g: &WitGrant<'_>, now: i64) -> Vec<u8> {
    let params_bytes = encode_grant_params_bytes(g, now);
    let params_wat = wat_data_bytes(&params_bytes);
    let module = format!(
        r#"
(module
  (import "fortunecookie:broker-fs/fs@0.1.0" "[resource-drop]restricted-directory"
    (func $drop-dir (param i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "grant-directory"
    (func $grant-directory (param i32 i32)))
  (memory (export "memory") 2)
  (data (i32.const {params_base}) "{params_wat}")
  (global $bump (mut i32) (i32.const 8192))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "run") (result i32)
    ;; grant-directory(params_ptr={params_base}, ret_ptr=128)
    i32.const {params_base}
    i32.const 128
    call $grant-directory
    ;; disc at [128]. Ok -> drop handle, return 0. Err -> variant disc + 1.
    (block $err
      (br_if $err (i32.load8_u (i32.const 128)))
      i32.const 132
      i32.load
      call $drop-dir
      i32.const 0
      return)
    i32.const 132
    i32.load8_u
    i32.const 1
    i32.add)
)
"#,
        params_base = PARAMS_BASE,
    );
    wrap_guest_module(&module)
}

/// Build a guest that calls `grant-directory` and, on success, invokes
/// `read-file(rel_path)` on the returned handle. Encodes the outer
/// error (if any) via the standard return convention; if the outer
/// call succeeds, the encoded value comes from the inner `read-file`
/// outcome.
fn grant_directory_then_read_file_guest(g: &WitGrant<'_>, now: i64, rel_path: &str) -> Vec<u8> {
    let path_len = rel_path.len();
    let path_bytes = wat_bytes(rel_path);
    let params_bytes = encode_grant_params_bytes(g, now);
    let params_wat = wat_data_bytes(&params_bytes);
    let module = format!(
        r#"
(module
  (import "fortunecookie:broker-fs/fs@0.1.0" "[resource-drop]restricted-directory"
    (func $drop-dir (param i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "grant-directory"
    (func $grant-directory (param i32 i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "[method]restricted-directory.read-file"
    (func $read-file (param i32 i32 i32 i32)))
  (memory (export "memory") 2)
  (data (i32.const 200) "{path_bytes}")
  (data (i32.const {params_base}) "{params_wat}")
  (global $bump (mut i32) (i32.const 8192))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "run") (result i32)
    (local $handle i32)
    (local $encoded i32)
    ;; grant-directory
    i32.const {params_base}
    i32.const 128
    call $grant-directory
    (block $encoded_done (result i32)
      (block $outer_err
        (br_if $outer_err (i32.load8_u (i32.const 128)))
        ;; outer OK: read handle, call read-file
        i32.const 132
        i32.load
        local.set $handle
        local.get $handle
        i32.const 200
        i32.const {path_len}
        i32.const 128
        call $read-file
        (block $inner_err
          (br_if $inner_err (i32.load8_u (i32.const 128)))
          i32.const 0
          local.set $encoded
          local.get $handle
          call $drop-dir
          local.get $encoded
          br $encoded_done)
        i32.const 132
        i32.load8_u
        i32.const 1
        i32.add
        local.set $encoded
        local.get $handle
        call $drop-dir
        local.get $encoded
        br $encoded_done)
      ;; outer err (no handle to drop)
      i32.const 132
      i32.load8_u
      i32.const 1
      i32.add))
)
"#,
        params_base = PARAMS_BASE,
    );
    wrap_guest_module(&module)
}

/// Build a guest that calls `open-primary` and then `write-file(rel-path, bytes)`.
///
/// `write-file` returns `result<u64, fs-error>` — align 8, size 16. The
/// outer disc lives at ret_ptr+0 (u8) and the union payload starts at
/// ret_ptr+8 to satisfy the u64's 8-byte alignment: on `ok`, the u64
/// bytes-written value is at +8; on `err`, the fs-error variant disc is
/// at +8 with its payload at +12.
fn write_file_via_open_primary_guest(rel_path: &str, payload: &[u8]) -> Vec<u8> {
    let path_len = rel_path.len();
    let path_bytes = wat_bytes(rel_path);
    let payload_len = payload.len();
    let payload_wat = wat_data_bytes(payload);
    let module = format!(
        r#"
(module
  (import "fortunecookie:broker-fs/fs@0.1.0" "[resource-drop]restricted-directory"
    (func $drop-dir (param i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "open-primary"
    (func $open-primary (result i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "[method]restricted-directory.write-file"
    (func $write-file (param i32 i32 i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (data (i32.const 200) "{path_bytes}")
  (data (i32.const 300) "{payload_wat}")
  (global $bump (mut i32) (i32.const 1024))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "run") (result i32)
    (local $handle i32)
    (local $result i32)
    call $open-primary
    local.set $handle
    ;; write-file(handle, path_ptr=200, path_len, bytes_ptr=300, bytes_len, ret_ptr=128)
    local.get $handle
    i32.const 200
    i32.const {path_len}
    i32.const 300
    i32.const {payload_len}
    i32.const 128
    call $write-file
    ;; disc at [128]. Ok -> 0, Err -> variant_disc + 1 (variant disc at [136]).
    (block $done (result i32)
      (block $err
        (br_if $err (i32.load8_u (i32.const 128)))
        i32.const 0
        br $done)
      i32.const 136
      i32.load8_u
      i32.const 1
      i32.add)
    local.set $result
    local.get $handle
    call $drop-dir
    local.get $result)
)
"#
    );
    wrap_guest_module(&module)
}

/// Build a guest that calls `open-primary` and then `create-file(rel-path)`.
fn create_file_via_open_primary_guest(rel_path: &str) -> Vec<u8> {
    let path_len = rel_path.len();
    let path_bytes = wat_bytes(rel_path);
    let module = format!(
        r#"
(module
  (import "fortunecookie:broker-fs/fs@0.1.0" "[resource-drop]restricted-directory"
    (func $drop-dir (param i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "open-primary"
    (func $open-primary (result i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "[method]restricted-directory.create-file"
    (func $create-file (param i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (data (i32.const 200) "{path_bytes}")
  (global $bump (mut i32) (i32.const 1024))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "run") (result i32)
    (local $handle i32)
    (local $result i32)
    call $open-primary
    local.set $handle
    local.get $handle
    i32.const 200
    i32.const {path_len}
    i32.const 128
    call $create-file
    (block $done (result i32)
      (block $err
        (br_if $err (i32.load8_u (i32.const 128)))
        i32.const 0
        br $done)
      i32.const 132
      i32.load8_u
      i32.const 1
      i32.add)
    local.set $result
    local.get $handle
    call $drop-dir
    local.get $result)
)
"#
    );
    wrap_guest_module(&module)
}

/// Build a guest that calls `open-primary` and then `remove(rel-path)`.
fn remove_via_open_primary_guest(rel_path: &str) -> Vec<u8> {
    let path_len = rel_path.len();
    let path_bytes = wat_bytes(rel_path);
    let module = format!(
        r#"
(module
  (import "fortunecookie:broker-fs/fs@0.1.0" "[resource-drop]restricted-directory"
    (func $drop-dir (param i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "open-primary"
    (func $open-primary (result i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "[method]restricted-directory.remove"
    (func $remove (param i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (data (i32.const 200) "{path_bytes}")
  (global $bump (mut i32) (i32.const 1024))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "run") (result i32)
    (local $handle i32)
    (local $result i32)
    call $open-primary
    local.set $handle
    local.get $handle
    i32.const 200
    i32.const {path_len}
    i32.const 128
    call $remove
    (block $done (result i32)
      (block $err
        (br_if $err (i32.load8_u (i32.const 128)))
        i32.const 0
        br $done)
      i32.const 132
      i32.load8_u
      i32.const 1
      i32.add)
    local.set $result
    local.get $handle
    call $drop-dir
    local.get $result)
)
"#
    );
    wrap_guest_module(&module)
}

/// Build a guest that calls `list(rel-path)`.
fn list_guest(rel_path: &str) -> Vec<u8> {
    let len = rel_path.len();
    let bytes = wat_bytes(rel_path);
    let module = format!(
        r#"
(module
  (import "fortunecookie:broker-fs/fs@0.1.0" "[resource-drop]restricted-directory"
    (func $drop-dir (param i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "open-primary"
    (func $open-primary (result i32)))
  (import "fortunecookie:broker-fs/fs@0.1.0" "[method]restricted-directory.list"
    (func $list (param i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (data (i32.const 200) "{bytes}")
  (global $bump (mut i32) (i32.const 256))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $ret i32)
    global.get $bump
    local.set $ret
    global.get $bump
    local.get 3
    i32.add
    global.set $bump
    local.get $ret)
  (func (export "run") (result i32)
    (local $handle i32)
    (local $result i32)
    call $open-primary
    local.set $handle
    local.get $handle
    i32.const 200
    i32.const {len}
    i32.const 128
    call $list
    (block $done (result i32)
      (block $err
        (br_if $err (i32.load8_u (i32.const 128)))
        i32.const 0
        br $done)
      i32.const 132
      i32.load8_u
      i32.const 1
      i32.add)
    local.set $result
    local.get $handle
    call $drop-dir
    local.get $result)
)
"#
    );
    wrap_guest_module(&module)
}

// -------------------------------------------------------------------------
// End-to-end driver.
// -------------------------------------------------------------------------

/// Instantiate `bytes` into a fresh store containing `host` and invoke
/// the `run` export.
fn run_guest(bytes: &[u8], host: FilesystemBrokerHost) -> i32 {
    let engine = Engine::default();
    let component = Component::new(&engine, bytes).expect("component parse");
    let mut linker: Linker<FilesystemBrokerHost> = Linker::new(&engine);
    add_to_linker(&mut linker).expect("attach fs");
    let mut store = Store::new(&engine, host);
    let broker = BrokerFsGuest::instantiate(&mut store, &component, &linker).expect("instantiate");
    broker.call_run(&mut store).expect("call run")
}

// -------------------------------------------------------------------------
// Host-side unit tests.
// -------------------------------------------------------------------------

#[test]
fn fs_error_to_wit_maps_every_variant() {
    // A guard against the guest-visible error surface silently changing.
    // The generated `WitFsError` does not derive PartialEq (bindgen
    // outputs plain enums), so we assert per-variant with `matches!`.
    let na = fs_error_to_wit(fc_broker_fs::FsBrokerError::NotAuthorised(
        fc_broker_fs::FsOp::Read,
    ));
    match na {
        WitFsError::NotAuthorised(op) => assert_eq!(op, "read"),
        other => panic!("expected NotAuthorised, got {other:?}"),
    }

    let pe = fs_error_to_wit(fc_broker_fs::FsBrokerError::PathEscape(
        std::path::PathBuf::from("/etc/passwd"),
    ));
    match pe {
        WitFsError::PathEscape(p) => assert_eq!(p, "/etc/passwd"),
        other => panic!("expected PathEscape, got {other:?}"),
    }

    let sb = fs_error_to_wit(fc_broker_fs::FsBrokerError::SymlinkNotAllowed(
        std::path::PathBuf::from("link"),
    ));
    match sb {
        WitFsError::SymlinkBlocked(p) => assert_eq!(p, "link"),
        other => panic!("expected SymlinkBlocked, got {other:?}"),
    }

    let dl = fs_error_to_wit(fc_broker_fs::FsBrokerError::DescriptorLimitReached(3));
    match dl {
        WitFsError::DescriptorLimitReached(cap) => assert_eq!(cap, 3),
        other => panic!("expected DescriptorLimitReached, got {other:?}"),
    }

    let btl = fs_error_to_wit(fc_broker_fs::FsBrokerError::BodyTooLarge {
        limit: 100,
        actual: 500,
    });
    match btl {
        WitFsError::BodyTooLarge(msg) => {
            assert!(msg.contains("500") && msg.contains("100"), "got {msg:?}");
        }
        other => panic!("expected BodyTooLarge, got {other:?}"),
    }

    let dne = fs_error_to_wit(fc_broker_fs::FsBrokerError::DirectoryNotEmpty(
        std::path::PathBuf::from("some/subdir"),
    ));
    match dne {
        WitFsError::DirectoryNotEmpty(p) => assert_eq!(p, "some/subdir"),
        other => panic!("expected DirectoryNotEmpty, got {other:?}"),
    }

    let io = fs_error_to_wit(fc_broker_fs::FsBrokerError::Io(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "denied",
    )));
    match io {
        WitFsError::Io(msg) => assert!(msg.contains("denied"), "got {msg:?}"),
        other => panic!("expected Io, got {other:?}"),
    }

    // Materialise-time errors (should never reach an I/O call) fold
    // into `io(...)` with a message that names the underlying failure.
    let fallback = fs_error_to_wit(fc_broker_fs::FsBrokerError::MissingConstraint("root"));
    match fallback {
        WitFsError::Io(msg) => assert!(msg.contains("root"), "got {msg:?}"),
        other => panic!("expected Io fallback, got {other:?}"),
    }
}

#[test]
fn grant_directory_returns_a_valid_handle() {
    // Host-side smoke: FilesystemBrokerHost::insert accepts a
    // materialised directory + grant and returns a Resource handle
    // through the ResourceTable, and the primary template is
    // recoverable afterwards.
    let dir = make_dir();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["read"], None);
    let mut host = FilesystemBrokerHost::new();
    assert_eq!(host.template_count(), 0);
    let handle = host.insert(rd, grant.clone()).expect("insert");
    // The Resource handle is guest-owned; the host must not have hung
    // onto it as an owned handle.
    assert!(handle.owned());
    assert_eq!(host.template_count(), 1);
    let (_, stored_grant) = host.primary_template().expect("primary");
    assert_eq!(stored_grant, &grant);
}

// -------------------------------------------------------------------------
// End-to-end wasm tests.
// -------------------------------------------------------------------------

#[test]
fn guest_reads_file_via_broker() {
    // FC-0011 §Read: a grant with the `read` op materialised over a
    // tempdir. A guest imports the fs interface and reads
    // "hello.txt". Expect return value 0 (success).
    let dir = make_dir();
    std::fs::write(dir.path().join("hello.txt"), b"cookie-crumbs").unwrap();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["read"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = read_file_guest("hello.txt");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 0, "guest should observe result::ok");
}

#[test]
fn guest_read_unauthorised_op_surfaces_not_authorised() {
    // Grant only has stat — a guest that tries to read must see
    // fs-error::not-authorised, i.e. return value 1.
    let dir = make_dir();
    std::fs::write(dir.path().join("hello.txt"), b"nope").unwrap();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["stat"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = read_file_guest("hello.txt");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 1, "expected not-authorised (variant disc 0)");
}

#[test]
fn guest_stat_ok() {
    let dir = make_dir();
    std::fs::write(dir.path().join("info.txt"), b"12345").unwrap();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["stat"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = stat_guest("info.txt");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 0, "stat should succeed and return ok");
}

#[test]
fn guest_stat_unauthorised_op_returns_not_authorised() {
    // Grant with only `read`; guest calls stat.
    let dir = make_dir();
    std::fs::write(dir.path().join("info.txt"), b"12345").unwrap();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["read"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = stat_guest("info.txt");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 1, "stat requires stat op — expect not-authorised");
}

#[test]
fn guest_list_ok() {
    let dir = make_dir();
    std::fs::write(dir.path().join("a.txt"), b"a").unwrap();
    std::fs::write(dir.path().join("b.txt"), b"b").unwrap();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["list"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = list_guest(".");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 0, "list on root should succeed");
}

#[test]
fn path_escape_via_dot_dot_returns_error() {
    // Guest tries "../outside" — the RestrictedDirectory should reject
    // it lexically, yielding fs-error::path-escape (variant disc 1),
    // encoded as 2 in the guest's return convention.
    let dir = make_dir();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["read"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = read_file_guest("../outside");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 2, "expected path-escape (variant disc 1)");
}

#[test]
fn path_escape_via_absolute_returns_error() {
    let dir = make_dir();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["read"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = read_file_guest("/etc/passwd");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 2, "absolute paths must be rejected as path-escape");
}

#[test]
fn read_missing_file_surfaces_io_error() {
    // The file doesn't exist inside the granted directory. The broker's
    // resolve_existing calls std::fs::canonicalize which returns
    // NotFound — surfaces as fs-error::io (variant disc 4), encoded as
    // 5 in the guest's return convention.
    let dir = make_dir();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["read"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = read_file_guest("does-not-exist.txt");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 5, "expected io (variant disc 4)");
}

#[test]
fn two_guests_each_with_own_grant_are_isolated() {
    // Two stores, each with a different tempdir. Store A's guest reads
    // "a.txt" (present in tempdir A), store B's guest reads "b.txt"
    // (present in tempdir B). Both must succeed independently — and
    // the wasmtime ResourceTable is store-local, so there is no way
    // for a handle in store A to reach the RestrictedDirectory in
    // store B.
    let dir_a = make_dir();
    let dir_b = make_dir();
    std::fs::write(dir_a.path().join("a.txt"), b"a").unwrap();
    std::fs::write(dir_b.path().join("b.txt"), b"b").unwrap();

    let (rd_a, grant_a) = make_dir_and_grant(dir_a.path(), &["read"], None);
    let (rd_b, grant_b) = make_dir_and_grant(dir_b.path(), &["read"], None);

    let mut host_a = FilesystemBrokerHost::new();
    host_a.insert(rd_a, grant_a).unwrap();
    let mut host_b = FilesystemBrokerHost::new();
    host_b.insert(rd_b, grant_b).unwrap();

    let bytes_a = read_file_guest("a.txt");
    let bytes_b = read_file_guest("b.txt");
    assert_eq!(run_guest(&bytes_a, host_a), 0, "A can read its own file");
    assert_eq!(run_guest(&bytes_b, host_b), 0, "B can read its own file");

    // Cross-directory attempt: guest that expects "a.txt" run against
    // a host that only carries dir_b. Should fail: canonicalize can't
    // resolve "a.txt" against dir_b's root → io error.
    let dir_b2 = make_dir();
    std::fs::write(dir_b2.path().join("b.txt"), b"b").unwrap();
    let (rd_b2, grant_b2) = make_dir_and_grant(dir_b2.path(), &["read"], None);
    let mut host_wrong = FilesystemBrokerHost::new();
    host_wrong.insert(rd_b2, grant_b2).unwrap();
    let bytes_want_a = read_file_guest("a.txt");
    let ret = run_guest(&bytes_want_a, host_wrong);
    assert_eq!(
        ret, 5,
        "reading 'a.txt' against a directory that doesn't contain it should surface io",
    );
}

#[test]
fn descriptor_limit_reached_surfaces_error() {
    // Set the cap to 0 — every I/O call must trip the descriptor
    // budget. fs-error::descriptor-limit-reached is variant disc 3,
    // so the guest returns 4.
    let dir = make_dir();
    std::fs::write(dir.path().join("hot.txt"), b"warm").unwrap();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["read"], Some(0));
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = read_file_guest("hot.txt");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 4, "expected descriptor-limit-reached (variant disc 3)");
}

#[test]
fn open_primary_before_insert_traps() {
    // Guest calls open-primary against a host with zero templates —
    // the host returns an error, wasmtime surfaces it as a trap, and
    // the executor bubbles it back to the caller. The `run` call
    // therefore returns `Err(_)` from call_run.
    let dir = make_dir();
    std::fs::write(dir.path().join("hello.txt"), b"hi").unwrap();
    let (_rd, _grant) = make_dir_and_grant(dir.path(), &["read"], None);

    let bytes = read_file_guest("hello.txt");
    let host = FilesystemBrokerHost::new(); // no insert

    let engine = Engine::default();
    let component = Component::new(&engine, &bytes).expect("component parse");
    let mut linker: Linker<FilesystemBrokerHost> = Linker::new(&engine);
    add_to_linker(&mut linker).expect("attach fs");
    let mut store = Store::new(&engine, host);
    let broker = BrokerFsGuest::instantiate(&mut store, &component, &linker).expect("instantiate");
    let err = broker.call_run(&mut store).expect_err("call must trap");
    // `wasmtime::Error` renders a backtrace at the top level; the
    // context we set via `wasmtime::Error::msg` is chained below.
    // Format with `{err:?}` to walk the anyhow error chain — the
    // Debug impl includes every `.context(...)` layer.
    let debug = format!("{err:?}");
    assert!(
        debug.contains("open-primary") || debug.contains("provisioned"),
        "trap chain should identify open-primary, got {debug}",
    );
}

// -------------------------------------------------------------------------
// Compile-time invariants.
// -------------------------------------------------------------------------

/// FilesystemBrokerHost must be `Send` so it can live in a wasmtime
/// `Store<T>` in async contexts and be moved across threads. Compile-
/// time check; no runtime cost.
#[test]
fn host_is_send() {
    fn assert_send<T: Send>() {}
    assert_send::<FilesystemBrokerHost>();
    assert_send::<super::RestrictedDirectoryResource>();
}

// -------------------------------------------------------------------------
// grant-directory tests.
//
// These build a WIT `effective-grant` record inside the guest's linear
// memory and pass it through `grant-directory`, exercising the
// guest-supplied materialisation path. The tests deliberately avoid
// pre-seeding a template via `FilesystemBrokerHost::insert` — the
// grant they exercise comes entirely from the guest.
// -------------------------------------------------------------------------

#[test]
fn guest_calls_grant_directory_and_reads_file() {
    // No pre-populated grants — the guest constructs an effective-grant
    // with root=tempdir + Read op via grant-directory, then reads
    // "hello.txt" through the returned handle.
    let dir = make_dir();
    std::fs::write(dir.path().join("hello.txt"), b"guest-authored").unwrap();
    let wit_grant = ok_wit_grant(dir.path(), vec!["read"]);

    let host = FilesystemBrokerHost::new();
    assert_eq!(host.template_count(), 0);

    let bytes = grant_directory_then_read_file_guest(&wit_grant, 0, "hello.txt");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 0, "grant-directory + read-file should both succeed");
}

#[test]
fn grant_directory_wrong_interface_returns_error() {
    // interface = wasi:http/types@0.2.6 — materialise fails
    // WrongInterface, which fs_error_to_wit folds into fs-error::io.
    // The io variant is disc 4 -> guest returns 5.
    let dir = make_dir();
    let mut wit_grant = ok_wit_grant(dir.path(), vec!["read"]);
    wit_grant.interface_package = "http";

    let bytes = grant_directory_only_guest(&wit_grant, 0);
    let ret = run_guest(&bytes, FilesystemBrokerHost::new());
    assert_eq!(
        ret, 5,
        "wrong-interface must surface as fs-error::io (disc 4)"
    );
}

#[test]
fn grant_directory_missing_root_constraint_returns_error() {
    // root = empty string. materialise calls canonicalize("") which
    // returns NotFound, then maps to FsBrokerError::PathEscape and
    // through fs_error_to_wit to fs-error::path-escape (disc 1) -> 2.
    let dir = make_dir();
    let mut wit_grant = ok_wit_grant(dir.path(), vec!["read"]);
    wit_grant.root = String::new();

    let bytes = grant_directory_only_guest(&wit_grant, 0);
    let ret = run_guest(&bytes, FilesystemBrokerHost::new());
    assert_eq!(
        ret, 2,
        "empty root canonicalizes to NotFound -> PathEscape (disc 1)"
    );
}

#[test]
fn grant_directory_expired() {
    // expires_at < now -> FsBrokerError::Expired, folded to fs-error::io (5).
    let dir = make_dir();
    let mut wit_grant = ok_wit_grant(dir.path(), vec!["read"]);
    wit_grant.expires_at = Some(100);

    let bytes = grant_directory_only_guest(&wit_grant, 200);
    let ret = run_guest(&bytes, FilesystemBrokerHost::new());
    assert_eq!(ret, 5, "expired grant folds to fs-error::io (disc 4)");
}

#[test]
fn grant_directory_read_via_returned_handle_authorised() {
    // Positive test: a grant with only `read` in operations lets the
    // returned handle serve read-file for a file that exists in the
    // grant's root. Verifies the returned handle carries the caller's
    // authorised op set intact.
    let dir = make_dir();
    std::fs::write(dir.path().join("payload.txt"), b"gd-authorised").unwrap();
    let wit_grant = ok_wit_grant(dir.path(), vec!["read"]);

    let bytes = grant_directory_then_read_file_guest(&wit_grant, 0, "payload.txt");
    let ret = run_guest(&bytes, FilesystemBrokerHost::new());
    assert_eq!(ret, 0, "grant-directory-issued handle must accept read");
}

// -------------------------------------------------------------------------
// Mutation-op tests (write-file / create-file / remove via open-primary).
// -------------------------------------------------------------------------

#[test]
fn guest_writes_file_ok() {
    // Grant with write op; guest writes a payload to a new file and
    // the host verifies the on-disk contents.
    let dir = make_dir();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["write"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = write_file_via_open_primary_guest("out.txt", b"broker-payload");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 0, "write-file with write op should succeed");

    let written = std::fs::read(std::fs::canonicalize(dir.path()).unwrap().join("out.txt"))
        .expect("guest-written file must exist");
    assert_eq!(written, b"broker-payload");
}

#[test]
fn guest_write_unauthorised() {
    // Grant with read only; guest attempts write-file. Must see
    // fs-error::not-authorised (disc 0) -> 1.
    let dir = make_dir();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["read"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = write_file_via_open_primary_guest("out.txt", b"nope");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 1, "read-only grant must reject write-file");
    // And the file must NOT exist.
    assert!(!std::fs::canonicalize(dir.path())
        .unwrap()
        .join("out.txt")
        .exists());
}

#[test]
fn guest_creates_file_ok() {
    // Grant with create op; guest calls create-file. Host asserts the
    // file exists on disk afterwards.
    let dir = make_dir();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["create"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = create_file_via_open_primary_guest("fresh.txt");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 0, "create-file with create op should succeed");

    assert!(std::fs::canonicalize(dir.path())
        .unwrap()
        .join("fresh.txt")
        .exists());
}

#[test]
fn guest_removes_file_ok() {
    // Grant with remove op; pre-populate the file, guest removes it.
    let dir = make_dir();
    std::fs::write(dir.path().join("gone.txt"), b"x").unwrap();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["remove"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = remove_via_open_primary_guest("gone.txt");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 0, "remove with remove op should succeed");

    assert!(!std::fs::canonicalize(dir.path())
        .unwrap()
        .join("gone.txt")
        .exists());
}

#[test]
fn guest_remove_unauthorised() {
    // Grant with read only; guest tries to remove. Not authorised (1).
    let dir = make_dir();
    std::fs::write(dir.path().join("gone.txt"), b"x").unwrap();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["read"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = remove_via_open_primary_guest("gone.txt");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 1, "read-only grant must reject remove");
    // File still present.
    assert!(std::fs::canonicalize(dir.path())
        .unwrap()
        .join("gone.txt")
        .exists());
}

#[test]
fn guest_write_path_escape() {
    // Grant with write op; guest tries to write "../outside". The
    // lexical escape check rejects it before any bytes hit disk,
    // surfacing fs-error::path-escape (disc 1) -> encoded 2.
    let dir = make_dir();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["write"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = write_file_via_open_primary_guest("../outside", b"nope");
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 2, "path escape must surface as path-escape");
}

#[test]
fn guest_write_body_too_large() {
    // A grant carrying max-body-bytes=8 must refuse a 32-byte payload
    // with fs-error::body-too-large (disc 5) — encoded as 6 in the
    // guest's return convention.
    let dir = make_dir();
    let mut constraints = vec![
        Constraint::StringValue(
            CONSTRAINT_ROOT.into(),
            dir.path().to_string_lossy().into_owned(),
        ),
        Constraint::BooleanValue(CONSTRAINT_FOLLOW_SYMLINKS.into(), false),
        Constraint::IntegerValue(fc_broker_fs::CONSTRAINT_MAX_BODY_BYTES.into(), 8),
    ];
    // Silence the unused mut warning if the branch above ever changes;
    // constraints is mutable because we still want future tests to be
    // able to inject additional entries by push.
    let _ = &mut constraints;
    let grant = EffectiveGrant {
        interface: parse_iface(WASI_FILESYSTEM_TYPES),
        resource: Some(DESCRIPTOR_RESOURCE.into()),
        operations: vec!["write".into()],
        constraints,
        expires_at: None,
        provenance: provenance(),
        capability_ref: None,
    };
    let rd = RestrictedDirectory::materialise(&grant, 0).expect("materialise capped grant");
    assert_eq!(rd.max_body_bytes(), Some(8));

    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = write_file_via_open_primary_guest("big.bin", &[0u8; 32]);
    let ret = run_guest(&bytes, host);
    assert_eq!(ret, 6, "over-cap payload must surface as body-too-large");
}

#[test]
fn guest_create_file_already_exists_surfaces_io() {
    // Pre-populate the file, then have a guest with the create op call
    // create-file on it. `create_new` fires AlreadyExists, which flows
    // to fs-error::io (disc 4) -> encoded 5.
    let dir = make_dir();
    std::fs::write(dir.path().join("collide.txt"), b"already here").unwrap();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["create"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = create_file_via_open_primary_guest("collide.txt");
    let ret = run_guest(&bytes, host);
    assert_eq!(
        ret, 5,
        "create-file on an existing path must surface as io (AlreadyExists)"
    );
}

#[test]
fn guest_remove_nonexistent_surfaces_io() {
    // Grant with remove op; guest asks for a path that doesn't exist.
    // resolve_existing calls canonicalize -> NotFound -> fs-error::io
    // (disc 4) -> encoded 5.
    let dir = make_dir();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["remove"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = remove_via_open_primary_guest("does-not-exist");
    let ret = run_guest(&bytes, host);
    assert_eq!(
        ret, 5,
        "remove of a nonexistent path must surface as io (NotFound)"
    );
}

#[test]
fn guest_remove_non_empty_directory_surfaces_directory_not_empty() {
    // Populate a subdirectory with a child, then ask a guest with the
    // remove op to unlink the subdirectory. The pure-Rust broker refuses
    // with DirectoryNotEmpty; the WIT surface uses fs-error variant
    // disc 6 -> encoded 7 in the guest's return convention.
    let dir = make_dir();
    let sub = dir.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("child.txt"), b"child").unwrap();
    let (rd, grant) = make_dir_and_grant(dir.path(), &["remove"], None);
    let mut host = FilesystemBrokerHost::new();
    host.insert(rd, grant).unwrap();

    let bytes = remove_via_open_primary_guest("sub");
    let ret = run_guest(&bytes, host);
    assert_eq!(
        ret, 7,
        "non-empty directory removal must surface as directory-not-empty"
    );
    // Directory + child still present.
    assert!(sub.join("child.txt").exists());
}

// Suppress unused-warning: keep the BTreeMap import for future config
// tests. Referenced here to prove it stays consumed.
const _: fn() -> BTreeMap<String, String> = BTreeMap::new;
