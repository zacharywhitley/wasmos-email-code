;; A component whose `run` calls wasi:cli/exit.exit-with-code(42).
;; Under the CLI's I32Exit handler this should exit with code 42.
;; Needs `--cap wasi-p2` (or `--full-trust`).
(component
    (import "wasi:cli/exit@0.2.12" (instance $e
        (export "exit-with-code" (func (param "status-code" u8)))
    ))
    (core func $exit_lower (canon lower (func $e "exit-with-code")))
    (core module $m
        (import "wasi" "exit-with-code" (func $exit (param i32)))
        (func (export "run")
            i32.const 42
            call $exit
            unreachable))
    (core instance $mi (instantiate $m
        (with "wasi" (instance (export "exit-with-code" (func $exit_lower))))))
    (func (export "run")
        (canon lift (core func $mi "run")))
)
