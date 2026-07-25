;; Source WAT for tests/jspi/mod.wasm. Regenerate with:
;;   wat2wasm tests/jspi/mod.wat -o tests/jspi/mod.wasm
;;
;; The exported `call` funnels its i32 arg to the imported
;; `$root.async-double`. When wit-js-bindgen wraps that import in
;; WebAssembly.Suspending, calling `call` under a
;; WebAssembly.promising wrapper stack-switches until the JS impl's
;; Promise resolves.
(module
  (import "$root" "async-double" (func $ad (param i32) (result i32)))
  (func (export "call") (param i32) (result i32)
    local.get 0
    call $ad)
)
