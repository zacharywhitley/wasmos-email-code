//! Filesystem helpers used by the wasip2 primitives impl. Extracted
//! from `wasip2_host/mod.rs` unchanged.

use super::*;
use std::path::Path;

/// Convert a `std::fs::Metadata` into the wire-format `FsStatResult`
/// the wasip2:host/primitives WIT expects.
pub(super) fn metadata_to_stat(meta: &std::fs::Metadata) -> FsStatResult {
    let kind = if meta.is_file() {
        FsKind::RegularFile
    } else if meta.is_dir() {
        FsKind::Directory
    } else if meta.file_type().is_symlink() {
        FsKind::Symlink
    } else {
        FsKind::Other
    };
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    FsStatResult {
        kind,
        size_bytes: meta.len(),
        mtime_ns,
    }
}

/// Stat a host path, mapping io errors through `map_io_kind`.
pub(super) fn stat_path(p: &Path) -> Result<FsStatResult, HostError> {
    let meta = std::fs::metadata(p).map_err(|e| map_io_kind(&e))?;
    Ok(metadata_to_stat(&meta))
}

/// Positional read implementation shared by `fs-pread`. Uses
/// `Seek + Read` rather than the platform-specific `FileExt::read_at`
/// because the latter is Unix / Windows split (`std::os::unix::fs` vs
/// `std::os::windows::fs`); a seek-round-trip is portable and the
/// fd-per-op locking cost is acceptable at MVP throughput.
///
/// Preserves the file's current position — snapshots before, restores
/// after. Matches POSIX `pread` semantics.
pub(super) fn pread_impl(
    state: &mut HostState,
    fd: u32,
    offset: u64,
    max_len: u32,
) -> Result<Vec<u8>, HostError> {
    use std::io::{Read, Seek, SeekFrom};
    let entry = state
        .wasip2_fs
        .fds
        .get_mut(&fd)
        .ok_or(HostError::InvalidArgument)?;
    let FdEntry::File(file) = entry else {
        return Err(HostError::InvalidArgument);
    };
    let saved = file.stream_position().map_err(|e| map_io_kind(&e))?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| map_io_kind(&e))?;
    let mut buf = vec![0u8; max_len as usize];
    let n = file.read(&mut buf).map_err(|e| map_io_kind(&e))?;
    buf.truncate(n);
    let _ = file.seek(SeekFrom::Start(saved));
    Ok(buf)
}

/// Convert a nanoseconds-since-Unix-epoch value to
/// `Option<FileTime>` using the WIT-documented `u64::MAX = preserve`
/// convention (POSIX `UTIME_OMIT` equivalent).
pub(super) fn ns_to_filetime_opt(ns: u64) -> Option<filetime::FileTime> {
    if ns == u64::MAX {
        return None;
    }
    let secs = (ns / 1_000_000_000) as i64;
    let nsec = (ns % 1_000_000_000) as u32;
    Some(filetime::FileTime::from_unix_time(secs, nsec))
}

/// Create a symbolic link portably. On Unix the direction is a
/// straight `symlink(target, link)`. On Windows a symlink needs an
/// explicit target-kind (`symlink_file` vs `symlink_dir`); we pick
/// by stat-ing the target when it exists, falling back to
/// `symlink_file` for dangling links (matches Windows CLI `mklink`
/// default behavior).
#[cfg(unix)]
pub(super) fn symlink_impl(target: &str, link: &Path) -> Result<(), HostError> {
    std::os::unix::fs::symlink(target, link).map_err(|e| map_io_kind(&e))
}

#[cfg(windows)]
pub(super) fn symlink_impl(target: &str, link: &Path) -> Result<(), HostError> {
    // If the target exists and is a directory, use symlink_dir;
    // otherwise fall through to symlink_file. Windows treats these
    // as distinct filesystem objects, so a dangling link that later
    // resolves to a directory would be broken — the guess is
    // best-effort matching Windows conventions.
    let target_is_dir = std::fs::metadata(target)
        .map(|m| m.is_dir())
        .unwrap_or(false);
    if target_is_dir {
        std::os::windows::fs::symlink_dir(target, link)
            .map_err(|e| map_io_kind(&e))
    } else {
        std::os::windows::fs::symlink_file(target, link)
            .map_err(|e| map_io_kind(&e))
    }
}

#[cfg(not(any(unix, windows)))]
pub(super) fn symlink_impl(_target: &str, _link: &Path) -> Result<(), HostError> {
    Err(HostError::Internal(
        "fs-symlink-at: platform lacks a symlink primitive".into(),
    ))
}

/// Create a hard link with control over symlink-following on the
/// source path.
///
/// Unix path uses `libc::linkat(AT_FDCWD, from, AT_FDCWD, to,
/// flags)` — the AT_FDCWD directive tells linkat to treat the
/// paths as ordinary paths (already resolved under a preopen).
/// `AT_SYMLINK_FOLLOW` in `flags` mirrors the WIT `follow_symlinks`
/// semantic. Non-Unix falls back to `std::fs::hard_link` and the
/// flag is silently ignored — the stdlib does not expose the
/// distinction.
#[cfg(unix)]
pub(super) fn link_at_impl(from: &Path, to: &Path, follow_symlinks: bool) -> Result<(), HostError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let from_c = CString::new(from.as_os_str().as_bytes())
        .map_err(|_| HostError::InvalidArgument)?;
    let to_c = CString::new(to.as_os_str().as_bytes())
        .map_err(|_| HostError::InvalidArgument)?;
    let flags: libc::c_int = if follow_symlinks {
        libc::AT_SYMLINK_FOLLOW
    } else {
        0
    };
    // Safety: two valid NUL-terminated C strings, valid AT_FDCWD
    // sentinel, valid flags. libc::linkat returns 0 on success or
    // -1 with errno.
    let rc = unsafe {
        libc::linkat(
            libc::AT_FDCWD,
            from_c.as_ptr(),
            libc::AT_FDCWD,
            to_c.as_ptr(),
            flags,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(map_io_kind(&std::io::Error::last_os_error()))
    }
}

#[cfg(not(unix))]
pub(super) fn link_at_impl(from: &Path, to: &Path, _follow_symlinks: bool) -> Result<(), HostError> {
    // Windows stdlib doesn't expose AT_SYMLINK_FOLLOW; hard_link
    // uses whatever the platform default is. Guest sees the
    // documented caveat via the module-level docs.
    std::fs::hard_link(from, to).map_err(|e| map_io_kind(&e))
}

/// Positional write implementation shared by `fs-pwrite`. Same
/// seek-and-restore contract as [`pread_impl`].
pub(super) fn pwrite_impl(
    state: &mut HostState,
    fd: u32,
    offset: u64,
    bytes: &[u8],
) -> Result<u32, HostError> {
    use std::io::{Seek, SeekFrom, Write};
    let entry = state
        .wasip2_fs
        .fds
        .get_mut(&fd)
        .ok_or(HostError::InvalidArgument)?;
    let FdEntry::File(file) = entry else {
        return Err(HostError::InvalidArgument);
    };
    let saved = file.stream_position().map_err(|e| map_io_kind(&e))?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| map_io_kind(&e))?;
    let n = file.write(bytes).map_err(|e| map_io_kind(&e))?;
    let _ = file.seek(SeekFrom::Start(saved));
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

