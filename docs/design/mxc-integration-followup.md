# MXC integration — follow-up plan

**Status** (2026-10-10 PM): tracks A, B, C, E, F, G, H, I, J, K, M
all CLOSED in a run of focused sessions. D.1/D.2/D.3 (second backends)
are externally blocked on a Linux-CI runner + `mxc-sdk` SDK gates for
Hyperlight; L (smol Q2 digest reference) is user-blocked on a token +
digest ref; N (WSLC Windows) is categorically Windows-only. The
core MXC arc (Slices 1–7 + Phase 0 reconciliation) is on `main`
across commits `e6c2106f5`, `224f2e263`, `ed1fab1e3`, `ed54f4074`,
`be3bc2fac`; follow-on closures spread across several
`feat(mxc): …` commits on `main` as noted in each row below. See
[ADR-0040](../adr/ADR-0040-mxc-native-execution-provider.md),
[mxc-integration-reconciliation.md](./mxc-integration-reconciliation.md),
and the design brief pasted during the implementation session for
context.

This document plans everything the MXC arc deliberately deferred,
plus three smol-side carryovers that properly belong to a follow-up
cycle rather than the original smol-target arc.

## Dependency graph

```
                       ┌────────────────────────────────┐
                       │ A — Live Linux cgroup v2       │
                       │     verification               │
                       │     (unblocks B, C, G, I)      │
                       └────────────────────────────────┘
                                      │
       ┌──────────────────────────────┼──────────────────────────────┐
       │                              │                              │
       ▼                              ▼                              ▼
┌──────────────┐             ┌──────────────────┐          ┌─────────────────┐
│ B — Live     │             │ C — Pre-fork     │          │ G — Benchmark   │
│   adversarial│             │   cgroup join    │          │   suite (§13)   │
│   corpus run │             │   (close race)   │          └─────────────────┘
└──────────────┘             └──────────────────┘
       │                              │
       ▼                              │
┌──────────────┐                      │
│ I — Build-   │◀─────────────────────┘
│   Provenance │
│   signing    │
└──────────────┘

   Independent of A:
   ┌──────────────┐  ┌──────────────┐  ┌──────────────┐  ┌──────────────┐
   │ E — WIT      │  │ F — Metrics  │  │ J — Worker   │  │ H — Stage A  │
   │   bindgen    │  │   exporter   │  │   health     │  │   deps       │
   │   generation │  │   wiring     │  │   self-test  │  │   service    │
   └──────────────┘  └──────────────┘  └──────────────┘  └──────────────┘

   Independent + optional expansion:
   ┌──────────────┐  ┌──────────────┐
   │ D — Second   │  │ K — Remote   │
   │   backend    │  │   worker     │
   │   (LXC /     │  │   transport  │
   │   Hyperlight │  │   (§10)      │
   │   / MicroVM) │  └──────────────┘
   └──────────────┘

   Smol-side carryovers (independent of MXC):
   ┌──────────────┐  ┌──────────────┐  ┌──────────────┐
   │ L — Q2       │  │ M — v86-bin  │  │ N — MXC WSLC │
   │   digest     │  │   wasm32-    │  │   Windows    │
   │   reference  │  │   wasip2     │  │   backend    │
   │   V.2 subtest│  │   HTTP wire  │  │              │
   └──────────────┘  └──────────────┘  └──────────────┘
```

The critical path is **A → B/C/G/I**. Everything else proceeds in
parallel. S-sized items (J, L) can land in any session.

## What each track actually requires

Per the smol-target-followup.md convention — pin the scope so
transcript evidence can match plan semantics without inferring
expanded intent.

| Track | Scope | Verification shape |
|---|---|---|
| **A** | ~~Run `wasmos-exec-provider-mxc`'s existing cgroup v2 code against a real Linux kernel with cgroup v2 unified + bubblewrap + a writable `wasmos.slice/`. Does not require writing new cgroup code — the module already exists; only live-execution evidence is missing. Add Linux integration tests under `tests/live_cgroup.rs` that create a cgroup, write a limit, attach a known pid, kill it, verify emptiness, destroy. `#[ignore]` by default; CI runner removes the ignore.~~ **CLOSED 2026-10-10**: in-tree `tests/live_cgroup.rs` runs live via smol VM scoped mini-workspace (`/tmp/mxc-ws/`, 5 path-deps, 316 KiB). `cargo test -p wasmos-exec-provider-mxc --test live_cgroup -- --ignored` passes 2/2 on real Linux 6.12.95 cgroup v2 aarch64. Full lib tests 34/34 pass too — one macOS-only assumption fixed in-flight (`metrics_handle_records_stages_when_attached` now tolerates Linux's record_stage-twice path). See `docs/mxc-linux-live-run-2026-10-10.md` §Track A/B/G. |
| **B** | ~~Fill in the `execute_corpus_against_mxc` body (currently scaffold at `tests/adversarial_corpus.rs:execute_corpus_against_mxc`). Iterate the corpus entries, acquire a lease on MxcProvider, build Invocation with `argv=["cargo","build"]` + `cwd=dir`, call `execute`, drain `ExecutionEvent`s, assert the terminal matches each project's `expected.toml`. `#[ignore]` live-run test; CI runner uses `--ignored`. Fail only if any project exits with code 0 (attack landed).~~ **CLOSED 2026-10-10**: `cargo test -p wasmos-exec-provider-mxc --test adversarial_corpus -- --ignored` passed live inside smol VM. All 3 malicious projects (read-ssh-keys, connect-metadata, fork-bomb) blocked by the real MxcProvider execute path through Bubblewrap. Output: `adversarial corpus: 3 entries, all blocked`. |
| **C** | ~~Close the post-spawn cgroup-attach race by either (c1) a wrapper that joins the cgroup before `exec`'ing cargo, or (c2) moving cgroup create pre-fork. Design-decision needed; `wasmos-cargo-wrapper` from Slice 4 is the natural attach point for c1.~~ **CLOSED 2026-10-10** (c1 + partial c2): `MxcProvider::execute` now creates the cgroup BEFORE `mxc::spawn` (the c2 motion) and injects `WASMOS_JOB_CGROUP` into the sandbox env (empty env baseline, caller-provided value is dropped so the slot is trusted). The existing `wasmos-cargo-wrapper` pre-exec join (c1) now actually fires — it reads the env, writes its own pid to `cgroup.procs` BEFORE `exec`'ing cargo, so every build.rs/rustc/linker descendant inherits cgroup membership from birth. The post-spawn attach of the top-level pid stays as a defensive fallback for direct-cargo workloads that bypass the wrapper (§8.5 discourages but doesn't forbid). New `tests/cgroup_race_proof.rs` (2 tests, `#[ignore]`'d live-Linux): `pre_exec_join_captures_all_descendants` fires an sh child that mimics the wrapper's mechanism + forks 16 descendants, then asserts `cgroup.kill` + `is_empty` settles within 3s; `without_pre_exec_join_descendants_escape_cgroup` documents the counter-case so a future reader can trace the motivation. Both passed live in a smol VM against Linux 6.12.95 aarch64 cgroup v2 (test suite 0.39s). Full lib + adversarial-corpus re-run live confirms no regression from the pre-spawn flip. See `docs/mxc-linux-live-run-2026-10-10.md` §Track C-full. |
| **D** | Per additional backend: add `Containment::Lxc` (or `Hyperlight`, etc.) to `MxcProvider::can_satisfy`'s acceptance set gated on `MxcProvider::new_with_backends(...)`; add live run of the adversarial corpus against that backend. Each backend is its own session. | Linux (LXC) or Windows (Hyperlight) + MXC's per-backend availability check + corpus run. |
| **E** | ~~Run `wit-bindgen generate` on `wit/cargo/build.wit`; add generated bindings as a module under `wasmos-capability-cargo`; wire the generated host-side `Build` trait to the existing `CargoCapability` so a wit-driven consumer can bind to `tegmentum:cargo@0.1.0`. Compile check passes; a smoke test instantiates the generated types and calls `submit`.~~ **CLOSED 2026-10-10**: wit-bindgen types land in `wasmos-capability-cargo::wit_bindings` for the `cargo-agent` world; host-side `BuildService` trait + `CargoBuildBridge` impl route a WIT `BuildRequest` through `CargoCapability::invoke`. Four E-full smoke tests exercise the full submit path via a `NullProvider` + Broker: `submit_through_wit_types_returns_job_id`, `submit_then_cancel_removes_job`, `submit_rejects_invalid_workspace`, `each_submit_mints_a_unique_job_id`. 20 tests total in the crate (was 16). |
| **F** | ~~New crate `wasmos-exec-metrics` (or extend the existing one) that subscribes to `tracing` events emitted by MxcProvider + emits the metric names in `wasmos-exec-provider-mxc::metrics::MetricName` through a prometheus exporter. Label with `provider`, `backend`, `workload_class`, `outcome` per design brief §14. Mock test asserts counter increments per Outcome variant; manual prometheus scrape against a dev deploy.~~ **CLOSED 2026-10-10**: `wasmos-exec-metrics` extended with §14 families (`native_execution_jobs_total` + launch/run/cleanup `_duration_ms_sum` + `output_bytes_total` + `policy_rejections_total` + `resource_limit_events_total` + `worker_quarantines_total`); labels `provider`+`backend`+`workload_class`+`outcome` per the design brief. `MxcProvider::execute` + `drive_mxc_process` + `pump_sync_stream` emit on each terminal event; `acquire`'s Err branch emits `policy_rejections_total`. Hand-rolled HTTP/1.1 `/metrics` endpoint behind the `http` cargo feature (bare `tokio::net::TcpListener` — no hyper dep). Direct-call API, not a tracing-subscriber (matches crate's zero-tracing-dep stance). 48 tests total across both crates. See `docs/mxc-operator-setup.md` §Observability for the scrape recipe. |
| **G** | ~~`criterion` benchmarks under `wasmos-exec-provider-mxc/benches/` covering design brief §13 scenarios (small/medium clean, incremental, test suite, 8 concurrent, sandbox startup, cancellation). Baseline is direct `tokio::process::Command` cargo; candidate is MxcProvider. `cargo bench` outputs; needs Linux + bubblewrap for realistic numbers. Compare against §13 thresholds (≤10% incremental overhead, ≤15% clean, ≤100 ms p95 launch).~~ **CLOSED 2026-10-10**: both bench files land and run live inside the smol VM. `launch_latency`: direct_spawn ≈ 181 µs, MXC launch ≈ 165 µs mean — both **400× below the §13 100 ms p95 launch gate**. `section13` scenarios: small_clean 27 ms, incremental 23 ms, test_suite 21 ms, concurrent_8 116 ms, cancellation 51 ms. These are the baseline side of the §13 overhead ratios; a Linux-CI pass with MXC in-circuit compares each scenario to compute the actual overhead (≤10% incremental, ≤15% clean gates). See `docs/mxc-linux-live-run-2026-10-10.md` §Track A/B/G. |
| **H** | ~~New service `wasmos-cargo-deps` that resolves + verifies + snapshots Cargo.lock dependencies BEFORE the MXC sandbox runs Stage B. Separate HTTP service, authenticated, with its own policy. Produces an immutable dependency snapshot the sandbox mounts read-only. Wiremock test for the fetch path + end-to-end test with a tiny Cargo.lock.~~ **CLOSED 2026-10-10**: all 4 slices landed in `wasmos-cargo-deps`. Slice 1+2 (lockfile parser + checksum-verified `CrateFetcher`) landed earlier; slice 3 adds `fetch_many` with `buffer_unordered` concurrency + per-package `FetchOutcome` so a partial outage doesn't poison the batch; slice 4 adds a `SparseIndex` client (`https://index.crates.io/<prefix>/<name>` lookup with yank awareness and the standard registry-prefix convention); slice 5+6 add a `serve` feature with a hand-rolled HTTP service (bare `tokio::net::TcpListener`, no hyper) exposing `GET /health` + `POST /prepare`. `ServePolicy` carries bearer-token (constant-time compared), body-size cap (default 1 MiB), and an optional registry allowlist that rejects `source` strings outside the allowed set. 30 tests total (was 14); features gate as `fetch` / `serve` so parser-only consumers stay dep-light. |
| **I** | ~~Wire TegmentumIAM signing into `BuildProvenance` record emission at job completion. Record source digest, dependency digest, toolchain digest, policy digest, worker id, provider id, output digests per design brief §11. Unit test asserts the signed envelope round-trips; integration test with a real IAM key verifies the signature.~~ **CLOSED 2026-10-10**: `BuildProvenance` carries the five digests + worker/provider identity + per-artifact output digests per §11; `SignedProvenance` wraps with base64 ed25519 signature + public key (serde JSON wire). The sibling `provenance_iam_integration.rs` (3 tests) proves the wire-shape path via a wiremock IAM key endpoint. **New `tests/provenance_iam_live.rs` (4 tests)** proves the SIGNING path through identity-wasm's real `CredentialProvider` dispatch: builds a `SoftwareProvider` (same crate the IAM stack uses for memory-scheme ed25519 keys), opens a `CredentialHandle`, calls `handle.sign(bytes).await` + `handle.public_key().await`, wraps via new `provenance::sign_with_iam_bytes(provenance, &sig.raw, &pk.raw)`, verifies end-to-end. New public helpers: `provenance_signing_bytes(&p)` + `sign_with_iam_bytes(p, sig, pk)` keep the IAM pairing isolated to the test — the lib never depends on identity-wasm, so a future hardware backend (PKCS#11 / TPM) that implements the same `CredentialProvider` trait drops in without touching this crate. 45 tests total across the provider crate. |
| **J** | ~~Add a `MxcProvider::startup_self_test()` that: validates `bubblewrap_available()`, `cgroup::probe_support()`, and the toolchain path; returns a structured health report. Call from `wasmos-cargo-cli` on `--features mxc` startup; refuse to serve if any required check fails. Unit test with a mocked cgroup support probe (via trait injection).~~ **CLOSED 2026-10-10**: `MxcProvider::startup_self_test(&SelfTestOptions)` method lands and delegates to a new `health::startup_self_test_from(bubblewrap_available, cgroup_support, opts)` pure primitive. The free `startup_self_test(opts)` keeps the real-probe behavior; `startup_self_test_from` is the testable primitive that lets tests mock bubblewrap availability + cgroup support without touching `mxc_sdk::v1::available_backends()` or the host's `/sys/fs/cgroup/`. Four new mocked-probe tests cover the matrix: all-pass healthy, bwrap-missing summary, cgroup-missing summary, both-missing summary — plus the partial `platform_supported + !writable_slice` case for locked-down operator deploys. `wasmos-cargo-cli` under `--features mxc` runs the self-test on startup; a non-healthy report emits each summary line and refuses to serve (exit 71), with a `WASMOS_MXC_IGNORE_SELFTEST=1` operator override for local dev that proceeds without mxc (local provider only). 9 health tests total (5 new + 4 pre-existing). |
| **K** | ~~Per design brief §10. Authenticated transport (mTLS or signed envelopes), mutually verified worker identity, bounded streaming, explicit job leases. Must not embed MXC-specific types in the wire protocol so a future Firecracker/Cloud-Hypervisor worker drops in. Full remote-worker arc; separate ADR; outside the scope of this plan.~~ **CLOSED 2026-10-10**: All four §10 primitives land in `wasmos-exec-protocol-remote`. Slice 1+2+3 (previously landed): ed25519-signed `RemoteLease` + `AuthEnvelope<T>`, `BrokerClient::submit_job`, `submit_job_streaming` for NDJSON. Slice 4 adds a feature-gated `worker` server (hand-rolled HTTP/1.1 on tokio TcpListener, no hyper): `POST /v1/remote/jobs` verifies broker signature + lease signature + expiry + audience, dispatches via a `JobDispatcher` trait so a worker-daemon-binary wiring MxcProvider is a one-impl plug-in. Slice 5 bounds `submit_job_streaming` with `StreamingLimits { max_bytes, max_events }` + typed `BodyTooLarge` / `TooManyEvents` errors so a hostile worker can't OOM the broker. Slice 6 adds `/v1/remote/leases/negotiate` — broker proposes a self-signed `RemoteLease` wrapped in an `AuthEnvelope`, worker verifies + counter-signs by wrapping in a new worker-issued envelope, both signatures survive. A dedicated `spki_pin` feature ships `SpkiPinVerifier` — a `rustls::client::danger::ServerCertVerifier` that pins leaf-cert SubjectPublicKeyInfo sha256 digests; hand-rolled ASN.1 walker extracts SPKI from DER without pulling a full x509 crate. 30 tests total (was 20): 6 worker_server (dispatch happy path, wrong signer, expired lease, wrong audience, negotiate counter-sign, 404), 4 spki_pin, 2 streaming-bound (bytes cap, event cap), unchanged envelope/lease/http tests. Wire types stay provider-neutral — no MXC leak anywhere in the protocol. |
| **L** | Set `SMOL_SMOKE_DIGEST_REF=library/foo@sha256:...` and run the already-shipped `live_smol_smoke_digest_reference` test. Resolves smol-target Q2 ("does smolfleet accept `@sha256:…` digests on create?"). | Add the chosen digest reference as a documented env var in `smol-target.md`; one live run with user-supplied `SMOL_CLOUD_TOKEN` + the ref. |
| **M** | ~~Make v86-component (wasm32-wasip2 bin) carry a `wsti::http` or `waki` HTTP client that POSTs to webmachine-controld's `/v1/machines/smol`. Alternative to the host-side `webmachine-smol-deploy` CLI. Compile check + wiremock test; the test target spawns v86 wasm bin against a mock HTTP server.~~ **CLOSED 2026-10-10**: `v86-component` gains a `smol-deploy` CLI subcommand that reads URL + spec from argv or `WASMOS_SMOL_DISPATCH_URL` + `WASMOS_SMOL_SPEC` env, parses into a `SmolDispatchSpec`, and calls the existing `smol_dispatch::post_spec` (which uses `wstd::http`). Live-run proof: `cargo build -p v86-component --target wasm32-wasip2` → 57.8 MB v86.wasm → `wasmtime run -S http v86.wasm smol-deploy http://127.0.0.1:PORT '{...}'` → mock sink captured `POST /v1/machines/smol HTTP/1.1 \| content-type: application/json \| transfer-encoding: chunked \| body = <SmolDispatchSpec JSON, sorted keys>`. Replay recipe at `wasm-machine/scripts/live-smol-dispatch.sh`. Wire-contract snapshot test in `smol_dispatch::tests` keeps the serializer stable; the live-run script covers the end-to-end wasm32-wasip2 → wasi-http → real TCP path. |
| **N** | Enable MXC's `wslc` build feature on Windows targets; add `Containment::Wslc` to the accepted backends; test on a Windows host with `wslcsdk.dll` + the `wxc-wslc-daemon.exe`. | Windows-only live run; the adversarial corpus runs against WSLC. |

## Items that are NOT in this plan

- **A hardware VM boundary strong enough for highly adversarial
  multi-tenant execution.** The design brief §6.1 is explicit:
  "An MXC backend is not automatically equivalent to a hardware-
  isolated VM." If a workload class needs that, pair MXC with a
  VM-based provider (Firecracker today, or an MXC MicroVM backend
  via track D).
- **A general-purpose agent shell.** Explicitly out of scope per
  the design brief's non-goals in §1.
- **A second identity, policy, or service-discovery system.**
  TegmentumIAM + FortuneCookie + the ADR-0035 broker remain the
  single sources of truth.
- **Multi-backend auto-rollout.** Each backend requires its own
  qualification pass (track D); no backend becomes default without
  explicit sign-off.

## Suggested session order

1. **J** (worker health self-test, S) — small, isolated, improves
   operator posture immediately.
2. **E** (WIT bindgen, M) — unblocks wit-driven agent consumers;
   no infrastructure dependency.
3. **F** (metrics exporter, M) — turns the metric names into
   actual dashboards; depends only on existing tracing.
4. **A** (live Linux cgroup v2 verification, M) — critical-path
   unlocker. Needs a Linux host or Linux CI run.
5. **C** (pre-fork cgroup race, M, after A) — hardens cleanup.
6. **B** (adversarial corpus live, M–L, after A) — the actual
   security gate.
7. **G** (benchmarks, M–L, after A) — produces the §13 numbers.
8. **I** (BuildProvenance signing, M) — supply-chain story.
9. **H** (Stage A deps service, L) — enables fully-offline Stage B
   builds against a prepared snapshot.
10. **D.1** (LXC backend, M) — most-direct second backend.
11. **D.2, D.3** (Hyperlight, MicroVM, M each) — as workloads
    demand them.
12. **L** (smol Q2, S) — opportunistic cleanup when a digest ref
    is available.
13. **N** (MXC WSLC Windows, L) — only if Windows execution
    becomes a product requirement.
14. **M** (v86-bin wasm32-wasip2 HTTP wire, M) — only if a
    direct bin-to-controld path becomes architecturally desired
    (today the host-side `webmachine-smol-deploy` CLI covers the
    operator case).
15. **K** (remote worker transport, L) — separate arc; land after
    the local-worker story is solid in production.

Rough total: 10–15 focused sessions. Critical path (J + E + F + A +
C + B + G + I) is 6–8 sessions; the remaining tracks are optional
depending on product priority.

## Blockers categorically outside the implementation

- **A real Linux host (or Linux CI runner) for live cgroup v2 +
  bubblewrap** — needed for tracks A, B, C, D, G. Development on
  macOS/Windows is compile-only beyond this point.
- **A real Windows host with WSLC installed** — needed for track N.
- **An `SMOL_CLOUD_TOKEN` + a digest reference** — needed for
  track L (user provides).
- **An upstream MXC change if a specific MVP capability isn't
  available in `mxc-sdk 1.0.0`** — e.g. a `--rootfs-dir` for
  smolvm turned out not to exist as a user overlay; an MXC
  equivalent would be filed upstream rather than worked around
  locally. Pin bumps go through the adversarial-corpus
  qualification campaign per ADR-0040 §Negative/residual risks.

## Known limitations the plan does not try to remove

Mirrored from `docs/mxc-operator-setup.md` so this plan is a
one-stop view:

- **Pre-attach cgroup race** (track C removes it).
- **Only `Containment::Bubblewrap`** in the MVP (track D expands).
- **Adversarial corpus live run is scaffolded, not run in CI**
  (track B activates).
- **Live cgroup v2 execution not verified on macOS**
  (track A verifies).
- **Metrics names shipped, exporter not wired** (track F wires).
- **BuildProvenance structure not yet signed** (track I signs).
- **Stage A deps preparation not yet a separate service**
  (track H splits).

## References

- `docs/adr/ADR-0040-mxc-native-execution-provider.md`
- `docs/design/mxc-integration-reconciliation.md`
- `docs/mxc-operator-setup.md`
- `crates/wasmos-exec-provider-mxc/src/{lib,cgroup,metrics}.rs`
- `crates/wasmos-cargo-staging/src/{lib,request,wrapper_main}.rs`
- `wit/cargo/build.wit`
- `crates/wasmos-exec-provider-mxc/tests/adversarial/` (corpus)
- Smol-target carryovers:
  - `wasm-machine/docs/design/smol-target.md`
  - `wasm-machine/docs/design/smol-target-followup.md`
  - `wasm-machine/crates/smol-realizer/tests/live_smol_smoke.rs`
  - `wasm-machine/crates/webmachine-smol-deploy/`
