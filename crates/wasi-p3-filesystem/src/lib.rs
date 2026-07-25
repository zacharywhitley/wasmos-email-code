//! `wasi:filesystem@0.3.0` (types + preopens) implemented over
//! `wasip2:host/primitives`.
//!
//! Shape-proof form: scalar-only extern-C entry points wrapping the
//! existing `fs_*` primitives. See `wasi-p2-filesystem` for the sibling
//! p2 surface.
//!
//! ## Differences from wasi:filesystem@0.2
//!
//! - `open-flags` bit layout changed. p2 packed
//!   read/write/create/truncate into a single u32 mask; p3 splits
//!   `descriptor-flags` (read/write/*-sync/mutate-directory) from
//!   `open-flags` (create/directory/exclusive/truncate). This shim
//!   accepts them as two separate u32 masks and packs them back into
//!   the single p2 primitive by taking r/w from descriptor-flags and
//!   create/truncate from open-flags.
//! - Nearly every descriptor method is `async func` in p3 — advise,
//!   sync-data, get-flags, get-type, set-size, set-times, sync,
//!   create-directory-at, stat, stat-at, set-times-at, link-at,
//!   open-at, readlink-at, remove-directory-at, rename-at, symlink-at,
//!   unlink-file-at, is-same-object, metadata-hash, metadata-hash-at.
//!   Scaffold exposes only what has a host primitive today (open, read,
//!   write, close, stat); the rest are Phase 4+ work.
//! - `read-via-stream` / `write-via-stream` / `append-via-stream` are
//!   `async func`s returning stream+future tuples. Scaffold exposes
//!   scalar read/write bounces; stream wiring lands with subtask
//!   integration.
//! - `read-directory` returns `tuple<stream<directory-entry>, future<...>>`.
//!   No host primitive for readdir; omitted from the scaffold.
//!
//! Bit layout for the split shim call:
//!   descriptor-flags: read=bit0 | write=bit1 | (sync bits ignored) | mutate-dir=bit4
//!   open-flags:       create=bit0 | directory=bit1 | exclusive=bit2 | truncate=bit3
//!
//! Packed to the p2 primitive:
//!   bit0 = descriptor.read
//!   bit1 = descriptor.write
//!   bit2 = open.create
//!   bit3 = open.truncate

use wasi_p2_common::host_primitives;

/// Positional index of `error-code::unsupported` in the p3
/// filesystem variant. Extern-C sentinel; the -cm layer maps it to the
/// WIT variant.
const ERRCODE_UNSUPPORTED: u32 = 25;

// -----------------------------------------------------------------------------
// preopens
// -----------------------------------------------------------------------------

/// `wasi:filesystem/preopens.get-directories()` — count.
#[no_mangle]
pub extern "C" fn wasi_filesystem_preopen_count() -> u32 {
    unsafe { host_primitives::fs_preopen_count() }
}

/// Preopen name (path) at `index`.
///
/// # Safety
/// `out_ptr` must point to at least `out_cap` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn wasi_filesystem_preopen_name_read(
    index: u32,
    out_ptr: *mut u8,
    out_cap: u32,
) -> u32 {
    unsafe { host_primitives::fs_preopen_name_read(index, out_ptr, out_cap) }
}

/// Preopen name length at `index` (bytes, unallocated read).
#[no_mangle]
pub extern "C" fn wasi_filesystem_preopen_name_len(index: u32) -> u32 {
    unsafe { host_primitives::fs_preopen_name_len(index) }
}

// -----------------------------------------------------------------------------
// descriptor open + read + write + close + stat
// -----------------------------------------------------------------------------

/// `wasi:filesystem/types.descriptor.open-at(...)` — synchronous scaffold.
///
/// Combines p3's split `descriptor-flags` + `open-flags` back into the
/// single p2 mask the primitive accepts. Returns descriptor id (≥ 0) or
/// negative host-error code.
///
/// # Safety
/// `path_ptr` must point to at least `path_len` readable UTF-8 bytes.
#[no_mangle]
pub unsafe extern "C" fn wasi_filesystem_open(
    dir: u32,
    path_ptr: *const u8,
    path_len: u32,
    descriptor_flags: u32,
    open_flags: u32,
) -> i32 {
    // Bit0 read, Bit1 write from descriptor-flags; Bit2 create, Bit3
    // truncate from open-flags. Anything else the p2 primitive can't
    // express is silently ignored — real support lands with growing
    // wasip2:host/primitives (§5.4 signoff keeps it sync-only).
    let read = descriptor_flags & 0b0001;
    let write = (descriptor_flags & 0b0010) >> 1;
    let create = open_flags & 0b0001;
    let truncate = (open_flags & 0b1000) >> 3;
    let p2_flags = read | (write << 1) | (create << 2) | (truncate << 3);
    unsafe { host_primitives::fs_open(dir, path_ptr, path_len, p2_flags) }
}

/// `wasi:filesystem/types.descriptor.read` — synchronous scaffold that
/// backs `read-via-stream`. Returns bytes read (≥ 0) or negative
/// host-error code. Zero return is EOF.
///
/// # Safety
/// `out_ptr` must point to at least `max_len` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn wasi_filesystem_read(fd: u32, out_ptr: *mut u8, max_len: u32) -> i32 {
    unsafe { host_primitives::fs_read(fd, out_ptr, max_len) }
}

/// `wasi:filesystem/types.descriptor.write` — synchronous scaffold that
/// backs `write-via-stream`.
///
/// # Safety
/// `ptr` must point to at least `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn wasi_filesystem_write(fd: u32, ptr: *const u8, len: u32) -> i32 {
    unsafe { host_primitives::fs_write(fd, ptr, len) }
}

/// `wasi:filesystem/types.descriptor.close`.
#[no_mangle]
pub extern "C" fn wasi_filesystem_close(fd: u32) -> i32 {
    unsafe { host_primitives::fs_close(fd) }
}

/// `wasi:filesystem/types.descriptor.stat: async func()` — synchronous
/// bounce. Writes the packed p2 stat payload
/// `u32 kind_tag | u32 pad | u64 size | u64 mtime_ns` (24 bytes) at
/// `out_ptr`.
///
/// The p3 `descriptor-stat` record is richer (link-count, three
/// timestamps, richer type variant); the scaffold exposes only what
/// the p2 primitive returns and leaves the -cm layer to fill in
/// defaults (link-count=1, atime/ctime absent, type mapped from
/// kind_tag).
///
/// # Safety
/// `out_ptr` must point to at least 24 writable bytes.
#[no_mangle]
pub unsafe extern "C" fn wasi_filesystem_stat(fd: u32, out_ptr: *mut u8) -> i32 {
    unsafe { host_primitives::fs_stat(fd, out_ptr) }
}

// -----------------------------------------------------------------------------
// Async methods with no host primitive today — immediate-return stubs
//
// Each returns 0 for ok / non-zero for error, matching the `result<_,
// error-code>` shape flattened for extern C. The -cm layer wraps them
// into the WIT's async result. Real impls need a host primitive per
// operation — filed against §5.4 as follow-ups.
// -----------------------------------------------------------------------------

/// `advise(offset, length, advice)` — no-op ok.
#[no_mangle]
pub extern "C" fn wasi_filesystem_advise(_fd: u32, _off: u64, _len: u64, _advice: u32) -> u32 {
    0
}

/// `sync-data()` — no-op ok.
#[no_mangle]
pub extern "C" fn wasi_filesystem_sync_data(_fd: u32) -> u32 {
    0
}

/// `sync()` — no-op ok.
#[no_mangle]
pub extern "C" fn wasi_filesystem_sync(_fd: u32) -> u32 {
    0
}

/// `set-size(size)` — unsupported.
#[no_mangle]
pub extern "C" fn wasi_filesystem_set_size(_fd: u32, _size: u64) -> u32 {
    ERRCODE_UNSUPPORTED
}

/// `create-directory-at(path)` — unsupported until a primitive lands.
///
/// # Safety
/// `path_ptr` must point to at least `path_len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn wasi_filesystem_create_directory_at(
    _fd: u32,
    _path_ptr: *const u8,
    _path_len: u32,
) -> u32 {
    ERRCODE_UNSUPPORTED
}

/// `unlink-file-at(path)` — unsupported.
///
/// # Safety
/// `path_ptr` must point to at least `path_len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn wasi_filesystem_unlink_file_at(
    _fd: u32,
    _path_ptr: *const u8,
    _path_len: u32,
) -> u32 {
    ERRCODE_UNSUPPORTED
}

/// `remove-directory-at(path)` — unsupported.
///
/// # Safety
/// See [`wasi_filesystem_unlink_file_at`].
#[no_mangle]
pub unsafe extern "C" fn wasi_filesystem_remove_directory_at(
    _fd: u32,
    _path_ptr: *const u8,
    _path_len: u32,
) -> u32 {
    ERRCODE_UNSUPPORTED
}

/// `is-same-object(other) -> bool` — false until a primitive lands.
#[no_mangle]
pub extern "C" fn wasi_filesystem_is_same_object(_fd_a: u32, _fd_b: u32) -> u32 {
    0
}

/// `metadata-hash() -> u128 (split lower/upper)` — zero-fills the two
/// halves until an implementation lands.
#[no_mangle]
pub extern "C" fn wasi_filesystem_metadata_hash_lower(_fd: u32) -> u64 {
    0
}

/// `metadata-hash()` upper half.
#[no_mangle]
pub extern "C" fn wasi_filesystem_metadata_hash_upper(_fd: u32) -> u64 {
    0
}

/// `get-flags() -> descriptor-flags` — reports read|write, no sync
/// bits, no mutate-dir. Matches what the p2 primitive can express.
#[no_mangle]
pub extern "C" fn wasi_filesystem_get_flags(_fd: u32) -> u32 {
    0b0011
}

/// `get-type() -> descriptor-type` variant tag. Reports 5
/// (regular-file) as the safe default — p3 variants:
/// 0=block-device, 1=character-device, 2=directory, 3=fifo,
/// 4=symbolic-link, 5=regular-file, 6=socket, 7=other. Real value
/// requires the -cm layer to call `stat` and map the p2 kind_tag.
#[no_mangle]
pub extern "C" fn wasi_filesystem_get_type(_fd: u32) -> u32 {
    5
}
