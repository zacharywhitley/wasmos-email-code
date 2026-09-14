//! `wasi:filesystem/types@0.2` + `wasi:filesystem/preopens@0.2` safe
//! wrappers over the `wasip2:host/primitives` filesystem leaves.
//!
//! The extern-C surface itself lives in
//! [`wasi_p2_common::generated_host_primitives`] and is auto-generated
//! from `wit/host-primitives.wit`. This crate layers idiomatic Rust on
//! top of that scalar C ABI so callers do not have to deal with
//! `(ptr, len)` pairs, negative-int error codes, or the packed 24-byte
//! `fs-stat` payload.
//!
//! ## Shape proof
//!
//! Same pattern as `wasi-p2-clocks` / `wasi-p2-random`: every fallible
//! function here is a straight bounce into a single host primitive.
//! The parallel `wasi-p2-filesystem-cm` crate turns this surface into
//! a real Component Model component (see
//! `wasi-p2-filesystem-cm/src/lib.rs`).
//!
//! ## What is intentionally not here
//!
//! `wasip2:host/primitives` deliberately keeps the filesystem surface
//! small — one open, one read, one write, one close, one stat, and
//! preopen enumeration. Everything WASI adds on top (positional
//! read/write, directory entries, symlinks, timestamps, sync, advise,
//! metadata hashes, ...) is either derived in the guest or not
//! representable at all through today's primitive set and lives as an
//! `unimplemented!()` body in `wasi-p2-filesystem-cm`. Adding those
//! WASI operations means growing `wasip2:host/primitives` first, then
//! adding the safe wrapper here.
//!
//! ## Why not `#![no_std]`
//!
//! The sibling `wasi-p2-common` crate is `no_std` because the
//! extern-C surface it hosts does not need anything else. This crate
//! is compiled as a `cdylib` for the Wasm target and shares the
//! panic-handler / global-allocator wiring with `wasi-p2-clocks` and
//! `wasi-p2-random` — those wrappers deliberately depend on `std`,
//! and this one follows suit to keep the build story uniform.

use core::mem::MaybeUninit;

use wasi_p2_common::{host_primitives, HostError};

// -----------------------------------------------------------------------------
// Open flags.
//
// The host encodes `fs-open`'s `open-flags` as a scalar u32 bitmask
// (see `wit/host-primitives.wit`). Keep the constants here so callers
// do not have to keep the bit assignments straight themselves.
// -----------------------------------------------------------------------------

/// `bit 0 = read` — descriptor may be read from.
pub const OPEN_READ: u32 = 1 << 0;
/// `bit 1 = write` — descriptor may be written to.
pub const OPEN_WRITE: u32 = 1 << 1;
/// `bit 2 = create` — create the file if it does not exist.
pub const OPEN_CREATE: u32 = 1 << 2;
/// `bit 3 = truncate` — truncate the file to length zero on open.
pub const OPEN_TRUNCATE: u32 = 1 << 3;

// -----------------------------------------------------------------------------
// Stat.
// -----------------------------------------------------------------------------

/// Coarse-grained file kind returned by [`stat`]. Mirrors the
/// `fs-kind` variant in `wasip2:host/primitives`. The discriminant
/// values are the on-wire tag order — do not reorder without also
/// touching the Endive host and the generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum FsKind {
    /// Ordinary file.
    RegularFile = 0,
    /// Directory.
    Directory = 1,
    /// Symbolic link. Only observable if the host does not transparently
    /// follow symlinks (the current Endive shim does not, but treat
    /// this as best-effort — the primitive is deliberately minimal).
    Symlink = 2,
    /// Anything else the host can name but does not want to categorise
    /// (block devices, sockets, ...).
    Other = 3,
}

impl FsKind {
    /// Decode the four-byte kind tag in the packed `fs-stat` payload.
    /// Unknown values fall through to [`FsKind::Other`] so a
    /// host-side generator drift never panics the guest.
    #[must_use]
    pub fn from_tag(tag: u32) -> Self {
        match tag {
            0 => FsKind::RegularFile,
            1 => FsKind::Directory,
            2 => FsKind::Symlink,
            _ => FsKind::Other,
        }
    }
}

/// Decoded form of the packed 24-byte `fs-stat` payload the host
/// writes back. Layout is fixed at
/// `u32 kind_tag | u32 pad | u64 size | u64 mtime_ns` — see
/// `compile_fs_stat` in `tools/host-primitives-codegen/src/main.rs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatInfo {
    /// Coarse file kind.
    pub kind: FsKind,
    /// Byte length for regular files. Zero for anything else the host
    /// does not report a size for.
    pub size_bytes: u64,
    /// Last modification time, in nanoseconds since the Unix epoch.
    pub mtime_ns: u64,
}

// -----------------------------------------------------------------------------
// Safe wrappers.
// -----------------------------------------------------------------------------

/// Open `path` under preopened directory `dir` with `open_flags`
/// (any combination of the `OPEN_*` constants). Returns an opaque
/// descriptor id the guest can pass to [`read`] / [`write`] / [`stat`]
/// / [`close`].
pub fn open(dir: u32, path: &str, open_flags: u32) -> Result<u32, HostError> {
    let rc = unsafe { host_primitives::fs_open(dir, path.as_ptr(), path.len() as u32, open_flags) };
    if rc >= 0 {
        Ok(rc as u32)
    } else {
        Err(HostError::from_c_code(rc))
    }
}

/// Read up to `max_len` bytes from the descriptor at its current
/// offset. An empty vec means EOF.
pub fn read(fd: u32, max_len: usize) -> Result<Vec<u8>, HostError> {
    let mut buf: Vec<u8> = vec![0u8; max_len];
    let rc = unsafe { host_primitives::fs_read(fd, buf.as_mut_ptr(), max_len as u32) };
    if rc < 0 {
        return Err(HostError::from_c_code(rc));
    }
    buf.truncate(rc as usize);
    Ok(buf)
}

/// Write `bytes` to the descriptor at its current offset. Returns the
/// number of bytes the host accepted (may be less than `bytes.len()`;
/// callers are expected to loop until the buffer is drained).
pub fn write(fd: u32, bytes: &[u8]) -> Result<u32, HostError> {
    let rc = unsafe { host_primitives::fs_write(fd, bytes.as_ptr(), bytes.len() as u32) };
    if rc >= 0 {
        Ok(rc as u32)
    } else {
        Err(HostError::from_c_code(rc))
    }
}

/// Release the descriptor. After this call the host is free to
/// invalidate `fd`; using it again is a host-classified error.
pub fn close(fd: u32) -> Result<(), HostError> {
    let rc = unsafe { host_primitives::fs_close(fd) };
    if rc >= 0 {
        Ok(())
    } else {
        Err(HostError::from_c_code(rc))
    }
}

/// Flush pending writes for `fd` to durable storage (data + metadata).
/// Mirrors POSIX `fsync`.  Added in step 1 of the fs primitives
/// rollout (see `docs/host-primitives-fs-sockets.md` §3.1).
pub fn sync(fd: u32) -> Result<(), HostError> {
    let rc = unsafe { host_primitives::fs_sync(fd) };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Flush pending writes for `fd` — data only, metadata skipped.
/// Mirrors POSIX `fdatasync`.
pub fn sync_data(fd: u32) -> Result<(), HostError> {
    let rc = unsafe { host_primitives::fs_sync_data(fd) };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Set the length of `fd` to `size` bytes.  Extends with zero bytes
/// when `size` exceeds the current length; truncates otherwise.
/// Mirrors POSIX `ftruncate`.
pub fn truncate(fd: u32, size: u64) -> Result<(), HostError> {
    let rc = unsafe { host_primitives::fs_truncate(fd, size) };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Create a directory at `path` under preopened directory `dir`.
/// Mirrors POSIX `mkdirat`.  Fails if `path` already exists (any
/// kind — file, directory, symlink).
pub fn mkdir_at(dir: u32, path: &str) -> Result<(), HostError> {
    let rc = unsafe {
        host_primitives::fs_mkdir_at(dir, path.as_ptr(), path.len() as u32)
    };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Remove a file at `path` under `dir`.  Mirrors POSIX `unlinkat`
/// with `flag == 0`.  Fails if `path` is a directory (use
/// [`rmdir_at`] instead) or doesn't exist.
pub fn unlink_at(dir: u32, path: &str) -> Result<(), HostError> {
    let rc = unsafe {
        host_primitives::fs_unlink_at(dir, path.as_ptr(), path.len() as u32)
    };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Remove a directory at `path` under `dir`.  Mirrors POSIX
/// `unlinkat` with `AT_REMOVEDIR`.  Fails if the directory is
/// non-empty or `path` isn't a directory.
pub fn rmdir_at(dir: u32, path: &str) -> Result<(), HostError> {
    let rc = unsafe {
        host_primitives::fs_rmdir_at(dir, path.as_ptr(), path.len() as u32)
    };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Rename an entry from `(from_dir, from_path)` to `(to_dir, to_path)`.
/// Mirrors POSIX `renameat`.  Behaviour when `to_path` exists is
/// host-defined (some hosts atomically replace, others fail).
pub fn rename_at(
    from_dir: u32,
    from_path: &str,
    to_dir: u32,
    to_path: &str,
) -> Result<(), HostError> {
    let rc = unsafe {
        host_primitives::fs_rename_at(
            from_dir,
            from_path.as_ptr(),
            from_path.len() as u32,
            to_dir,
            to_path.as_ptr(),
            to_path.len() as u32,
        )
    };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Positional read: read up to `max_len` bytes from `fd` starting at
/// `offset`, without moving the descriptor's current position.
/// Mirrors POSIX `pread`.  Added in step 2-tail of the fs primitives
/// rollout (see `docs/host-primitives-fs-sockets.md` §3.1).
pub fn pread(fd: u32, offset: u64, max_len: usize) -> Result<Vec<u8>, HostError> {
    let mut buf: Vec<u8> = vec![0u8; max_len];
    let rc = unsafe {
        host_primitives::fs_pread(fd, offset, buf.as_mut_ptr(), max_len as u32)
    };
    if rc < 0 {
        return Err(HostError::from_c_code(rc));
    }
    buf.truncate(rc as usize);
    Ok(buf)
}

/// Positional write: write `bytes` to `fd` starting at `offset`,
/// without moving the descriptor's current position.  Mirrors POSIX
/// `pwrite`.  Returns the number of bytes accepted.
pub fn pwrite(fd: u32, offset: u64, bytes: &[u8]) -> Result<u32, HostError> {
    let rc = unsafe {
        host_primitives::fs_pwrite(fd, offset, bytes.as_ptr(), bytes.len() as u32)
    };
    if rc >= 0 { Ok(rc as u32) } else { Err(HostError::from_c_code(rc)) }
}

/// Create a symbolic link at `link_path` under `dir` pointing at
/// `target_path` (stored verbatim — no resolution).  Mirrors POSIX
/// `symlinkat`.  Fails on backends without symlink support with an
/// `internal` host-error (no `unsupported` arm on host-error yet).
pub fn symlink_at(dir: u32, target_path: &str, link_path: &str) -> Result<(), HostError> {
    let rc = unsafe {
        host_primitives::fs_symlink_at(
            dir,
            target_path.as_ptr(),
            target_path.len() as u32,
            link_path.as_ptr(),
            link_path.len() as u32,
        )
    };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Create a hard link at `(to_dir, to_path)` referring to the same
/// inode as `(from_dir, from_path)`.  Mirrors POSIX `linkat`; the
/// `follow_symlinks` flag selects `AT_SYMLINK_FOLLOW` behaviour when
/// `from_path` is itself a symlink (true → link the target inode,
/// false → link the symlink itself).
pub fn link_at(
    from_dir: u32,
    from_path: &str,
    follow_symlinks: bool,
    to_dir: u32,
    to_path: &str,
) -> Result<(), HostError> {
    let rc = unsafe {
        host_primitives::fs_link_at(
            from_dir,
            from_path.as_ptr(),
            from_path.len() as u32,
            u32::from(follow_symlinks),
            to_dir,
            to_path.as_ptr(),
            to_path.len() as u32,
        )
    };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Read the target of the symbolic link at `path` under `dir`.
/// Returns the raw target string exactly as stored by the host.
/// Mirrors POSIX `readlinkat`.  Added in step 3 of the fs primitives
/// rollout (see `docs/host-primitives-fs-sockets.md` §3.1).
pub fn readlink_at(dir: u32, path: &str) -> Result<String, HostError> {
    // Size the buffer via `_len`, then read.
    let len_rc = unsafe {
        host_primitives::fs_readlink_at_len(dir, path.as_ptr(), path.len() as u32)
    };
    if len_rc < 0 {
        return Err(HostError::from_c_code(len_rc));
    }
    let cap = len_rc as usize;
    let mut buf: Vec<u8> = vec![0u8; cap];
    let n = unsafe {
        host_primitives::fs_readlink_at_read(
            dir,
            path.as_ptr(),
            path.len() as u32,
            buf.as_mut_ptr(),
            cap as u32,
        )
    };
    buf.truncate(n as usize);
    String::from_utf8(buf).map_err(|_| HostError::Internal("readlink target not utf-8".into()))
}

/// Set the access + modification times on `fd` in nanoseconds since
/// the Unix epoch.  Passing `u64::MAX` on either field preserves the
/// current value (UTIME_OMIT-equivalent).  Backs
/// wasi:filesystem/descriptor.set-times.
pub fn set_times(fd: u32, atime_ns: u64, mtime_ns: u64) -> Result<(), HostError> {
    let rc = unsafe { host_primitives::fs_set_times(fd, atime_ns, mtime_ns) };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Same as [`set_times`], but resolves through the entry at `path`
/// under `dir`.  When `follow_symlinks` is true the target of any
/// symlink is stamped; when false the symlink itself is stamped where
/// the backend supports it.  Backs
/// wasi:filesystem/descriptor.set-times-at.
pub fn set_times_at(
    dir: u32,
    path: &str,
    atime_ns: u64,
    mtime_ns: u64,
    follow_symlinks: bool,
) -> Result<(), HostError> {
    let rc = unsafe {
        host_primitives::fs_set_times_at(
            dir,
            path.as_ptr(),
            path.len() as u32,
            atime_ns,
            mtime_ns,
            u32::from(follow_symlinks),
        )
    };
    if rc >= 0 { Ok(()) } else { Err(HostError::from_c_code(rc)) }
}

/// Stat the descriptor. Decodes the packed 24-byte payload the host
/// writes into `out_ptr` into a friendly [`StatInfo`].
pub fn stat(fd: u32) -> Result<StatInfo, HostError> {
    // The primitive writes `u32 kind_tag | u32 pad | u64 size | u64 mtime_ns`
    // (24 bytes total, natural alignment). Use a MaybeUninit backing
    // buffer sized 24 bytes so we avoid the small heap allocation.
    let mut raw: MaybeUninit<[u8; 24]> = MaybeUninit::uninit();
    let rc = unsafe { host_primitives::fs_stat(fd, raw.as_mut_ptr().cast::<u8>()) };
    if rc < 0 {
        return Err(HostError::from_c_code(rc));
    }
    // Safety: on success the host has written all 24 bytes.
    let raw = unsafe { raw.assume_init() };
    let kind_tag = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    // raw[4..8] is the pad slot; ignore.
    let size_bytes = u64::from_le_bytes([
        raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
    ]);
    let mtime_ns = u64::from_le_bytes([
        raw[16], raw[17], raw[18], raw[19], raw[20], raw[21], raw[22], raw[23],
    ]);
    Ok(StatInfo {
        kind: FsKind::from_tag(kind_tag),
        size_bytes,
        mtime_ns,
    })
}

/// Stat the entry at `path` under `dir`. Same 24-byte payload as
/// [`stat`], resolved through the path. `follow_symlinks` selects
/// whether a terminal symlink is followed (true) or stat'd in place
/// (false — POSIX `AT_SYMLINK_NOFOLLOW`).
pub fn stat_at(dir: u32, path: &str, follow_symlinks: bool) -> Result<StatInfo, HostError> {
    let mut raw: MaybeUninit<[u8; 24]> = MaybeUninit::uninit();
    let rc = unsafe {
        host_primitives::fs_stat_at(
            dir,
            path.as_ptr(),
            path.len() as u32,
            u32::from(follow_symlinks),
            raw.as_mut_ptr().cast::<u8>(),
        )
    };
    if rc < 0 {
        return Err(HostError::from_c_code(rc));
    }
    let raw = unsafe { raw.assume_init() };
    let kind_tag = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let size_bytes = u64::from_le_bytes([
        raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
    ]);
    let mtime_ns = u64::from_le_bytes([
        raw[16], raw[17], raw[18], raw[19], raw[20], raw[21], raw[22], raw[23],
    ]);
    Ok(StatInfo {
        kind: FsKind::from_tag(kind_tag),
        size_bytes,
        mtime_ns,
    })
}

/// Number of preopened directories the host is willing to expose. Every
/// integer in `[0, preopen_count())` is a valid `dir` argument to
/// [`open`].
#[must_use]
pub fn preopen_count() -> u32 {
    unsafe { host_primitives::fs_preopen_count() }
}

/// Fetch the human-readable name of the preopen at `index` (e.g. `"/"`).
/// The primitive is a `(len, read)` pair — see the module doc on
/// [`wasi_p2_common::generated_host_primitives`].
#[must_use]
pub fn preopen_name(index: u32) -> String {
    let len = unsafe { host_primitives::fs_preopen_name_len(index) } as usize;
    let mut buf: Vec<u8> = vec![0u8; len];
    if len > 0 {
        let written =
            unsafe { host_primitives::fs_preopen_name_read(index, buf.as_mut_ptr(), len as u32) }
                as usize;
        buf.truncate(written);
    }
    // Host promises UTF-8 for text-shaped primitives; fall back to a
    // lossy conversion rather than panic if it drifts.
    match String::from_utf8(buf) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(&e.into_bytes()).into_owned(),
    }
}

/// Materialise `(preopen_id, name)` pairs for every preopen the host
/// exposes. Convenience wrapper over [`preopen_count`] +
/// [`preopen_name`]; matches the shape
/// `wasi:filesystem/preopens.get-directories` needs.
#[must_use]
pub fn preopens() -> Vec<(u32, String)> {
    let n = preopen_count();
    let mut out: Vec<(u32, String)> = Vec::with_capacity(n as usize);
    for i in 0..n {
        out.push((i, preopen_name(i)));
    }
    out
}

#[cfg(test)]
mod tests {
    //! Host-side unit tests. The extern-C surface is stubbed to
    //! `unimplemented!()` on non-wasm targets (see
    //! `wasi_p2_common::generated_host_primitives::stubs`), so the
    //! wrappers themselves cannot be exercised here without a wasm
    //! runtime — instead we pin the two pure-data pieces the host
    //! codegen and the sandwich agree on: the `fs-kind` tag mapping
    //! and the `OPEN_*` bit assignments.
    //!
    //! If either drifts, `wasi-p2-filesystem-cm` and the Java Endive
    //! shim break in ways that would otherwise only surface at
    //! integration time — catch it here.

    use super::*;

    #[test]
    fn fs_kind_tag_layout_matches_host_wit() {
        // Order in host-primitives.wit: regular-file, directory,
        // symlink, other. Anything else falls through to Other so
        // that a future host-side widening does not trap the guest.
        assert_eq!(FsKind::from_tag(0), FsKind::RegularFile);
        assert_eq!(FsKind::from_tag(1), FsKind::Directory);
        assert_eq!(FsKind::from_tag(2), FsKind::Symlink);
        assert_eq!(FsKind::from_tag(3), FsKind::Other);
        assert_eq!(FsKind::from_tag(9999), FsKind::Other);
    }

    #[test]
    fn open_flag_bit_assignments_match_host_wit() {
        // Comment on fs-open in wit/host-primitives.wit is the source
        // of truth for the bit assignment.
        assert_eq!(OPEN_READ, 0b0001);
        assert_eq!(OPEN_WRITE, 0b0010);
        assert_eq!(OPEN_CREATE, 0b0100);
        assert_eq!(OPEN_TRUNCATE, 0b1000);
    }

    #[test]
    fn pread_pwrite_wrapper_signatures_stay_stable() {
        // Shape-only regression guard: the two wrappers must remain
        // the fn-pointer types the wasi-p2-filesystem-cm componentized
        // shim binds against. If either signature drifts (return
        // type, argument list, or lifetime), `wasi-p2-filesystem-cm`
        // stops compiling and the positional-read/write path silently
        // regresses. The stubs traps on call at host, so we bind but
        // never invoke — enough to catch the type-level regression.
        let _pread: fn(u32, u64, usize) -> Result<Vec<u8>, HostError> = pread;
        let _pwrite: fn(u32, u64, &[u8]) -> Result<u32, HostError> = pwrite;
    }
}
