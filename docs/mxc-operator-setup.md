# MXC provider — operator setup

**Status**: Slice 7 (2026-10-10). Target: Linux host running
`wasmos-cargo-cli` with the `mxc` feature enabled.

## Prerequisites

| Component | Requirement | How to check |
|---|---|---|
| Linux kernel | 5.19+ for `cgroup.kill` support | `uname -r`; `cat /sys/fs/cgroup/cgroup.controllers` lists `memory cpu pids` |
| Bubblewrap | `bwrap` on PATH | `bwrap --version` |
| cgroup v2 (unified) | `/sys/fs/cgroup/` is `cgroup2`-mounted | `mount \| grep cgroup2` |
| `wasmos.slice/` writable | Either run as root or have systemd delegate to the invoking uid | `test -w /sys/fs/cgroup/wasmos.slice` after creation |
| Rust toolchain | Available to the sandboxed `cargo` | Mount `/opt/rust-toolchain` into the sandbox or install via `rustup` under `/home/build` |

Note: macOS and Windows are compile-only. `MxcProvider::can_satisfy`
returns `false` on these hosts for any `NetworkPolicy::Offline`
request because Bubblewrap is Linux-only.

## Build with MXC enabled

```shell
cd ~/git/wasmos
cargo build --release -p wasmos-cargo-cli --features mxc
./target/release/wasmos-cargo build --locked
```

With `--features mxc`, the CLI registers `MxcProvider` *before*
`LocalProvider` on the broker, so `NetworkPolicy::Offline` requests
(e.g. a `cargo check --locked --offline`) prefer the sandbox.
Without the feature, the local provider handles everything per the
ADR-0035 Phase 1 path.

## Grant the cgroup v2 slice

If running as a non-root user, delegate the slice via systemd so
the user can write to `/sys/fs/cgroup/wasmos.slice/`:

```shell
# /etc/systemd/system/user@.service.d/wasmos-cgroup.conf
[Service]
Delegate=memory cpu pids
```

Then as root:

```shell
mkdir -p /sys/fs/cgroup/wasmos.slice
chown $USER:$USER /sys/fs/cgroup/wasmos.slice
```

Verify from the user shell:

```shell
cargo run --release -p wasmos-exec-provider-mxc --example probe-support
# Prints `CgroupSupport { platform_supported: true, writable_slice: true }`
```

(The `probe-support` example is a follow-on; today, run the
`cgroup_support_unsupported_on_mac` test in reverse — on Linux it
should NOT skip the `writable_slice: true` branch.)

## Observability

Per design brief §14, the MXC provider emits the following metric
families through `wasmos-exec-metrics::Metrics`. Attach a
`MetricsHandle` with `MxcProvider::with_metrics(handle)` and
every job's terminal event records a row:

```
native_execution_jobs_total{provider, backend, workload_class, outcome}
native_execution_launch_duration_ms_sum{provider, backend, workload_class}
native_execution_run_duration_ms_sum{provider, backend, workload_class}
native_execution_cleanup_duration_ms_sum{provider, backend, workload_class}
native_execution_output_bytes_total{provider, backend, workload_class, stream}
native_execution_policy_rejections_total{provider, backend, reason}
native_execution_resource_limit_events_total{provider, backend, resource}
native_execution_worker_quarantines_total{provider}
```

`outcome` is one of `succeeded`, `failed`, `cancelled`, `timed_out`,
`infrastructure_error`, `policy_rejected` (per
`wasmos-exec-provider-mxc::metrics::Outcome`). `workload_class` is
`cargo-build` for `argv[0] == "cargo"`, `other` otherwise.

Avoid high-cardinality labels (job id, lease id); the design brief
reserves those for structured logs via `tracing`.

### Prometheus scrape endpoint

With the `wasmos-exec-metrics = { features = ["http"] }` cargo
feature, bind a `/metrics` endpoint on a listener and point your
scraper at it:

```rust
let metrics = std::sync::Arc::new(wasmos_exec_metrics::Metrics::new());
let provider = wasmos_exec_provider_mxc::MxcProvider::new()
    .with_metrics(metrics.clone());

let (addr, _shutdown) = wasmos_exec_metrics::http::bind_metrics(
    metrics,
    "127.0.0.1:9100".parse().unwrap(),
).await?;
println!("prometheus scrape at http://{addr}/metrics");
```

The exposition uses `text/plain; version=0.0.4; charset=utf-8`
content-type. No TLS — terminate at your ingress and ACL scrape
sources, same posture as every other prom exporter.

Manual verification:

```shell
curl -s http://127.0.0.1:9100/metrics | grep native_execution_jobs_total
```

## Troubleshooting

| Symptom | Likely cause | Fix |
|---|---|---|
| `BrokerError::NoProvider` on an `Offline` cargo request | Running on macOS/Windows (bubblewrap Linux-only) or bubblewrap not installed | Install bubblewrap; verify `MxcProvider::bubblewrap_available()` |
| `cgroup slice is not writable` warn | Running as non-root without systemd delegation | Create `/sys/fs/cgroup/wasmos.slice` + chown it (see above) |
| `cgroup NOT empty after grace period` warn | Descendants escaped the cgroup (pre-attach fork race) | Design brief §9 flags for worker quarantine; see "known limitations" below |
| `machine name 'xxx' already exists` | Stale machine from a crashed previous run | Not an MXC issue — this appears in the smol target. For MXC, delete the lease via the broker |

## Known limitations

- **Pre-attach cgroup race.** The MXC provider attaches the pid
  *after* `mxc::spawn` returns; descendants forked in the small
  window between spawn and attach escape the cgroup. `cgroup.kill`
  at cleanup only reaches processes currently in the cgroup. A
  future hardening pass should either (a) use a wrapper that joins
  the cgroup before exec'ing cargo, or (b) move the cgroup create
  pre-fork and have MXC inherit it.
- **Second backend not shipped.** Only `Containment::Bubblewrap`.
  LXC/Hyperlight/MicroVM/Seatbelt/ProcessContainer map to
  `BrokerError::NoProviderMatches`.
- **Adversarial corpus is scaffolded, not run in CI.**
  `tests/adversarial/*/` has 3 representative malicious projects
  and a well-formed check; the live-execution harness is
  `#[ignore]` and should run in a Linux CI with bubblewrap +
  cgroup v2.
- **Live cgroup v2 execution not verified on macOS dev machines.**
  All cgroup code is cfg-gated and tested via the non-Linux stub
  path on macOS. Linux side is compile-only in session; needs a
  real Linux run to prove end-to-end.
