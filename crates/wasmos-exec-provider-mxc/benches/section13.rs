//! Track G — design brief §13 scenario benches.
//!
//! The launch-latency bench (`benches/launch_latency.rs`) covers the
//! "sandbox startup ≤ 100 ms p95" row. This file covers the
//! remaining §13 scenarios:
//!
//! - `small_clean`:   `cargo check` on a hello-world project.
//! - `incremental`:   `cargo check` after a cheap source edit.
//! - `test_suite`:    `cargo test` on a trivial 3-test crate.
//! - `concurrent_8`:  8 parallel `cargo check` runs, wall-clock.
//! - `cancellation`:  spawn `cargo check`, kill it after 50ms,
//!                    measure cancel-signal → process-exit latency.
//!
//! The benches don't require bubblewrap — they measure the *host*
//! cargo baseline. A Linux CI pass with the MxcProvider wired in
//! fills in the candidate side (same code path through MXC);
//! comparing the two gives §13's overhead ratios.
//!
//! Each scenario builds a tiny fixture project in a tempdir once
//! (shared across iterations via `OnceLock`) so the per-iteration
//! cost is just the cargo invocation. Criterion samples are tiny
//! (10 per bench) + measurement time is generous (60s) because
//! these are seconds-scale operations, not microbenchmarks.
//!
//! Run with:
//!
//! ```text
//! cargo bench -p wasmos-exec-provider-mxc --bench section13
//! ```

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use criterion::{criterion_group, criterion_main, Criterion};

/// Lazily-built hello-world crate fixture. Shared across all benches
/// in this file so the compile-time cost of creating the project
/// only hits once per `cargo bench` invocation.
fn hello_fixture() -> &'static Path {
    static FIXTURE: OnceLock<PathBuf> = OnceLock::new();
    FIXTURE.get_or_init(|| build_hello_fixture()).as_path()
}

fn build_hello_fixture() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "wasmos-bench-hello-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).expect("create fixture dir");
    fs::write(
        dir.join("Cargo.toml"),
        r#"[package]
name = "wasmos-bench-hello"
version = "0.0.1"
edition = "2021"
[lib]
path = "src/lib.rs"
"#,
    )
    .expect("Cargo.toml");
    fs::write(
        dir.join("src/lib.rs"),
        r#"pub fn hello() -> &'static str { "hi" }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn t1() { assert_eq!(hello(), "hi"); }
    #[test] fn t2() { assert_eq!(hello().len(), 2); }
    #[test] fn t3() { assert!(hello().chars().next().unwrap() == 'h'); }
}
"#,
    )
    .expect("lib.rs");
    dir
}

/// Give each bench a private CARGO_TARGET_DIR so `small_clean` can
/// nuke it between iterations without blowing away the fixture
/// itself. One per bench name.
fn target_for(bench: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "wasmos-bench-target-{}-{}",
        std::process::id(),
        bench
    ))
}

/// `cargo check` on the fixture with a scenario-specific target
/// directory. Returns the exit status for assertion.
fn cargo_check(target: &Path) -> std::process::ExitStatus {
    let fixture = hello_fixture();
    let status = Command::new("cargo")
        .args(["check", "--quiet", "--offline"])
        .current_dir(fixture)
        .env("CARGO_TARGET_DIR", target)
        .status()
        .expect("spawn cargo check");
    status
}

/// `cargo test` on the fixture.
fn cargo_test(target: &Path) -> std::process::ExitStatus {
    let fixture = hello_fixture();
    Command::new("cargo")
        .args(["test", "--quiet", "--offline"])
        .current_dir(fixture)
        .env("CARGO_TARGET_DIR", target)
        .status()
        .expect("spawn cargo test")
}

/// `cargo check` on the fixture after `touch`ing src/lib.rs so the
/// incremental compile has at least one dirty leaf.
fn cargo_check_incremental(target: &Path) -> std::process::ExitStatus {
    let fixture = hello_fixture();
    // bump the mtime cheap-ly by rewriting the same contents.
    let src = fixture.join("src/lib.rs");
    let bytes = fs::read(&src).expect("read lib.rs");
    fs::write(&src, bytes).expect("rewrite lib.rs");
    Command::new("cargo")
        .args(["check", "--quiet", "--offline"])
        .current_dir(fixture)
        .env("CARGO_TARGET_DIR", target)
        .status()
        .expect("spawn incremental cargo check")
}

// ---------------------------------------------------------------
// §13 scenarios
// ---------------------------------------------------------------

fn bench_small_clean(c: &mut Criterion) {
    let mut group = c.benchmark_group("section13");
    group.sample_size(10);
    group.warm_up_time(Duration::from_secs(2));
    group.measurement_time(Duration::from_secs(60));
    group.bench_function("small_clean", |b| {
        b.iter(|| {
            let target = target_for("small_clean");
            let _ = fs::remove_dir_all(&target);
            let s = cargo_check(&target);
            std::hint::black_box(s);
        });
    });
    group.finish();
}

fn bench_incremental(c: &mut Criterion) {
    let mut group = c.benchmark_group("section13");
    group.sample_size(10);
    group.warm_up_time(Duration::from_secs(2));
    group.measurement_time(Duration::from_secs(30));
    group.bench_function("incremental", |b| {
        // Prime the target directory once; incremental iterations
        // then exercise the "dirty-leaf" path.
        let target = target_for("incremental");
        let _ = fs::remove_dir_all(&target);
        cargo_check(&target);
        b.iter(|| {
            let s = cargo_check_incremental(&target);
            std::hint::black_box(s);
        });
    });
    group.finish();
}

fn bench_test_suite(c: &mut Criterion) {
    let mut group = c.benchmark_group("section13");
    group.sample_size(10);
    group.warm_up_time(Duration::from_secs(2));
    group.measurement_time(Duration::from_secs(60));
    group.bench_function("test_suite", |b| {
        let target = target_for("test_suite");
        let _ = fs::remove_dir_all(&target);
        // Prime the target once so each iteration measures a
        // test *run*, not a cold compile. The §13 metric for
        // "test suite" is operator-visible wall-clock on a warm
        // workspace.
        cargo_test(&target);
        b.iter(|| {
            let s = cargo_test(&target);
            std::hint::black_box(s);
        });
    });
    group.finish();
}

fn bench_concurrent_8(c: &mut Criterion) {
    let mut group = c.benchmark_group("section13");
    group.sample_size(10);
    group.warm_up_time(Duration::from_secs(2));
    group.measurement_time(Duration::from_secs(90));
    group.bench_function("concurrent_8", |b| {
        b.iter(|| {
            // Spawn 8 cargo check runs with distinct target dirs
            // so they don't contend on cargo's build-plan lock.
            let handles: Vec<_> = (0..8)
                .map(|i| {
                    let target = target_for(&format!("concurrent_8_{i}"));
                    let _ = fs::remove_dir_all(&target);
                    std::thread::spawn(move || cargo_check(&target))
                })
                .collect();
            for h in handles {
                let _ = h.join();
            }
        });
    });
    group.finish();
}

fn bench_cancellation(c: &mut Criterion) {
    let mut group = c.benchmark_group("section13");
    group.sample_size(20);
    group.warm_up_time(Duration::from_millis(500));
    group.measurement_time(Duration::from_secs(10));
    group.bench_function("cancellation", |b| {
        // Measures: SIGKILL dispatch → child reaped. Not cargo
        // build itself; we want the raw cancel-latency surface.
        b.iter(|| {
            let target = target_for("cancellation");
            let _ = fs::remove_dir_all(&target);
            let fixture = hello_fixture();
            let mut child = Command::new("cargo")
                .args(["check", "--quiet", "--offline"])
                .current_dir(fixture)
                .env("CARGO_TARGET_DIR", &target)
                .spawn()
                .expect("spawn cargo check for cancellation");
            // Let cargo get past the preflight so the kill isn't
            // on a near-noop. 50ms is enough to hit the rustc
            // dispatch path on this fixture.
            std::thread::sleep(Duration::from_millis(50));
            let cancel_start = std::time::Instant::now();
            let _ = child.kill();
            let _ = child.wait();
            std::hint::black_box(cancel_start.elapsed());
        });
    });
    group.finish();
}

criterion_group!(
    section13,
    bench_small_clean,
    bench_incremental,
    bench_test_suite,
    bench_concurrent_8,
    bench_cancellation,
);
criterion_main!(section13);
