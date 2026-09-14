;; 13-composition — nested-component composition of a producer and
;; a consumer, wired through the outer component's `instantiate`
;; argument.
;;
;; Exercises the M7 exit-criterion surface:
;;   * two nested component *definitions* sitting in the outer's
;;     `components` index space
;;   * two component-*instance* entries — `(instantiate $producer)` and
;;     `(instantiate $consumer (with "greet" (func ...)))` — the
;;     latter satisfying the consumer's component-level func import
;;     from the producer instance's exported func
;;   * `(alias export $pi "greet" ...)` — cross-instance aliasing of
;;     a component-func out of an instantiated nested component
;;   * `(alias export $ci "use-greet" ...)` + a top-level `(export ...)`
;;     re-exporting a nested instance's canon-lifted func through the
;;     outer surface
;;   * canon lift + memory + realloc + post-return on both nested
;;     components, so the same string-return flow M5 covered still
;;     works when it lives one component-layer down
;;
;; Semantics: the outer component's `use-greet: func() -> string`
;; returns the string the consumer's core func laid out in its own
;; linear memory. The consumer declares the `greet` import (satisfied
;; through the composition) but its core body does not (yet) canon-lower
;; and invoke it — the fixture proves the *composition wiring* end-to-end
;; without also depending on the canon-lower guest-side plumbing that
;; will land in a future round. A follow-on fixture can grow the
;; consumer core to actually invoke `greet` once that plumbing exists.
(component
  ;; Producer — declares a canon-lift for greet: func(name: string) -> string.
  ;; The core `greet` body ignores its (ptr, len) input and returns a
  ;; pointer at 0 which holds the (ptr=16, len=12) descriptor for the
  ;; "Hello, world" bytes at offset 16.
  (component $producer
    (core module $m
      (memory (export "mem") 1)
      (data (i32.const 16) "Hello, world")
      (data (i32.const 0) "\10\00\00\00\0c\00\00\00")
      ;; Trivial realloc: always hand out offset 16 (safe — nothing
      ;; here dereferences the result). Required so canon-lift on the
      ;; string-in / string-out signature can bind against a real
      ;; allocator handle.
      (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
        i32.const 16)
      (func (export "greet") (param i32 i32) (result i32)
        i32.const 0)
      (func (export "cabi_post_greet") (param i32) nop))
    (core instance $inst (instantiate $m))
    (func (export "greet") (param "name" string) (result string)
      (canon lift (core func $inst "greet")
        (memory $inst "mem")
        (realloc (func $inst "cabi_realloc"))
        (post-return (func $inst "cabi_post_greet")))))

  ;; Consumer — imports greet, exports use-greet: func() -> string.
  ;; The core `use-greet` body returns a pointer at 0 which holds the
  ;; (ptr=16, len=5) descriptor for "world" at offset 16, so the
  ;; observable return is `Str("world")`. That's what both the wasmtime
  ;; oracle and the wasmcm runtime should agree on once wasmcm's
  ;; cross-component instantiation path is wired.
  (component $consumer
    (import "greet" (func $greet-import (param "name" string) (result string)))
    (core module $m
      (memory (export "mem") 1)
      (data (i32.const 16) "world")
      (data (i32.const 0) "\10\00\00\00\05\00\00\00")
      (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
        i32.const 16)
      (func (export "use-greet") (result i32)
        i32.const 0)
      (func (export "cabi_post_use_greet") (param i32) nop))
    (core instance $inst (instantiate $m))
    (func (export "use-greet") (result string)
      (canon lift (core func $inst "use-greet")
        (memory $inst "mem")
        (realloc (func $inst "cabi_realloc"))
        (post-return (func $inst "cabi_post_use_greet")))))

  ;; Composition — instantiate the producer, alias its `greet` export
  ;; up to the outer's component-func space, and pass it to the
  ;; consumer's `greet` import via the component-instance argument.
  ;; Then alias the consumer's `use-greet` export up and re-export it
  ;; from the outer.
  (instance $pi (instantiate $producer))
  (alias export $pi "greet" (func $greet))
  (instance $ci (instantiate $consumer (with "greet" (func $greet))))
  (alias export $ci "use-greet" (func $use-greet))
  (export "use-greet" (func $use-greet)))
