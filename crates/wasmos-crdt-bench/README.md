# wasmos-crdt-bench

Criterion benchmarks comparing the four `wasmos-crdt` provider
backends — Loro, yrs, Automerge, and rust-crdt (`crdts`) — across
map, text, counter, and sync operations.

Not wired into CI. Consumers pick a backend by running:

```text
cargo bench -p wasmos-crdt-bench
```

Criterion writes per-group HTML reports to
`target/criterion/<group>/report/index.html`; the top-level
`target/criterion/report/index.html` links them all.

## Groups

| Group                 | Providers                            | Shape                                                                                    |
| --------------------- | ------------------------------------ | ---------------------------------------------------------------------------------------- |
| `map_insert`          | Loro, yrs, Automerge                 | Insert 100 / 1 000 / 10 000 `Value::S64` entries into a fresh map.                       |
| `map_read`            | Loro, yrs, Automerge                 | Populate 10 000 entries at setup; time 256 pseudo-random `get`s.                         |
| `text_splice`         | Loro, yrs, Automerge                 | Append 1 000 fixed 10-byte ASCII chunks at the current end-of-text.                      |
| `counter_increment`   | Loro, yrs, Automerge, crdts          | 10 000 `increment(1)` calls on a fresh counter.                                          |
| `snapshot_roundtrip`  | Loro, yrs, Automerge, crdts          | `export_state` on a populated producer, `apply_delta` into a fresh consumer.             |
| `concurrent_merge`    | Loro, yrs, Automerge, crdts          | Two peers × 100 disjoint edits, then bidirectional `export_delta_since` + `apply_delta`. |

## Interpreting the numbers

- **Loro vs yrs counter.** yrs has no native counter — the
  provider models a PN-counter on a `YMap`, three map ops per
  `increment`. Expect yrs to sit noticeably below the other
  three on `counter_increment`; that's the interface shape, not
  the algorithm.

- **Automerge integer counter.** Automerge's counter is `i64`;
  Loro's is `f64`. Both are equally fast for the
  `counter_increment` bench, but if you need exact values above
  `2^53` skip Loro on correctness grounds regardless of what the
  throughput report says.

- **crdts is state-based.** rust-crdt has no wire-level delta
  form — `export_delta_since` returns the full document state on
  every sync. `snapshot_roundtrip` and `concurrent_merge` for
  `crdts` are transferring O(total-state) where the other three
  transfer O(new-ops). The number is honest; the interpretation
  needs that caveat.

- **crdts on `concurrent_merge`** uses OR-set (the provider has
  no map). The op count matches — 100 additions per peer — but
  the payload shape is set-add rather than map-set. Cross-provider
  comparisons on this group should stay within order-of-magnitude
  discipline.

- **Automerge's AutoCommit** batches ops internally into
  implicit transactions. Repeated container-adapter calls each
  take the doc's `Mutex` — that overhead shows up on
  high-frequency benchmarks (`counter_increment`,
  `map_insert@10_000`). A consumer driving Automerge from many
  short-lived operations should batch across a single container
  handle where possible.

- **yrs transaction scope.** Each container-adapter mutation on
  the yrs provider opens its own read/write transaction — one
  per op. That's the natural shape for a callback-driven API and
  is what the numbers reflect; a consumer wanting fewer
  transactions can share a container handle across many ops
  (still one txn per op through this interface — batching is a
  provider-crate follow-up).

## Cranking sample size

The defaults keep every run under about a minute. For overnight-
quality numbers:

```text
cargo bench -p wasmos-crdt-bench -- --sample-size 200 --measurement-time 30
```

Or set `CRITERION_DEBUG=1` to inspect what a specific bench is doing
without waiting on measurement.
