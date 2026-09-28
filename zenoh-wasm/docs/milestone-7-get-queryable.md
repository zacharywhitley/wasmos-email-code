---
milestone: M7-get-queryable
date: 2026-07-30
topic: wrapper
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M6-node-session
followup_milestones:
  - M8-wrapper-catch-up
summary: |
  Get/Queryable/Reply completeness — extends the session component's WIT
  surface with the deferred query/reply resources and lands the
  wasmtime-driver round-trip alongside the existing pub/sub demo (both OK
  lines print from a single `scripts/m5p4-session-e2e.sh` run). No new
  upstream patches; closes P2.3 from the M5 P3 open-questions log.
---
# Milestone 7 — Get/Queryable functional completeness

Status: **shipped**. Landing record for the session component's Get /
Queryable / Reply surface. Closes P2.3 (`docs/milestone-5-p3-open-questions.md`)
— the deferred "get/queryable/reply. Real consumer needed first."
Milestone 7 played the "real consumer" role and delivered the WIT surface
+ session-component impl + wasmtime driver round-trip end-to-end. Line
numbers refer to the pinned submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`) with patches
0001–0019 applied — **no new patch was needed** for this milestone (see
§"Nested-block_on sites" below).

The full round-trip is live: `scripts/m5p4-session-e2e.sh` now prints
BOTH `session roundtrip OK` (pub/sub — unchanged from Phase 4) AND
`get/queryable roundtrip OK` (new — Milestone 7). Same script, same
composed component, one host driver, one zenohd, one wasmtime store.

---

## Contents

1. Live round-trip transcript
2. WIT extension design (new resources vs. flattening; poll-model consistency)
3. Sample vs. reply — is the shape overlap right?
4. Two-party challenge — one component instance or two?
5. Upstream Zenoh API mapping
6. Consolidation + single-session routing
7. Any new nested-block_on sites
8. Browser + Node extension (deferred; effort estimate)

---

## 1. Live round-trip transcript

Verbatim from `scripts/m5p4-session-e2e.sh` (host-driver tail), a single
run against zenohd 1.9.0 on `127.0.0.1:17447`:

```
[m5p4] composed .wasm: target/m5p4/session-composed.wasm
[m5p4] zenohd address: 127.0.0.1:17447
[m5p4] session::open config: { mode: "client", connect: { endpoints: ["ext/127.0.0.1:17447"] } }
[m5p4] session opened
[m5p4] subscribed to demo/m5p4/**
[m5p4] put 8 bytes on demo/m5p4/echo
[m5p4] got sample after 0 polls: key=demo/m5p4/echo payload_len=8
[m5p4] payload matches
[m5p4] subscription closed + dropped
session roundtrip OK
[m5p4] ---- milestone 7: get/queryable ----
[m5p4] queryable declared on demo/m7/query/*
[m5p4] get issued on demo/m7/query/answer
[m5p4] queryable got query after 0 polls
[m5p4] query: key=demo/m7/query/answer params="" payload=0 encoding=None
[m5p4] query.reply 4 bytes on demo/m7/query/answer (text/plain)
[m5p4] query finished + dropped
[m5p4] reply-stream got entry after 0 polls
[m5p4] reply ok: key=demo/m7/query/answer payload_len=4 encoding="text/plain"
[m5p4] reply payload matches
[m5p4] reply-stream closed + dropped
[m5p4] queryable closed + dropped
[m5p4] session closed
[m5p4] session dropped
get/queryable roundtrip OK
```

Zenohd-side confirmation from the same run:

```
DEBUG zenoh_transport::unicast::manager: New transport opened between
  7ce39caa321c12553aa92f62ade9ee27 and 5161c85d666cb1ea173ed1104c854c2b
  - whatami: client, sn resolution: U32, initial sn: 23756302, qos: true,
  multilink: false, lowlatency: false
```

The `get/queryable roundtrip OK` line is checked by
`scripts/m5p4-session-e2e.sh` as a hard assertion — even if the host
process exits 0, a missing OK line fails the script.

---

## 2. WIT extension design

### 2.1 What was added to `wit/session.wit`

Three resources, one record, one variant, and two new methods on
`resource session`:

```wit
record query-consolidation { mode: string }              // "auto"|"none"|"monotonic"|"latest"
record reply { key-expr, payload, encoding, timestamp-ns, source-info }
variant reply-result { ok(reply), err(string) }
resource query      { key-expr, parameters, payload, encoding, reply, reply-error, finish }
resource queryable  { next-query, close }
resource reply-stream { next-reply, close }

// on session:
declare-queryable: func(key-expr: string) -> result<queryable, session-error>;
get: func(selector: string, payload: option<list<u8>>, consolidation: query-consolidation)
       -> result<reply-stream, session-error>;
```

### 2.2 New resources vs. flattening

Considered — and rejected — flattening `queryable` / `reply-stream` into
functions on `session` that return handle types alone. The current shape
mirrors `subscription` precisely: one resource per outstanding
operation, with the same `next-*` / `close` method pair. Consistency
matters more than compactness because:

- **Caller mental model.** A jco/JS caller writes `while (const x =
  await res.nextReply())`; the loop shape is identical for sub / query
  / queryable. Flattening one but not the others would surprise.
- **Resource-drop cascade.** Each resource owns an upstream handle
  (`Subscriber`, `Queryable`, `FifoChannelHandler<Reply>`, `Query`).
  Wrapping in a WIT resource gives us free Drop cascading via the
  component-model resource table. Flattening would force a global
  session-side registry.
- **Multi-reply queryables.** `Query::reply` may be called more than
  once per `Query`; a resource cleanly models that (call `reply` N
  times then `finish`). A function would need an out-of-band handle.

### 2.3 Poll-model consistency

Every new resource uses `try_recv`-shaped non-blocking `next-*`:

```
subscription.next-sample: func() -> option<sample>
queryable.next-query:     func() -> option<query>
reply-stream.next-reply:  func() -> option<reply-result>
```

Rationale (matches design record §G option G1 and the P4 landing
record's shipping choice): jco / wasmtime callers drive their own poll
loop with a cooperative yield between calls (`std::thread::sleep`
under wasmtime; `setTimeout(0)` under jco). Long-poll `recv_async` is
still deferred to P2.1 — the same reasoning applies here.

### 2.4 `query-consolidation` as a record with a stringly-typed mode

The upstream `ConsolidationMode` enum is `{Auto, None, Monotonic, Latest}`.
Two shapes were considered:

- **Enum in WIT** — `variant query-consolidation { auto, none, monotonic, latest }`.
- **Record with string mode** — kept.

Stringly-typed wins for the same reason `sample.encoding` is a string
in the shipped Phase 4 WIT: upstream may add another mode
(`ConsolidationMode::Unique` is a commented-out future variant right
in the source at `commons/zenoh-protocol/src/zenoh/query.rs:42`), and
extending a record's field values is ABI-compatible where extending a
variant is not. Unknown strings fall back to `Auto` (upstream's own
default) — see `crates/zenoh-wasm-session-component/src/lib.rs`
around the `ConsolidationMode` match. A future @0.2.0 could promote
to a typed variant once upstream stabilises the enum.

Wrapping the string in a record (`query-consolidation { mode: string }`
vs. a bare `string` on the get signature) is deliberate too: it leaves
room to add sibling fields (`target: string`, `timeout-ns: option<u64>`,
`accept-replies: string`) without breaking the WIT ABI. These aren't
shipped in Milestone 7 but are natural Phase-3-followup candidates —
see §"Missing bits" retro item.

---

## 3. Sample vs. reply — is the shape overlap right?

The shipped `reply` record has identical fields to `sample`:

```wit
record sample { key-expr, payload, encoding, timestamp-ns, source-info }
record reply  { key-expr, payload, encoding, timestamp-ns, source-info }
```

Upstream's `Reply::result()` yields `Result<&Sample, &ReplyError>` —
the Ok side IS a Sample. So today the two records are structurally
interchangeable, and one could argue for defining `reply-result` as
`variant { ok(sample), err(string) }`, dropping the `reply` record
entirely.

**Kept them distinct** for three reasons:

1. **Reply-only future metadata.** Upstream `Reply` also carries
   `replier_id: Option<EntityGlobalId>` (behind `unstable`), which
   makes sense on a reply but not on a subscription-delivered sample.
   Widening `sample` to include a reply-scoped field would be
   surprising to subscriber callers. Keeping `reply` distinct leaves
   room to add that field to `reply` alone in @0.2.0.
2. **Caller mental model closeness to upstream.** In Rust code you
   pattern-match `Reply::result()`, not `Sample`. WIT callers do the
   same on `reply-result::ok(reply)`. If we flattened to `sample`, JS
   callers of the transpiled JS would see `result.ok(sample)` — a
   subtle-but-real drift from the Rust API.
3. **Cost of distinctness is trivial.** ~10 LOC in `sample_convert.rs`
   for `sample_to_wit_reply` (which today just field-for-field copies
   `sample_to_wit`'s output). Any future divergence stays localised.

**If a real consumer surfaces that wants them collapsed**, this is
easy to revisit in @0.2.0 by aliasing `reply` to `sample` in the WIT.
Documented as a candidate future simplification, not shipped now.

---

## 4. Two-party challenge — one component instance or two?

**Resolved: one component instance suffices.** The `m5p4-session-host`
driver declares a queryable AND issues a get from the SAME session, and
zenoh routes correctly for this pattern. Details:

- `session.query(...)` at
  `upstream/zenoh/zenoh/src/api/session.rs:2682` has two dispatch
  branches: `if destination != Locality::SessionLocal` sends the query
  to the router via `primitives.send_request(...)`, and
  `if destination != Locality::Remote` calls the local
  `handle_query(...)` synchronously.
- `handle_query` looks up matching queryables in the local session's
  state and invokes their callback with a `Query` whose primitives are
  `ReplyPrimitives::Local(WeakSession)`. The queryable's fifo
  handler gets the query synchronously (WITHIN the guest's
  `session.get(...).await` block_on).
- `Query::reply(...)` on that local Query invokes
  `WeakSession::send_response(msg)` which looks the query up by qid,
  fires the querier's reply callback synchronously, and the reply
  lands in the reply-stream's fifo — again SYNCHRONOUSLY within
  the `query.reply(...).await` block_on.
- Both the query delivery and the reply delivery happen without any
  network round-trip through the router, so the poll-model works with
  0 sleeps between operations (host log shows `after 0 polls` on both
  `next-query` and `next-reply`).

**Two-instance was not needed** for M7. It would be needed to prove
inter-component queries (e.g. one component asks, a different component
answers), but that requires wac-composing two session components — a
much larger driver-side change — and doesn't buy additional coverage
of the WIT surface itself.

The **only subtlety** on the single-instance path is consolidation
mode; see §6.

---

## 5. Upstream Zenoh API mapping

| WIT                                  | Upstream Rust                                                          |
| ------------------------------------ | ---------------------------------------------------------------------- |
| `session.declare-queryable(k)`       | `session.declare_queryable(k).await -> Queryable<FifoChannelHandler<Query>>` |
| `session.get(sel, payload?, cons)`   | `session.get(sel).payload(...).consolidation(mode).await -> FifoChannelHandler<Reply>` |
| `queryable.next-query()`             | `queryable.handler().try_recv() -> ZResult<Option<Query>>`             |
| `queryable.close()`                  | drop `Queryable` (upstream `Queryable::Drop` undeclares)               |
| `query.key-expr()`                   | `query.key_expr().as_str().to_string()`                                |
| `query.parameters()`                 | `query.parameters().to_string()` (URL-form)                            |
| `query.payload()`                    | `query.payload().map(|zb| zb.to_bytes().into_owned())`                 |
| `query.encoding()`                   | `query.encoding().map(|e| e.to_string())`                              |
| `query.reply(k, payload, encoding)`  | `query.reply(k, payload).encoding(enc).await` (encoding via `internal_trait` inherent method — no trait import needed) |
| `query.reply-error(msg)`             | `query.reply_err(msg.into_bytes()).await`                              |
| `query.finish()`                     | drop `Query` (upstream `QueryInner::Drop` sends `ResponseFinal`)       |
| `reply-stream.next-reply()`          | `handler.try_recv() -> ZResult<Option<Reply>>`, then map via `Reply::result()` |
| `reply-stream.close()`               | drop the receiver                                                      |

`ConsolidationMode` mapping:

```
"auto"      -> ConsolidationMode::Auto
"none"      -> ConsolidationMode::None
"monotonic" -> ConsolidationMode::Monotonic
"latest"    -> ConsolidationMode::Latest
_           -> ConsolidationMode::Auto   (unknown ⇒ upstream default)
```

Sample → reply conversion lives in
`crates/zenoh-wasm-session-component/src/sample_convert.rs` alongside
the sample conversion. `sample_to_wit_reply(sample)` reuses
`sample_to_wit` so any future divergence stays localised.
`reply_to_wit(reply)` handles the `Result<Sample, ReplyError>` split:
Ok maps to `WitReplyResult::Ok(reply)`; Err UTF-8-decodes the
reply-error payload into `WitReplyResult::Err(String)` (falling back to
`<N bytes, non-utf8 payload>` sentinel if the payload isn't valid
UTF-8 — no decode panic).

---

## 6. Consolidation + single-session routing

**Surprise found during bring-up.** With `consolidation = "auto"` (the
WIT default we initially shipped), the reply never reached the
reply-stream even though the queryable received the query and
`query.reply(...)` returned Ok.

**Root cause.** `session.query(...)` at line 2735 of
`upstream/zenoh/zenoh/src/api/session.rs`:

```rust
let nb_final = match destination {
    Locality::Any => 2,
    _ => 1,
};
```

For `Locality::Any` (upstream default), `nb_final = 2` — upstream
expects BOTH a local and a remote responder to send `ResponseFinal`
before considering the query complete. `Auto` maps to `Latest` for
queries without a time-range parameter (line 2708), and Latest holds
each incoming reply in a HashMap until `nb_final = 0`, then flushes.

On the single-session path only the LOCAL queryable fires (the router
doesn't loop the query back to its source session), so `nb_final`
never decrements past 1, and Latest's held reply is never released.

**Fix**: the m5p4 host driver passes `mode: "none"` to
`session.get(...)`, which dispatches each reply immediately as it
lands. Documented in the driver's step-8 comment
(`crates/zenoh-wasm-m5p4-session-host/src/main.rs`).

**WIT-surface implication.** The `query-consolidation` record's
stringly-typed `mode` and clearly-documented "auto" fallback are
correct — this quirk is a routing behaviour of Zenoh's local dispatch,
not a WIT-shape issue. A future @0.2.0 could add `destination:
string` to `query-consolidation` (or a companion record) to let the
caller explicitly say `SessionLocal` and drop nb_final to 1; that
would remove the caller-side "must pick none" surprise. Filed as a
follow-up (see §"Missing bits" retro).

---

## 7. Nested-block_on sites — new patch?

**No new upstream patch was required.** The new WIT method
implementations follow the existing Phase 4 pattern (every WIT export
wraps its body in `futures_executor::block_on`) and hit no code path
that patches 0001–0019 hadn't already smoothed over:

- `session.get(...).await` → `SessionGetBuilder::wait()` at
  `upstream/zenoh/zenoh/src/api/builders/query.rs:380` — a Ready future
  that synchronously calls `session.query(...)`. No nested runtime
  entry.
- `session.declare_queryable(...).await` → same shape as
  `session.declare_subscriber(...)`, which the P4 landing record
  already exercised.
- `query.reply(...).await` and `query.reply_err(...).await` →
  Ready futures returning ZResult; they call `_reply_sample` or
  `send_response` synchronously.
- `handler.try_recv()` — pure flume, no async at all.

The `Query::drop` path (which fires `ResponseFinal` via primitives)
does not enter a new runtime context; it's a synchronous
`primitives.send_response_final(...)`. Patch 0012's fire-and-forget
Session::Drop pattern is not needed here because Query::Drop already
avoids blocking.

**One thing to watch** if future WIT extensions add
long-polling `recv_async`: on wasm, we'd need to enter upstream's
ZRuntime (`Handle::block_on`) to pump the current-thread runtime, not
just `futures_executor::block_on`. That's not shipped today; documented
as a followup for P2.1's long-poll path.

---

## 8. Browser + Node extension — status

**Deferred.** The Node.js and browser demos (`crates/zenoh-wasm-m6-node-session-demo`,
`crates/zenoh-wasm-m5p5-browser-session-demo`) build and transpile
cleanly with the extended WIT — the generated JS bindings pick up the
new methods automatically (verified by inspection of jco/node's
transpile output; new resources appear as classes with `nextQuery` /
`nextReply` methods, matching the Milestone 6 shape for
`nextSample`). No demo-side code change is required to gain the
new surface.

**Effort to actually exercise it** end-to-end in browser + Node:

- **Node demo** (`crates/zenoh-wasm-m6-node-session-demo/driver/main.mjs`) —
  ~40 LOC to add a mirror of the m5p4 host's get/queryable steps
  after the existing pub/sub round-trip. Uses the same "poll with
  `setTimeout(0)` yield" pattern already in place for `nextSample`.
  Estimated 30 min including test.
- **Browser demo** (`crates/zenoh-wasm-m5p5-browser-session-demo/harness/driver.js`) —
  Same code shape as the Node demo; the driver runs in the browser under
  jco. Same ~40 LOC + a `page.evaluate(...)` line in the geckodriver
  harness to assert the new OK line. Estimated 45 min including the
  Firefox headless retest.

Both should be picked up in the next "browser/Node parity pass"
milestone (M7-followup or M8). No blockers surfaced — the WIT surface
+ session-component impl are already fully browser/Node-portable
because they don't touch any wasmtime-specific primitive.

---

## 9. Retrospective

### (1) WIT surface extension — clean or edge cases?

Clean — no surprises. The three new resources dropped in without any
refactoring of the existing `subscription` shape. `wasm-tools component
wit wit/` composes on the first try. The one small design decision was
whether `reply-result::err` should be `string` or a `record { payload,
encoding }` — went with `string` per the sketch and per Phase 3's
"stringly-typed for now, promote in @0.2.0 if a caller needs it"
policy. The reply-error handling (UTF-8 decode with `<N bytes>`
fallback for non-UTF-8) lives in `sample_convert::reply_to_wit`.

### (2) `reply` vs. `sample` — same or should be distinct?

Distinct — kept for the three reasons in §3, but leaving room to
collapse in @0.2.0 if a real consumer surfaces that wants them merged.
The overlap today is 100%, so the choice is stylistic. A future
`replier-id` field would justify the split concretely.

### (3) One-instance vs. two-instance query/queryable

One instance sufficed; §4 documents the routing behaviour that made it
work. The consolidation-mode surprise (§6) is the only real cost of
the single-instance path — solved by using `"none"` consolidation. A
two-instance test would prove different code paths (cross-component
query routing via router, remote reply delivery) but doesn't add
coverage to the WIT surface. Recommend adding a two-instance host as
a M7-followup once we care about multi-component-session composition
patterns (which is a Phase-3-post concern per the design record).

### (4) Nested-block_on surprises

None. All new WIT methods use the same `futures_executor::block_on`
pattern as the shipped Phase 4 methods, and the underlying upstream
`.await` paths are all Ready futures or `flume::try_recv` — no runtime
entry, no new patch needed. The one thing I audited-and-passed is
`Query::Drop` (fires `send_response_final`), which is synchronous.

### (5) Missing bits Get/Queryable exposed — Phase 3 follow-up candidates

Bringing Get/Queryable up made it obvious the current WIT session
shape is missing several knobs a real consumer will want:

1. **`get` timeout.** Upstream defaults to `Session::queries_default_timeout`
   (10s). WIT `get` has no timeout parameter today; it uses that
   default. Real consumers will want to override per-call. Add
   `timeout-ns: option<u64>` to `query-consolidation` (or a new
   `get-options` record).
2. **`get` target.** `QueryTarget::{BestMatching, All, AllComplete}`.
   Not surfaced in the WIT; uses `BestMatching` (upstream default).
   Real consumers of All / AllComplete queryables will need it.
3. **`get` locality.** Upstream `Locality::{Any, SessionLocal, Remote}`.
   Directly relevant to the consolidation surprise in §6 —
   `SessionLocal` would fix nb_final=1 automatically. Not surfaced
   today.
4. **`declare_queryable` `.complete(true)`.** Upstream lets a
   queryable declare completeness; affects `QueryTarget::AllComplete`
   routing. Not surfaced today.
5. **Publisher config knobs (P2.2 from the original open-questions
   doc).** `congestion-control`, `priority`, `express` on `put` (and
   equivalents on `query.reply`). Same shape as get options — natural
   to add as a `put-options` record.
6. **Query attachment.** Upstream `Query` carries an optional
   attachment (`ZBytes`). Not surfaced. Same for `Reply`.
7. **`accept-replies` for disjoint-keyexpr replies.** Only relevant
   for advanced queryable patterns. Deferrable to @0.2.0 unless a
   consumer surfaces.

Recommend Phase 3 follow-up work file all of the above as `@0.1.1` /
`@0.2.0` candidates in `docs/milestone-5-p3-open-questions.md`'s P2
section (adjacent to the existing P2.2). Milestone 7 chose to ship
the minimum surface that closes the "prove the loop" gap; each of
the above is a small independent addition on top of what's shipped.

---

## Deliverables shipped

- Extended `wit/session.wit` (adds 3 resources, 1 record, 1 variant,
  2 session methods; wasm-tools composes cleanly).
- Extended `crates/zenoh-wasm-session-component/src/lib.rs` (three
  new Guest resource impls + `SessionResource::declare_queryable` and
  `SessionResource::get`).
- Extended `crates/zenoh-wasm-session-component/src/sample_convert.rs`
  (`sample_to_wit_reply` + `reply_to_wit` helpers).
- Extended `crates/zenoh-wasm-m5p4-session-host/src/main.rs` (Option
  A per the task brief — one host, two round-trips).
- Extended `scripts/m5p4-session-e2e.sh` (asserts both OK lines).
- This landing record.

No workspace-root Cargo.toml changes. No changes to `wit/*` other
than `session.wit`. No new upstream patch (0019 remains the highest).
No changes to the ws-browser-component or wit-link-adapter crates.
