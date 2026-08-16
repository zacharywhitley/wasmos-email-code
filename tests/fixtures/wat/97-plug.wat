;; Plug component core module — exports iface-a.identity(n: u32) -> u32.
;; Scalar-only so wac-plug's internal boundary stays trivial; the
;; top-level export in the socket carries the Phase 2i variant type.
(module
  (memory (export "memory") 1)
  (func (export "local:sock/iface-a#identity")
        (param i32) (result i32)
    (local.get 0))
)
