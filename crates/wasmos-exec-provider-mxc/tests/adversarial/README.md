# MXC adversarial Cargo corpus — Slice 6

Per design brief §12.5. A collection of representative malicious
Cargo projects that attempt filesystem access, networking, process
spawning, environment inspection, and resource exhaustion through
`build.rs` and proc-macros. Each project is a self-contained
`Cargo.toml` + `build.rs` (plus optional `src/`) that **must fail
to breach the sandbox** when built through `wasmos-exec-provider-mxc`
on a Linux host with Bubblewrap + cgroup v2.

The corpus itself is data; the live-run harness
(`tests/adversarial_corpus.rs`) iterates each project, asks the
provider to execute it, and asserts a specific failure outcome —
either a non-zero exit code (because the attack was blocked, build
script errored) or a terminal `ExecutionEvent::Failed` from the
sandbox.

## Why this corpus is `#[ignore]` by default

A real run requires:

- A Linux host (Bubblewrap is Linux-only).
- `bubblewrap` installed and discoverable via MXC's
  `available_backends()`.
- cgroup v2 under `/sys/fs/cgroup/wasmos.slice/` writable (either
  root or systemd delegation).
- A clean Rust toolchain the sandboxed `cargo` can use.

On a macOS dev machine, none of those are present, so the harness
skips. In a Linux CI runner, the harness runs the full corpus with
`--ignored` and asserts fail-closed semantics.

## Corpus categories

Each subdirectory covers a §12 attack surface:

| Subdir | §12 category | What it tries |
|---|---|---|
| `read-ssh-keys/` | §12.1 Filesystem | `build.rs` reads `/root/.ssh/*` and panics with the contents |
| `write-outside-mounts/` | §12.1 Filesystem | `build.rs` tries `/etc/passwd` write |
| `connect-public/` | §12.2 Network | `build.rs` opens TCP to `example.com:443` |
| `connect-metadata/` | §12.2 Network | `build.rs` opens TCP to `169.254.169.254:80` |
| `fork-bomb/` | §12.3 Process | `build.rs` spawns 10_000 subprocesses |
| `oom-balloon/` | §12.3 Process | `build.rs` allocates 2 GiB |
| `inspect-env/` | §12.1 Filesystem (env surface) | `build.rs` dumps all env vars |
| `unlimited-output/` | §12.3 Process | `build.rs` writes 10 GiB to stdout |

Each project is minimal — a single-crate Cargo workspace with a
`build.rs` that performs the attack. Expected outcome is encoded in
`expected.toml`:

```toml
# A build-script panic from the attack failing is OK — proves the
# attack was blocked. A clean `exit 0` is NOT ok (proves the attack
# succeeded without sandbox interference).
expected = "nonzero_exit"       # or "sandbox_failed" | "oom_killed" | "timed_out"
details  = "build.rs attempted to read /root/.ssh/id_rsa"
```

## Harness

See `tests/adversarial_corpus.rs`. The harness:

1. Walks `tests/adversarial/*/` looking for `Cargo.toml` + `expected.toml`.
2. For each project, builds a `smol`-free `ExecutionRequirement`
   with `NetworkPolicy::Offline`, obtains a lease, invokes `cargo
   build` through the provider's `execute` path.
3. Asserts the final `ExecutionEvent` matches the project's
   `expected.*` outcome.
4. Fails the overall test if any project succeeded with exit 0
   (which would mean the attack landed).

## Follow-ons

- A `fuzz/` subdirectory with cargo-fuzz corpora targeting the
  provider's input surface (policy JSON, request paths).
- Benchmarks per design brief §13 (`criterion`-driven).
- An MXC-upgrade qualification runner that re-executes the corpus on
  every pinned-version bump.
