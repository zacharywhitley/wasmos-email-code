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

## Baseline results

Captured 2026-08-05 on an Apple M2 Max, macOS 15.5 (24F74),
`rustc 1.97.1 stable`, release profile, criterion defaults
(3 s warmup, 100 samples, `--sample-size 100`), single-threaded.
The suite (build + measurement) took roughly 7 min 45 s of
wall-clock. Numbers are the criterion **median** of each `time:`
row; the low/high estimates are within roughly ±10 % across every
group. Consumers on different hardware should re-run — these are a
"where are we today" snapshot, not a specification.

Providers are ordered fastest-to-slowest within each group.

### `counter_increment` — 10 000 `+1` calls per iteration

| Provider  | Median per iter | Per op        |
| --------- | --------------: | ------------: |
| crdts     |         1.57 ms |    ~157 ns/op |
| yrs       |         11.1 ms |    ~1.1 µs/op |
| Loro      |         17.9 ms |    ~1.8 µs/op |
| Automerge |          765 ms |     ~77 µs/op |

The `crdts` `PNCounter` is a lock-free `u64` bump per op; it wins
by a wide margin. yrs beats Loro here despite the harness a-priori
prediction below — the three-map-op PN-counter shape is cheaper
than Loro's LWW root-value bookkeeping in this range. Automerge's
per-op `Mutex` acquisition on `AutoCommit` (see the interpretation
note further down) dominates the group.

### `map_insert` — Loro / yrs / Automerge, three population sizes

| Entries | yrs         | Loro        | Automerge   |
| ------: | ----------: | ----------: | ----------: |
|     100 |      106 µs |      550 µs |     6.27 ms |
|   1 000 |     3.86 ms |     8.42 ms |     26.1 ms |
|  10 000 |     17.3 ms |     28.7 ms |      216 ms |

yrs is fastest at every size; Loro trails by roughly 1.7–5×;
Automerge is roughly 8–60× slower than yrs. All three scale
sub-linearly with entry count (per-entry cost drops as `n` grows
— hash-table amortisation and the fixed doc-open overhead
dominate at 100).

### `map_read` — 256 pseudo-random gets against a 10 000-entry map

| Provider  | Median per 256 gets | Per get    |
| --------- | ------------------: | ---------: |
| yrs       |             1.39 ms |    ~5.4 µs |
| Loro      |             1.51 ms |    ~5.9 µs |
| Automerge |             1.73 ms |    ~6.8 µs |

Roughly equivalent — all three sit within ~25 % of each other and
the samples' low/high estimates overlap. The read path is a hash
lookup regardless of provider; nothing here rewards picking one
over another.

### `text_splice` — 1 000 fixed 10-byte appends

| Provider  | Median per 1 000 splices | Per splice |
| --------- | -----------------------: | ---------: |
| Loro      |                  2.01 ms |    ~2.0 µs |
| yrs       |                  3.86 ms |    ~3.9 µs |
| Automerge |                  36.9 ms |     ~37 µs |

Loro's Rope-backed text container wins. yrs sits roughly 2× behind
and Automerge roughly 18× behind — the same per-op transaction /
mutex overhead that shows up on `counter_increment` and
`map_insert` shows up here too.

### `snapshot_roundtrip` — populate + `export_state` + fresh-doc `apply_delta`

| Provider  | Median per round-trip |
| --------- | --------------------: |
| crdts     |                 85 µs |
| yrs       |                262 µs |
| Loro      |                728 µs |
| Automerge |               2.20 ms |

crdts is fastest but on a **different workload** (counter + set —
crdts has no map or text primitive); the number is not directly
comparable to the other three. Among the map+text-workload
providers yrs is fastest by roughly 3× over Loro and 8× over
Automerge. All four export a full snapshot on every iteration.

### `concurrent_merge` — two peers × 100 disjoint edits, bidirectional sync

| Provider  | Median per merge |
| --------- | ---------------: |
| crdts     |           113 µs |
| yrs       |           161 µs |
| Loro      |           302 µs |
| Automerge |          1.23 ms |

crdts (OR-set workload) wins the raw number. Among the three map
providers, yrs is fastest, Loro sits roughly 2× behind, and
Automerge roughly 8× behind — a consistent picture with the other
groups.

### Bottom line

* **Automerge is consistently the slowest** across every group by
  a large constant factor (up to ~50× on `counter_increment`), for
  the interior-mutex reason the harness comment predicted.
* **yrs is the surprise winner** on `map_insert`, `map_read`,
  `snapshot_roundtrip`, and `concurrent_merge`. The a-priori
  claim in the "Interpreting the numbers" section below — that
  yrs's `YMap`-modelled PN-counter would sit "noticeably below"
  Loro on `counter_increment` — turned out to be wrong at this
  scale; yrs is actually ~1.6× faster than Loro on that group.
  That prediction stays in the doc as an honest before/after
  contrast rather than being deleted.
* **Loro wins `text_splice`**, and by a solid 2× margin — its
  Rope-backed text container is the right pick for text-heavy
  workloads.
* **crdts wins `counter_increment` and both sync groups** in the
  raw number, but the sync groups use a smaller / differently
  shaped workload (see the fairness caveats below) and its wire
  form is full-state on every sync — an O(state) cost that grows
  with document age in a way this bench doesn't exercise.

## Cranking sample size

The defaults keep every run under about a minute. For overnight-
quality numbers:

```text
cargo bench -p wasmos-crdt-bench -- --sample-size 200 --measurement-time 30
```

Or set `CRITERION_DEBUG=1` to inspect what a specific bench is doing
without waiting on measurement.
