;; A component that touches wasi:filesystem. Should link under `--cap wasi-p2`
;; but fail under `--cap wasi-p2-pure` (which withholds the filesystem
;; interface). We import get-directories only for its type-checking effect —
;; no core code needed. Instantiation checks import satisfaction.
(component
    (import "wasi:filesystem/preopens@0.2.12" (instance $pre
        (export "get-directories" (func (result (list (tuple u32 string)))))
    ))
    (core module $m
        (func (export "run") (result i32) i32.const 0))
    (core instance $mi (instantiate $m))
    (func (export "run") (result u32)
        (canon lift (core func $mi "run")))
)
