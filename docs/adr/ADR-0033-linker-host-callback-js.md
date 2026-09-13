# ADR 0033 — Linker host-callback primitive for `host:js` (V8/workerd)

- **Status:** Draft (ADR-0031 accepted 2026-09-13 — unblocked; likely
  closes as "no ADR needed" pending author confirmation)
- **Date:** 2026-09-12
- **Related:** `ADR-0031-linker-host-callback.md` (the wasmtime-side
  precedent this ADR mirrors)

## Context

ADR-0031 accepted the linker host-callback primitive for
`host:wasmtime`. The V8/workerd adapter (`adapter-js`) targets
browser + Cloudflare Workers runtimes; the primitive shape there
is fundamentally different.

V8's WebAssembly.Instance takes an `imports` object at instantiation
time:

```js
new WebAssembly.Instance(module, {
  env: {
    fiji_jit_instantiate_into_table: (offset, len) => {
      // ...
    }
  }
})
```

Registration is per-instantiate, closure-based, JS-native.

## Decision (draft)

The V8 adapter DOES NOT need a WIT-level primitive equivalent to
ADR-0031. Language runtimes running under `adapter-js` can register
JS closures directly at Instance construction time.

The `host:js` interface may add a `register-callback` shape for
consumers that go through it rather than direct JS interop, but
this is optional and doesn't share a code path with ADR-0031.

## Open questions

1. Is there a language-runtime consumer that would NEED WIT-level
   uniformity across `host:wasmtime` and `host:js`? If so, this
   ADR needs a real proposal. If not (as suspected), it can be
   closed as "no primitive needed."
2. Does workerd's isolate model affect the answer? Probably not —
   the isolate boundary is orthogonal to registration.

## Status

Draft. Likely closed as "no ADR needed; V8's native API is
sufficient." Flagged as a follow-up in ADR-0031 §Rollout for
completeness.
