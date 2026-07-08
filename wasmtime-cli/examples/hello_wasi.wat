;; A component that imports wasi:random and returns a random u32 as `run`.
;; Requires `--cap wasi-p2` (or `--full-trust`) to link.
(component
    (import "wasi:random/random@0.2.12" (instance $r
        (export "get-random-u64" (func (result u64)))
    ))
    (core func $get_lower (canon lower (func $r "get-random-u64")))
    (core module $m
        (import "wasi" "get-random-u64" (func $get (result i64)))
        (func (export "run") (result i32)
            call $get
            i32.wrap_i64))
    (core instance $mi (instantiate $m
        (with "wasi" (instance (export "get-random-u64" (func $get_lower))))))
    (func (export "run") (result u32)
        (canon lift (core func $mi "run")))
)
