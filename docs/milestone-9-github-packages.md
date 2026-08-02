---
milestone: M9-github-packages
date: 2026-07-30
topic: host
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M8-publish-checklist
followup_milestones:
summary: |
  GitHub Packages publish path — scope-reduces M8 by swapping the publish
  target from npmjs.com to `npm.pkg.github.com`, so the first release can
  ship without waiting on external name-reservation. Everything else in
  the M8 checklist (tag-triggered workflow, CI gate, tarball whitelist,
  publish environment guardrail) carries over verbatim; delta is ~10
  YAML lines plus a `.npmrc` note in the README. Migration back to
  npmjs.com is documented in the M8 checklist.
---
# Milestone 9 — GitHub Packages publish path

Status: **shipped** (publish workflow ready to fire against GitHub
Packages, not yet fired). M9 is a scope reduction on M8: swap the
publish target from npmjs.com to `npm.pkg.github.com` so the first
release can ship today without waiting on external name-reservation
approvals. Everything else in the M8 checklist (tag-triggered
workflow, CI regression gate, tarball whitelist, e2e-before-publish
gate, `publish` environment guardrail) carries over verbatim.

The npm scope stays `@tegmentum/zenoh-wasm`. Consumers need one
extra line in `.npmrc` before `npm install` resolves the package;
that friction is documented in the package README and quantified
below. Migration back to npmjs.com is a small YAML change plus
dropping the `.npmrc` line from the README — the migration recipe
lives in `docs/milestone-8-publish-checklist.md` §8.

---

## Why GitHub Packages

M8 was 99% shipped. The only blocker was human: reserve the
`@tegmentum` scope on npmjs.com, generate an npm access token, add
it as a GitHub Actions secret. Each step is a minute of work but
requires a maintainer to log in to npmjs.com, deal with 2FA setup,
and hit "Create" through three UI panels. If the maintainer is
away or the scope is squatted, M8 sits in "shipped but not shipped"
purgatory indefinitely.

GitHub Packages skips all of that:

- **Scope is auto-owned.** `@tegmentum/*` on `npm.pkg.github.com`
  is owned by whichever GitHub account/org named `tegmentum` owns
  the repo. No `npm org create`, no scope reservation, no
  contested-name race.
- **Auth is auto-provisioned.** `GITHUB_TOKEN` exists in every
  Actions run. Declaring `permissions: packages: write` on the
  publish job is enough — no secret to create, no token to rotate,
  no expiration to track.
- **Zero external cost.** Free for public packages, no per-package
  billing, no per-download charge.
- **Same tarball, same `npm publish`, same lockfile behavior.**
  Nothing downstream of `npm install` changes.

The M8 workflow shape — `verify` → `e2e` → `publish` gated on the
`publish` environment — is preserved. The publish step swaps
`registry-url` from `registry.npmjs.org` to `npm.pkg.github.com`,
swaps `NPM_TOKEN` for `GITHUB_TOKEN`, and drops `--provenance` (see
below). Total delta: ~10 YAML lines.

---

## Provenance / signing status on GitHub Packages

GitHub Packages does **not** currently support the `--provenance`
flag that npmjs.com added in 2023. Provenance uses sigstore to bind
the published tarball to a specific GitHub Actions run and commit
SHA, verifiable with `npm audit signatures`. Without it, consumers
have no cryptographic guarantee that a tarball claiming to be
version X came from the code at commit Y.

The functional loss is smaller than it looks:

- The GitHub Packages page shows the exact workflow run that
  produced the tarball, linking to the commit SHA. A determined
  consumer can hand-verify by rebuilding the tarball from the
  linked commit and comparing hashes.
- The `publish` environment gate + `packages: write`-only token
  scope + no-write-from-forks default reduce the attack surface a
  provenance attestation would defend against.
- Sigstore's public log gives a *third-party-verifiable* trail;
  GitHub Packages' Actions link only gives a *GitHub-hosted* trail.
  For a compromised-GitHub-account threat model, that difference
  matters — but the same GitHub compromise would also revoke
  provenance on npmjs.com since the attestation is signed with an
  OIDC token GitHub itself issues.

Migration to npmjs.com restores provenance. In the meantime, the
GitHub Packages page + the tag verification step (`verify` job in
the workflow) cover the "which commit did this ship from" question.

---

## `packages: write` permission setup

Two places to get right:

1. **Workflow YAML** — every job that publishes must declare
   `permissions: packages: write` (contents can stay `read`). The
   default `GITHUB_TOKEN` permissions do NOT include `packages`, so
   an unmodified template will 403.
2. **Repository settings** — Settings → Actions → General →
   "Workflow permissions" must allow "Read and write permissions"
   OR the specific permission declaration in the YAML must not be
   overridden. Most orgs default this to "Read repository
   contents"; that setting silently strips the `packages: write`
   declaration and the publish 403s with a message pointing at
   authentication, not permissions. A five-minute debug the first
   time you hit it.

The M9 `publish.yml` declares `packages: write` on the publish job
only (not the verify or e2e jobs), so the auto-token elsewhere
stays minimal. No org-level policy is needed for a single-repo
personal account; org-owned repos may need the "Selected repositories"
list to include this repo under Settings → Packages.

---

## `.npmrc` friction — how bad is it in practice

Quantified:

- **One line, one file.** `.npmrc` in the project root next to
  `package.json`. Content:
  `@tegmentum:registry=https://npm.pkg.github.com`.
- **Commit it.** Team members and CI pick it up automatically.
- **Anonymous read requires a token anyway.** GitHub Packages
  enforces auth for every read (even for public packages), so
  consumers also need `//npm.pkg.github.com/:_authToken=...` in
  their user-level `~/.npmrc` (never project `.npmrc`, or the token
  ends up in git).

Comparison table:

| Consumer scenario                    | npmjs.com | GitHub Packages         |
| ------------------------------------ | --------- | ----------------------- |
| Public package, individual user      | `npm i`   | `.npmrc` + PAT setup    |
| Public package, small team           | `npm i`   | `.npmrc` in repo + PAT per dev |
| Public package, CI                   | `npm i`   | `.npmrc` in repo + `GITHUB_TOKEN` |
| Docs example ("copy-paste to try")   | 1 line    | 3 lines + PAT prep      |

The largest friction is the "docs example" row. A blog post that
says "just `npm install @tegmentum/zenoh-wasm`" now needs two
paragraphs of registry setup before the reader can follow along.
For a project trying to onboard drive-by evaluators, this is
non-trivial — GitHub Packages functionally excludes the "no GitHub
account, just curious" segment.

For committed adopters (people who've already decided to try
zenoh-wasm), the friction is one-time and small. For discovery,
it's a real drag. That's the main reason npmjs.com is the eventual
target, not the permanent one.

---

## What real users still want

Even with a working GitHub Packages publish, the following are
absent and remain follow-up work:

- **`npm search` discoverability.** npmjs.com indexes every
  publish; GitHub Packages does not. Someone searching
  `npm search zenoh` won't find us until we migrate.
- **npmjs.com badge on GitHub.**
  `https://img.shields.io/npm/v/@tegmentum/zenoh-wasm` returns
  404 for a package that only exists on GitHub Packages. Shields
  has a `github/v/tag` fallback that works, but "look for a green
  npm badge" is what most JS readers scan for.
- **Download metrics.** npmjs.com exposes weekly install counts
  via a public API (`api.npmjs.org/downloads/point/...`). GitHub
  Packages has no equivalent public endpoint — insights are
  visible only to the repo owner in the packages page. Adoption
  reporting is opaque to outsiders.
- **Ecosystem tooling.** Renovate, Dependabot, and Snyk all
  default to npmjs.com. They *support* GitHub Packages, but
  configuring per-registry auth in each tool is a paper cut.
- **Framework recipes.** "How do I add a dependency to my Vite
  project?" recipes all assume npmjs.com — nobody writes
  `.npmrc` setup instructions in a Vite tutorial. Anyone
  following those recipes with our package will hit a
  registry-not-configured error and blame our package, not the
  recipe.

None of these are showstoppers. All resolve on npmjs.com
migration.

---

## Migration path — when to flip

Trigger: any one of

- npmjs.com scope `@tegmentum` is reserved AND an `NPM_TOKEN`
  secret is added.
- A downstream adopter files a bug report about the `.npmrc`
  friction (indicator that discovery is now the bottleneck).
- The GitHub Packages install count crosses a low four-digit
  threshold (indicator that the "committed adopters" segment is
  saturated and the "discovery" segment is now the growth lane).

Mechanics: see `docs/milestone-8-publish-checklist.md` §8. Total
churn is ~15 YAML lines + one README section rewrite + one npm org
creation + one token setup. Estimated 30 minutes of maintainer
work.

Version-continuity: npmjs.com publishes pick up from the current
GitHub Packages version number (e.g. if GitHub Packages is at
`v0.1.0-alpha.3` at migration time, npmjs.com starts at
`v0.1.0-alpha.4`). Older GitHub Packages versions stay resolvable
for consumers on old lockfiles; add `npm deprecate ... "migrated
to npmjs.com"` to point them at the new home.

---

## Verification

Ran locally from the worktree root with the submodule initialized
and patches 0001..0020 applied:

```sh
# Package still builds and tarball layout is unchanged
cd crates/zenoh-wasm-npm-package
npm install --no-audit --no-fund
npm run build
npm pack --dry-run                       # tarball layout unchanged from M8

# publishConfig now points at GitHub Packages
node -p 'require("./package.json").publishConfig'
# → { access: 'public', registry: 'https://npm.pkg.github.com' }

# Workflow YAML parses
cd ../..
python3 -c 'import yaml; yaml.safe_load(open(".github/workflows/publish.yml"))'
python3 -c 'import yaml; yaml.safe_load(open(".github/workflows/ci.yml"))'

# Full session round-trip still passes
bash scripts/m7-npm-package-e2e.sh       # session roundtrip OK (node + browser)
```

Not run (would trigger a real publish):

- `git tag v0.1.0-alpha.1 && git push origin v0.1.0-alpha.1`

---

## File inventory

| Path                                                | Delta                                                       |
| --------------------------------------------------- | ----------------------------------------------------------- |
| `.github/workflows/publish.yml`                     | Registry → GitHub Packages; token → `GITHUB_TOKEN`; drop `--provenance`; env URL → GitHub Packages URL; `permissions: packages: write` |
| `crates/zenoh-wasm-npm-package/package.json`        | `publishConfig.registry` = `https://npm.pkg.github.com`; drop `provenance: true` |
| `crates/zenoh-wasm-npm-package/README.md`           | "Install" → "Installation" with three-step `.npmrc` setup and migration pointer |
| `docs/milestone-8-publish-checklist.md`             | Full rewrite of §2 (pre-first-publish) + §6 + §7; new §8 "Migrating to npmjs.com" |
| `docs/milestone-9-github-packages.md`               | This document                                               |

Not modified in M9: the session component, the ws-browser link
component, existing WIT files, patches, prior e2e scripts, other
demo scripts, other crates, workspace-root Cargo.toml, the M7 TS
wrapper source.
