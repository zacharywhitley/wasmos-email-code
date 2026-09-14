//! Sync benchmarks: snapshot round-trip and concurrent-edit merge.
//!
//! Two groups:
//!
//! * `snapshot_roundtrip` — populate a doc with a "medium" workload
//!   (map + text mix on Loro / yrs / Automerge; counter + set mix
//!   on crdts, which has neither map nor text), then time
//!   `export_state` on a producer and `apply_delta` on a fresh
//!   consumer. Both halves of the pair land inside the timed
//!   region — that is the observable cost a consumer sees when
//!   snapshotting to the continuity substrate and restoring on a
//!   peer.
//! * `concurrent_merge` — two peers each write 100 entries into
//!   their local doc, then sync bidirectionally via
//!   `export_delta_since` / `apply_delta` (or `export_state` /
//!   `apply_delta` on the state-based crdts provider). The
//!   measured time is the sync — populating the local docs is the
//!   setup path.
//!
//! # Fairness caveat for the crdts provider
//!
//! rust-crdt is a **state-based** CRDT library. Its
//! `export_delta_since` returns the same bytes as `export_state`
//! — full document state on every sync, no wire-level delta form.
//! For a directly comparable ballpark we still bench it against
//! the other three, but the reader should not conclude "crdts
//! syncs slower" without also noting "and it transfers O(state)
//! per sync where the others transfer O(new-ops)". The number is
//! honest; the interpretation is what needs the caveat.
//!
//! For the concurrent-merge benchmark the crdts variant uses its
//! OR-set primitive (adding 100 distinct string elements per peer)
//! since the provider has no map. This is a similarly-shaped
//! workload — each op adds one entry to a keyed collection — but
//! not the identical op count, so cross-provider comparisons on
//! this group should stay within an order-of-magnitude discipline
//! and not pretend to per-operation precision.

// `cast_possible_truncation` — the two `usize as u32` casts feed
// the `CrdtText::insert` `u32` position argument from compile-
// time-bounded loop indices. `too_many_lines` — the bench blocks
// repeat one shape per provider; splitting per provider would
// hide that shape, not clarify it.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::too_many_lines
)]

use criterion::{criterion_group, criterion_main, BatchSize, Criterion, Throughput};
use wasmos_crdt_automerge_provider::AutomergeProvider;
use wasmos_crdt_bench::{fresh_document_id, map_key, map_value, TEXT_CHUNK};
use wasmos_crdt_crdts_provider::CrdtsProvider;
use wasmos_crdt_loro_provider::LoroProvider;
use wasmos_crdt_provider::{CrdtDocument, CrdtProvider};
use wasmos_crdt_types::DocConfig;
use wasmos_crdt_yrs_provider::YrsProvider;

/// "Medium" workload size for `snapshot_roundtrip`. 500 map
/// entries plus 200 text chunks — big enough that the framing
/// overhead is negligible relative to the payload, small enough
/// that populate-time doesn't dwarf the criterion sample budget.
const MAP_ENTRIES: usize = 500;
const TEXT_CHUNKS: usize = 200;

/// State-based-CRDT workload for `snapshot_roundtrip`. The crdts
/// provider has no map / text primitive, so we exercise the two
/// containers it does cover — counter + set — with a matching
/// weight.
const CRDTS_COUNTER_INCS: usize = 500;
const CRDTS_SET_ADDS: usize = 200;

/// Per-peer edit count for `concurrent_merge`. Two peers × 100
/// entries → 200 total ops before the bidirectional sync.
const CONCURRENT_PEER_OPS: usize = 100;

// --- Helpers --------------------------------------------------------

/// Populate `doc` with the medium map + text workload. Used for
/// the three op-based providers.
fn populate_map_and_text(doc: &mut dyn CrdtDocument) {
    {
        let mut m = doc.open_map(vec!["m".into()]).unwrap();
        for i in 0..MAP_ENTRIES {
            m.set(&map_key(i), map_value(i)).unwrap();
        }
    }
    {
        let mut t = doc.open_text(vec!["t".into()]).unwrap();
        // Append at the current end each time. `TEXT_CHUNK` is a
        // fixed 10-byte ASCII chunk so the position arithmetic is
        // trivial and identical across providers.
        let chunk_len = TEXT_CHUNK.len() as u32;
        for i in 0..TEXT_CHUNKS {
            t.insert((i as u32) * chunk_len, TEXT_CHUNK).unwrap();
        }
    }
}

/// Populate `doc` with the medium crdts-shaped workload
/// (counter + set). Uses two distinct root slots — the crdts
/// provider keeps counter and set primitives in independent
/// registries even at the same name, but wiring separate names
/// keeps the bench's intent obvious.
fn populate_counter_and_set(doc: &mut dyn CrdtDocument) {
    {
        let mut c = doc.open_counter(vec!["c".into()]).unwrap();
        for _ in 0..CRDTS_COUNTER_INCS {
            c.increment(1).unwrap();
        }
    }
    {
        let mut s = doc.open_set(vec!["s".into()]).unwrap();
        for i in 0..CRDTS_SET_ADDS {
            s.add(&format!("e-{i}")).unwrap();
        }
    }
}

/// Populate `doc` with 100 map entries under root `"m"`, offset
/// by `peer_offset` so two peers writing 100 entries each produce
/// non-colliding key spaces — a good approximation of independent
/// concurrent work.
fn populate_peer_map(doc: &mut dyn CrdtDocument, peer_offset: usize) {
    let mut m = doc.open_map(vec!["m".into()]).unwrap();
    for i in 0..CONCURRENT_PEER_OPS {
        m.set(&map_key(peer_offset + i), map_value(i)).unwrap();
    }
}

/// Same shape as [`populate_peer_map`] but writing to an OR-set —
/// used for the crdts variant of concurrent_merge. Element strings
/// are offset the same way so the two peers' contributions do not
/// collide.
fn populate_peer_set(doc: &mut dyn CrdtDocument, peer_offset: usize) {
    let mut s = doc.open_set(vec!["s".into()]).unwrap();
    for i in 0..CONCURRENT_PEER_OPS {
        s.add(&format!("e-{}", peer_offset + i)).unwrap();
    }
}

// --- snapshot_roundtrip ---------------------------------------------

fn bench_snapshot_roundtrip(c: &mut Criterion) {
    let mut g = c.benchmark_group("snapshot_roundtrip");
    // Throughput is "one round-trip" — the meaningful throughput
    // metric here is bytes, but that varies by workload and is
    // reported natively by the export function; keeping the
    // element count at 1 lets criterion report a single "time per
    // round-trip" figure that consumers can multiply by their
    // real snapshot cadence.
    g.throughput(Throughput::Elements(1));

    // --- Loro -------------------------------------------------------
    {
        let loro = LoroProvider::new();
        g.bench_function("loro", |b| {
            b.iter_batched(
                || {
                    let mut producer = loro
                        .open(DocConfig {
                            document_id: fresh_document_id("loro-snap-producer"),
                            ..Default::default()
                        })
                        .unwrap();
                    populate_map_and_text(&mut *producer);
                    producer
                },
                |producer| {
                    // Export from the pre-populated producer,
                    // then apply into a fresh consumer. The
                    // consumer open is inside the timed region
                    // because a real snapshot restore always
                    // opens a fresh document.
                    let bytes = producer.export_state();
                    let mut consumer = loro
                        .open(DocConfig {
                            document_id: fresh_document_id("loro-snap-consumer"),
                            ..Default::default()
                        })
                        .unwrap();
                    consumer.apply_delta(&bytes).unwrap();
                },
                BatchSize::SmallInput,
            );
        });
    }

    // --- yrs --------------------------------------------------------
    {
        let yrs = YrsProvider::new();
        g.bench_function("yrs", |b| {
            b.iter_batched(
                || {
                    let mut producer = yrs
                        .open(DocConfig {
                            document_id: fresh_document_id("yrs-snap-producer"),
                            ..Default::default()
                        })
                        .unwrap();
                    populate_map_and_text(&mut *producer);
                    producer
                },
                |producer| {
                    let bytes = producer.export_state();
                    let mut consumer = yrs
                        .open(DocConfig {
                            document_id: fresh_document_id("yrs-snap-consumer"),
                            ..Default::default()
                        })
                        .unwrap();
                    consumer.apply_delta(&bytes).unwrap();
                },
                BatchSize::SmallInput,
            );
        });
    }

    // --- Automerge --------------------------------------------------
    {
        let automerge = AutomergeProvider::new();
        g.bench_function("automerge", |b| {
            b.iter_batched(
                || {
                    let mut producer = automerge
                        .open(DocConfig {
                            document_id: fresh_document_id("automerge-snap-producer"),
                            ..Default::default()
                        })
                        .unwrap();
                    populate_map_and_text(&mut *producer);
                    producer
                },
                |producer| {
                    let bytes = producer.export_state();
                    let mut consumer = automerge
                        .open(DocConfig {
                            document_id: fresh_document_id("automerge-snap-consumer"),
                            ..Default::default()
                        })
                        .unwrap();
                    consumer.apply_delta(&bytes).unwrap();
                },
                BatchSize::SmallInput,
            );
        });
    }

    // --- crdts ------------------------------------------------------
    // State-based: `export_state` transfers the full document. The
    // consumer's `apply_delta` is a full `merge`. See the module
    // header for the fairness caveat.
    {
        let crdts = CrdtsProvider::new();
        g.bench_function("crdts", |b| {
            b.iter_batched(
                || {
                    let mut producer = crdts
                        .open(DocConfig {
                            document_id: fresh_document_id("crdts-snap-producer"),
                            ..Default::default()
                        })
                        .unwrap();
                    populate_counter_and_set(&mut *producer);
                    producer
                },
                |producer| {
                    let bytes = producer.export_state();
                    let mut consumer = crdts
                        .open(DocConfig {
                            document_id: fresh_document_id("crdts-snap-consumer"),
                            ..Default::default()
                        })
                        .unwrap();
                    consumer.apply_delta(&bytes).unwrap();
                },
                BatchSize::SmallInput,
            );
        });
    }

    g.finish();
}

// --- concurrent_merge -----------------------------------------------

fn bench_concurrent_merge(c: &mut Criterion) {
    let mut g = c.benchmark_group("concurrent_merge");
    // One iteration = one bidirectional sync of two peers, each
    // holding `CONCURRENT_PEER_OPS` fresh ops the other has not
    // seen. Throughput-in-elements is (2 × ops) — total ops the
    // sync has to reconcile.
    g.throughput(Throughput::Elements((CONCURRENT_PEER_OPS * 2) as u64));

    // Every op-based provider uses the same shape:
    //   setup: pre-populate two peers with disjoint key spaces.
    //   timed: peer_b.apply_delta(peer_a.export_delta_since(peer_b.sv))
    //          peer_a.apply_delta(peer_b.export_delta_since(peer_a.sv))
    // The state-vector round-trip is the natural anti-entropy
    // shape — peers hand each other their SVs before exporting
    // so each export contains only the ops the other side has
    // not observed. Real deployments almost always do this
    // (Zenoh / gossip / etc), so the numbers reflect the
    // realistic path.

    // --- Loro -------------------------------------------------------
    {
        let loro = LoroProvider::new();
        g.bench_function("loro", |b| {
            b.iter_batched(
                || {
                    let mut a = loro
                        .open(DocConfig {
                            document_id: fresh_document_id("loro-merge-a"),
                            ..Default::default()
                        })
                        .unwrap();
                    let mut bpeer = loro
                        .open(DocConfig {
                            document_id: fresh_document_id("loro-merge-b"),
                            ..Default::default()
                        })
                        .unwrap();
                    populate_peer_map(&mut *a, 0);
                    populate_peer_map(&mut *bpeer, CONCURRENT_PEER_OPS);
                    (a, bpeer)
                },
                |(mut a, mut bpeer)| {
                    let sv_a = a.state_vector();
                    let sv_b = bpeer.state_vector();
                    let delta_a_to_b = a.export_delta_since(&sv_b);
                    let delta_b_to_a = bpeer.export_delta_since(&sv_a);
                    bpeer.apply_delta(&delta_a_to_b).unwrap();
                    a.apply_delta(&delta_b_to_a).unwrap();
                },
                BatchSize::SmallInput,
            );
        });
    }

    // --- yrs --------------------------------------------------------
    {
        let yrs = YrsProvider::new();
        g.bench_function("yrs", |b| {
            b.iter_batched(
                || {
                    let mut a = yrs
                        .open(DocConfig {
                            document_id: fresh_document_id("yrs-merge-a"),
                            ..Default::default()
                        })
                        .unwrap();
                    let mut bpeer = yrs
                        .open(DocConfig {
                            document_id: fresh_document_id("yrs-merge-b"),
                            ..Default::default()
                        })
                        .unwrap();
                    populate_peer_map(&mut *a, 0);
                    populate_peer_map(&mut *bpeer, CONCURRENT_PEER_OPS);
                    (a, bpeer)
                },
                |(mut a, mut bpeer)| {
                    let sv_a = a.state_vector();
                    let sv_b = bpeer.state_vector();
                    let delta_a_to_b = a.export_delta_since(&sv_b);
                    let delta_b_to_a = bpeer.export_delta_since(&sv_a);
                    bpeer.apply_delta(&delta_a_to_b).unwrap();
                    a.apply_delta(&delta_b_to_a).unwrap();
                },
                BatchSize::SmallInput,
            );
        });
    }

    // --- Automerge --------------------------------------------------
    {
        let automerge = AutomergeProvider::new();
        g.bench_function("automerge", |b| {
            b.iter_batched(
                || {
                    let mut a = automerge
                        .open(DocConfig {
                            document_id: fresh_document_id("automerge-merge-a"),
                            ..Default::default()
                        })
                        .unwrap();
                    let mut bpeer = automerge
                        .open(DocConfig {
                            document_id: fresh_document_id("automerge-merge-b"),
                            ..Default::default()
                        })
                        .unwrap();
                    populate_peer_map(&mut *a, 0);
                    populate_peer_map(&mut *bpeer, CONCURRENT_PEER_OPS);
                    (a, bpeer)
                },
                |(mut a, mut bpeer)| {
                    let sv_a = a.state_vector();
                    let sv_b = bpeer.state_vector();
                    let delta_a_to_b = a.export_delta_since(&sv_b);
                    let delta_b_to_a = bpeer.export_delta_since(&sv_a);
                    bpeer.apply_delta(&delta_a_to_b).unwrap();
                    a.apply_delta(&delta_b_to_a).unwrap();
                },
                BatchSize::SmallInput,
            );
        });
    }

    // --- crdts ------------------------------------------------------
    // State-based sync: `export_delta_since` returns the full
    // state (see the module header). The bench uses OR-set
    // primitives since the provider has no map. Each peer's
    // export is O(total-state), not O(new-ops); the merge cost
    // reflects that.
    {
        let crdts = CrdtsProvider::new();
        g.bench_function("crdts", |b| {
            b.iter_batched(
                || {
                    let mut a = crdts
                        .open(DocConfig {
                            document_id: fresh_document_id("crdts-merge-a"),
                            ..Default::default()
                        })
                        .unwrap();
                    let mut bpeer = crdts
                        .open(DocConfig {
                            document_id: fresh_document_id("crdts-merge-b"),
                            ..Default::default()
                        })
                        .unwrap();
                    populate_peer_set(&mut *a, 0);
                    populate_peer_set(&mut *bpeer, CONCURRENT_PEER_OPS);
                    (a, bpeer)
                },
                |(mut a, mut bpeer)| {
                    // For a state-based provider the state-vector
                    // is empty and export_delta_since ignores it —
                    // we still perform the round-trip in the shape
                    // the design's anti-entropy loop expects.
                    let sv_a = a.state_vector();
                    let sv_b = bpeer.state_vector();
                    let delta_a_to_b = a.export_delta_since(&sv_b);
                    let delta_b_to_a = bpeer.export_delta_since(&sv_a);
                    bpeer.apply_delta(&delta_a_to_b).unwrap();
                    a.apply_delta(&delta_b_to_a).unwrap();
                },
                BatchSize::SmallInput,
            );
        });
    }

    g.finish();
}

criterion_group!(benches, bench_snapshot_roundtrip, bench_concurrent_merge);
criterion_main!(benches);
