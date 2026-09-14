//! Text splice throughput across the three providers that implement
//! `SubCap::Text` (Loro, yrs, Automerge). rust-crdt has no text
//! primitive — the crdts provider surfaces `MissingGrant` on
//! `open_text`, so it's not represented here.
//!
//! # Shape
//!
//! Each iteration opens a fresh document, opens a text container,
//! and drives 1_000 sequential 10-character `insert(at, chunk)`
//! calls, always appending at the current end-of-string. The
//! criterion throughput is `Elements(1_000)` so the report shows
//! ns/insert directly.
//!
//! # Fairness
//!
//! Text splice `at` positions and lengths use the provider's
//! *native* offset kind (Loro: Unicode scalar; yrs default: UTF-8
//! bytes; Automerge: UTF-16 code units). For the ASCII 10-char
//! chunk used here every unit collapses to the same value, so the
//! benchmark measures the CRDT machinery, not the offset kind. A
//! benchmark that inserted non-ASCII would need to fan out the
//! `at` values per provider — deferred past 0.1.

// `cast_possible_truncation` — every `usize as u32` cast in this
// file is a compile-time-bounded loop index feeding the
// `CrdtText::insert` `u32` parameter; the loop cap sits well below
// `u32::MAX`.
#![allow(clippy::unwrap_used, clippy::cast_possible_truncation)]

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use wasmos_crdt_automerge_provider::AutomergeProvider;
use wasmos_crdt_bench::{fresh_document_id, TEXT_CHUNK};
use wasmos_crdt_loro_provider::LoroProvider;
use wasmos_crdt_provider::CrdtProvider;
use wasmos_crdt_types::DocConfig;
use wasmos_crdt_yrs_provider::YrsProvider;

/// Number of 10-character inserts per iteration. 1_000 keeps the
/// per-iteration time in the sub-millisecond range for the two
/// fastest providers while still exposing scaling if a provider's
/// splice cost grows with document length.
const SPLICES_PER_ITER: usize = 1_000;

/// The width of every chunk. Kept as a `const` (rather than
/// recomputed via `TEXT_CHUNK.len()` in the loop) so LLVM has a
/// literal to unroll against — it does, and the numbers are more
/// stable for it.
const CHUNK_LEN: u32 = TEXT_CHUNK.len() as u32;

fn bench_text_splice(c: &mut Criterion) {
    let mut g = c.benchmark_group("text_splice");
    g.throughput(Throughput::Elements(SPLICES_PER_ITER as u64));

    // --- Loro -------------------------------------------------------
    {
        let loro = LoroProvider::new();
        g.bench_function("loro", |b| {
            b.iter(|| {
                let mut doc = loro
                    .open(DocConfig {
                        document_id: fresh_document_id("loro-text"),
                        ..Default::default()
                    })
                    .unwrap();
                let mut t = doc.open_text(vec!["t".into()]).unwrap();
                for i in 0..SPLICES_PER_ITER {
                    // Append at the current length. `insert(len, s)`
                    // is the CRDT text equivalent of `push_str`.
                    let at = (i as u32) * CHUNK_LEN;
                    t.insert(at, TEXT_CHUNK).unwrap();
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
                        document_id: fresh_document_id("yrs-text"),
                        ..Default::default()
                    })
                    .unwrap();
                let mut t = doc.open_text(vec!["t".into()]).unwrap();
                for i in 0..SPLICES_PER_ITER {
                    let at = (i as u32) * CHUNK_LEN;
                    t.insert(at, TEXT_CHUNK).unwrap();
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
                        document_id: fresh_document_id("automerge-text"),
                        ..Default::default()
                    })
                    .unwrap();
                let mut t = doc.open_text(vec!["t".into()]).unwrap();
                for i in 0..SPLICES_PER_ITER {
                    let at = (i as u32) * CHUNK_LEN;
                    t.insert(at, TEXT_CHUNK).unwrap();
                }
            });
        });
    }

    g.finish();
}

criterion_group!(benches, bench_text_splice);
criterion_main!(benches);
