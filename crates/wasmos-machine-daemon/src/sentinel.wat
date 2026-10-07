;; Sentinel guest for WasmtimeChildRuntime — slice 4.
;;
;; Earlier (slice 3) this module did nothing but block on stdin,
;; proving only that a wasmtime child could outlive its invoking
;; CLI. Slice 4 strengthens the proof: before blocking, the guest
;; actually consumes the machine-durable preopen, so the test can
;; see — host-side — that the realization reached its own storage.
;;
;; The daemon starts wasmtime with a single preopen:
;;     --dir <host-durable>::/machine
;; which lands at WASI fd 3 (the first preopen fd).
;;
;; On startup, this guest:
;;   1. path_open("marker") relative to fd 3, with
;;      OFLAGS_CREAT and FDFLAG_APPEND.
;;   2. fd_write "ping\n" to the opened fd.
;;   3. fd_write "sentinel: appended to /machine/marker\n" to
;;      stdout (fd 1) so the daemon's runtime.log captures that
;;      the guest reached the preopen.
;;   4. loop fd_read(0, ...) forever — same lifetime binding as
;;      slice 3; closing stdin exits.
;;
;; Memory layout:
;;   [0..6)      "marker"
;;   [16..21)    "ping\n"
;;   [32..40)    iovec {base, len}         (reused across writes)
;;   [40..44)    nwritten                  (output)
;;   [48..52)    opened_fd                 (output of path_open)
;;   [64..72)    stdin iovec
;;   [72..76)    nread
;;   [80..160)   stdout message (literal below)
;;   [192..193)  stdin read buffer (1 byte)
(module
  (import "wasi_snapshot_preview1" "path_open"
    (func $path_open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_write"
    (func $fd_write (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_read"
    (func $fd_read (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "proc_exit"
    (func $proc_exit (param i32)))

  (memory 1)
  (export "memory" (memory 0))

  (data (i32.const 0) "marker")
  (data (i32.const 16) "ping\n")
  (data (i32.const 80)
    "sentinel: appended to /machine/marker\n")

  (func (export "_start")
    (local $fd i32)
    (local $rc i32)

    ;; path_open(
    ;;   dirfd      = 3            (/machine preopen)
    ;;   dirflags   = 0
    ;;   path_ptr   = 0, len = 6   ("marker")
    ;;   oflags     = OFLAGS_CREAT (1)
    ;;   fs_rights_base       = FD_READ (2) | FD_SEEK (4) | FD_WRITE (64)
    ;;                          | FD_FILESTAT_GET (1<<21 = 2097152)
    ;;                        = 2097222
    ;;   fs_rights_inheriting = 0
    ;;   fdflags    = FDFLAG_APPEND (1)
    ;;   out_fd_ptr = 48)
    (local.set $rc
      (call $path_open
        (i32.const 3)
        (i32.const 0)
        (i32.const 0) (i32.const 6)
        (i32.const 1)
        (i64.const 2097222)
        (i64.const 0)
        (i32.const 1)
        (i32.const 48)))
    (if (local.get $rc)
      (then (call $proc_exit (local.get $rc))))

    (local.set $fd (i32.load (i32.const 48)))

    ;; write "ping\n" to the opened fd
    (i32.store (i32.const 32) (i32.const 16))
    (i32.store (i32.const 36) (i32.const 5))
    (local.set $rc (call $fd_write
      (local.get $fd)
      (i32.const 32) (i32.const 1)
      (i32.const 40)))
    (if (local.get $rc)
      (then (call $proc_exit (local.get $rc))))

    ;; log one line to stdout (fd 1) so the daemon's runtime.log
    ;; records that the guest reached the preopen.
    (i32.store (i32.const 32) (i32.const 80))
    (i32.store (i32.const 36) (i32.const 38))  ;; length of literal
    (drop (call $fd_write
      (i32.const 1)
      (i32.const 32) (i32.const 1)
      (i32.const 40)))

    ;; same stdin-blocking loop as slice 3 — the realization lives
    ;; until the daemon closes its end of the pipe.
    (i32.store (i32.const 64) (i32.const 192))
    (i32.store (i32.const 68) (i32.const 1))
    (block $eof
      (loop $read
        (drop (call $fd_read
          (i32.const 0)
          (i32.const 64) (i32.const 1)
          (i32.const 72)))
        (br_if $eof (i32.eqz (i32.load (i32.const 72))))
        (br $read)))

    (call $proc_exit (i32.const 0))))
