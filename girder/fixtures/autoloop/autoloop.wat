;; S13 #2 (Tier A, automatic instrumentation) fixture. A core module with a
;; tight INFINITE loop and NO yield/recv/import — the canonical uninstrumentable
;; runaway. `wasm-opt --log-execution` rewrites it to call `env.log_execution` at
;; the loop header (and function entry), turning every back-edge into a yield
;; point with ZERO source cooperation. The runtime supplies log_execution as a
;; JSPI Suspending import (fairness + mid-turn kill in a shared context).
(module
  (func (export "run")
    (loop $l
      (br $l))))
