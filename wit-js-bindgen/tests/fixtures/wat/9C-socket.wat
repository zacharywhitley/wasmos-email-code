;; Socket component core module — imports iface-a.dispatch (returns
;; general variant `event { tick, ping(u32), reset }`) and exports
;; iface-b.encode(n: u32) -> u32 which internally forwards through
;; iface-a and returns a packed encoding of the returned variant:
;;   (disc << 24) | (payload & 0x00ffffff)
;; So the caller can verify BOTH disc AND payload made it through
;; cleanly across the wac-plug boundary.
;;
;; The exported signature is scalar — WORLD-level ctx-typed
;; trampoline stays trivial. The INTERNAL socket→plug boundary
;; carries the variant; that's where Phase 2ℓ.6's Variant WitPrimType
;; kicks in.
(module
  (import "local:sock/iface-a" "dispatch"
    (func $dispatch (param i32 i32)))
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
  ;; encode(n) -> u32 = (disc << 24) | payload
  (func (export "local:sock/iface-b#encode")
        (param i32) (result i32)
    (local $ret_ptr i32) (local $disc i32) (local $payload i32)
    (local.set $ret_ptr
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 4) (i32.const 8)))
    (call $dispatch (local.get 0) (local.get $ret_ptr))
    (local.set $disc    (i32.load8_u          (local.get $ret_ptr)))
    (local.set $payload (i32.load    offset=4 (local.get $ret_ptr)))
    (i32.or
      (i32.shl (local.get $disc) (i32.const 24))
      (i32.and (local.get $payload) (i32.const 0x00ffffff))))
)
