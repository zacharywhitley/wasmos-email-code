//! Map insert + read throughput across the three providers that
//! implement `SubCap::Map` (Loro, yrs, Automerge). rust-crdt has no
//! native map — see the `sync` benchmark for its concurrent-merge
//! equivalent shape.
//!
//! # Two groups
//!
//! * `map_insert` — one criterion group parameterised over
//!   `{100, 1_000, 10_000}` entries. Each iteration opens a fresh
//!   document (§12.5 forbids reopening on the same id inside a
//!   single provider instance), opens the map, drives every
//!   `set(key, value)` in a tight loop, then drops the doc. The
//!   provider open + drop is inside the timed region — inserting
//!   into an already-open doc would be misleading because a real
//!   consumer pays the open cost per document.
//!
//! * `map_read` — populate a 10_000-entry map at setup time
//!   (outside the timed region), then measure one round of
//!   `get(key)` on each of a fixed set of pseudo-random indices.
//!   `iter_batched` puts the populated doc in the setup path;
//!   we don't want the populate cost to dominate the read cost.
//!
//! # Fairness
//!
//! Every value is `Value::S64(i as i64)` — a scalar. That keeps
//! any provider-specific string interning / bytes handling out of
//! the numbers; the numbers reflect the map op, not the payload
//! shape.
//!
//! Providers are named at the group level. The criterion HTML
//! report lets consumers eyeball "loro at 10_000 vs automerge at
//! 10_000" directly.

// Benchmark files freely use `.unwrap()` on provider results — the
// setup side is deterministic and any failure at bench time is
// a bench bug, not a runtime condition we want to gracefully
// report on.
#![allow(clippy::unwrap_used)]

use criterion::{criterion_group, criterion_main, BatchSize, BenchmarkId, Criterion, Throughput};
use wasmos_crdt_automerge_provider::AutomergeProvider;
use wasmos_crdt_bench::{fresh_document_id, map_key, map_value, pseudo_random_index};
use wasmos_crdt_loro_provider::LoroProvider;
use wasmos_crdt_provider::CrdtProvider;
use wasmos_crdt_types::DocConfig;
use wasmos_crdt_yrs_provider::YrsProvider;

/// Every map-insert / map-read variant shares this open + open_map
/// helper. The `provider` argument is `&dyn CrdtProvider` so we can
/// stamp all three backends through the same code path.
///
/// Opens a fresh document, opens a map at path `["m"]`, and returns
/// the boxed doc handle; the caller keeps the doc alive for the
/// duration of the iteration.
fn open_doc_with_map(
    provider: &dyn CrdtProvider,
    tag: &str,
) -> Box<dyn wasmos_crdt_provider::CrdtDocument> {
    provider
        .open(DocConfig {
            document_id: fresh_document_id(tag),
            ..Default::default()
        })
        .unwrap()
}

// --- map_insert -----------------------------------------------------

/// Population sizes for `map_insert`. Kept to three points — enough
/// to see whether a provider scales linearly, without inflating the
/// bench-time budget past the 60-second target for the whole crate.
const INSERT_SIZES: &[usize] = &[100, 1_000, 10_000];

fn bench_map_insert(c: &mut Criterion) {
    let mut g = c.benchmark_group("map_insert");
    // Throughput in "elements" so the criterion report shows
    // ns/element and elem/s directly.
    for &n in INSERT_SIZES {
        g.throughput(Throughput::Elements(n as u64));

        // --- Loro -----------------------------------------------------
        let loro = LoroProvider::new();
        g.bench_with_input(BenchmarkId::new("loro", n), &n, |b, &n| {
            b.iter(|| {
                let mut doc = open_doc_with_map(&loro, "loro-map-insert");
                let mut m = doc.open_map(vec!["m".into()]).unwrap();
                for i in 0..n {
                    m.set(&map_key(i), map_value(i)).unwrap();
                }
            });
        });

        // --- yrs ------------------------------------------------------
        let yrs = YrsProvider::new();
        g.bench_with_input(BenchmarkId::new("yrs", n), &n, |b, &n| {
            b.iter(|| {
                let mut doc = open_doc_with_map(&yrs, "yrs-map-insert");
                let mut m = doc.open_map(vec!["m".into()]).unwrap();
                for i in 0..n {
                    m.set(&map_key(i), map_value(i)).unwrap();
                }
            });
        });

        // --- Automerge ------------------------------------------------
        let automerge = AutomergeProvider::new();
        g.bench_with_input(BenchmarkId::new("automerge", n), &n, |b, &n| {
            b.iter(|| {
                let mut doc = open_doc_with_map(&automerge, "automerge-map-insert");
                let mut m = doc.open_map(vec!["m".into()]).unwrap();
                for i in 0..n {
                    m.set(&map_key(i), map_value(i)).unwrap();
                }
            });
        });
    }
    g.finish();
}

// --- map_read -------------------------------------------------------

/// Size of the populated map for `map_read`. Fixed rather than
/// swept — the interesting number is per-lookup cost at a
/// realistic-ish map size, not the scaling curve (which is
/// dominated by hash-table growth policy and not by anything
/// wasmos-crdt controls).
const READ_POPULATION: usize = 10_000;

/// Number of `get` calls per timed iteration. Enough to average out
/// noise from a single lookup while keeping the bench sub-100µs on
/// every provider we care about.
const READS_PER_ITER: usize = 256;

fn bench_map_read(c: &mut Criterion) {
    let mut g = c.benchmark_group("map_read");
    g.throughput(Throughput::Elements(READS_PER_ITER as u64));

    // Pre-compute the probe indices once. Every provider hits the
    // same key sequence so the comparison is like-for-like.
    let indices: Vec<usize> = (0..READS_PER_ITER)
        .map(|i| pseudo_random_index(i as u64, READ_POPULATION))
        .collect();

    // --- Loro -------------------------------------------------------
    {
        let loro = LoroProvider::new();
        g.bench_function("loro", |b| {
            b.iter_batched(
                || {
                    let mut doc = open_doc_with_map(&loro, "loro-map-read");
                    {
                        let mut m = doc.open_map(vec!["m".into()]).unwrap();
                        for i in 0..READ_POPULATION {
                            m.set(&map_key(i), map_value(i)).unwrap();
                        }
                    }
                    doc
                },
                |mut doc| {
                    // Reopen the map to get a fresh handle whose
                    // lifetime is bounded by the iteration. The
                    // provider is expected to make this cheap
                    // (Loro internally caches container handles);
                    // the read numbers reflect that as background
                    // overhead.
                    let m = doc.open_map(vec!["m".into()]).unwrap();
                    for &i in &indices {
                        criterion::black_box(m.get(&map_key(i)));
                    }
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
                    let mut doc = open_doc_with_map(&yrs, "yrs-map-read");
                    {
                        let mut m = doc.open_map(vec!["m".into()]).unwrap();
                        for i in 0..READ_POPULATION {
                            m.set(&map_key(i), map_value(i)).unwrap();
                        }
                    }
                    doc
                },
                |mut doc| {
                    let m = doc.open_map(vec!["m".into()]).unwrap();
                    for &i in &indices {
                        criterion::black_box(m.get(&map_key(i)));
                    }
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
                    let mut doc = open_doc_with_map(&automerge, "automerge-map-read");
                    {
                        let mut m = doc.open_map(vec!["m".into()]).unwrap();
                        for i in 0..READ_POPULATION {
                            m.set(&map_key(i), map_value(i)).unwrap();
                        }
                    }
                    doc
                },
                |mut doc| {
                    let m = doc.open_map(vec!["m".into()]).unwrap();
                    for &i in &indices {
                        criterion::black_box(m.get(&map_key(i)));
                    }
                },
                BatchSize::SmallInput,
            );
        });
    }

    g.finish();
}

criterion_group!(benches, bench_map_insert, bench_map_read);
criterion_main!(benches);
