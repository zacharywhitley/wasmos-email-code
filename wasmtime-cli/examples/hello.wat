;; A trivial component: `run: func() -> u32` returns 7.
;; Meant as a smoke test of the CLI runner.
(component
    (core module $m
        (func (export "seven") (result i32) i32.const 7))
    (core instance $mi (instantiate $m))
    (func (export "run") (result u32)
        (canon lift (core func $mi "seven")))
)
