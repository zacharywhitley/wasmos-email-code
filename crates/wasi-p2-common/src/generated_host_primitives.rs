//! GENERATED — do not edit; regenerate via `just codegen`.
//!
//! One-for-one lowering of `wasip2:host/primitives` (see
//! `wit/host-primitives.wit`) into a scalar C ABI suitable for a
//! core-Wasm `env`-style import module. String and byte-list values
//! are exchanged via `(len, read)` pairs; the guest calls `_len` to
//! size a buffer and then `_read` to fill it.
//!
//! Every entry lives in the Wasm import module named `wasip2_host`.
//!
//! # Safety
//!
//! Every extern is `unsafe`. Callers must uphold:
//! - buffer pointers span at least `len` readable/writable bytes;
//! - descriptors and preopens were previously produced by the host.

// Generated code opts out of pedantic clippy: the whole file is a
// mechanical projection of the WIT and does not benefit from stylistic
// tweaks that would drift from what the generator emits.
#![allow(clippy::pedantic)]

// -----------------------------------------------------------------------------
// wasm target: real imports.
// -----------------------------------------------------------------------------

#[cfg(target_family = "wasm")]
#[allow(missing_docs)]
#[link(wasm_import_module = "wasip2_host")]
extern "C" {
    /// Environment + arguments.
    /// 
    /// Env vars and arguments are captured once at process start on the
    /// host side. The guest reads them through indexed accessors so that
    /// it can construct wasi:cli/environment lists without needing the
    /// host to allocate strings on the guest heap directly.
    /// Number of process arguments (argv[0] included).
    /// (from WIT `args-count`)
    pub fn args_count() -> u32;

    /// Fetch argument at `index`. Traps if out of range.
    /// (from WIT `args-get`)
    /// Length in bytes of the string produced by `args-get`.
    pub fn args_get_len(index: u32) -> u32;

    /// Fetch argument at `index`. Traps if out of range.
    /// (from WIT `args-get`)
    /// Copies the string produced by `args-get` into `out_ptr[..out_cap]`, returning bytes written.
    pub fn args_get_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32;

    /// Number of environment variables.
    /// (from WIT `env-count`)
    pub fn env_count() -> u32;

    /// Return the (name, value) pair at `index`.
    /// (from WIT `env-get-at`)
    /// Length in bytes of the name at env index.
    pub fn env_name_len(index: u32) -> u32;

    /// Return the (name, value) pair at `index`.
    /// (from WIT `env-get-at`)
    /// Copy the name of the env entry at `index` into `out_ptr[..out_cap]`.
    pub fn env_name_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32;

    /// Return the (name, value) pair at `index`.
    /// (from WIT `env-get-at`)
    /// Length in bytes of the value at env index.
    pub fn env_value_len(index: u32) -> u32;

    /// Return the (name, value) pair at `index`.
    /// (from WIT `env-get-at`)
    /// Copy the value of the env entry at `index` into `out_ptr[..out_cap]`.
    pub fn env_value_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32;

    /// Return the value for a given name, or none.
    /// (from WIT `env-lookup`)
    /// Length in bytes of the value for `name`; -1 when the variable is unset.
    pub fn env_lookup_len(name_ptr: *const u8, name_len: u32) -> i32;

    /// Return the value for a given name, or none.
    /// (from WIT `env-lookup`)
    /// Copies the value for `name` into `out_ptr[..out_cap]`, returns bytes written.
    pub fn env_lookup_read(name_ptr: *const u8, name_len: u32, out_ptr: *mut u8, out_cap: u32) -> u32;

    /// Exit.
    /// Terminate the guest process with the given status code. Must
    /// not return.
    /// (from WIT `proc-exit`)
    pub fn proc_exit(status: u32) -> !;

    /// Clocks.
    /// 
    /// Both return nanosecond-resolution unsigned 64-bit values. The
    /// wasi:clocks crates layer wasi:clocks/monotonic-clock and
    /// wasi:clocks/wall-clock on top; instant subtraction, resolution
    /// reporting, and pollable creation are guest concerns.
    /// Nanoseconds since an unspecified but monotonically increasing
    /// epoch. Guaranteed non-decreasing on the same host session.
    /// (from WIT `clock-monotonic-now-ns`)
    pub fn clock_monotonic_now_ns() -> u64;

    /// Nanoseconds since the Unix epoch (1970-01-01T00:00:00Z).
    /// (from WIT `clock-wall-now-ns`)
    pub fn clock_wall_now_ns() -> u64;

    /// Best-effort resolution of the monotonic clock, in nanoseconds.
    /// (from WIT `clock-monotonic-resolution-ns`)
    pub fn clock_monotonic_resolution_ns() -> u64;

    /// Random.
    /// 
    /// Cryptographic-strength bytes only. wasi:random/insecure and
    /// wasi:random/insecure-seed derive from this in-Wasm via a PRNG.
    /// (from WIT `random-get-bytes`)
    pub fn random_get_bytes(out_ptr: *mut u8, out_len: u32);

    /// Byte streams: stdin / stdout / stderr.
    /// 
    /// These are the three baseline streams every wasi:cli host must
    /// provide. wasi:io/streams and wasi:cli/stdio are built on top of
    /// these leaves. Pollable / async behaviour is a guest-side
    /// decoration.
    /// Read up to `max-len` bytes from stdin. Empty list = EOF.
    /// (from WIT `stream-stdin-read`)
    pub fn stream_stdin_read(out_ptr: *mut u8, out_cap: u32) -> i32;

    /// Write bytes to stdout. Returns the number of bytes accepted.
    /// (from WIT `stream-stdout-write`)
    pub fn stream_stdout_write(bytes_ptr: *const u8, bytes_len: u32) -> i32;

    /// Write bytes to stderr. Returns the number of bytes accepted.
    /// (from WIT `stream-stderr-write`)
    pub fn stream_stderr_write(bytes_ptr: *const u8, bytes_len: u32) -> i32;

    /// Filesystem.
    /// 
    /// Descriptors are opaque u32 handles owned by the host. The guest
    /// never sees a file object; it holds only the id. All path
    /// resolution is host-side (the host has the preopened-directory
    /// policy).
    /// Open a file at `path` under preopen-id `dir` with truthy open-flags:
    ///   bit 0 = read
    ///   bit 1 = write
    ///   bit 2 = create
    ///   bit 3 = truncate
    /// Returns an opaque descriptor id. `open-flags` (not `flags`) so
    /// the identifier is not the reserved WIT `flags` type keyword.
    /// (from WIT `fs-open`)
    pub fn fs_open(dir: u32, path_ptr: *const u8, path_len: u32, open_flags: u32) -> i32;

    /// Read up to `max-len` bytes from the descriptor at its current
    /// offset. Empty list = EOF.
    /// (from WIT `fs-read`)
    pub fn fs_read(fd: u32, out_ptr: *mut u8, out_cap: u32) -> i32;

    /// Write bytes to the descriptor at its current offset. Returns
    /// the number of bytes accepted.
    /// (from WIT `fs-write`)
    pub fn fs_write(fd: u32, bytes_ptr: *const u8, bytes_len: u32) -> i32;

    /// Release the descriptor.
    /// (from WIT `fs-close`)
    pub fn fs_close(fd: u32) -> i32;

    /// (from WIT `fs-stat`)
    /// Writes a 24-byte payload: `u32 kind_tag | u32 pad | u64 size | u64 mtime_ns`.
    pub fn fs_stat(fd: u32, out_ptr: *mut u8) -> i32;

    /// Number of preopened directories the host is willing to expose.
    /// Each id in the range [0, count) is a valid `dir` argument to
    /// `fs-open`.
    /// (from WIT `fs-preopen-count`)
    pub fn fs_preopen_count() -> u32;

    /// Human-readable name of the preopen at `index` (e.g. "/").
    /// (from WIT `fs-preopen-name`)
    /// Length in bytes of the string produced by `fs-preopen-name`.
    pub fn fs_preopen_name_len(index: u32) -> u32;

    /// Human-readable name of the preopen at `index` (e.g. "/").
    /// (from WIT `fs-preopen-name`)
    /// Copies the string produced by `fs-preopen-name` into `out_ptr[..out_cap]`, returning bytes written.
    pub fn fs_preopen_name_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32;

    /// Filesystem — durability + path ops (step 1 of the extension in
    /// docs/host-primitives-fs-sockets.md §4).
    /// 
    /// All new leaves match a shape the codegen already handles:
    ///   func(scalar / string ...) -> result<_, host-error>
    /// 
    /// Positional pread/pwrite, set-times, richer stat, and readdir
    /// iteration ship in later steps once the codegen grows the
    /// required record-return + option-return support.
    /// 
    /// NOTE ON THE dir HANDLE. As with `fs-open`, the `dir` argument
    /// accepts any preopen id in `[0, fs-preopen-count())` OR any
    /// descriptor id previously returned by `fs-open`. The preopen and
    /// descriptor id spaces are load-bearingly conflated at the wire.
    /// Flush all pending writes (data + metadata) for the descriptor
    /// to durable storage. no-op ok for engines without durable
    /// storage (browser OPFS, in-memory fs).
    /// (from WIT `fs-sync`)
    pub fn fs_sync(fd: u32) -> i32;

    /// Flush pending data writes (not necessarily metadata) for the
    /// descriptor to durable storage. no-op ok for engines without
    /// durable storage.
    /// (from WIT `fs-sync-data`)
    pub fn fs_sync_data(fd: u32) -> i32;

    /// Set the file length to `size`. Extends with zero bytes if
    /// `size` is greater than the current length; discards trailing
    /// bytes if smaller. Backs wasi:filesystem/descriptor.set-size.
    /// (from WIT `fs-truncate`)
    pub fn fs_truncate(fd: u32, size: u64) -> i32;

    /// Create a directory at `path` under `dir`. Fails if the target
    /// already exists. Backs
    /// wasi:filesystem/descriptor.create-directory-at.
    /// (from WIT `fs-mkdir-at`)
    pub fn fs_mkdir_at(dir: u32, path_ptr: *const u8, path_len: u32) -> i32;

    /// Remove a non-directory entry at `path` under `dir`. Backs
    /// wasi:filesystem/descriptor.unlink-file-at.
    /// (from WIT `fs-unlink-at`)
    pub fn fs_unlink_at(dir: u32, path_ptr: *const u8, path_len: u32) -> i32;

    /// Remove an empty directory at `path` under `dir`. Backs
    /// wasi:filesystem/descriptor.remove-directory-at.
    /// (from WIT `fs-rmdir-at`)
    pub fn fs_rmdir_at(dir: u32, path_ptr: *const u8, path_len: u32) -> i32;

    /// Rename (or move) the entry at `from-path` under `from-dir` to
    /// `to-path` under `to-dir`. Backs
    /// wasi:filesystem/descriptor.rename-at.
    /// (from WIT `fs-rename-at`)
    pub fn fs_rename_at(from_dir: u32, from_path_ptr: *const u8, from_path_len: u32, to_dir: u32, to_path_ptr: *const u8, to_path_len: u32) -> i32;

    /// Filesystem — positional I/O + symlinks + hardlinks (step 2 tail
    /// of the extension in docs/host-primitives-fs-sockets.md §3.1).
    /// 
    /// Semantics identical to the current-position `fs-read` / `fs-write`
    /// and to POSIX `symlinkat` / `linkat` (with `follow-symlinks` as
    /// an explicit bool arg on `fs-link-at`; codegen step-3 landed
    /// `Type::Bool` param support).
    /// Positional read: read up to `max-len` bytes from `fd` starting
    /// at `offset`, without moving the descriptor's current position.
    /// Empty vec means EOF.  Mirrors POSIX `pread`.
    /// (from WIT `fs-pread`)
    pub fn fs_pread(fd: u32, offset: u64, out_ptr: *mut u8, out_cap: u32) -> i32;

    /// Positional write: write `bytes` to `fd` starting at `offset`,
    /// without moving the descriptor's current position.  Returns
    /// the number of bytes accepted (may be less than `bytes.len()`;
    /// callers loop).  Mirrors POSIX `pwrite`.
    /// (from WIT `fs-pwrite`)
    pub fn fs_pwrite(fd: u32, offset: u64, bytes_ptr: *const u8, bytes_len: u32) -> i32;

    /// Create a symbolic link at `link-path` under `dir`, pointing at
    /// `target-path` (which is stored verbatim — no resolution).
    /// Mirrors POSIX `symlinkat`.  Fails on backends without symlink
    /// support (browser OPFS, WAMR without extended filesystem
    /// support) with `unsupported`.
    /// (from WIT `fs-symlink-at`)
    pub fn fs_symlink_at(dir: u32, target_path_ptr: *const u8, target_path_len: u32, link_path_ptr: *const u8, link_path_len: u32) -> i32;

    /// Create a hard link at `to-path` under `to-dir` referring to
    /// the same inode as `from-path` under `from-dir`.  When
    /// `follow-symlinks` is true and `from-path` is a symlink, the
    /// link points at the symlink's target; when false it points at
    /// the symlink itself (POSIX `linkat` `AT_SYMLINK_FOLLOW`).
    /// (from WIT `fs-link-at`)
    pub fn fs_link_at(from_dir: u32, from_path_ptr: *const u8, from_path_len: u32, follow_symlinks: u32, to_dir: u32, to_path_ptr: *const u8, to_path_len: u32) -> i32;

    /// Filesystem — symlink readback + time metadata (step 3 of the
    /// extension in docs/host-primitives-fs-sockets.md §3.1).
    /// 
    /// Step 3 relied on two codegen extensions (both landed):
    ///   - `Type::Bool` params (used for `follow-symlinks` on the
    ///     *-at variants), lowered to u32 (0/1) on the C ABI;
    ///   - `result<string, host-error>` returns (used for
    ///     `readlink-at`), split into `_len(i32) + _read(u32)` at
    ///     the wire — same convention as `stream-stdin-read`.
    /// Read the target of the symbolic link at `path` under `dir`.
    /// Returns the raw target string exactly as stored by the host —
    /// no resolution, no canonicalization.  Fails on backends without
    /// symlink support with `unsupported`.  Mirrors POSIX `readlinkat`.
    /// (from WIT `fs-readlink-at`)
    /// Length in bytes of the string produced by `fs-readlink-at`, or a negative host-error code on failure.
    pub fn fs_readlink_at_len(dir: u32, path_ptr: *const u8, path_len: u32) -> i32;

    /// Filesystem — symlink readback + time metadata (step 3 of the
    /// extension in docs/host-primitives-fs-sockets.md §3.1).
    /// 
    /// Step 3 relied on two codegen extensions (both landed):
    ///   - `Type::Bool` params (used for `follow-symlinks` on the
    ///     *-at variants), lowered to u32 (0/1) on the C ABI;
    ///   - `result<string, host-error>` returns (used for
    ///     `readlink-at`), split into `_len(i32) + _read(u32)` at
    ///     the wire — same convention as `stream-stdin-read`.
    /// Read the target of the symbolic link at `path` under `dir`.
    /// Returns the raw target string exactly as stored by the host —
    /// no resolution, no canonicalization.  Fails on backends without
    /// symlink support with `unsupported`.  Mirrors POSIX `readlinkat`.
    /// (from WIT `fs-readlink-at`)
    /// Copies the string produced by `fs-readlink-at` into `out_ptr[..out_cap]`, returning bytes written.
    pub fn fs_readlink_at_read(dir: u32, path_ptr: *const u8, path_len: u32, out_ptr: *mut u8, out_cap: u32) -> u32;

    /// Set the access + modification times on `fd` in nanoseconds
    /// since the Unix epoch. A value of `u64::MAX` on either field
    /// preserves the current value on the host (matching the POSIX
    /// `UTIME_OMIT` convention). Backs wasi:filesystem/descriptor
    /// .set-times.
    /// (from WIT `fs-set-times`)
    pub fn fs_set_times(fd: u32, atime_ns: u64, mtime_ns: u64) -> i32;

    /// Same as `fs-set-times`, but resolves through the entry at
    /// `path` under `dir`. When `follow-symlinks` is true the target
    /// of any symlink is stamped; when false the symlink itself is
    /// stamped where the backend supports it. Backs
    /// wasi:filesystem/descriptor.set-times-at.
    /// (from WIT `fs-set-times-at`)
    pub fn fs_set_times_at(dir: u32, path_ptr: *const u8, path_len: u32, atime_ns: u64, mtime_ns: u64, follow_symlinks: u32) -> i32;

    /// Stat the entry at `path` under `dir`.  When `follow-symlinks`
    /// is true the target of any symlink is stat'd; when false the
    /// symlink itself is stat'd where the backend supports it.
    /// Same 24-byte payload as `fs-stat`.  Backs
    /// wasi:filesystem/descriptor.stat-at.
    /// (from WIT `fs-stat-at`)
    /// Writes the same 24-byte payload as `fs_stat`.
    pub fn fs_stat_at(dir: u32, path_ptr: *const u8, path_len: u32, follow_symlinks: u32, out_ptr: *mut u8) -> i32;

    /// Sockets — subset that fits currently-supported codegen shapes
    /// (docs/host-primitives-fs-sockets.md §3.2 minus the record /
    /// list-of-record surface).
    /// 
    /// Wire conventions:
    ///   * `family: u32` — 0 = IPv4, 1 = IPv6.
    ///   * `addr: list<u8>` — network-order bytes (4 for v4, 16 for v6).
    ///   * `port: u32` — 0..65535 (u32 to stay scalar in the ABI).
    ///   * Non-blocking send / recv / accept / connect surface
    ///     `host-error::would-block` when the operation cannot make
    ///     immediate progress; callers poll `net-poll` (bitmask
    ///     u32) and retry.
    ///   * `sockopt` uses a small opt-id enum documented alongside
    ///     each getter/setter.
    /// 
    /// Primitives that need `net-endpoint` record returns
    /// (`net-tcp-local-addr`, `net-tcp-remote-addr`, UDP send/recv,
    /// DNS resolve) are deferred until record support lands in
    /// `tools/host-primitives-codegen`.
    /// Create a TCP socket for the given family.  Non-blocking.
    /// Returns an opaque socket id in the same namespace as fd
    /// (`fs-close` also closes sockets; alternatively use
    /// `net-tcp-close`).
    /// (from WIT `net-tcp-create`)
    pub fn net_tcp_create(family: u32) -> i32;

    /// Bind the socket to the given local endpoint.  `addr` is the
    /// network-order byte sequence.  IPv6 scope-id / flow-info are
    /// dropped at this leaf — the record-shaped variants land with
    /// `net-endpoint` support.
    /// (from WIT `net-tcp-bind`)
    pub fn net_tcp_bind(sock: u32, family: u32, port: u32, addr_ptr: *const u8, addr_len: u32) -> i32;

    /// Move the socket into passive-listen state with the given
    /// pending-connection queue depth.
    /// (from WIT `net-tcp-listen`)
    pub fn net_tcp_listen(sock: u32, backlog: u32) -> i32;

    /// Start a non-blocking connect to the given remote endpoint.
    /// Returns `Ok(())` on immediate completion (localhost path) or
    /// `would-block`; on `would-block` the caller polls readable +
    /// writable and calls `net-tcp-connect-finish` to reap.
    /// (from WIT `net-tcp-connect`)
    pub fn net_tcp_connect(sock: u32, family: u32, port: u32, addr_ptr: *const u8, addr_len: u32) -> i32;

    /// Complete a previously-started non-blocking connect.  Returns
    /// `Ok(())` when the socket is fully connected; `would-block` if
    /// the OS still reports in-progress; other host-error arms on
    /// hard failure.
    /// (from WIT `net-tcp-connect-finish`)
    pub fn net_tcp_connect_finish(sock: u32) -> i32;

    /// Non-blocking accept.  `option::none` (encoded per
    /// `result<option<u32>, host-error>`; bit 32 = 0) when there is
    /// nothing pending; `option::some(fd)` on a fresh accepted
    /// connection.
    /// (from WIT `net-tcp-accept`)
    /// Wire: negative → host-error code; non-negative → `bit32 = present flag`, `low32 = value` when present.
    pub fn net_tcp_accept(sock: u32) -> i64;

    /// Non-blocking send.  Returns bytes accepted; `would-block` when
    /// the OS write buffer is full.
    /// (from WIT `net-tcp-send`)
    pub fn net_tcp_send(sock: u32, bytes_ptr: *const u8, bytes_len: u32) -> i32;

    /// Non-blocking recv.  Empty list = orderly peer-closed EOF;
    /// `would-block` when no data is available yet.
    /// (from WIT `net-tcp-recv`)
    pub fn net_tcp_recv(sock: u32, out_ptr: *mut u8, out_cap: u32) -> i32;

    /// Half-close the socket. `how`: 0=read, 1=write, 2=both.
    /// (from WIT `net-tcp-shutdown`)
    pub fn net_tcp_shutdown(sock: u32, how: u32) -> i32;

    /// Release the socket.
    /// (from WIT `net-tcp-close`)
    pub fn net_tcp_close(sock: u32) -> i32;

    /// Unified TCP sockopt read.  `opt`:
    ///   0 keepalive-enabled     (bool as 0/1)
    ///   1 keepalive-idle-ns
    ///   2 keepalive-interval-ns
    ///   3 keepalive-count
    ///   4 hop-limit             (0..255)
    ///   5 recv-buffer-size
    ///   6 send-buffer-size
    ///   7 listen-backlog-size
    /// (from WIT `net-tcp-getsockopt`)
    /// Writes 8 bytes little-endian to `out_ptr` on success; returns 0 or a negative host-error code.
    pub fn net_tcp_getsockopt(sock: u32, opt: u32, out_ptr: *mut u8) -> i32;

    /// (from WIT `net-tcp-setsockopt`)
    pub fn net_tcp_setsockopt(sock: u32, opt: u32, value: u64) -> i32;

    /// Create a UDP socket for the given family.
    /// (from WIT `net-udp-create`)
    pub fn net_udp_create(family: u32) -> i32;

    /// Bind the socket to a local endpoint.  See `net-tcp-bind` for
    /// the wire shape.
    /// (from WIT `net-udp-bind`)
    pub fn net_udp_bind(sock: u32, family: u32, port: u32, addr_ptr: *const u8, addr_len: u32) -> i32;

    /// Set the default peer for `net-udp-send-connected` /
    /// `net-udp-recv-connected`.
    /// (from WIT `net-udp-connect`)
    pub fn net_udp_connect(sock: u32, family: u32, port: u32, addr_ptr: *const u8, addr_len: u32) -> i32;

    /// Undo `net-udp-connect`.
    /// (from WIT `net-udp-disconnect`)
    pub fn net_udp_disconnect(sock: u32) -> i32;

    /// Release the socket.
    /// (from WIT `net-udp-close`)
    pub fn net_udp_close(sock: u32) -> i32;

    /// Non-blocking send on a connected UDP socket (post
    /// `net-udp-connect`).  Unconnected sendto needs `net-endpoint`
    /// and lands with record support.
    /// (from WIT `net-udp-send-connected`)
    pub fn net_udp_send_connected(sock: u32, bytes_ptr: *const u8, bytes_len: u32) -> i32;

    /// Non-blocking recv on a connected UDP socket.  Datagrams from
    /// unknown peers are silently dropped by the kernel on connected
    /// UDP sockets, matching POSIX semantics.
    /// (from WIT `net-udp-recv-connected`)
    pub fn net_udp_recv_connected(sock: u32, out_ptr: *mut u8, out_cap: u32) -> i32;

    /// Unified UDP sockopt read.  `opt` shares the TCP catalog where
    /// meaningful (hop-limit, recv/send-buffer-size); udp-specific
    /// extras start at opt-id 128.
    /// (from WIT `net-udp-getsockopt`)
    /// Writes 8 bytes little-endian to `out_ptr` on success; returns 0 or a negative host-error code.
    pub fn net_udp_getsockopt(sock: u32, opt: u32, out_ptr: *mut u8) -> i32;

    /// (from WIT `net-udp-setsockopt`)
    pub fn net_udp_setsockopt(sock: u32, opt: u32, value: u64) -> i32;

    /// Snapshot the current readiness of `sock`.  Never blocks.
    /// Returned bitmask:
    ///   bit 0 readable
    ///   bit 1 writable
    ///   bit 2 error (peer reset, hup, etc.)
    /// The wasi:sockets guest executor calls this per socket per
    /// tick; when `wasm-cm` grows a wasm-native poll surface it can
    /// replace this bitmask read with an epoll-shaped one.
    /// (from WIT `net-poll`)
    pub fn net_poll(sock: u32) -> i32;

    /// Local (bound) endpoint of a TCP socket.  Fails with
    /// `invalid-argument` before the socket has been bound.
    /// (from WIT `net-tcp-local-addr`)
    /// Writes 36 bytes little-endian to `out_ptr` on success: u32 family, u32 port, u32 addr_len, 16-byte addr, u32 scope_id, u32 flow_info. Returns 0 or a negative host-error code.
    pub fn net_tcp_local_addr(sock: u32, out_ptr: *mut u8) -> i32;

    /// Remote (peer) endpoint of a connected TCP socket.  Fails with
    /// `invalid-argument` before the socket has been connected /
    /// accepted.
    /// (from WIT `net-tcp-remote-addr`)
    /// Writes 36 bytes little-endian to `out_ptr` on success: u32 family, u32 port, u32 addr_len, 16-byte addr, u32 scope_id, u32 flow_info. Returns 0 or a negative host-error code.
    pub fn net_tcp_remote_addr(sock: u32, out_ptr: *mut u8) -> i32;

    /// Local (bound) endpoint of a UDP socket.
    /// (from WIT `net-udp-local-addr`)
    /// Writes 36 bytes little-endian to `out_ptr` on success: u32 family, u32 port, u32 addr_len, 16-byte addr, u32 scope_id, u32 flow_info. Returns 0 or a negative host-error code.
    pub fn net_udp_local_addr(sock: u32, out_ptr: *mut u8) -> i32;

    /// Remote (peer) endpoint of a UDP socket connected via
    /// `net-udp-connect`.
    /// (from WIT `net-udp-remote-addr`)
    /// Writes 36 bytes little-endian to `out_ptr` on success: u32 family, u32 port, u32 addr_len, 16-byte addr, u32 scope_id, u32 flow_info. Returns 0 or a negative host-error code.
    pub fn net_udp_remote_addr(sock: u32, out_ptr: *mut u8) -> i32;

    /// Sockets — DNS + unconnected UDP.
    /// 
    /// Bespoke codegen slots handle the list-of-record and
    /// record-in-param shapes needed here (see
    /// `tools/host-primitives-codegen/src/main.rs`).  Any future
    /// caller-visible surface that resembles `list<record>` /
    /// `record` params can adopt the same pattern.
    /// Non-blocking unconnected UDP send.  `bytes` is written as a
    /// single datagram to the remote endpoint described by the
    /// flattened `remote-*` fields.  Returns bytes accepted (equal
    /// to `bytes.len()` on success; UDP writes are atomic per
    /// datagram); `would-block` when the send buffer is full.
    /// 
    /// The endpoint fields are lowered as scalars + a `list<u8>`
    /// address by the bespoke codegen slot; they mirror the layout
    /// of `net-endpoint`.
    /// (from WIT `net-udp-send-to`)
    /// Endpoint fields (family / port / addr / scope_id / flow_info) are flattened into the extern signature; see `net-endpoint`.
    pub fn net_udp_send_to(sock: u32, bytes_ptr: *const u8, bytes_len: u32, remote_family: u32, remote_port: u32, remote_addr_ptr: *const u8, remote_addr_len: u32, remote_scope_id: u32, remote_flow_info: u32) -> i32;

    /// Non-blocking unconnected UDP recv.  On success fills the
    /// bespoke-caller's byte buffer with the datagram payload and
    /// its endpoint carrier with the sender's address; returns the
    /// number of bytes received (0 on an empty datagram) or a
    /// `would-block` error when no datagram is available.
    /// 
    /// Because this returns a compound `(bytes, endpoint)` value,
    /// the bespoke codegen slot takes two out-pointers instead of
    /// stuffing a `tuple<list<u8>, net-endpoint>` through the wire.
    /// (from WIT `net-udp-recv-from`)
    /// Fills `out_buf_ptr` with datagram payload and `out_ep_ptr` with a 36-byte endpoint carrier.  Returns bytes received or a negative host-error code (including would-block).
    pub fn net_udp_recv_from(sock: u32, max_len: u32, out_buf_ptr: *mut u8, out_buf_cap: u32, out_ep_ptr: *mut u8) -> i32;

    /// Resolve `name` to a list of endpoints.  Blocking-and-single-
    /// call by design: the host may fan out to an async resolver
    /// internally, but the primitive presents a synchronous face.
    /// Returns at least one endpoint on success (matches
    /// wasi:sockets/ip-name-lookup); literal IPv4/IPv6 addresses are
    /// handled in the guest and never reach this primitive.
    /// 
    /// The bespoke codegen slot splits the return into
    /// `_len(name) -> i32` (count of endpoints, negative for error)
    /// and `_get(name, index, out_ptr) -> i32` (fills 36-byte payload
    /// at `out_ptr` for the endpoint at `index`).  Callers loop from
    /// 0..count.
    /// (from WIT `net-dns-resolve`)
    /// Count of endpoints for `name`; negative host-error code on failure.
    pub fn net_dns_resolve_len(name_ptr: *const u8, name_len: u32) -> i32;

    /// Resolve `name` to a list of endpoints.  Blocking-and-single-
    /// call by design: the host may fan out to an async resolver
    /// internally, but the primitive presents a synchronous face.
    /// Returns at least one endpoint on success (matches
    /// wasi:sockets/ip-name-lookup); literal IPv4/IPv6 addresses are
    /// handled in the guest and never reach this primitive.
    /// 
    /// The bespoke codegen slot splits the return into
    /// `_len(name) -> i32` (count of endpoints, negative for error)
    /// and `_get(name, index, out_ptr) -> i32` (fills 36-byte payload
    /// at `out_ptr` for the endpoint at `index`).  Callers loop from
    /// 0..count.
    /// (from WIT `net-dns-resolve`)
    /// Fills the 36-byte endpoint at `index` into `out_ptr`.
    pub fn net_dns_resolve_get(name_ptr: *const u8, name_len: u32, index: u32, out_ptr: *mut u8) -> i32;

}

// -----------------------------------------------------------------------------
// non-wasm targets: `unimplemented!` stubs so `cargo check` / clippy still work.
// -----------------------------------------------------------------------------

#[cfg(not(target_family = "wasm"))]
mod stubs {
    #![allow(clippy::missing_safety_doc)]
    #![allow(unused_variables)]
    #![allow(missing_docs)]

    pub unsafe extern "C" fn args_count() -> u32 {
        unimplemented!(concat!(stringify!(args_count), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn args_get_len(index: u32) -> u32 {
        unimplemented!(concat!(stringify!(args_get_len), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn args_get_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32 {
        unimplemented!(concat!(stringify!(args_get_read), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn env_count() -> u32 {
        unimplemented!(concat!(stringify!(env_count), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn env_name_len(index: u32) -> u32 {
        unimplemented!(concat!(stringify!(env_name_len), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn env_name_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32 {
        unimplemented!(concat!(stringify!(env_name_read), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn env_value_len(index: u32) -> u32 {
        unimplemented!(concat!(stringify!(env_value_len), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn env_value_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32 {
        unimplemented!(concat!(stringify!(env_value_read), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn env_lookup_len(name_ptr: *const u8, name_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(env_lookup_len), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn env_lookup_read(name_ptr: *const u8, name_len: u32, out_ptr: *mut u8, out_cap: u32) -> u32 {
        unimplemented!(concat!(stringify!(env_lookup_read), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn proc_exit(status: u32) -> ! {
        unimplemented!(concat!(stringify!(proc_exit), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn clock_monotonic_now_ns() -> u64 {
        unimplemented!(concat!(stringify!(clock_monotonic_now_ns), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn clock_wall_now_ns() -> u64 {
        unimplemented!(concat!(stringify!(clock_wall_now_ns), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn clock_monotonic_resolution_ns() -> u64 {
        unimplemented!(concat!(stringify!(clock_monotonic_resolution_ns), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn random_get_bytes(out_ptr: *mut u8, out_len: u32) {
        unimplemented!(concat!(stringify!(random_get_bytes), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn stream_stdin_read(out_ptr: *mut u8, out_cap: u32) -> i32 {
        unimplemented!(concat!(stringify!(stream_stdin_read), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn stream_stdout_write(bytes_ptr: *const u8, bytes_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(stream_stdout_write), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn stream_stderr_write(bytes_ptr: *const u8, bytes_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(stream_stderr_write), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_open(dir: u32, path_ptr: *const u8, path_len: u32, open_flags: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_open), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_read(fd: u32, out_ptr: *mut u8, out_cap: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_read), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_write(fd: u32, bytes_ptr: *const u8, bytes_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_write), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_close(fd: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_close), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_stat(fd: u32, out_ptr: *mut u8) -> i32 {
        unimplemented!(concat!(stringify!(fs_stat), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_preopen_count() -> u32 {
        unimplemented!(concat!(stringify!(fs_preopen_count), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_preopen_name_len(index: u32) -> u32 {
        unimplemented!(concat!(stringify!(fs_preopen_name_len), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_preopen_name_read(index: u32, out_ptr: *mut u8, out_cap: u32) -> u32 {
        unimplemented!(concat!(stringify!(fs_preopen_name_read), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_sync(fd: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_sync), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_sync_data(fd: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_sync_data), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_truncate(fd: u32, size: u64) -> i32 {
        unimplemented!(concat!(stringify!(fs_truncate), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_mkdir_at(dir: u32, path_ptr: *const u8, path_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_mkdir_at), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_unlink_at(dir: u32, path_ptr: *const u8, path_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_unlink_at), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_rmdir_at(dir: u32, path_ptr: *const u8, path_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_rmdir_at), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_rename_at(from_dir: u32, from_path_ptr: *const u8, from_path_len: u32, to_dir: u32, to_path_ptr: *const u8, to_path_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_rename_at), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_pread(fd: u32, offset: u64, out_ptr: *mut u8, out_cap: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_pread), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_pwrite(fd: u32, offset: u64, bytes_ptr: *const u8, bytes_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_pwrite), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_symlink_at(dir: u32, target_path_ptr: *const u8, target_path_len: u32, link_path_ptr: *const u8, link_path_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_symlink_at), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_link_at(from_dir: u32, from_path_ptr: *const u8, from_path_len: u32, follow_symlinks: u32, to_dir: u32, to_path_ptr: *const u8, to_path_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_link_at), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_readlink_at_len(dir: u32, path_ptr: *const u8, path_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_readlink_at_len), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_readlink_at_read(dir: u32, path_ptr: *const u8, path_len: u32, out_ptr: *mut u8, out_cap: u32) -> u32 {
        unimplemented!(concat!(stringify!(fs_readlink_at_read), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_set_times(fd: u32, atime_ns: u64, mtime_ns: u64) -> i32 {
        unimplemented!(concat!(stringify!(fs_set_times), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_set_times_at(dir: u32, path_ptr: *const u8, path_len: u32, atime_ns: u64, mtime_ns: u64, follow_symlinks: u32) -> i32 {
        unimplemented!(concat!(stringify!(fs_set_times_at), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn fs_stat_at(dir: u32, path_ptr: *const u8, path_len: u32, follow_symlinks: u32, out_ptr: *mut u8) -> i32 {
        unimplemented!(concat!(stringify!(fs_stat_at), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_tcp_create(family: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_tcp_create), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_tcp_bind(sock: u32, family: u32, port: u32, addr_ptr: *const u8, addr_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_tcp_bind), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_tcp_listen(sock: u32, backlog: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_tcp_listen), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_tcp_connect(sock: u32, family: u32, port: u32, addr_ptr: *const u8, addr_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_tcp_connect), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_tcp_connect_finish(sock: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_tcp_connect_finish), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_tcp_accept(sock: u32) -> i64 {
        unimplemented!(concat!(stringify!(net_tcp_accept), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_tcp_send(sock: u32, bytes_ptr: *const u8, bytes_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_tcp_send), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_tcp_recv(sock: u32, out_ptr: *mut u8, out_cap: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_tcp_recv), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_tcp_shutdown(sock: u32, how: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_tcp_shutdown), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_tcp_close(sock: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_tcp_close), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_tcp_getsockopt(sock: u32, opt: u32, out_ptr: *mut u8) -> i32 {
        unimplemented!(concat!(stringify!(net_tcp_getsockopt), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_tcp_setsockopt(sock: u32, opt: u32, value: u64) -> i32 {
        unimplemented!(concat!(stringify!(net_tcp_setsockopt), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_udp_create(family: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_udp_create), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_udp_bind(sock: u32, family: u32, port: u32, addr_ptr: *const u8, addr_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_udp_bind), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_udp_connect(sock: u32, family: u32, port: u32, addr_ptr: *const u8, addr_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_udp_connect), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_udp_disconnect(sock: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_udp_disconnect), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_udp_close(sock: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_udp_close), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_udp_send_connected(sock: u32, bytes_ptr: *const u8, bytes_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_udp_send_connected), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_udp_recv_connected(sock: u32, out_ptr: *mut u8, out_cap: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_udp_recv_connected), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_udp_getsockopt(sock: u32, opt: u32, out_ptr: *mut u8) -> i32 {
        unimplemented!(concat!(stringify!(net_udp_getsockopt), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_udp_setsockopt(sock: u32, opt: u32, value: u64) -> i32 {
        unimplemented!(concat!(stringify!(net_udp_setsockopt), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_poll(sock: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_poll), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_tcp_local_addr(sock: u32, out_ptr: *mut u8) -> i32 {
        unimplemented!(concat!(stringify!(net_tcp_local_addr), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_tcp_remote_addr(sock: u32, out_ptr: *mut u8) -> i32 {
        unimplemented!(concat!(stringify!(net_tcp_remote_addr), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_udp_local_addr(sock: u32, out_ptr: *mut u8) -> i32 {
        unimplemented!(concat!(stringify!(net_udp_local_addr), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_udp_remote_addr(sock: u32, out_ptr: *mut u8) -> i32 {
        unimplemented!(concat!(stringify!(net_udp_remote_addr), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_udp_send_to(sock: u32, bytes_ptr: *const u8, bytes_len: u32, remote_family: u32, remote_port: u32, remote_addr_ptr: *const u8, remote_addr_len: u32, remote_scope_id: u32, remote_flow_info: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_udp_send_to), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_udp_recv_from(sock: u32, max_len: u32, out_buf_ptr: *mut u8, out_buf_cap: u32, out_ep_ptr: *mut u8) -> i32 {
        unimplemented!(concat!(stringify!(net_udp_recv_from), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_dns_resolve_len(name_ptr: *const u8, name_len: u32) -> i32 {
        unimplemented!(concat!(stringify!(net_dns_resolve_len), " is only defined on wasm targets"))
    }

    pub unsafe extern "C" fn net_dns_resolve_get(name_ptr: *const u8, name_len: u32, index: u32, out_ptr: *mut u8) -> i32 {
        unimplemented!(concat!(stringify!(net_dns_resolve_get), " is only defined on wasm targets"))
    }

}

#[cfg(not(target_family = "wasm"))]
pub use stubs::*;
