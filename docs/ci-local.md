# Running CI locally with `act`

While `tegmentum/wasmos` is a private repo the org's GitHub-hosted
Actions minutes are the constraint, so every job in `.github/
workflows/*.yml` is gated on

```yaml
if: ${{ github.event.repository.private != true }}
```

On the remote runner during a private-repo push, that flag is `true`
and the job skips before a runner is provisioned — zero minutes
burned. When the repo is flipped to public, the flag becomes `false`
and every job runs normally with the public-repo free allowance.

Locally that gate would also skip every job unless we spoof the
event payload. The `make ci*` targets do exactly that, and this file
explains the mechanics.

## Prerequisites

- Docker (Docker Desktop, colima, OrbStack — anything that provides
  a Docker CLI + daemon).
- [`nektos/act`](https://github.com/nektos/act) on `PATH`. On macOS:
  `brew install act`.
- On Apple Silicon: the pinned runner image is x86_64 and runs under
  Rosetta / QEMU inside the container. First run pulls ~1.5 GB.

## Running the whole ci workflow

```sh
make ci
# or, equivalently:
just ci
```

Both expand to the same command:

```sh
act push \
  --eventpath .github/act-event.json \
  --workflows .github/workflows/ci.yml
```

The `justfile` mirror was added so `just ci*` and `make ci*` are
interchangeable — pick whichever recipe surface the rest of your
session is using. `justfile` is kept in lockstep with the `ci*`
targets in `Makefile`; if either drifts the pair is a bug.

with the defaults in `.actrc` — pinned image, forced amd64
architecture, `--reuse` for warm containers across runs.

The event fixture (`.github/act-event.json`) is a minimal `push`
payload that stamps `event.repository.private = false`, which is
what the workflow's `if:` clauses check. Without this file, every
job would be skipped locally too.

## Running a single job

```sh
make ci-fmt              # fmt + clippy
make ci-check            # cargo check (default + no-default-features)
make ci-test             # cargo test
make ci-build-guests     # the matrix job — one shard per crate
make ci-prefix-scan      # scripts/check-prefixes.mjs (runs directly, no runner)
make ci-triangle         # e2e-triangle (needs sibling-repo creds)
```

`make ci-list` prints the full act plan without executing it.

## Running the component-verification workflow

`.github/workflows/component-verification.yml` is the ADR-0037
formal-verification workflow — manifest validation + replay (PR
tier), TLC small-tier (standard), and medium/stress TLC + fuzz
(nightly). Same private-repo gate as `ci.yml`, so while the repo
is private the only path that runs it is local act.

```sh
make verify              # PR tier + standard-tier TLC under a push event
make verify-list         # list the four jobs act would run
make verify-pr           # just the always-on PR tier
make verify-standard     # just the small-tier TLC run
make verify-nightly-fuzz # the nightly fuzz job via a synthetic schedule event
make verify-nightly-tlc  # the medium + stress TLC run via a synthetic schedule event
```

The nightly jobs gate on `github.event_name == 'schedule'`, which
is why their make targets pass `schedule` to act instead of `push`.

## Iterating fast

`--reuse` in `.actrc` keeps the container between runs, so a second
`make ci-test` skips setup and re-uses the cached rustup toolchain.
When something goes wrong and you want a truly clean slate:

```sh
make ci-clean
```

which drops all `act-*` containers and the `catthehacker/ubuntu`
image, forcing a fresh pull.

## When the repo flips to public

The gate stays. Remote pushes see `.private == false` and run every
job normally — no workflow edits needed. `.github/act-event.json`
also stays; it's the local-execution fixture and remains valid.

## Troubleshooting

- **`act` says "0 jobs to run"** — you invoked `act` directly
  without `--eventpath .github/act-event.json`, so the gate evaluated
  to `true` and everything skipped. Use the `make` targets or pass
  the flag yourself.
- **Docker image pull fails** — `.actrc` pins
  `catthehacker/ubuntu:act-24.04`; try `docker pull` on it manually
  to see the real error.
- **cargo builds run agonisingly slowly** — Apple Silicon under
  Rosetta is a factor of ~2 slower than native. For a purely quick
  correctness check you can run the underlying commands (`cargo
  test --workspace`) on the host directly and only reach for `act`
  when you need environment parity.
- **Sibling repos (wasmos-host-js, wasmbrowsers, wasmworkers)** —
  `make ci-triangle` clones them at run time; you'll need
  credentials for the private ones (either the `gh` CLI logged in,
  or a PAT wired through `--secret`).
