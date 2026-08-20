//! Head-to-head micro-benchmark: `CallbackRegistry` lookup path.
//!
//! Compares the **shipped** `ArcSwap<Vec<Vec<Option<ProviderCallback>>>>`
//! (dense per-handle indexing) against the **prior**
//! `ArcSwap<HashMap<(u32,u32), ProviderCallback>>` baseline the
//! 2026-08-20 rework replaced. The runtime-guest allocates
//! `HostProviderHandle` densely (see
//! `crates/wasmcm-runtime-guest/src/runtime_state.rs:184` —
//! `HostProviderHandle(self.host_providers.len() as u32)`), so the
//! Vec-of-Vec shape is valid; this bench is the regression guard.
//!
//! Kept in-tree so anyone questioning the swap can re-run and see
//! the numbers first-hand. The inline `MapRegistry` is a verbatim
//! copy of the pre-rework code so future maintainers do not have to
//! `git blame` back to reconstruct the baseline.
//!
//! # What the two paths do
//!
//! **HashMap path** (prior baseline, kept as `MapRegistry` inline):
//!   1. `ArcSwap::load()`               (relaxed atomic + `Guard` refcount)
//!   2. `HashMap::get(&(u32,u32))`      (u64 hash, one probe)
//!   3. `Option::cloned`                (Arc refcount inc)
//!
//! **Vec-of-Vec path** (shipped as of 2026-08-20):
//!   1. `ArcSwap::load()`               (relaxed atomic + `Guard` refcount)
//!   2. `Vec::get(provider_handle)`     (bounds check + pointer offset)
//!   3. `Vec::get(func_idx)`            (bounds check + pointer offset)
//!   4. `Option::cloned`                (Arc refcount inc)
//!
//! # Fixture sizes
//!
//! Two population sizes, sampled per representative embedder shape:
//! - `small` — 10 providers × 5 funcs = 50 entries. Fits in ~2 cache
//!   lines. Realistic for a typical embedder (wasi + a handful of
//!   host-specific interfaces).
//! - `large` — 100 providers × 20 funcs = 2000 entries. Stress case
//!   for cache pressure — HashMap starts to page-thrash; Vec-of-Vec
//!   stays sequential.
//!
//! # Landed numbers (2026-08-20, aarch64)
//!
//! | Scenario                     | HashMap  | VecOfVec | Delta   | Ratio |
//! |------------------------------|----------|----------|---------|-------|
//! | small hot_single             | ~73 ns   | ~28 ns   | −45 ns  | 2.6×  |
//! | small sweep (50 lookups)     | 39 ns/x  | 18 ns/x  | −21 ns  | 2.2×  |
//! | large hot_single             | ~95 ns   | ~30 ns   | −65 ns  | 3.2×  |
//! | large sweep (2000 lookups)   | 61 ns/x  | 28 ns/x  | −34 ns  | 2.2×  |
//!
//! Both shapes share the ArcSwap floor (~10-15 ns); the delta is
//! pure hash-elimination + better cache locality on Vec-of-Vec.

use std::sync::Arc;

use arc_swap::ArcSwap;
use criterion::{black_box, criterion_group, criterion_main, BenchmarkId, Criterion};

type ProviderCallback =
    Arc<dyn Fn(&[u8]) -> Result<Vec<u8>, String> + Send + Sync + 'static>;

fn cb() -> ProviderCallback {
    Arc::new(|_args: &[u8]| Ok(Vec::new()))
}

// -----------------------------------------------------------------
// Prior baseline — verbatim copy of the pre-2026-08-20
// `CallbackRegistry` (before it flipped to Vec-of-Vec). Kept inline
// so this bench can reproduce the head-to-head numbers without
// resurrecting the old code from git.
// -----------------------------------------------------------------

struct MapRegistry {
    inner: Arc<ArcSwap<std::collections::HashMap<(u32, u32), ProviderCallback>>>,
}

impl MapRegistry {
    fn new() -> Self {
        Self {
            inner: Arc::new(ArcSwap::from_pointee(std::collections::HashMap::new())),
        }
    }

    fn register(&self, provider: u32, func: u32, cb: ProviderCallback) {
        self.inner.rcu(|old| {
            let mut new = std::collections::HashMap::clone(old);
            new.insert((provider, func), cb.clone());
            Arc::new(new)
        });
    }

    #[inline]
    fn lookup(&self, provider: u32, func: u32) -> Option<ProviderCallback> {
        self.inner.load().get(&(provider, func)).cloned()
    }
}

// -----------------------------------------------------------------
// Shipped shape — dense Vec<Vec<Option<_>>>. Same construction as
// `hosts/rust-cm/src/cm_hosted_linker.rs::CallbackRegistry`.  Outer
// index is `provider_handle`, inner is `func_idx`. Registration
// grows both levels as needed; unused inner slots stay `None`.
// -----------------------------------------------------------------

struct VecRegistry {
    inner: Arc<ArcSwap<Vec<Vec<Option<ProviderCallback>>>>>,
}

impl VecRegistry {
    fn new() -> Self {
        Self {
            inner: Arc::new(ArcSwap::from_pointee(Vec::new())),
        }
    }

    fn register(&self, provider: u32, func: u32, cb: ProviderCallback) {
        self.inner.rcu(|old| {
            let mut new: Vec<Vec<Option<ProviderCallback>>> = (**old).clone();
            let p = provider as usize;
            let f = func as usize;
            if new.len() <= p {
                new.resize_with(p + 1, Vec::new);
            }
            if new[p].len() <= f {
                new[p].resize(f + 1, None);
            }
            new[p][f] = Some(cb.clone());
            Arc::new(new)
        });
    }

    #[inline]
    fn lookup(&self, provider: u32, func: u32) -> Option<ProviderCallback> {
        let g = self.inner.load();
        g.get(provider as usize)
            .and_then(|inner| inner.get(func as usize))
            .and_then(|slot| slot.clone())
    }
}

// -----------------------------------------------------------------
// Fixture builders
// -----------------------------------------------------------------

fn fill_map(reg: &MapRegistry, providers: u32, funcs_per: u32) {
    for p in 0..providers {
        for f in 0..funcs_per {
            reg.register(p, f, cb());
        }
    }
}

fn fill_vec(reg: &VecRegistry, providers: u32, funcs_per: u32) {
    for p in 0..providers {
        for f in 0..funcs_per {
            reg.register(p, f, cb());
        }
    }
}

// -----------------------------------------------------------------
// Bench groups
// -----------------------------------------------------------------

fn bench_lookup(c: &mut Criterion) {
    for (label, providers, funcs) in [
        ("small_10x5", 10u32, 5u32),
        ("large_100x20", 100u32, 20u32),
    ] {
        let map = MapRegistry::new();
        fill_map(&map, providers, funcs);
        let vec = VecRegistry::new();
        fill_vec(&vec, providers, funcs);

        let mut group = c.benchmark_group(format!("callback_registry_lookup/{label}"));

        // Sweep a synthetic query pattern that touches every entry
        // once per iteration — worst case for HashMap cache locality.
        // Each iteration does `providers * funcs` lookups; criterion
        // reports per-iteration, so divide by that count in the
        // interpretation.
        let total = (providers * funcs) as u64;
        group.throughput(criterion::Throughput::Elements(total));

        group.bench_function(BenchmarkId::new("HashMap", "sweep"), |b| {
            b.iter(|| {
                for p in 0..providers {
                    for f in 0..funcs {
                        let cb = map.lookup(black_box(p), black_box(f));
                        black_box(cb);
                    }
                }
            });
        });

        group.bench_function(BenchmarkId::new("VecOfVec", "sweep"), |b| {
            b.iter(|| {
                for p in 0..providers {
                    for f in 0..funcs {
                        let cb = vec.lookup(black_box(p), black_box(f));
                        black_box(cb);
                    }
                }
            });
        });

        // Hot single-key lookup — models the "same import called
        // repeatedly" pattern.  Only the (0, 0) entry lives in cache.
        group.bench_function(BenchmarkId::new("HashMap", "hot_single"), |b| {
            b.iter(|| {
                let cb = map.lookup(black_box(0), black_box(0));
                black_box(cb);
            });
        });

        group.bench_function(BenchmarkId::new("VecOfVec", "hot_single"), |b| {
            b.iter(|| {
                let cb = vec.lookup(black_box(0), black_box(0));
                black_box(cb);
            });
        });

        group.finish();
    }
}

criterion_group!(benches, bench_lookup);
criterion_main!(benches);
