;; Walk-correctness #3 — A1: SAME nested component instantiated TWICE
;; with different instance-typed args, both syncy.
;;
;; The exact shape the reverse walk mis-resolves today: two
;; ComponentInstance::Instantiate records at root, both with
;; nested_path == [0], with different arg bags. Before this stream the
;; reverse walker picks the first activation and drops the second; post-
;; fix it unions both candidate WIT surfaces.
;;
;; Structure:
;;   - root imports two instance-typed imports
;;     `local:demo/log-sync` and `local:demo/log-async` (both sync-WIT;
;;     the names don't imply async, they just distinguish the two
;;     activation paths — A2 lifts one of them into the async matcher).
;;     Each exports a single function `log(n: u32)`.
;;   - nested $inner takes "host" (instance with `log`), canon-lowers,
;;     passes to a core module that imports `(host, log)`.
;;   - root instantiates $inner twice: once with host=$log_sync_i,
;;     once with host=$log_async_i.
;;   - both nested instances' `run` exports reach the top-level
;;     `run-via-sync` / `run-via-async` exports.
;;
;; Reverse walk expectation:
;;   * pre-fix : returns ONLY one of the two, silently
;;   * post-fix: returns the UNION [
;;       ("local:demo/log-async", "log"),
;;       ("local:demo/log-sync",  "log"),
;;     ] (sorted lexicographically, so async precedes sync)
(component
  (type $log_ty (func (param "n" u32)))
  (import "local:demo/log-sync" (instance $log_sync_i
    (export "log" (func (type $log_ty)))
  ))
  (import "local:demo/log-async" (instance $log_async_i
    (export "log" (func (type $log_ty)))
  ))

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
