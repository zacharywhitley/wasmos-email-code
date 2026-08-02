---
milestone: M8-publish-checklist
date: 2026-07-30
topic: host
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M7-npm-package
followup_milestones:
  - M9-github-packages
summary: |
  Publish infrastructure — CI regression gate, tag-triggered publish
  workflow, CHANGELOG, and the maintained release checklist that make
  every future release a `git tag && git push`. Originally targeted
  npmjs.com; M9 pivoted the publish target to GitHub Packages so the
  first release does not block on external name-reservation. Delta from
  M7 is workflow YAML and docs only.
---
# Milestone 8 — publish infrastructure

> **M9 update (2026-07-30)**: Publish target changed from npmjs.com to
> **GitHub Packages** (`npm.pkg.github.com`). The M8 workflow and
> checklist assumed an npmjs.com account with the `@tegmentum` scope
> reserved — that reservation never happened, and M8 was blocking on it.
> M9 rewrites the workflow to publish to GitHub Packages, which needs
> no external approvals: the GitHub repo already owns the `@tegmentum`
> scope on GitHub's registry, and `GITHUB_TOKEN` is auto-provisioned.
> This document is the maintained checklist; the M9 landing record is
> `docs/milestone-9-github-packages.md`.

Status: **shipped** (publish-ready workflows, not yet published). The
combined M8+M9 stack delivers the last hop of the M7 npm-package track:
a CI regression gate, a tag-triggered publish workflow targeting
GitHub Packages, a CHANGELOG, and this checklist. Once the maintainer
performs the one-time user actions below, every release is a single
`git tag && git push` operation.

The delta from M7 is workflow YAML and docs — no wrapper changes,
no wasm changes, no patch additions. The shipped artifact is
byte-identical to what M7 landed.

---

## Contents

1. Open questions (user input needed)
2. Pre-first-publish user actions
3. Per-release checklist
4. Semver policy
5. What CI does (and doesn't)
6. What the publish workflow does (and doesn't)
7. Failure modes and rollback
8. Migrating from GitHub Packages to npmjs.com
9. File inventory

---

## 1. Open questions (user input needed)

### 1a. npm package name

Package currently declares `@tegmentum/zenoh-wasm`. On GitHub
Packages the scope MUST match the GitHub org/user that owns the
repository, so if the repo moves (e.g. to `eclipse-zenoh/zenoh-wasm`)
the scope has to move with it — GitHub rejects publishes to a scope
that doesn't own the source repo.

If a different name is preferred, update BOTH:

-   `crates/zenoh-wasm-npm-package/package.json` — the `name` field
    plus the `homepage`, `repository.url`, `bugs.url` (they hard-code
    `tegmentum/zenoh-wasm`).
-   `crates/zenoh-wasm-npm-package/CHANGELOG.md` — the reference links
    at the bottom.
-   `.github/workflows/publish.yml` — the `environment.url`, the
    `scope` under `setup-node`, and the summary step all interpolate
    `@tegmentum` / `tegmentum/zenoh-wasm`.
-   `crates/zenoh-wasm-npm-package/README.md` — the `.npmrc` snippet
    hard-codes `@tegmentum:registry=...`.

Reasonable alternatives (on the npmjs.com migration path — GitHub
Packages is locked to the repo owner's scope):

-   `@eclipse-zenoh/wasm` — requires blessing from the eclipse-zenoh
    GitHub org (both for the GitHub Packages scope and, later, for
    the npmjs.com scope).
-   `@eclipse-zenoh/wasm-client` — as above; the `-client` suffix
    matches `zenoh-python` and `zenoh-c` naming conventions.
-   `zenoh-wasm` (unscoped) — **not available on GitHub Packages**;
    GitHub Packages requires all npm packages to be scoped. Only an
    option on npmjs.com migration.
-   `@tegmentum/zenoh-wasm` — current pick. Matches the repo owner
    on GitHub, so GitHub Packages accepts it as-is. Rebrandable via
    `npm deprecate` + republish under a new name.

### 1b. GitHub org / repository

The `repository.url`, `homepage`, `bugs.url`, and CHANGELOG links all
point at `https://github.com/tegmentum/zenoh-wasm`. If the canonical
home is different (e.g. a personal fork, an org repo), update those
places before the first tag AND update the package `name` scope to
match (see §1a).

### 1c. Publish environment approval

The publish workflow uses a GitHub Actions environment called
`publish`. Two policies for the required-reviewer setting:

-   **Solo maintainer**: no required reviewers. Approval is implicit
    (the maintainer pushed the tag). Publishes on tag without a
    manual approve step. Faster.
-   **Solo maintainer, extra guardrail**: mark self as required
    reviewer. Publishes wait for the maintainer to click "Approve
    and deploy" in the Actions UI. Prevents a fat-finger
    `git push --tags` from shipping a bad version. Slower but safer.

Pick per personal preference. The workflow file supports either — the
choice is made in the GitHub settings, not in YAML.

---

## 2. Pre-first-publish user actions (GitHub Packages)

One-time setup before the first `v0.1.0-alpha.1` tag lands. GitHub
Packages needs FAR less setup than npmjs.com — no external account,
no name reservation, no token generation.

### 2a. Verify scope ownership

GitHub Packages requires the npm scope to match the repository
owner. This package uses `@tegmentum/zenoh-wasm` and lives at
`https://github.com/tegmentum/zenoh-wasm` — the scope matches, so no
action is needed. Verify with:

```sh
gh api /users/tegmentum        # confirm the account/org exists
gh api /repos/tegmentum/zenoh-wasm   # confirm the repo exists
```

If the scope and repo owner ever diverge (e.g. repo moves to an
`eclipse-zenoh` org), rename the package scope FIRST — see §1a — or
GitHub Packages will 401 the publish.

### 2b. GitHub Actions token

**Nothing to do.** GitHub Actions auto-provisions `GITHUB_TOKEN` for
every workflow run with the permissions declared in the workflow YAML
(`packages: write` is set on the publish job). No secret to create,
no expiration to track, no rotation policy.

If you ever need to publish from outside CI (e.g. a local one-off),
create a
[personal access token](https://github.com/settings/tokens/new) with
the `write:packages` scope and add it to `~/.npmrc`:

```
//npm.pkg.github.com/:_authToken=YOUR_PAT_HERE
```

### 2c. Create the `publish` GitHub Actions environment

1. https://github.com/tegmentum/zenoh-wasm/settings/environments →
   "New environment".
2. Name: **`publish`** (matches `environment: publish` in the
   workflow).
3. (Optional) Required reviewers: add the maintainer. See §1c.
4. (Optional) Deployment branches: restrict to tags matching
   `v*.*.*` and `v*.*.*-*`.

### 2d. (Recommended) Branch protection on `main`

1. https://github.com/tegmentum/zenoh-wasm/settings/branches → "Add
   rule".
2. Branch pattern: `main`.
3. Require status checks — pick the CI jobs (`package`, `e2e-node`).
4. Require pull request reviews (optional for solo maintainers).

That is the full setup. No `NPM_TOKEN` secret, no npmjs.com org, no
per-scope token restrictions. Everything else (Rust toolchain
install, Firefox install, geckodriver install, cargo cache warm-up,
tag-to-version verification, npm publish credential handling) is
handled by the workflow.

---

## 3. Per-release checklist

Runs the same way for every version. Estimated time: 5 minutes of
maintainer wall-clock + 15 minutes of CI wall-clock.

### 3a. Ensure `main` is green

The `e2e-node` and `package` jobs on the last main commit must have
passed. Check https://github.com/tegmentum/zenoh-wasm/actions and
confirm.

If a wasm-side change landed, also verify `runtime/wasm/` was
regenerated in that PR:

```sh
cd crates/zenoh-wasm-npm-package
bash scripts/regen-runtime.sh
git status runtime/
# expect: nothing to commit, working tree clean
```

If runtime/ shows a diff, the last PR forgot to regen — either bump
the runtime here (and open a follow-up PR before tagging) or block
the release.

### 3b. Bump the version

In `crates/zenoh-wasm-npm-package/package.json`:

```json
{
    "version": "0.1.0-alpha.2"
}
```

Use `npm version <segment> --no-git-tag-version` (inside the package
dir) to bump mechanically:

-   `npm version prerelease --preid=alpha --no-git-tag-version`
-   `npm version patch --no-git-tag-version`
-   `npm version minor --no-git-tag-version`

The `--no-git-tag-version` flag matters — we tag from the workspace
root, not the package dir, so we don't want npm doing it for us.

### 3c. Update `CHANGELOG.md`

Move entries from `## [Unreleased]` into a new `## [<version>] —
<YYYY-MM-DD>` section. Add a new empty `## [Unreleased]`. Add the
version to the compare-links at the bottom of the file.

### 3d. Local dry-run

```sh
cd crates/zenoh-wasm-npm-package
npm install
npm run build
npm pack --dry-run
```

Verify the tarball listing includes `dist/`, `runtime/`,
`CHANGELOG.md`, `README.md`, `LICENSE`, and DOES NOT include
`src/`, `tests/`, `scripts/`, `tsconfig.json`, `node_modules/`.

Optionally run the full e2e locally:

```sh
cd ../..
bash scripts/m7-npm-package-e2e.sh
```

Expect: `session roundtrip OK (node + browser)`.

### 3e. Commit + push the version bump

```sh
git add crates/zenoh-wasm-npm-package/package.json \
        crates/zenoh-wasm-npm-package/CHANGELOG.md
git commit -m "chore(release): npm v0.1.0-alpha.2"
git push origin main
```

Wait for the CI `package` and `e2e-node` jobs to go green on this
commit. (The `e2e-browser` job runs too and is a good extra signal;
it's not strictly required for publish since the publish workflow
runs its own e2e gate.)

### 3f. Tag + push

```sh
git tag v0.1.0-alpha.2
git push origin v0.1.0-alpha.2
```

This fires the `Publish` workflow (see
`.github/workflows/publish.yml`).

### 3g. Watch the workflow

https://github.com/tegmentum/zenoh-wasm/actions/workflows/publish.yml

The workflow runs three jobs sequentially:

1. **verify** — asserts tag `v0.1.0-alpha.2` matches package.json
   `"0.1.0-alpha.2"`. Fails fast if they diverge.
2. **e2e** — runs `scripts/m7-npm-package-e2e.sh` with Firefox.
3. **publish** — gated on the `publish` environment. If the
   environment requires reviewers, approve here. Then
   `npm publish --registry https://npm.pkg.github.com` runs against
   GitHub Packages using the auto-provisioned `GITHUB_TOKEN`.

### 3h. Verify on GitHub Packages

1. Visit https://github.com/tegmentum/zenoh-wasm/pkgs/npm/zenoh-wasm.
2. Confirm the new version appears in the "Recent versions" panel.
3. Install in a clean directory:

    ```sh
    mkdir /tmp/zenoh-wasm-verify && cd /tmp/zenoh-wasm-verify
    npm init -y
    printf '@tegmentum:registry=https://npm.pkg.github.com\n' > .npmrc
    # Anonymous read on public GitHub Packages still expects an auth
    # header — set a PAT with `read:packages` in ~/.npmrc, or use the
    # default `gh auth token` in CI.
    npm install @tegmentum/zenoh-wasm@0.1.0-alpha.2
    node -e "import('@tegmentum/zenoh-wasm').then(m => console.log(Object.keys(m)))"
    ```

    Expect: `[ 'Session', 'ZenohSessionError', 'loadRaw',
    'payloadAsJSON', 'payloadAsString', 'webSocketBinding',
    'wsPackageBinding' ]` (or similar — the exact list is what the
    package's public API exports).

### 3i. GitHub release notes (optional)

`gh release create v0.1.0-alpha.2 --notes-file <extracted-changelog>`
or fill in via the GitHub UI. Not required for the package to be
consumable — nice-to-have for discoverability.

---

## 4. Semver policy

Pre-`1.0.0` and post-`1.0.0` behave differently. State the policy
explicitly so consumers know what to expect.

### 4a. Alpha (`0.x.y-alpha.N`)

-   API can change without notice between alpha builds.
-   Each alpha is a **snapshot**, not a supported version.
-   Bump: patch-then-prerelease. `0.1.0-alpha.1` → `0.1.0-alpha.2`
    for any change; `0.1.0-alpha.N` → `0.2.0-alpha.1` when the wasm
    baseline moves substantially (new patches, new WIT surface).
-   Deprecate previous alphas as new ones ship (`npm deprecate
    @tegmentum/zenoh-wasm@0.1.0-alpha.1 "superseded by
    0.1.0-alpha.2"` — the `--registry` flag is needed when the
    package lives on GitHub Packages:
    `npm deprecate ... --registry https://npm.pkg.github.com`).

### 4b. Beta (`0.x.y-beta.N`)

-   API is **frozen** for the duration of the beta series (all
    `-beta.N` in one `0.x.y` share the same public API shape).
-   Bug fixes only bump `N`. Feature additions bump to
    `0.(x+1).0-beta.1`.
-   Breaking API changes exit the beta series entirely — bump to
    `0.(x+1).0-alpha.1` and restart the alpha → beta flow.

### 4c. Stable (`x.y.z`)

-   Full [semver](https://semver.org/): major = breaking, minor =
    additive, patch = bugfix. No exceptions.
-   Pre-1.0 minor bumps ARE breaking. Consumers pin exact or use
    `~0.1` (patch-only) if they want any stability.
-   Post-1.0 minor bumps are additive-only. Consumers can safely
    use `^1.0` (major-locked).

### 4d. When to promote

-   **Alpha → beta**: when a real consumer signs on to test and asks
    for a stable API window. Requires a WIT-surface freeze on our
    side.
-   **Beta → stable (`1.0.0`)**: when at least one consumer ships
    in production against a beta version and reports no blocking
    issues for two consecutive beta cycles. Deprecate all
    `0.x.y-{alpha,beta}` on the `1.0.0` publish.

---

## 5. What CI does (and doesn't)

See `.github/workflows/ci.yml`. Three jobs.

### 5a. `package` (always)

`tsc` build + `npm pack --dry-run` on ubuntu-latest with Node 22.
No Rust, no zenohd. About 1 min per run.

Catches: TypeScript regressions, `files[]` drift, `package.json`
schema errors, `.npmignore` misconfiguration.

### 5b. `e2e-node` (always)

Runs `scripts/m7-npm-package-e2e.sh` with `SKIP_BROWSER=1` on
ubuntu-latest with Node 22 + cached zenohd. About 5 min after warm
cache, 10 min cold.

Catches: wasm bundle regressions, session-component behavior
regressions, TypeScript wrapper regressions, transport wiring
regressions.

### 5c. `e2e-browser` (main push, not PR)

Same as `e2e-node` but with Firefox stable + geckodriver installed.
About 7 min after warm cache.

Catches: browser-specific JSPI issues (Firefox pref, Chrome vs.
Firefox JSPI subtleties), geckodriver / WebDriver protocol drift,
browser-side WebSocket lifecycle regressions.

Skipped on PR to keep the PR feedback loop <10 min. Any regression
caught here on a main push means the offending PR needs a revert or
follow-up fix — the browser lane rarely regresses independently of
the shared wasm + wrapper path.

### 5d. `full-round-trips` (workflow_dispatch only)

Installs `cargo-component`, `wac-cli`, `wasm-tools`,
`wasm-bindgen-cli`, Deno, plus Firefox + geckodriver. Runs all 10
`m*-e2e` scripts + the four wasmtime-hosted round-trips serially.
About 30-45 min on a warm cache.

Not a required check. Run manually before a release to make sure the
fuller regression surface is intact, or wire to a nightly cron
(add `schedule: { cron: '0 4 * * *' }` to `on:` — deliberately
omitted to keep the free-tier billing predictable).

### 5e. What CI does NOT do

-   **Doesn't regenerate `runtime/wasm/` from source.** The runtime
    dir is committed to git; drift is caught by the manual regen +
    diff in §3a. A future improvement: add a `runtime-drift` job
    that runs `regen-runtime.sh` on main pushes and fails if the
    diff is non-empty. Requires installing cargo-component + wac +
    jco; costly on every push. Deferred.

-   **Doesn't test against Bun or Safari.** Neither ships JSPI yet;
    when they do, add matrix rows for `bun`/`safari` runners.

-   **Doesn't test the browser round-trip against Chrome.** Firefox
    is the JSPI reference in the workspace (JSPI needs a pref there,
    which the geckodriver harness sets). Chrome/Chromium testing is
    tracked as a follow-up — needs a chromedriver setup step and a
    duplicate harness that skips the Firefox pref. Not blocking for
    v0.1.0-alpha.1.

-   **Doesn't measure wasm bundle size regressions.** A future
    improvement: `test:size` script in the package emits a bundle
    size report; a CI job compares it to a stored baseline and fails
    on `>10% growth`. Deferred until the package moves to beta
    (before then, the wasm baseline changes freely and a strict
    size gate is premature).

---

## 6. What the publish workflow does (and doesn't)

See `.github/workflows/publish.yml`. Fires on tags matching `v*.*.*`
or `v*.*.*-*`. Three sequential jobs.

### 6a. `verify`

Compares the tag (minus the leading `v`) against `package.json`
`version`. Fails fast if they diverge. This catches the classic
"tagged the wrong commit" mistake before spending CI minutes on the
full e2e.

### 6b. `e2e`

Runs the full `scripts/m7-npm-package-e2e.sh` (Node + Firefox).
Rebuilds zenohd from cache. If the tag's e2e fails, publish is
aborted.

### 6c. `publish`

Gated on the `publish` environment (see §2c). If the environment
requires reviewers, waits for approval.

Runs `npm publish --registry https://npm.pkg.github.com`. Requires
`packages: write` on the job (declared in the workflow). Consumers
verify the tarball lineage via the GitHub Actions run linked from
the package page.

The workflow does NOT re-run `scripts/regen-runtime.sh`. The
committed `runtime/wasm/` is what ships. Rationale: regenerating in
CI would introduce non-determinism (cargo-component / wac / jco
version drift on the runner) and risk shipping bytes that were never
reviewed in a PR. The maintainer's regen (§3a) is the source of
truth.

### 6d. What the publish workflow does NOT do

-   **Doesn't attach npm provenance.** GitHub Packages doesn't yet
    support the `--provenance` sigstore flow. Migration to npmjs.com
    (see §8) restores provenance.

-   **Doesn't create a GitHub release.** Add
    `gh release create ${{ github.ref_name }}` as a follow-up step
    when release notes structure stabilizes.

-   **Doesn't attach the tarball to the GitHub release.** `npm pack`
    output is regenerated on install, so this is documentation-only
    (some consumers want the tarball as a build artifact for
    reproducibility). Add later.

-   **Doesn't publish to npmjs.com.** Only GitHub Packages. See §8
    for the migration path.

---

## 7. Failure modes and rollback

### 7a. Publish workflow fails at `verify`

Tag doesn't match package version. Delete the tag, fix the version,
re-tag:

```sh
git tag -d v0.1.0-alpha.2
git push origin :refs/tags/v0.1.0-alpha.2
# fix package.json + CHANGELOG
git commit -am "chore(release): npm v0.1.0-alpha.2 (fix)"
git tag v0.1.0-alpha.2
git push origin v0.1.0-alpha.2
```

### 7b. Publish workflow fails at `e2e`

The tagged commit failed the same e2e that CI runs on main. Either
main was already broken (revert or fix on main; re-tag from the fix)
or the commit sequence between the last green main and the tag
introduced a regression not caught by PR-level fast checks.

### 7c. Publish workflow fails at `publish`

Common causes:

-   `packages: write` permission missing on the `publish` job → 403
    from `npm.pkg.github.com`. Verify the workflow YAML still has
    the permission (line 145 of the current `publish.yml`).
-   Package scope mismatches the repo owner → 401. The `@tegmentum`
    scope MUST match `github.com/tegmentum/*`. See §1a.
-   `publish` environment not created → workflow errors at deployment
    setup. Create it (§2c).
-   Package version already published → 409 from GitHub Packages.
    This means either (a) the tag was reused (delete + re-tag with a
    bump version), or (b) two publish workflows raced (fix
    concurrency: group). npm registries do not allow overwriting a
    published version.

### 7d. Rollback a bad publish

GitHub Packages supports deleting individual package versions via
the UI or `gh api`. Prefer the deprecate-and-supersede pattern used
on npmjs.com, since deletion breaks downstream lockfiles:

```sh
# Mark the bad version as deprecated, publish a fix.
npm deprecate @tegmentum/zenoh-wasm@0.1.0-alpha.2 \
    "critical bug — use 0.1.0-alpha.3 instead" \
    --registry https://npm.pkg.github.com
# Then follow the per-release checklist for a fresh 0.1.0-alpha.3.
```

Last resort — delete the package version:

```sh
# Requires a PAT with `delete:packages` scope.
gh api --method DELETE \
    /users/tegmentum/packages/npm/zenoh-wasm/versions/<VERSION_ID>
```

Find `VERSION_ID` at
https://github.com/tegmentum/zenoh-wasm/pkgs/npm/zenoh-wasm/versions.

---

## 8. Migrating from GitHub Packages to npmjs.com

The npmjs.com target has three concrete advantages worth migrating
for once the blockers clear:

1. **Consumer install is one command**, not two — no `.npmrc`
   required.
2. **`npm search` and provenance badges work** — GitHub Packages
   doesn't feed either.
3. **Anonymous read requires no token** — GitHub Packages expects a
   PAT for any read, even against a public package.

When the maintainer is ready:

1. Reserve `@tegmentum` on npmjs.com (create the org at
   https://www.npmjs.com/org/create, free tier for public packages).
2. Create an npm access token
   (https://www.npmjs.com/settings/<user>/tokens): Granular Access
   Token, restrict to `@tegmentum/zenoh-wasm`, `Read and write`.
3. Save the token as GitHub Actions secret `NPM_TOKEN`.
4. Update `.github/workflows/publish.yml`:
    - `setup-node`: `registry-url: "https://registry.npmjs.org"`,
      drop the `scope` field.
    - Publish step: `npm publish --access public --provenance`.
    - Env: `NODE_AUTH_TOKEN: ${{ secrets.NPM_TOKEN }}`.
    - Job permissions: `id-token: write` (for provenance),
      drop `packages: write`.
5. Update `crates/zenoh-wasm-npm-package/package.json`
   `publishConfig`:
    ```json
    "publishConfig": {
        "access": "public",
        "provenance": true
    }
    ```
6. Update `crates/zenoh-wasm-npm-package/README.md` — remove the
   Installation `.npmrc` step, replace with plain
   `npm install @tegmentum/zenoh-wasm`.
7. First npmjs.com publish reuses the current `v0.1.0-alpha.<N>`
   version numbers. GitHub Packages retains the older versions for
   consumers who haven't migrated.
8. Add a deprecation notice on the GitHub Packages versions pointing
   at npmjs.com (`npm deprecate ... "migrated to npmjs.com"`).

---

## 9. File inventory

| Path                                                         | Purpose                                                    |
| ------------------------------------------------------------ | ---------------------------------------------------------- |
| `crates/zenoh-wasm-npm-package/package.json`                 | Publish manifest — M9 updated `publishConfig` to target GitHub Packages |
| `crates/zenoh-wasm-npm-package/CHANGELOG.md`                 | Keep-a-changelog log                                       |
| `crates/zenoh-wasm-npm-package/README.md`                    | Consumer-facing docs — M9 added `.npmrc` install section  |
| `crates/zenoh-wasm-npm-package/.npmignore`                   | Tarball exclusion list                                     |
| `crates/zenoh-wasm-npm-package/runtime/wasm/`                | Committed jco output — source of truth for the tarball    |
| `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh`     | Maintainer's regen script — run before tagging if the wasm baseline moved |
| `.github/workflows/ci.yml`                                   | PR + main-push regression gate                             |
| `.github/workflows/publish.yml`                              | Tag-triggered publish (GitHub Packages target as of M9)   |
| `docs/milestone-8-publish-checklist.md`                      | This document                                              |
| `docs/milestone-9-github-packages.md`                        | M9 landing record — rationale + migration path             |

Not modified in M8/M9: the session component, the ws-browser link
component, existing WIT files, patches 0001..0020, prior e2e scripts,
prior demo scripts, prior host-impls, workspace-root Cargo.toml. The
M7 wrapper source (`src/*.ts`) is untouched; only `package.json`
metadata fields were adjusted.

---

## 10. Verification

Ran locally from the worktree root with the submodule initialized
and patches 0001..0020 applied:

```sh
# Baseline: existing package + e2e still works
cd crates/zenoh-wasm-npm-package && npm install && npm run build
cd ../.. && scripts/m7-npm-package-e2e.sh          # session roundtrip OK

# M9 workflow files parse as valid YAML
python3 -c 'import yaml, sys; yaml.safe_load(open(sys.argv[1]))' .github/workflows/ci.yml
python3 -c 'import yaml, sys; yaml.safe_load(open(sys.argv[1]))' .github/workflows/publish.yml

# Optional: actionlint (if installed)
actionlint .github/workflows/*.yml
```

Not run (would trigger a real publish):

-   `git tag v0.1.0-alpha.1 && git push origin v0.1.0-alpha.1`

That is Milestone 8 (+ M9 rewrite) delivered: two GitHub Actions
workflows, a CHANGELOG, updated publish manifest, and this checklist.
The one-time user actions in §2 are the only thing between here and
`npm install @tegmentum/zenoh-wasm@0.1.0-alpha.1` working from a
consumer's clean directory (with the one-line `.npmrc`).
