//! `wasi:sockets@0.3.0` (tcp + udp + ip-name-lookup) implemented over
//! `wasip2:host/primitives`.
//!
//! Shape-proof form: scalar-only extern-C entry points that the -cm
//! wrapper layer composes into wit-bindgen's resource, stream, future,
//! and record shapes. See `wasi-p2-common` for the shared host-primitive
//! extern bindings; there is no `wasi-p2-sockets` sibling — sockets is
//! new to this repo at the p3 boundary.
//!
//! ## Runtime state
//!
//! Nearly everything here returns `ERRCODE_NOT_SUPPORTED`. The
//! `wasip2:host/primitives` interface has no socket-shaped leaves
//! today (`host_socket_create`, `host_socket_bind`,
//! `host_socket_connect`, `host_socket_send`, `host_socket_recv`, etc.
//! all TBD). §5.4 signoff keeps host-primitives sync-only; sockets
//! ops that need OS state stay stubbed until those primitives land.
//!
//! Once host-primitive socket leaves exist, each stub becomes a real
//! bounce and the `-cm` layer wraps the async/future/stream companions
//! into wit-bindgen's canonical-ABI shape.
//!
//! ## Wire mapping
//!
//! Resources (`tcp-socket`, `udp-socket`) collapse to `u32` handles
//! that the `-cm` layer allocates and tracks. Addresses (IPv4/IPv6)
//! pass as byte tuples handed in via `(ptr, len)` buffers; error codes
//! collapse to sentinel `u32` returned by each shim. See
//! `error-code::*` in `wit/wasip3/sockets/types.wit` for the numeric
//! contract the `-cm` layer applies.

// Every public entry point in this crate is a `#[no_mangle] pub extern
// "C" fn` that returns `ERRCODE_NOT_SUPPORTED` — the entire module is
// a placeholder waiting on host-primitive socket leaves. Suppressing
// `missing_docs` here rather than repeating "TBD — see module docs"
// on 27 identical shims. When real bodies land the attribute goes
// with them.
#![allow(missing_docs)]

// Positional error-code sentinels matching wit/wasip3/sockets/types.wit
// (variant `error-code`).
const ERRCODE_OK: u32 = 0;
const ERRCODE_NOT_SUPPORTED: u32 = 1;
const _ERRCODE_INVALID_ARG: u32 = 2;
const _ERRCODE_INVALID_STATE: u32 = 5;

// Positional error-code sentinels for ip-name-lookup's separate
// `error-code` variant.
const LOOKUP_NOT_SUPPORTED: u32 = 4;

// -----------------------------------------------------------------------------
// tcp-socket
// -----------------------------------------------------------------------------

/// `tcp-socket.create(family) -> result<tcp-socket, error-code>`.
///
/// `family` is 0 for ipv4, 1 for ipv6 (matches
/// `ip-address-family` positional ordering).
///
/// Writes handle into `*out_handle` on success; returns error-code
/// sentinel. No `host_socket_create` primitive today, so this always
/// returns `not-supported`.
#[no_mangle]
pub unsafe extern "C" fn wasi_sockets_tcp_create(_family: u32, _out_handle: *mut u32) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

/// `tcp-socket.bind(local-address)`.
///
/// Address encoding: `(family, port, addr_ptr, addr_len)` — `addr_len`
/// is 4 for ipv4, 16 for ipv6. Scope-id / flow-info for ipv6 are
/// carried by the `-cm` layer via a separate call site when needed.
#[no_mangle]
pub unsafe extern "C" fn wasi_sockets_tcp_bind(
    _handle: u32,
    _family: u32,
    _port: u32,
    _addr_ptr: *const u8,
    _addr_len: u32,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

/// `tcp-socket.connect(remote-address) -> async result`.
///
/// The `async` companion (returning a future) is synthesized by the
/// `-cm` layer as an immediately-resolved future carrying this shim's
/// error-code result. Real async completion needs a `host_socket_poll`
/// primitive.
#[no_mangle]
pub unsafe extern "C" fn wasi_sockets_tcp_connect(
    _handle: u32,
    _family: u32,
    _port: u32,
    _addr_ptr: *const u8,
    _addr_len: u32,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

/// `tcp-socket.listen() -> result<stream<tcp-socket>, error-code>`.
///
/// The `stream<tcp-socket>` accept-loop is synthesized by the `-cm`
/// layer as an immediately-closed empty stream when this shim returns
/// non-ok.
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_listen(_handle: u32) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

/// `tcp-socket.send(data: stream<u8>) -> future<result>`.
///
/// `-cm` layer collapses the caller's `stream<u8>` into a single
/// `(ptr, len)` buffer handed to this shim; future resolves immediately
/// with this shim's result. Real streaming needs host_socket_send +
/// subtask polling.
#[no_mangle]
pub unsafe extern "C" fn wasi_sockets_tcp_send(
    _handle: u32,
    _data_ptr: *const u8,
    _data_len: u32,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

/// `tcp-socket.receive() -> tuple<stream<u8>, future<result>>`.
///
/// `-cm` layer synthesizes an immediately-closed empty stream when
/// this shim returns non-ok. Real receive needs host_socket_recv +
/// subtask polling to feed the stream.
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_receive(_handle: u32) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

/// `tcp-socket.get-local-address() -> result<ip-socket-address, error-code>`.
///
/// Writes address into `(out_ptr, out_cap)` with layout
/// `family(u32) | port(u32) | scope-id(u32) | flow-info(u32) | addr_bytes`.
#[no_mangle]
pub unsafe extern "C" fn wasi_sockets_tcp_get_local_address(
    _handle: u32,
    _out_ptr: *mut u8,
    _out_cap: u32,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

/// `tcp-socket.get-remote-address()`. Same layout as get-local-address.
#[no_mangle]
pub unsafe extern "C" fn wasi_sockets_tcp_get_remote_address(
    _handle: u32,
    _out_ptr: *mut u8,
    _out_cap: u32,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

/// `tcp-socket.get-is-listening() -> bool`.
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_get_is_listening(_handle: u32) -> u32 {
    0
}

/// `tcp-socket.get-address-family() -> ip-address-family`. Returns
/// positional index: 0 for ipv4, 1 for ipv6.
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_get_address_family(_handle: u32) -> u32 {
    0
}

/// `tcp-socket.set-listen-backlog-size(value: u64)`.
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_set_listen_backlog_size(_handle: u32, _value: u64) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

// Keep-alive knobs — all TBD.

#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_get_keep_alive_enabled(
    _handle: u32,
    _out: *mut u32,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_set_keep_alive_enabled(_handle: u32, _value: u32) -> u32 {
    ERRCODE_NOT_SUPPORTED
}
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_get_keep_alive_idle_ns(
    _handle: u32,
    _out: *mut u64,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_set_keep_alive_idle_ns(_handle: u32, _ns: u64) -> u32 {
    ERRCODE_NOT_SUPPORTED
}
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_get_keep_alive_interval_ns(
    _handle: u32,
    _out: *mut u64,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_set_keep_alive_interval_ns(_handle: u32, _ns: u64) -> u32 {
    ERRCODE_NOT_SUPPORTED
}
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_get_keep_alive_count(
    _handle: u32,
    _out: *mut u32,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_set_keep_alive_count(_handle: u32, _count: u32) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_get_hop_limit(_handle: u32, _out: *mut u32) -> u32 {
    ERRCODE_NOT_SUPPORTED
}
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_set_hop_limit(_handle: u32, _value: u32) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_get_recv_buffer_size(
    _handle: u32,
    _out: *mut u64,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_set_recv_buffer_size(_handle: u32, _bytes: u64) -> u32 {
    ERRCODE_NOT_SUPPORTED
}
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_get_send_buffer_size(
    _handle: u32,
    _out: *mut u64,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_set_send_buffer_size(_handle: u32, _bytes: u64) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

/// `resource_drop(tcp-socket)`.
#[no_mangle]
pub extern "C" fn wasi_sockets_tcp_drop(_handle: u32) -> u32 {
    ERRCODE_OK
}

// -----------------------------------------------------------------------------
// udp-socket
// -----------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn wasi_sockets_udp_create(_family: u32, _out_handle: *mut u32) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

#[no_mangle]
pub unsafe extern "C" fn wasi_sockets_udp_bind(
    _handle: u32,
    _family: u32,
    _port: u32,
    _addr_ptr: *const u8,
    _addr_len: u32,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

#[no_mangle]
pub unsafe extern "C" fn wasi_sockets_udp_connect(
    _handle: u32,
    _family: u32,
    _port: u32,
    _addr_ptr: *const u8,
    _addr_len: u32,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

#[no_mangle]
pub extern "C" fn wasi_sockets_udp_disconnect(_handle: u32) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

/// `udp-socket.send(data, remote-address) -> async result`.
///
/// `remote_present` is 0 for `option::none`, 1 for `option::some`; when
/// none, `family / port / addr_ptr / addr_len` are ignored.
#[no_mangle]
pub unsafe extern "C" fn wasi_sockets_udp_send(
    _handle: u32,
    _data_ptr: *const u8,
    _data_len: u32,
    _remote_present: u32,
    _family: u32,
    _port: u32,
    _addr_ptr: *const u8,
    _addr_len: u32,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

/// `udp-socket.receive() -> async result<tuple<list<u8>, ip-socket-address>>`.
///
/// The `-cm` layer synthesizes an immediately-resolved failure future
/// when this shim returns non-ok. Real receive needs
/// `host_socket_recv_dgram` + subtask polling.
#[no_mangle]
pub unsafe extern "C" fn wasi_sockets_udp_receive(
    _handle: u32,
    _out_data_ptr: *mut u8,
    _out_data_cap: u32,
    _out_addr_ptr: *mut u8,
    _out_addr_cap: u32,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

#[no_mangle]
pub unsafe extern "C" fn wasi_sockets_udp_get_local_address(
    _handle: u32,
    _out_ptr: *mut u8,
    _out_cap: u32,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

#[no_mangle]
pub unsafe extern "C" fn wasi_sockets_udp_get_remote_address(
    _handle: u32,
    _out_ptr: *mut u8,
    _out_cap: u32,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

#[no_mangle]
pub extern "C" fn wasi_sockets_udp_get_address_family(_handle: u32) -> u32 {
    0
}

#[no_mangle]
pub extern "C" fn wasi_sockets_udp_get_unicast_hop_limit(
    _handle: u32,
    _out: *mut u32,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}
#[no_mangle]
pub extern "C" fn wasi_sockets_udp_set_unicast_hop_limit(_handle: u32, _value: u32) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

#[no_mangle]
pub extern "C" fn wasi_sockets_udp_get_recv_buffer_size(
    _handle: u32,
    _out: *mut u64,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}
#[no_mangle]
pub extern "C" fn wasi_sockets_udp_set_recv_buffer_size(_handle: u32, _bytes: u64) -> u32 {
    ERRCODE_NOT_SUPPORTED
}
#[no_mangle]
pub extern "C" fn wasi_sockets_udp_get_send_buffer_size(
    _handle: u32,
    _out: *mut u64,
) -> u32 {
    ERRCODE_NOT_SUPPORTED
}
#[no_mangle]
pub extern "C" fn wasi_sockets_udp_set_send_buffer_size(_handle: u32, _bytes: u64) -> u32 {
    ERRCODE_NOT_SUPPORTED
}

/// `resource_drop(udp-socket)`.
#[no_mangle]
pub extern "C" fn wasi_sockets_udp_drop(_handle: u32) -> u32 {
    ERRCODE_OK
}

// -----------------------------------------------------------------------------
// ip-name-lookup
// -----------------------------------------------------------------------------

/// `ip-name-lookup.resolve-addresses(name) -> async result<list<ip-address>>`.
///
/// The `-cm` layer synthesizes an immediately-resolved failure future
/// on non-ok. Real DNS needs `host_dns_resolve` + subtask polling.
#[no_mangle]
pub unsafe extern "C" fn wasi_sockets_dns_resolve(
    _name_ptr: *const u8,
    _name_len: u32,
    _out_ptr: *mut u8,
    _out_cap: u32,
) -> u32 {
    LOOKUP_NOT_SUPPORTED
}
