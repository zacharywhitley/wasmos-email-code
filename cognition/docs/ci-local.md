# Running CI locally with nektos/act

Everything under `.github/workflows/` can run on your laptop through
[nektos/act](https://github.com/nektos/act) — no push, no fork, no
GitHub-hosted runner minutes.  This doc names the wiring + walks the
first-run.

## One-time setup

```bash
brew install act        # macOS
# apt / winget instructions at https://nektosact.com/installation/
```

You also need a running Docker daemon.  Docker Desktop, Colima
(`colima start`), OrbStack — anything that `docker ps` talks to
works.

## Repo defaults

`.actrc` at the repo root pins act's defaults for this workspace:

- Container image → `catthehacker/ubuntu:act-latest`.  Tracks the
  GitHub-hosted `ubuntu-latest` closely enough that a job which passes
  under GitHub also passes under act, modulo the platform-specific
  SKIP paths our tests already guard.  The default `node:16-buster-slim`
  micro image doesn't ship enough tooling (git-lfs, python, cmake) to
  run ci.yml's step 1.
- Container architecture → `linux/amd64`.  Apple Silicon's native arm64
  daemon otherwise refuses the amd64-only `ubuntu-latest` images.
- `--reuse` — act keeps the container across invocations for fast
  edit/run loops.  Use `scripts/ci-local.sh clean` when you want a
  fresh boot.

## Running

Thin wrapper at `scripts/ci-local.sh` covers the common commands:

```bash
scripts/ci-local.sh list              # list every job act sees
scripts/ci-local.sh dry               # print the plan without running
scripts/ci-local.sh test              # run the cargo-test job
scripts/ci-local.sh wit-check         # run the WIT byte-identity job
scripts/ci-local.sh clean             # remove reused containers
scripts/ci-local.sh <act args>        # forwards to act
```

Under the hood, each named job maps to `act -j <job>` — see the
wrapper's `case` block for the full list.

## Visibility gate

Every workflow starts with a `visibility-gate` job:

```yaml
visibility-gate:
  name: gate — public repo or local act
  runs-on: ubuntu-latest
  if: ${{ github.event.repository.private != true }}
  steps:
    - run: echo "gate open"
```

Every downstream job declares `needs: visibility-gate`.  Semantics:

- **Private repo, GitHub push** — `event.repository.private == true`
  → gate skips → dependents skip.  The workflow stays dormant while
  the repo is private, so no PR is silently red waiting on CI infra
  we haven't decided to run yet.
- **Public repo, GitHub push** — `event.repository.private == false`
  → gate runs → dependents run.  Flipping the repo to public
  activates CI without any workflow-file edit.
- **Local act** — act's default event payload doesn't populate
  `event.repository.private`, so the field is `null` → `null != true`
  → gate runs → dependents run.  Local dev never gets gated.

## Gotchas

- **Docker resources**: `ubuntu-latest`-like images want ~5-10 GB
  disk.  Prune old images periodically with `docker system prune`.
- **Some jobs SKIP under act** just as they do under GitHub — the
  model-dependent e2es and the fetch-fixtures paths look for
  workspace-only env vars and print SKIP.  That's a passing job in
  both places.
- **wasi-sdk install**: the `install-wasi-sdk` composite action runs
  the same way under act as under GitHub.  First act run downloads it;
  subsequent runs reuse the container's cached copy.
- **Secrets** aren't populated under act.  Any `${{ secrets.* }}`
  reference resolves to empty; jobs that need real secrets have to
  guard on empty and SKIP or fail-fast.

## Related

- `cognition-models` (sibling repo) uses the same gate + `.actrc`
  pattern; see `~/git/cognition-models/docs/ci-local.md`.
- Workflow files: `.github/workflows/ci.yml`,
  `.github/workflows/bench-mobilenetv2.yml`.
- `scripts/ci-local.sh` — the wrapper.
