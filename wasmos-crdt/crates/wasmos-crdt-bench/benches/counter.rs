//! Counter increment throughput across all four providers.
//!
//! Every provider covers `SubCap::Counter` — Loro with an
//! `f64`-backed counter, Automerge with an integer `ScalarValue::
//! Counter`, yrs with a PN-counter modelled on `YMap`
//! (`pos:<client-id>` / `neg:<client-id>` keys), and rust-crdt
//! with a `PNCounter<u64>` primitive.
//!
//! # Shape
//!
//! One criterion group `counter_increment` with one bench per
//! provider. Each iteration opens a fresh document, opens the
//! counter, drives `INCREMENTS_PER_ITER` `increment(1)` calls, and
//! drops the doc.
//!
//! # Fairness
//!
//! Every provider is asked for the same conceptual op: "add 1 to
//! this counter". The four representation choices land in
//! different asymptotic regimes:
//!
//! * **Loro** — increments an `f64` in the shared root; O(1) per
//!   op.
//! * **Automerge** — appends an `Increment` op to the doc's op
//!   log; O(1) per op amortised over the AutoCommit's implicit
//!   transaction batching.
//! * **yrs** — reads its own `pos:<client-id>` key, adds one,
//!   writes it back through the map. That's three map ops per
//!   increment (get + set + one to track LWW meta), so we
//!   expect this to sit slower than the other three.
//! * **crdts** — bumps its `PNCounter::inc` locally; O(1) per op.
//!
//! Consumers wanting exact large-integer counts above `2^53`
//! should skip Loro regardless of what this benchmark reports —
//! that's a correctness constraint, not a throughput one.

#![allow(clippy::unwrap_used)]

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use wasmos_crdt_automerge_provider::AutomergeProvider;
use wasmos_crdt_bench::fresh_document_id;
use wasmos_crdt_crdts_provider::CrdtsProvider;
use wasmos_crdt_loro_provider::LoroProvider;
use wasmos_crdt_provider::CrdtProvider;
use wasmos_crdt_types::DocConfig;
use wasmos_crdt_yrs_provider::YrsProvider;

/// Number of `increment(1)` calls per timed iteration. Chosen so
/// even the yrs provider (three map ops per increment) finishes in
/// well under 100 ms per iteration on a modern desktop.
const INCREMENTS_PER_ITER: usize = 10_000;

fn bench_counter_increment(c: &mut Criterion) {
    let mut g = c.benchmark_group("counter_increment");
    g.throughput(Throughput::Elements(INCREMENTS_PER_ITER as u64));

    // --- Loro -------------------------------------------------------
    {
        let loro = LoroProvider::new();
        g.bench_function("loro", |b| {
            b.iter(|| {
                let mut doc = loro
                    .open(DocConfig {
                        document_id: fresh_document_id("loro-counter"),
                        ..Default::default()
                    })
                    .unwrap();
                let mut c = doc.open_counter(vec!["c".into()]).unwrap();
                for _ in 0..INCREMENTS_PER_ITER {
                    c.increment(1).unwrap();
                }
            });
        });
    }

    // --- yrs --------------------------------------------------------
    {
        let yrs = YrsProvider::new();
        g.bench_function("yrs", |b| {
            b.iter(|| {
                let mut doc = yrs
                    .open(DocConfig {
                        document_id: fresh_document_id("yrs-counter"),
                        ..Default::default()
                    })
                    .unwrap();
                let mut c = doc.open_counter(vec!["c".into()]).unwrap();
                for _ in 0..INCREMENTS_PER_ITER {
                    c.increment(1).unwrap();
                }
            });
        });
    }

    // --- Automerge --------------------------------------------------
    {
        let automerge = AutomergeProvider::new();
        g.bench_function("automerge", |b| {
            b.iter(|| {
                let mut doc = automerge
                    .open(DocConfig {
                        document_id: fresh_document_id("automerge-counter"),
                        ..Default::default()
                    })
                    .unwrap();
                let mut c = doc.open_counter(vec!["c".into()]).unwrap();
                for _ in 0..INCREMENTS_PER_ITER {
                    c.increment(1).unwrap();
                }
            });
        });
    }

    // --- crdts ------------------------------------------------------
    {
        let crdts = CrdtsProvider::new();
        g.bench_function("crdts", |b| {
            b.iter(|| {
                let mut doc = crdts
                    .open(DocConfig {
                        document_id: fresh_document_id("crdts-counter"),
                        ..Default::default()
                    })
                    .unwrap();
                let mut c = doc.open_counter(vec!["c".into()]).unwrap();
                for _ in 0..INCREMENTS_PER_ITER {
                    c.increment(1).unwrap();
                }
            });
        });
    }

    g.finish();
}

criterion_group!(benches, bench_counter_increment);
criterion_main!(benches);
