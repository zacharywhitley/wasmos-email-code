;; Plug component core module — exports iface-a.greet which echoes
;; its input string. The canon-lift wraps this into a `(name: string)
;; -> string` component-func returning a pointer to (str_ptr, str_len).
(module
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 1024))
  (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $heap))
    (local.set $p (i32.and
      (i32.add (local.get $p) (i32.const 3))
      (i32.const -4)))
    (global.set $heap (i32.add (local.get $p) (local.get 3)))
    (local.get $p))
  ;; greet(name_ptr, name_len) -> ret_ptr. Echoes the input: allocates
  ;; a fresh copy, writes (copy_ptr, copy_len) to the return area.
  (func (export "local:sock/iface-a#greet") (param i32 i32) (result i32)
    (local $ret i32) (local $cp i32)
    (local.set $ret
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 4) (i32.const 8)))
    (local.set $cp
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 1) (local.get 1)))
    (memory.copy (local.get $cp) (local.get 0) (local.get 1))
    (i32.store (local.get $ret) (local.get $cp))
    (i32.store (i32.add (local.get $ret) (i32.const 4)) (local.get 1))
    (local.get $ret))
  (func (export "cabi_post_local:sock/iface-a#greet") (param i32))
)
