//! Unit tests for the read-only wasi:filesystem shim.
//!
//! Seeds an `InMemory` ObjectStore with a few keys, wraps it in
//! `WriteTrappingObjectStore`, registers as a mount, then drives the trait
//! impls directly through a `HostState<NoopObserver>` (no wasmtime instance
//! required -- the impls are plain async methods).

use std::sync::Arc;

use object_store::memory::InMemory;
use object_store::path::Path as OsPath;
use object_store::{ObjectStore, ObjectStoreExt, PutPayload};

use crate::backends::preopens::Backend;
use crate::backends::wasi_fs_ro::{
    wasi::filesystem::preopens as wp, wasi::filesystem::types as wt,
};
use crate::state::{HostState, StateBuilder};
use crate::stats::NoopObserver;
use wasmtime_wasi::WasiCtxBuilder;

async fn seed_store(entries: &[(&str, &[u8])]) -> Arc<dyn ObjectStore> {
    let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    for (path, body) in entries {
        store
            .put(&OsPath::from(*path), PutPayload::from(body.to_vec()))
            .await
            .expect("seed put");
    }
    store
}

/// Build a `HostState` with `mounts` pre-registered on the RO registry. The
/// `store` field is a throw-away InMemory (unused by the RO fs impls).
async fn build_state(
    mounts: &[(&str, Arc<dyn ObjectStore>, Option<OsPath>)],
) -> HostState<NoopObserver> {
    let mut state = StateBuilder::new().build(Arc::new(InMemory::new()));
    for (mount_path, store, prefix) in mounts {
        let backend = Backend::read_only_object_store(store.clone(), prefix.clone());
        let mut b = WasiCtxBuilder::new();
        backend
            .register(&mut b, &mut state.ro_fs, mount_path)
            .expect("register");
    }
    state
}

#[tokio::test]
async fn preopens_returns_one_per_registered_mount() {
    let s = seed_store(&[]).await;
    let mut state = build_state(&[("/mnt/a", s.clone(), None), ("/mnt/b", s, None)]).await;
    let dirs = wp::Host::get_directories(&mut state).await;
    assert_eq!(dirs.len(), 2);
    let names: Vec<String> = dirs.iter().map(|(_, name)| name.clone()).collect();
    assert!(names.contains(&"/mnt/a".to_string()));
    assert!(names.contains(&"/mnt/b".to_string()));
}

#[tokio::test]
async fn get_type_and_stat_at_report_file_vs_dir() {
    let s = seed_store(&[("data/hello.txt", b"hi"), ("data/sub/nested", b"x")]).await;
    let mut state = build_state(&[("/mnt", s, None)]).await;
    let dirs = wp::Host::get_directories(&mut state).await;
    let (root, _) = dirs.into_iter().next().unwrap();

    // Root -> Directory.
    let t = wt::HostDescriptor::get_type(&mut state, Resource::new_own(root.rep()))
        .await
        .expect("get_type root");
    assert_eq!(t, wt::DescriptorType::Directory);

    // Stat a concrete file.
    let s1 = wt::HostDescriptor::stat_at(
        &mut state,
        Resource::new_own(root.rep()),
        wt::PathFlags::empty(),
        "data/hello.txt".to_string(),
    )
    .await
    .expect("stat_at file");
    assert_eq!(s1.type_, wt::DescriptorType::RegularFile);
    assert_eq!(s1.size, 2);

    // Stat a synthesized directory (prefix with children).
    let s2 = wt::HostDescriptor::stat_at(
        &mut state,
        Resource::new_own(root.rep()),
        wt::PathFlags::empty(),
        "data".to_string(),
    )
    .await
    .expect("stat_at dir");
    assert_eq!(s2.type_, wt::DescriptorType::Directory);

    // Missing entry.
    let e = wt::HostDescriptor::stat_at(
        &mut state,
        Resource::new_own(root.rep()),
        wt::PathFlags::empty(),
        "nope".to_string(),
    )
    .await
    .expect_err("stat_at missing");
    assert_eq!(e, wt::ErrorCode::NoEntry);
}

#[tokio::test]
async fn open_at_and_read_roundtrip() {
    let s = seed_store(&[("hello.txt", b"hello world")]).await;
    let mut state = build_state(&[("/mnt", s, None)]).await;
    let dirs = wp::Host::get_directories(&mut state).await;
    let (root, _) = dirs.into_iter().next().unwrap();

    let fd = wt::HostDescriptor::open_at(
        &mut state,
        Resource::new_own(root.rep()),
        wt::PathFlags::empty(),
        "hello.txt".to_string(),
        wt::OpenFlags::empty(),
        wt::DescriptorFlags::READ,
    )
    .await
    .expect("open_at");
    let (bytes, eof) = wt::HostDescriptor::read(&mut state, fd, 1024, 0)
        .await
        .expect("read");
    assert_eq!(bytes, b"hello world");
    assert!(eof);
}

#[tokio::test]
async fn writes_return_not_permitted() {
    let s = seed_store(&[("f", b"x")]).await;
    let mut state = build_state(&[("/mnt", s, None)]).await;
    let dirs = wp::Host::get_directories(&mut state).await;
    let (root, _) = dirs.into_iter().next().unwrap();

    let fd = wt::HostDescriptor::open_at(
        &mut state,
        Resource::new_own(root.rep()),
        wt::PathFlags::empty(),
        "f".to_string(),
        wt::OpenFlags::empty(),
        wt::DescriptorFlags::READ,
    )
    .await
    .expect("open_at");

    let e = wt::HostDescriptor::write(&mut state, fd, vec![1, 2, 3], 0)
        .await
        .expect_err("write must trap");
    assert_eq!(e, wt::ErrorCode::NotPermitted);
}

#[tokio::test]
async fn open_at_with_create_flag_traps() {
    let s = seed_store(&[]).await;
    let mut state = build_state(&[("/mnt", s, None)]).await;
    let dirs = wp::Host::get_directories(&mut state).await;
    let (root, _) = dirs.into_iter().next().unwrap();

    let e = wt::HostDescriptor::open_at(
        &mut state,
        Resource::new_own(root.rep()),
        wt::PathFlags::empty(),
        "new.txt".to_string(),
        wt::OpenFlags::CREATE,
        wt::DescriptorFlags::READ | wt::DescriptorFlags::WRITE,
    )
    .await
    .expect_err("CREATE must trap on RO mount");
    assert_eq!(e, wt::ErrorCode::NotPermitted);
}

#[tokio::test]
async fn read_directory_lists_files_and_subdirs() {
    let s = seed_store(&[("a.txt", b"a"), ("b.txt", b"b"), ("sub/x", b"x")]).await;
    let mut state = build_state(&[("/mnt", s, None)]).await;
    let dirs = wp::Host::get_directories(&mut state).await;
    let (root, _) = dirs.into_iter().next().unwrap();

    let stream = wt::HostDescriptor::read_directory(&mut state, Resource::new_own(root.rep()))
        .await
        .expect("read_directory");
    let mut names: Vec<(String, wt::DescriptorType)> = Vec::new();
    loop {
        match wt::HostDirectoryEntryStream::read_directory_entry(
            &mut state,
            Resource::new_own(stream.rep()),
        )
        .await
        .expect("read_directory_entry")
        {
            Some(e) => names.push((e.name, e.type_)),
            None => break,
        }
    }
    names.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        names,
        vec![
            ("a.txt".to_string(), wt::DescriptorType::RegularFile),
            ("b.txt".to_string(), wt::DescriptorType::RegularFile),
            ("sub".to_string(), wt::DescriptorType::Directory),
        ]
    );
}

#[tokio::test]
async fn prefix_scopes_the_mount_root() {
    // The store has both a "data/" prefix and a "not-visible" one; a mount
    // rooted at `data` should only see the data-side.
    let s = seed_store(&[("data/inside", b"y"), ("not-visible/x", b"z")]).await;
    let mut state = build_state(&[("/mnt", s, Some(OsPath::from("data")))]).await;
    let dirs = wp::Host::get_directories(&mut state).await;
    let (root, _) = dirs.into_iter().next().unwrap();

    // A stat_at on a file inside the prefix should succeed.
    wt::HostDescriptor::stat_at(
        &mut state,
        Resource::new_own(root.rep()),
        wt::PathFlags::empty(),
        "inside".to_string(),
    )
    .await
    .expect("inside prefix");

    // A stat_at on the outside-prefix path should be NotFound relative to
    // this mount root (it's not reachable from the mounted subtree).
    let e = wt::HostDescriptor::stat_at(
        &mut state,
        Resource::new_own(root.rep()),
        wt::PathFlags::empty(),
        "not-visible".to_string(),
    )
    .await
    .expect_err("out-of-prefix key must appear absent");
    assert_eq!(e, wt::ErrorCode::NoEntry);
}

// Import Resource here since the wt/wp imports use its Resource<> type in
// their trait signatures.
use wasmtime::component::Resource;
