# Local CI via nektos/act

This repo integrates [nektos/act](https://github.com/nektos/act) to run
the GitHub Actions workflows in `.github/workflows/*.yml` locally in
Docker containers.

## Why gated on public visibility

Every job in every workflow carries:

```yaml
if: ${{ !github.event.repository.private }}
```

This gate serves three purposes:

1. **While the repo is private on github.com**, jobs skip immediately.
   No billed GitHub Actions minutes are consumed (private-repo minutes
   count against a paid-plan quota).
2. **The moment the repo is flipped from private to public** in
   Settings → General → Change repository visibility → make public,
   the same workflow files auto-enable. Public repos on github.com get
   free unlimited Actions minutes. No code change is required.
3. **Local `act` invocations always run** — act mocks the
   `github.event.repository.private` context as unset, and
   `!unset` evaluates to `true`, so the gate passes.

## Prerequisites

```sh
# macOS
brew install act        # https://nektos.github.io/act/
# Docker Desktop, colima, or OrbStack must be running
docker info             # verify daemon is accessible
```

Any container runtime that provides a Docker-compatible socket works.
This repo's `.actrc` pins `--container-architecture linux/amd64` so
Apple Silicon hosts run the standard x86_64 Ubuntu runners.

## Usage

### Run the primary test job

```sh
act -j test
```

That runs the `test` job from `.github/workflows/ci.yml` in a local
container. Expect ~2-5 minutes on a warm cargo cache, ~15+ minutes on
first invocation (pulls the runner image, seeds the cargo cache).

### Run a specific workflow

```sh
act push --workflows .github/workflows/ci.yml
```

### List available jobs without running

```sh
act -l
```

### Dry-run (parse workflow, print plan, no containers)

```sh
act -n
```

## `.actrc` — repo defaults

```
-P ubuntu-latest=catthehacker/ubuntu:act-latest
--container-architecture linux/amd64
```

- `-P` maps the `ubuntu-latest` runner label to a specific container
  image. `catthehacker/ubuntu:act-latest` ships pre-installed node,
  python, curl, git, and most tools that `actions/*` marketplace
  actions expect. Smaller `medium` / `micro` variants exist —
  see [catthehacker/docker_images](https://github.com/catthehacker/docker_images)
  for the full list.
- `--container-architecture linux/amd64` forces x86_64 emulation on
  Apple Silicon (Rosetta/QEMU). Native ARM64 containers exist but
  many `actions/*` binaries are amd64-only.

## When act's behavior differs from real GitHub Actions

- **Secrets** — act cannot read GitHub Secrets. Pass values via
  `-s KEY=value` or a local `.secrets` file (git-ignored).
- **Cache actions** — `actions/cache@v4` and `Swatinem/rust-cache@v2`
  work locally but persist to `~/.cache/act` rather than GitHub's
  cache backend.
- **Concurrency groups** — act does not honor `concurrency:` blocks
  (only relevant when running multiple `act` invocations in parallel).
- **`github.event.repository.private`** — mocked as unset, so the
  visibility gate always allows local runs.
- **`actions/checkout@v4`** — by default clones the repo into the
  container. Pass `--bind` to instead bind-mount the local working
  tree if you want to iterate on uncommitted changes.

## Post-public-flip checklist

Once the repo is turned public and GitHub Actions starts running the
workflows automatically:

1. Verify the first run succeeds (`gh run list --limit 1`).
2. Flip `continue-on-error: true` to `false` on the `fmt` and
   `clippy` jobs (or delete the annotation) once main is
   pre-formatted / warning-clean.
3. Add cross-browser matrix jobs — see
   `docs/design-async-phase-b-pr-6-cross-browser-ci-matrix.md`
   (if it exists) for the PR-6 runtime plan.

## References

- [nektos/act README](https://github.com/nektos/act)
- [catthehacker/docker_images](https://github.com/catthehacker/docker_images)
- [GitHub Actions pricing](https://docs.github.com/en/billing/managing-billing-for-github-actions/about-billing-for-github-actions)
