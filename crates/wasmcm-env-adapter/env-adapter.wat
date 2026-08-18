;; env-adapter.wat — satisfies the raw `env.wasmcm_host_call_v2`
;; extern that the runtime-guest imports under
;; `--features trampoline-inline` (see ADR-017 + the
;; 2026-08-15 structural review rec #5 + the 2026-08-19 relight).
;;
;; This adapter is passed to `wasm-tools component new` via
;; `--adapt env=dist/env-adapter.wasm` so componentize can resolve
;; the raw extern into a first-class world import. The adapter is
;; UNSHADOWED failure-mode only — any embedder that actually wants
;; host-provider dispatch shadows this binding at link time with
;; `hosts/rust-cm::install_host_provider_dispatcher`, which
;; overrides the adapter's export with a real HostCallbackDispatch
;; body.
;;
;; Unshadowed calls trap with `unreachable`. The failure surface
;; ("wasm trap at env-adapter") is unambiguous — it tells the
;; embedder that they need to shadow the extern, not that the
;; workload is broken. Writing HOST_ERR_UNSUPPORTED into the guest
;; err-slot would require an imported memory + a
;; `wasm-tools`-composed shared-memory adapter, which is much
;; larger machinery for a strictly-worse failure mode (silent-
;; success-with-empty-results if the guest doesn't check
;; carefully).
;;
;; Wire (identical to `wasmcm_host_call_v2` in
;; crates/wasmcm-runtime-guest/src/host_imports.rs):
;;   provider_handle:      u32
;;   func_idx:             u32
;;   args_frame_ptr:       u32
;;   args_frame_len:       u32
;;   out_results_ptr:      u32
;;   out_results_len_ptr:  u32
;;   out_err_ptr:          u32
;; -> u32                          (reserved; always 0 today)

(module
  (func (export "wasmcm_host_call_v2")
        (param i32 i32 i32 i32 i32 i32 i32)
        (result i32)
    unreachable))
