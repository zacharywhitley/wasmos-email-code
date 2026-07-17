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

use super::{
    add_to_linker, fs_error_to_wit, BrokerFsGuest, FilesystemBrokerHost, WitFsError,
};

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
    }
    resource restricted-directory {
        read-file: func(rel-path: string) -> result<list<u8>, fs-error>;
        stat: func(rel-path: string) -> result<fs-metadata, fs-error>;
        %list: func(rel-path: string) -> result<list<string>, fs-error>;
    }
    open-primary: func() -> restricted-directory;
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
    let broker = BrokerFsGuest::instantiate(&mut store, &component, &linker)
        .expect("instantiate");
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
    let broker =
        BrokerFsGuest::instantiate(&mut store, &component, &linker).expect("instantiate");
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

// Suppress unused-warning: keep the BTreeMap import for future config
// tests. Referenced here to prove it stays consumed.
const _: fn() -> BTreeMap<String, String> = BTreeMap::new;
