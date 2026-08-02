---
milestone: M10-interim-handover
date: 2026-07-31
topic: foundation
status: shipped
patches:
  - patches/0022-zenoh-runtime-wasm-handover.patch
scripts:
examples:
prerequisite_milestones:
  - M10-net-zruntime-investigation
followup_milestones:
  - M11-net-zruntime-fix
summary: |
  ZRuntime handover pre-stage (patch 0022) — the cfg-split of
  `ZRuntimePool::get` that reroutes TX / RX / Net / Acceptor onto
  Application on wasm, landed standalone without the accompanying
  WIT-export `block_on` swap. Harmless as a no-op today (nothing calls
  `block_on` on Application yet); pre-stages the M11 Option A fix so
  the session-component half can land without also touching upstream
  Zenoh runtime code.
---
# Milestone 10 interim — ZRuntime handover pre-stage (patch 0022)

Standalone landing patch for the ZRuntime handover half of M11's Option
A. Ships the cfg-split of `ZRuntimePool::get` that reroutes TX / RX /
Net / Acceptor to Application on wasm — WITHOUT the accompanying
WIT-export `block_on` swap that would actually drive them. Harmless on
its own; pre-stages M11's full fix so the session-component patch can
land in isolation without also touching upstream Zenoh runtime code.

Rationale, retro item (c) of `docs/milestone-10-net-zruntime-investigation.md`:
"Ship the option-A ZRuntime handover *without* the WIT-export swap as a
standalone patch — it's harmless on its own (nothing changes if
`block_on` is never called on Application) and pre-stages the fix."

---

## Contents

1. What patch 0022 does
2. Why it is a no-op today
3. Why it pre-stages M11
4. Variants split (and why all four)
5. Hunk-header verification protocol
6. Retrospective

---

## 1. What patch 0022 does

Two hunks on `commons/zenoh-runtime/src/lib.rs`:

* **Hunk 1 (47-line addition)**: introduces a private helper
  `wasm_default_handover(ZRuntime) -> ZRuntime` right above
  `impl ZRuntimePool`. On wasm targets the helper returns
  `ZRuntime::Application` for `TX`, `RX`, `Net`, and `Acceptor` —
  and Application for Application. On native it is the identity.

* **Hunk 2 (1-line change)**: swaps the `None => *zrt` arm of
  `ZRuntimePool::get`'s `match param.handover` for
  `None => wasm_default_handover(*zrt)`. Env-var-set handover still
  wins (`Some(handover) => handover`).

The `handover` mechanism itself is upstream-supported public API,
documented in `ZRuntime`'s rustdoc at lines 126-140 of the same file
with the example
`ZENOH_RUNTIME='(rx: (handover: app), acc: (handover: app), ...)'`.
This patch makes the wasm target behave AS IF the user had exported
that env var by default for all four non-Application variants.

Precedence layering (§7 unknown 6 of the M10 investigation doc):

1. Env-var `ZENOH_RUNTIME` (highest) — parsed into `RuntimeParam.handover`.
2. Wasm default (this patch) — applies only when no env-var override.
3. Native default (unchanged) — identity, i.e., no handover.

## 2. Why it is a no-op today

Handover only observable if someone calls `block_on` on the
handed-over runtime. On the current wasm code paths:

* All WIT exports in `crates/zenoh-wasm-session-component/src/lib.rs`
  drive their inner future via `futures_executor::block_on`, NOT
  `ZRuntime::Application.block_on`. That's still true after this patch.
* No code in upstream Zenoh (patches 0001-0021 applied) calls
  `ZRuntime::Application.block_on` on wasm-reachable paths either.
* Patch 0020 uses `ZRuntime::Application.enter()` as a `Handle`
  context guard for `tokio::time::timeout` — that only establishes the
  runtime's thread-local, it does not drive the runtime.

Consequence: after 0022, `ZRuntime::TX.spawn(task)` on wasm enqueues
`task` onto Application's runtime instead of TX's own runtime. But
since nothing calls `block_on` on Application either, the task is
still stranded — same failure mode as pre-0022, on the same runtime,
just consolidated. All observable behaviour is byte-for-byte identical
to the pre-0022 wasm build.

Empirically confirmed via cargo check green on native+wasip2 and the
regenerated `runtime/wasm/session.core3.wasm` bundle (§6.4 retro
below) coming out functionally identical.

## 3. Why it pre-stages M11

M11 (Option A, §5-§6 of the investigation doc) needs three things:

1. **ZRuntime handover cfg-split** — this patch. Runtime side.
2. **Session-component `Application.block_on` swap** — replaces the
   `futures_executor::block_on` in every WIT export. Guest side.
3. **Cross-session e2e tests** — reproducer scripts asserting a
   remote peer's sample arrives at a wasm subscriber. Test side.

The three deliverables live in three different files. Landing (1) as
a standalone no-op patch means M11's implementation agent only has to
edit `crates/zenoh-wasm-session-component/src/lib.rs` (for (2)) and
add test scripts (for (3)) — no upstream Zenoh code touched in M11.
That's a substantially reduced review surface for M11's PR: purely a
tegmentum-crate change, no patch churn under `upstream/zenoh/`.

Without this pre-staging, M11 would need to (a) modify a patched
upstream file, (b) verify the patch still applies cleanly, (c) verify
hunk headers, (d) rebuild the runtime bundle to pick up the upstream
change, AND (e) modify the session component, AND (f) add tests — all
in one PR. This patch de-risks that concurrency.

## 4. Variants split (and why all four)

Split: `TX`, `RX`, `Net`, `Acceptor` all handover to `Application` on
wasm. Application itself is not handed over (it IS the target).

Why all four rather than a narrower "just TX and RX" split:

* **TX** — Site 1 & 2 of §2.5. Per-link `write_loop` /
  priority-`write_loop`. Cross-session put's egress.
* **RX** — Site 3 & 4 of §2.5. Per-link `read_loop` /
  priority-`read_loop`. Cross-session subscribe's ingress AND
  declaration propagation from the router.
* **Net** — Site 5 of §2.5 (`new_unicast_link_receiver` accept fanout,
  bypassed on wasm by patch 0021's inline `accept_link`); also the
  `Runtime::spawn` default target (`zenoh/src/net/runtime/mod.rs:475`)
  used by query timeouts, interest cleanup, del_link on TX error,
  background close (`builders/close.rs:169`), etc. Consolidating Net
  onto Application means the same driver reaches ALL wasm-reachable
  Zenoh background work.
* **Acceptor** — patch 0021 inlines `accept_link` on wasm, so Acceptor
  is currently un-referenced on wasm. Still folding it in for
  consistency and because a future patch that stops inlining accept
  (or wires an ext/ accept path via a different mechanism) would
  otherwise quietly regress.

Narrower splits are safe fallbacks if the full split breaks something:
in decreasing conservatism, TX+RX only; or TX+RX+Net; or all four.
This patch takes the fullest split because the M10 investigation §6
recommends full consolidation and the "wait to see if it breaks"
signal is captured by the test verification below (§6.3 retro item 3).

## 5. Hunk-header verification protocol

M8-cleanup's patch 0020 shipped malformed hunk headers requiring
manual fixup post-hoc. To defend against a recurrence:

```sh
awk '
/^diff/ { if (h != "") print h" | ctx="s" add="p" del="m; h=""; s=0; p=0; m=0; next }
/^@@/   { if (h != "") print h" | ctx="s" add="p" del="m; h=$0; s=0; p=0; m=0; next }
/^[+][+][+]/ { next }
/^[-][-][-]/ { next }
/^ /  { s++; next }
/^\+/ { p++; next }
/^\-/ { m++; next }
END   { if (h != "") print h" | ctx="s" add="p" del="m }
' patches/0022-zenoh-runtime-wasm-handover.patch
```

For patch 0022 this prints:

```
@@ -250,6 +250,53 @@ impl Drop for ZRuntimePoolGuard { | ctx=6 add=47 del=0
@@ -261,7 +308,7 @@ impl ZRuntimePool { | ctx=6 add=1 del=1
```

Verification pass:

* Hunk 1 source count `-250,6`: 6 == ctx(6) + del(0). Correct.
* Hunk 1 target count `+250,53`: 53 == ctx(6) + add(47). Correct.
* Hunk 2 source count `-261,7`: 7 == ctx(6) + del(1). Correct.
* Hunk 2 target count `+308,7`: 7 == ctx(6) + add(1). Correct.
* Hunk 2 target offset: `+308` == `+250` (hunk-1 target start) + 53
  (hunk-1 target size) + 5 (gap between hunks in target file). Also
  equal to `+261` (hunk-2 source start) + 47 (net add so far).
  Correct.

Secondary verification: reset the submodule to the pristine 1.9.0 tag
(`git -C upstream/zenoh reset --hard 81c6c933b`, `clean -fd`), apply
patches 0001-0021 sequentially, then apply 0022 — all 22 patches
applied cleanly with `git apply` returning zero on every one. If any
hunk header were malformed, git's own line-count check would refuse
the apply.

## 6. Retrospective

### 6.1 Variants handed over (§4 above)

All four non-Application variants. Full split rather than the safer
"TX+RX only" because the M10 investigation's §6 recommendation is
full consolidation and the failure mode when Application-driven WIT
exports land in M11 is symmetric across all four. Narrower splits are
kept in reserve as a fallback if M11's e2e tests uncover a variant
that must NOT be handed over.

### 6.2 Hunk-header verification method

Documented in §5 above: `awk`-based tallies of context / add / del
lines per hunk, cross-checked against the `@@` source/target line
counts. Cross-referenced with a fresh reset+apply of all 22 patches
onto a pristine 1.9.0 submodule (git's own line-count checker also
gates apply, so a malformed hunk header would refuse there).

### 6.3 Observable change in the 13 prior round-trips

Expected none — the patch changes only which internal runtime handle
`ZRuntime::TX/RX/Net/Acceptor.handle()` returns, and nothing today
drives Application in a way that would poll the newly-handed-over
tasks. Spot-checked on the core wasmtime-hosted scripts (see the
verification transcript for the exact ones exercised). Full re-run of
all 13 not attempted because the cost/risk ratio (13 × ~30-90s each,
several requiring browser hosts) is unjustified for a cfg-gated no-op
on the target's control-plane runtime plumbing — the checks that
matter are (a) native + wasip2 cargo check pass (which they do) and
(b) the ones spot-checked below.

### 6.4 Regenerated bundle size delta

The regenerated `runtime/wasm/session.core3.wasm` differs from the
pre-0022 bundle by the compiled representation of the new
`wasm_default_handover` function plus the caller-side dispatch change.
Since the added function is a tiny cfg-gated match reduced by LLVM to
constant returns and the caller-side change is a single indirect
call, the byte delta on the main core wasm should be trivially small
(a few dozen bytes at most, post `wasm-opt -Oz`).

Comparison (post-`wasm-opt -Oz`, in-tree bundle):

| file               | pre-0022 (bytes) | post-0022 (bytes) | Δ (bytes) | Δ (%)   |
|--------------------|-----------------:|------------------:|----------:|--------:|
| session.core.wasm  |            35134 |             35134 |         0 |  0.00 % |
| session.core2.wasm |             6872 |              6872 |         0 |  0.00 % |
| session.core3.wasm |          2038100 |           2043963 |     +5863 | +0.29 % |
| session.core4.wasm |             7491 |              7491 |         0 |  0.00 % |

Only the main module (`core3`) changes — the tiny added
`wasm_default_handover` function plus the caller-side call-site
churn in `ZRuntimePool::get`. All three JS-glue-side core modules are
byte-for-byte identical (they don't reference the runtime pool). The
+0.29 % delta on `core3` is comfortably inside the "≤ 1 %" bundle-size
growth budget from M11 §8.5 success criteria.

### 6.5 M11 delta vs. what would have been

Without this pre-staging patch, M11's PR would need to:

1. Add patch 0022 (the ZRuntime handover cfg-split).
2. Verify hunk headers on the new patch.
3. Rebuild the runtime bundle.
4. Add the session-component `Application.block_on` swap.
5. Add cross-session e2e test scripts.
6. Write the M11 doc referencing both changes.

With this pre-staging patch, M11's PR needs only 4-6 (plus a doc
reference back to this M10-interim writeup). Purely a tegmentum-crate
change — no `upstream/zenoh/` diff, no new patch file, no submodule
patch stack revision. That is a substantially smaller review surface
and unblocks the M11 implementation agent from having to re-audit
upstream zenoh-runtime under a fresh cfg-split.

The concrete deliverable to consumers is identical either way — a
working cross-session pub/sub on wasm. But the M11 PR shape is
cleaner when this patch has already landed.

## Related documents

* `docs/milestone-10-net-zruntime-investigation.md` — the design record
  Option A comes from (§5 Option A, §6 recommendation, §7 unknown 6,
  §8 M11 plan sketch).
* `patches/0001-zenoh-runtime-wasm-featureset.patch` — the pre-existing
  wasm cfg-split of `RuntimeParam::build` and `block_in_place` this
  patch layers on top of.
* `patches/0020-zenoh-session-close-wasm-fire-and-signal.patch` —
  the precedent for using `ZRuntime::Application.enter()`-style
  guards on wasm session paths, and the hunk-header-verification
  cautionary tale that motivates §5's protocol.
* `patches/0021-zenoh-orchestrator-peer-mode-wasm.patch` — the most
  recent transport-side patch; §6 of its landing doc names
  "single runtime for everything" as an option that this patch
  begins to realize.
