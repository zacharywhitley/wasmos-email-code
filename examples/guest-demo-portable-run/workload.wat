;; Minimal self-contained component. Exports `run: func() -> s32`
;; returning 42. No imports — the portable adapter can run it under
;; any backend without granting any caps.
;;
;; Rebuild:
;;   wasm-tools parse workload.wat -o workload.wasm
(component
    (core module $m
        (func (export "run") (result i32)
            i32.const 42))
    (core instance $i (instantiate $m))
    (func (export "run") (result s32)
        (canon lift (core func $i "run"))))
