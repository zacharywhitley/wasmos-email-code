//! Direct-Host-trait tests for the fs-* leaves of
//! `wasip2:host/primitives`.
//!
//! Bypasses the WIT boundary (no wasi-p3-filesystem-cm needed) — calls
//! `Host::fs_open` / `fs_write` / `fs_read` etc. directly on
//! `HostState`. Same mission and shape as `e2e_wasmos_host.rs`
//! (Layer-1 primitive direct-trait tests): fast, offline, no fixture
//! wasm required.
//!
//! What's covered:
//! - Preopen list is reported honestly via
//!   `fs-preopen-count` / `fs-preopen-name`.
//! - `fs-open` under a preopen resolves relative paths correctly and
//!   allocates fds from the disjoint [`FD_TABLE_BASE`] range.
//! - Round-trip: write → sync → close → open-for-read → read matches.
//! - Positional I/O: pwrite followed by pread returns the written
//!   bytes and does not clobber the file's current position.
//! - `fs-stat` on both a preopen id (dir) and an opened file fd.
//! - `fs-mkdir-at` / `fs-unlink-at` / `fs-rmdir-at` / `fs-rename-at`.
//! - Sandbox enforcement: `..` and absolute paths are rejected before
//!   the filesystem is touched (invalid-argument, NotFound would
//!   leak whether the escape target exists).

#![allow(deprecated)]

use std::path::PathBuf;

use wasmos_runtime::wasip2_host::wasip2::host::primitives::{FsKind, Host, HostError};
use wasmos_runtime::internal::HostState;

fn fresh_tmp() -> tempfile::TempDir {
    tempfile::tempdir().expect("mktemp")
}

fn host_with_one_preopen(name: &str, path: PathBuf) -> HostState {
    HostState::new().with_preopens(vec![(name.into(), path)])
}

#[test]
fn preopen_count_and_name_reflect_the_configured_list() {
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());
    assert_eq!(host.fs_preopen_count(), 1);
    assert_eq!(host.fs_preopen_name(0), "/");
    // Out-of-range: honest empty string rather than trap.
    assert_eq!(host.fs_preopen_name(1), "");
}

#[test]
fn write_close_reopen_read_round_trip() {
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());

    // Open for write+create+truncate (bits 1|2|3 = 0b1110 = 14).
    let fd = host
        .fs_open(0, "hello.txt".into(), 0b1110)
        .expect("open hello.txt for write");
    // Freshly-allocated fds sit above the preopen id range.
    assert!(
        fd >= 1024,
        "expected allocated fd >= FD_TABLE_BASE(1024), got {fd}"
    );

    let n = host
        .fs_write(fd, b"hello wasmos".to_vec())
        .expect("write");
    assert_eq!(n, 12);
    host.fs_sync(fd).expect("sync");
    host.fs_close(fd).expect("close");

    // Reopen read-only (bit 0 = 0b0001).
    let fd2 = host
        .fs_open(0, "hello.txt".into(), 0b0001)
        .expect("open hello.txt for read");
    let buf = host.fs_read(fd2, 1024).expect("read");
    assert_eq!(&buf, b"hello wasmos");
    // Second read at EOF returns empty.
    let eof = host.fs_read(fd2, 1024).expect("read at eof");
    assert!(eof.is_empty(), "expected EOF, got {eof:?}");
    host.fs_close(fd2).expect("close");
}

#[test]
fn pread_and_pwrite_preserve_current_position() {
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());

    // Open read+write+create+truncate.
    let fd = host
        .fs_open(0, "positional.bin".into(), 0b1111)
        .expect("open positional.bin");

    // Sequential write establishes a current position.
    let n = host
        .fs_write(fd, b"AAAA".to_vec())
        .expect("initial write");
    assert_eq!(n, 4);

    // pwrite at offset 8 (past current position 4). Should NOT move
    // the current position.
    let n = host
        .fs_pwrite(fd, 8, b"BBBB".to_vec())
        .expect("pwrite");
    assert_eq!(n, 4);

    // Fill the gap by writing at the current position (which is
    // still 4 — pwrite must not have moved it).
    let n = host
        .fs_write(fd, b"----".to_vec())
        .expect("gap write");
    assert_eq!(n, 4);

    // Now the file should read AAAA----BBBB.
    let buf = host.fs_pread(fd, 0, 16).expect("pread whole");
    assert_eq!(&buf, b"AAAA----BBBB");

    // pread at offset 8 grabs the BBBB tail.
    let buf = host.fs_pread(fd, 8, 4).expect("pread tail");
    assert_eq!(&buf, b"BBBB");

    host.fs_close(fd).expect("close");
}

#[test]
fn stat_on_preopen_id_returns_directory_kind() {
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());

    let s = host.fs_stat(0).expect("stat preopen");
    assert!(matches!(s.kind, FsKind::Directory));
}

#[test]
fn stat_on_opened_file_returns_regular_file_kind_and_size() {
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());

    let fd = host
        .fs_open(0, "sized.bin".into(), 0b1110)
        .expect("open sized.bin");
    host.fs_write(fd, vec![0u8; 42]).expect("write 42 bytes");
    let s = host.fs_stat(fd).expect("stat fd");
    assert!(matches!(s.kind, FsKind::RegularFile));
    assert_eq!(s.size_bytes, 42);
    host.fs_close(fd).expect("close");
}

#[test]
fn mkdir_unlink_rmdir_rename_at_round_trip() {
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());

    host.fs_mkdir_at(0, "subdir".into()).expect("mkdir subdir");
    assert!(tmp.path().join("subdir").is_dir());

    // Create a file inside the new dir via a two-level path.
    let fd = host
        .fs_open(0, "subdir/x.txt".into(), 0b1110)
        .expect("open subdir/x.txt");
    host.fs_write(fd, b"x".to_vec()).expect("write");
    host.fs_close(fd).expect("close");

    // Rename x.txt → y.txt within the same preopen.
    host.fs_rename_at(0, "subdir/x.txt".into(), 0, "subdir/y.txt".into())
        .expect("rename");
    assert!(tmp.path().join("subdir/y.txt").exists());
    assert!(!tmp.path().join("subdir/x.txt").exists());

    // Unlink y.txt then rmdir subdir.
    host.fs_unlink_at(0, "subdir/y.txt".into()).expect("unlink");
    host.fs_rmdir_at(0, "subdir".into()).expect("rmdir");
    assert!(!tmp.path().join("subdir").exists());
}

#[test]
fn parent_dir_escape_is_rejected_at_the_boundary() {
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());

    let err = host
        .fs_open(0, "../etc/passwd".into(), 0b0001)
        .expect_err("`..` must be rejected");
    assert!(
        matches!(err, HostError::InvalidArgument),
        "expected invalid-argument for `..`, got {err:?}"
    );
}

#[test]
fn absolute_path_is_rejected_at_the_boundary() {
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());

    let err = host
        .fs_open(0, "/etc/passwd".into(), 0b0001)
        .expect_err("absolute path must be rejected");
    assert!(
        matches!(err, HostError::InvalidArgument),
        "expected invalid-argument for absolute path, got {err:?}"
    );
}

#[test]
fn stat_at_returns_regular_file_kind_for_a_written_file() {
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());

    let fd = host
        .fs_open(0, "s.bin".into(), 0b1110)
        .expect("open s.bin");
    host.fs_write(fd, vec![0u8; 7]).expect("write 7");
    host.fs_close(fd).expect("close");

    let s = host
        .fs_stat_at(0, "s.bin".into(), true)
        .expect("stat-at s.bin");
    assert!(matches!(s.kind, FsKind::RegularFile));
    assert_eq!(s.size_bytes, 7);
}

#[test]
fn read_of_missing_file_reports_not_found() {
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());

    let err = host
        .fs_open(0, "does-not-exist".into(), 0b0001)
        .expect_err("open missing file must fail");
    assert!(
        matches!(err, HostError::NotFound),
        "expected not-found for missing file, got {err:?}"
    );
}

#[cfg(unix)]
#[test]
fn stat_at_follow_symlinks_distinguishes_link_from_target() {
    // Create a target file and a symlink; stat-at with follow=true
    // should see RegularFile of the target's size, with follow=false
    // it should see Symlink.
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());

    let fd = host
        .fs_open(0, "target.bin".into(), 0b1110)
        .expect("open target");
    host.fs_write(fd, vec![0u8; 11]).expect("write 11");
    host.fs_close(fd).expect("close");

    host.fs_symlink_at(0, "target.bin".into(), "link.bin".into())
        .expect("symlink-at");

    let followed = host
        .fs_stat_at(0, "link.bin".into(), true)
        .expect("stat-at follow=true");
    assert!(matches!(followed.kind, FsKind::RegularFile));
    assert_eq!(followed.size_bytes, 11);

    let not_followed = host
        .fs_stat_at(0, "link.bin".into(), false)
        .expect("stat-at follow=false");
    assert!(
        matches!(not_followed.kind, FsKind::Symlink),
        "expected Symlink for follow=false, got {:?}",
        not_followed.kind
    );
}

#[cfg(unix)]
#[test]
fn link_at_follow_symlinks_true_hardlinks_the_target() {
    // Set up: file `orig` + symlink `sym → orig`. hard-link
    // with follow=true from `sym` should produce a new hardlink to
    // `orig`; write to `orig`, read via the new hardlink, see the
    // update. Sanity-check by stat: the hardlink is a RegularFile
    // (not a Symlink).
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());

    let fd = host
        .fs_open(0, "orig".into(), 0b1110)
        .expect("open orig");
    host.fs_write(fd, b"v1".to_vec()).expect("write v1");
    host.fs_close(fd).expect("close");

    host.fs_symlink_at(0, "orig".into(), "sym".into())
        .expect("symlink-at");

    // follow=true: link points at orig's inode (not the symlink).
    host.fs_link_at(0, "sym".into(), true, 0, "hard".into())
        .expect("link-at follow=true");

    // Rewrite orig; hardlink must observe the change (proves it's
    // the same inode).
    let fd = host
        .fs_open(0, "orig".into(), 0b1110)
        .expect("reopen orig");
    host.fs_write(fd, b"v2".to_vec()).expect("write v2");
    host.fs_close(fd).expect("close");

    let fd = host
        .fs_open(0, "hard".into(), 0b0001)
        .expect("open hard");
    let got = host.fs_read(fd, 8).expect("read hard");
    assert_eq!(&got, b"v2");
    host.fs_close(fd).expect("close hard");

    // stat-at follow=false on `hard` — it must be a RegularFile,
    // NOT a Symlink (proving link_at followed the sym before
    // linking).
    let s = host
        .fs_stat_at(0, "hard".into(), false)
        .expect("stat-at hard");
    assert!(matches!(s.kind, FsKind::RegularFile));
}

#[cfg(unix)]
#[test]
fn symlink_at_and_readlink_at_round_trip() {
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());

    // Create the target file so the link points somewhere real. Not
    // required for symlink creation (POSIX allows dangling links) but
    // makes the test more realistic.
    let fd = host
        .fs_open(0, "target.txt".into(), 0b1110)
        .expect("open target");
    host.fs_write(fd, b"payload".to_vec()).expect("write");
    host.fs_close(fd).expect("close");

    host.fs_symlink_at(0, "target.txt".into(), "link.txt".into())
        .expect("symlink-at");

    // Reading the link back returns the target-path verbatim (no
    // resolution).
    let read = host
        .fs_readlink_at(0, "link.txt".into())
        .expect("readlink-at");
    assert_eq!(read, "target.txt");

    // Opening the link follows it and returns the target's bytes.
    let fd = host
        .fs_open(0, "link.txt".into(), 0b0001)
        .expect("open link");
    let buf = host.fs_read(fd, 32).expect("read");
    assert_eq!(&buf, b"payload");
    host.fs_close(fd).expect("close");
}

#[test]
fn link_at_creates_a_hard_link_that_shares_content() {
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());

    let fd = host
        .fs_open(0, "src.txt".into(), 0b1110)
        .expect("open src");
    host.fs_write(fd, b"shared".to_vec()).expect("write src");
    host.fs_close(fd).expect("close src");

    // follow-symlinks is ignored in the native impl; pass true to
    // match the guest-visible default.
    host.fs_link_at(0, "src.txt".into(), true, 0, "hlink.txt".into())
        .expect("link-at");

    // Modify via the original; the hard-linked path sees the change.
    let fd = host
        .fs_open(0, "src.txt".into(), 0b1110)
        .expect("reopen src for truncate+write");
    host.fs_write(fd, b"MUTATED".to_vec()).expect("write");
    host.fs_close(fd).expect("close");

    let fd = host
        .fs_open(0, "hlink.txt".into(), 0b0001)
        .expect("open hlink");
    let buf = host.fs_read(fd, 32).expect("read hlink");
    assert_eq!(&buf, b"MUTATED");
    host.fs_close(fd).expect("close hlink");
}

#[test]
fn set_times_and_set_times_at_round_trip() {
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());

    let fd = host
        .fs_open(0, "t.txt".into(), 0b1110)
        .expect("open t.txt");
    host.fs_write(fd, b"body".to_vec()).expect("write");

    // Pick a fixed timestamp — 2001-09-09 01:46:40 UTC (1_000_000_000
    // seconds since epoch). Distinct from any real mtime the mkstemp
    // dance could produce, so drift is easy to spot.
    let ns = 1_000_000_000u64 * 1_000_000_000; // 1e18
    host.fs_set_times(fd, u64::MAX, ns)
        .expect("set-times (atime preserved, mtime set)");
    let s = host.fs_stat(fd).expect("stat after set-times");
    assert_eq!(s.mtime_ns, ns, "mtime should round-trip");
    host.fs_close(fd).expect("close");

    // Now use set-times-at against the same file via path.
    let ns2 = ns + 42_000_000_000; // +42s
    host.fs_set_times_at(0, "t.txt".into(), u64::MAX, ns2, true)
        .expect("set-times-at");

    let s = host
        .fs_stat_at(0, "t.txt".into(), true)
        .expect("stat-at after set-times-at");
    assert_eq!(s.mtime_ns, ns2, "mtime via path should round-trip");
}

#[test]
fn opening_a_subdir_returns_a_fd_usable_as_at_dir() {
    // fs-open on a directory path returns a Dir fd. That fd can
    // then be passed as the `dir` argument of a -at op to resolve
    // its `path` relative to the subdir. Round-trips write via
    // the subdir fd + read via the preopen id.
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());

    // Set up: create /sub/ under the preopen so there's something
    // to open.
    host.fs_mkdir_at(0, "sub".into()).expect("mkdir sub");

    // Open the subdir via fs-open. Guest passes 0 for open_flags
    // (no r/w meaningful on a directory).
    let sub_fd = host
        .fs_open(0, "sub".into(), 0)
        .expect("open subdir returns a fd");
    assert!(
        sub_fd >= 1024,
        "expected allocated fd >= FD_TABLE_BASE(1024), got {sub_fd}"
    );

    // Now open a file UNDER the subdir via the subdir fd. This
    // exercises the FdEntry::Dir → preopen_root path.
    let file_fd = host
        .fs_open(sub_fd, "child.txt".into(), 0b1110) // write+create+truncate
        .expect("open sub/child.txt via subdir fd");
    host.fs_write(file_fd, b"payload".to_vec()).expect("write");
    host.fs_close(file_fd).expect("close file");

    // Read it back through the preopen root to confirm the write
    // landed at /sub/child.txt on disk.
    let via_preopen = host
        .fs_open(0, "sub/child.txt".into(), 0b0001) // read
        .expect("open sub/child.txt via preopen");
    let got = host.fs_read(via_preopen, 32).expect("read");
    assert_eq!(&got, b"payload");
    host.fs_close(via_preopen).expect("close via preopen");

    // Also exercise a -at op against the subdir fd — unlink the
    // child via the subdir handle.
    host.fs_unlink_at(sub_fd, "child.txt".into())
        .expect("unlink child.txt via subdir fd");
    assert!(!tmp.path().join("sub/child.txt").exists());

    host.fs_close(sub_fd).expect("close subdir fd");
}

#[test]
fn stat_on_dir_fd_reports_directory_kind() {
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());
    host.fs_mkdir_at(0, "d".into()).expect("mkdir");
    let d_fd = host.fs_open(0, "d".into(), 0).expect("open subdir");
    let s = host.fs_stat(d_fd).expect("stat subdir fd");
    assert!(matches!(s.kind, FsKind::Directory));
    host.fs_close(d_fd).expect("close");
}

#[test]
fn dir_fd_rejects_file_ops() {
    // A Dir fd is a valid `dir` argument for -at ops but must NOT
    // pass as a File fd for read/write/pread/pwrite/sync/truncate/
    // set-times. Boundary invalid-argument rather than an OS-level
    // "is a directory" surface.
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());
    host.fs_mkdir_at(0, "d".into()).expect("mkdir");
    let d_fd = host.fs_open(0, "d".into(), 0).expect("open subdir");

    // Different return types so the checks stay per-call rather than
    // trying to jam them in one iterable.
    let e = host
        .fs_read(d_fd, 1)
        .expect_err("read on Dir fd must fail");
    assert!(
        matches!(e, HostError::InvalidArgument),
        "read on Dir fd expected invalid-argument, got {e:?}"
    );
    let e = host
        .fs_write(d_fd, vec![0])
        .expect_err("write on Dir fd must fail");
    assert!(
        matches!(e, HostError::InvalidArgument),
        "write on Dir fd expected invalid-argument, got {e:?}"
    );
    host.fs_close(d_fd).expect("close");
}

#[test]
fn close_of_preopen_id_is_a_noop() {
    let tmp = fresh_tmp();
    let mut host = host_with_one_preopen("/", tmp.path().to_path_buf());
    // Repeated close on the preopen id must succeed — preopens
    // outlive the guest's close calls.
    host.fs_close(0).expect("close preopen");
    host.fs_close(0).expect("close preopen again");
    // And the preopen list is still there.
    assert_eq!(host.fs_preopen_count(), 1);
}
