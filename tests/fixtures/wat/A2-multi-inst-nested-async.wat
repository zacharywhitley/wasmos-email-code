;; Walk-correctness #3 — A2: structural sibling of A1, but the second
;; activation's outer arg is a freestanding root-level import named
;; `log-async` so `--async-imports=log-async` (world-freestanding form
;; per `src/emit/async_imports.rs::AsyncImports::from_specs`) matches
;; the union'd candidate `("$root", "log-async")`.
;;
;; Purpose: end-to-end shape assertion on the async allow-list
;; derivation. Without the reverse-walk widen from Option -> set the
;; first activation's WIT surface (sync) is the only candidate the
;; matcher sees, so the wire `(host, log)` is silently dropped and
;; wasm-opt never marks it. With the widen both surfaces are visible
;; and the wire is opted into the Asyncify allow-list.
;;
;; Structure (delta from A1):
;;   - root import #1 stays `local:demo/log-sync` (instance-typed).
;;   - root import #2 is a freestanding func `log-async(n: u32)`
;;     wrapped into a component-instance-from-exports so it can satisfy
;;     the nested's instance-typed `host` arg.
;;   - $inner is byte-identical to A1's $inner.
;;
;; Reverse walk expectation (post-fix, sorted):
;;   * (scope=[0], ci=<$m_i>, "host", "log") -> [
;;       ("$root",              "log-async"),
;;       ("local:demo/log-sync", "log"),
;;     ]
;;
;; Allow-list expectation with `--async-imports=log-async`:
;;   * `host.log` present (matched via the `$root` activation).
(component
  (type $log_ty (func (param "n" u32)))
  (import "local:demo/log-sync" (instance $log_sync_i
    (export "log" (func (type $log_ty)))
  ))
  (import "log-async" (func $log_async_h (type $log_ty)))
  (instance $log_async_i (export "log" (func $log_async_h)))

  (component $inner
    (type $log_ty (func (param "n" u32)))
    (import "host" (instance $host
      (export "log" (func (type $log_ty)))
    ))
    (alias export $host "log" (func $log_h))
    (core func $log_c (canon lower (func $log_h)))
    (core instance $host_i (export "log" (func $log_c)))
    (core module $m
      (import "host" "log" (func $log (param i32)))
      (func $run (export "run") (param i32) (result i32)
        local.get 0
        call $log
        local.get 0
      )
      (memory (export "memory") 1)
    )
    (core instance $m_i (instantiate $m
      (with "host" (instance $host_i))
    ))
    (alias core export $m_i "run" (core func $run))
    (alias core export $m_i "memory" (core memory $mem))
    (type $run_ty (func (param "x" u32) (result u32)))
    (func $run_l (type $run_ty) (canon lift (core func $run) (memory $mem)))
    (export "run" (func $run_l))
  )

  (instance $inner_sync_i (instantiate $inner
    (with "host" (instance $log_sync_i))
  ))
  (instance $inner_async_i (instantiate $inner
    (with "host" (instance $log_async_i))
  ))

  (alias export $inner_sync_i "run" (func $run_sync))
  (alias export $inner_async_i "run" (func $run_async))
  (export "run-via-sync" (func $run_sync))
  (export "run-via-async" (func $run_async))
)
