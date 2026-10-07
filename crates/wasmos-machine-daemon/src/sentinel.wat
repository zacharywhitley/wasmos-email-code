;; Sentinel guest for WasmtimeChildRuntime.
;;
;; This module exists for exactly one reason: to be a WASI
;; preview1 program that does not exit on its own. The daemon
;; spawns `wasmtime run sentinel.wat` with stdin as a kept-open
;; pipe. The guest calls fd_read(0) in a loop; while the pipe is
;; open and empty, fd_read blocks. When the daemon dies and its
;; end of the pipe closes, fd_read returns 0 bytes and the loop
;; exits — the sentinel cleans up along with its owner.
;;
;; Minimal memory layout:
;;   bytes [0..8)   iovec[0] = { base: 16, len: 1 }
;;   bytes [8..12)  nread (output)
;;   bytes [16..17) read buffer (1 byte)
(module
  (import "wasi_snapshot_preview1" "fd_read"
    (func $fd_read (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "proc_exit"
    (func $proc_exit (param i32)))
  (memory 1)
  (export "memory" (memory 0))
  (func (export "_start")
    ;; iovec: base=16, len=1
    (i32.store (i32.const 0) (i32.const 16))
    (i32.store (i32.const 4) (i32.const 1))
    (block $eof
      (loop $read
        ;; fd_read(fd=0, iovs=0, iovs_len=1, nread_ptr=8)
        (drop (call $fd_read
          (i32.const 0)
          (i32.const 0)
          (i32.const 1)
          (i32.const 8)))
        ;; if nread == 0 → stdin closed → exit
        (br_if $eof (i32.eqz (i32.load (i32.const 8))))
        (br $read)))
    (call $proc_exit (i32.const 0))))
