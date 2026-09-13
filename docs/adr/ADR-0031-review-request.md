# ADR-0031 — Review Request

**Submitted**: 2026-09-12
**ADR**: `ADR-0031-linker-host-callback.md`
**Prototype**: proven end-to-end (see below); ready for accept/reject decision.

## The decision the reviewer is being asked to make

Whether to accept the primitive proposed in ADR-0031 for wasmOS's
`host:wasmtime` interface. Concretely:

- Add `linker.define-func-with-callback(...)` +
  `resolve-callback-recipient` to `host:wasmtime` at 0.11.0
- Add `callback-recipient` interface (companion export) at 0.11.0
- Support the "two-component model" (registrar + recipient in
  distinct component Instances) as the standard pattern for
  language-runtime substrates that need cross-store host callbacks
- Adopt the scoped-TLS pattern in wasmos as the embedder-side
  wire-up

## What has been prototyped

Nine wasmos commits + eight fijivm commits. All in this repo's
`main` branch as of 2026-09-12.

Design + code chain:

1. `aa379fd` (wasmos) — ADR-0031 v1
2. `0ad1b93` (wasmos) — WIT placeholder
3. `8555ef4` (wasmos) — registration mechanic + rev 2 (two-component)
4. `db76199` (wasmos) — marshalling + §Invocation slice recon
5. `60e030a` (wasmos) — scoped-TLS module + closure integration
6. `4f7753b` (wasmos) — canonical-ABI codec + Instance::get_export dispatch
7. `4adf10b` (wasmos) — embedder wire-up in `invoke_with_scope`
8. `fa8eae2` (wasmos) — e2e prototype test (reaches reentrancy trap)
9. `9ef5423` (wasmos) — async dispatch (`call_async` + `post_return_async`)
10. `78d1d5f37` (fijivm) — registrar crate
11. `58bec1fe1` (fijivm) — recipient crate
12. `c735da358` (fijivm) — recipient init + registrar imports
13. `a7b66cba6` (fijivm) — wac-composable
14. `a72647194` (fijivm) — inner-module second-stage smoke
15. `5a94fda62` (fijivm) — outer-module byte-fix
16. (wasmos) — separate-instances test — DISPATCH SUCCEEDS

Companion artifact: `ADR-0031-security-review-checklist.md` — the
unsafe surface's structure + reviewer questions.

## Empirical validation

Two integration tests in the wasmos repo:

### `e2e_adr_0031_prototype` (wac-composed fixture)

Registrar + recipient composed into one Instance via `wac`. Executes
the full ADR-0031 chain, then trips wasmtime's per-Instance
reentrance check — exactly as ADR-0031 rev 2 §The flaw predicted.
Trap message:

```
handle-linker-callback call failed: wasm trap: cannot enter component instance
```

### `e2e_adr_0031_separate_instances` (distinct-instance fixture)

Registrar + recipient loaded as distinct Instances in the same
store. Executes the full ADR-0031 chain successfully — the callback
dispatch reaches the recipient's Rust code with the actual arg
values marshalled correctly:

```
[fiji-jit-registrar] inner.run() trapped: recipient trap:
fiji-jit-recipient: JIT_INSTALL(mem_offset=100, byte_len=20)
reached this component
```

The recipient's response (an `Err(...)` in this smoke because the
real JIT work is out of scope for this fixture) is lifted back
through `Val::Result(Err(...))` and fired as a wasm trap. The
whole loop closes.

## Two-component model, empirically validated

The two tests are the empirical dual of ADR-0031 rev 2:
- Same-Instance recipient (prototype test): reentrance trap fires,
  as predicted in §The flaw
- Distinct-Instance recipient (separate-instances test): dispatch
  succeeds, as predicted in §Resolution

## What isn't in the prototype

Deliberately out of scope of the ADR proposal itself (see the ADR's
open questions):

- **Callback-id collision handling** — spec says nothing yet; if two
  registrations use the same id on the same recipient, silent
  shadow / last-writer-wins / error?
- **Recipient-initialization ABI** — Fiji's use case needs the
  recipient to reach the substrate's memory. Design (A) in the
  fijivm recipient crate documents an `initialize(memory, table)`
  export. wit-bindgen 0.44 doesn't cleanly expose `borrow<T>`
  resource ownership that survives call return; owned-handle
  variant is a follow-up
- **Wasmtime `component::concurrent::tls` upstream `pub`** — an
  optional cleanup that would let wasmos consume wasmtime's own
  audited pattern instead of maintaining a mirror
- **Wasmtime v46 + edge + WAMR + V8 adapters** — separate follow-up
  ADRs (see `ADR-0032-linker-host-callback-wamr.md`,
  `ADR-0033-linker-host-callback-v8.md` stubs)

## Approval decision paths

**Accept (as proposed + prototyped)**: prototype code merges as
ADR-0031-implementation branch → ships in 0.11. Fiji picks it up
in fiji-0.6.1. Security-review-checklist artifact is the audit trail
for the unsafe surface.

**Accept with modifications**: name specific changes; author cycles
to address. Common modifications requested might include:
- Different naming or type shape for the WIT interface
- Different rollout window (e.g. accept at 0.12 not 0.11)
- Requirement for wasmtime-upstream pub before landing
- Additional conformance test coverage

**Reject**: the ADR is closed. Fiji's use case must be resolved via
paths (b) or (c) from §Invocation slice recon:
- (b) full async yield architecture — substantial rework
- (c) recipient as raw wasm module in nested store — loses
  `host:wasmtime` access; may not fit Fiji's JIT

**Defer**: revisit after specified milestone. Fiji's Path B
(fiji-shell embedding wasmos as a library rather than being a
workload) is available as a transitional stance while the ADR is
under review.

## Files for reviewer

```
docs/adr/ADR-0031-linker-host-callback.md           # design + rationale
docs/adr/ADR-0031-security-review-checklist.md      # unsafe surface
docs/adr/ADR-0031-review-request.md                 # this file
wit/linker-callback.wit                             # proposed WIT (registrar-side)
wit/callback-recipient.wit                          # proposed WIT (recipient-side)
src/callback_dispatch_tls.rs                        # scoped-TLS module
src/host_wasmtime_component.rs                      # closure + dispatch
src/host_invocation.rs (invoke_with_scope)          # embedder wire-up
tests/e2e_adr_0031_prototype.rs                     # composed-fixture test
tests/e2e_adr_0031_separate_instances.rs            # distinct-instance test
```

## Reviewer response

When you make the call, please update the ADR's `Status:` header
(currently `Proposed`) to one of `Accepted` / `Rejected` /
`Deferred` and file a short note in `docs/adr/decisions/` or the
equivalent per the repo's convention.

For any modifications requested, note them below the Status line
and the author will iterate.
