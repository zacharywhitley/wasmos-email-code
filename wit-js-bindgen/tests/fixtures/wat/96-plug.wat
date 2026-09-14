;; Plug component core module — exports iface-a.add(x, y) -> u32.
;; Scalar-only signature keeps the wac-plug INTERNAL boundary in the
;; well-tested Phase 2h scalar-shim regime; the top-level export in
;; the socket carries the Phase 2i compound record.
(module
  (memory (export "memory") 1)
  (func (export "local:sock/iface-a#add")
        (param i32 i32) (result i32)
    (i32.add (local.get 0) (local.get 1)))
)
