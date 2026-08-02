---
milestone: M41-badge-hosting-fix
date: 2026-08-02
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M31-readme-badge
  - M40-nightly-badge-live
followup_milestones:
summary: |
  Move the nightly badge JSON off `raw.githubusercontent.com` (which
  denies anonymous reads on the now-private `tegmentum/zenoh-wasm`
  repo) and mirror it to a public gist so shields.io can fetch it,
  restoring the "custom badge: resource not found" render.
---
# Milestone 41 — badge JSON hosting fix (private-repo shields.io render)

**Status:** shipped. CI-only change; no source, WIT, generated
binding, or test-script changes.

M40-nightly-badge-live surfaced (in its "Shields.io render —
pre-existing latent bug (out of scope)" section) that the
`README.md` nightly badge renders as `custom badge: resource not
found`. M31-readme-badge's shields.io endpoint URL points at
`raw.githubusercontent.com/tegmentum/zenoh-wasm/main/.github/badges/nightly.json`,
which was fine at M31 landing when the repo was public but breaks
now that the repo is private: `raw.githubusercontent.com` denies
anonymous fetches on private repos, and shields.io calls the
endpoint URL anonymously.

M41 fixes the render by mirroring the same badge JSON to a public
gist and re-pointing the shields.io endpoint URL at the gist's raw
URL. The in-repo canonical copy at `.github/badges/nightly.json`
stays where it is (unchanged commit-push flow from M31); the gist
is a pure mirror.

## Root cause

Chain of dependencies:

1. `README.md` embeds a shields.io endpoint badge that fetches
   `.github/badges/nightly.json` over `raw.githubusercontent.com`
   (M31 design).
2. shields.io fetches that URL anonymously (its request path is
   logged, so any token embedded in the URL would leak — hence no
   auth).
3. `raw.githubusercontent.com/<owner>/<repo>/…` requires the repo
   to be public for anonymous reads. Private-repo URLs return 404
   to unauthenticated clients regardless of whether the file
   exists.
4. `tegmentum/zenoh-wasm` was public at M31 landing (2026-08-01)
   and has since been flipped to private, so the anonymous fetch
   from shields.io now fails and the badge renders as
   `custom badge: resource not found`.

M31's assumption of public repo visibility was correct at landing
time and had no reason to be defensive against a later visibility
flip. This is a latent-config bug, not a regression in M31 code.

## Options considered

Three viable options were on the table (from the M40 doc's
"M41-followup" section, plus one dropped inline):

| Option | Mechanism | Verdict |
| ------ | --------- | ------- |
| A — public gist mirror | Workflow pushes `nightly.json` to a public gist via `gh gist edit`; shields.io endpoints off `gist.githubusercontent.com`. | **Chosen.** One new secret pair (`NIGHTLY_BADGE_GIST_ID` + `NIGHTLY_BADGE_GIST_PAT` with `gist` scope only). No new infra. Blast radius of the PAT is limited to gists owned by the identity that minted it. |
| B — GitHub Pages / Cloudflare Worker proxy | Publish JSON to a public Pages branch or a small Worker fronted by KV. | Rejected. Heavier infrastructure for one JSON file. Pages branch would also require enabling Pages on the private repo (repo-level policy change out of a CI task's scope). |
| C — shields.io `dynamic/json` at the private-repo API with a token in the URL | Encode a GitHub token into the shields.io `dynamic/json` endpoint URL as a query parameter. | **Rejected on security grounds.** shields.io's request path is logged, so any token embedded in the URL becomes semi-public. |

Option A wins on the "least infra + smallest blast radius +
simplest to revert" axis. The gist itself is a persistent artifact
that outlives any single workflow run, so future consumers can
also read the JSON directly from the gist without going through
shields.io if they want to.

## Implementation

### 1. `.github/workflows/nightly-status.yml` — new mirror step

Added a final step after the existing "Commit updated badge JSON"
step:

```yaml
- name: Mirror badge JSON to public gist
  env:
      GIST_ID: ${{ secrets.NIGHTLY_BADGE_GIST_ID }}
      GH_TOKEN: ${{ secrets.NIGHTLY_BADGE_GIST_PAT }}
  run: |
      if [ -z "${GIST_ID}" ] || [ -z "${GH_TOKEN}" ]; then
          echo "NIGHTLY_BADGE_GIST_ID or NIGHTLY_BADGE_GIST_PAT not configured — skipping public-gist mirror."
          echo "See docs/milestone-41-badge-hosting-fix.md for the one-time setup."
          exit 0
      fi
      if [ ! -f .github/badges/nightly.json ]; then
          echo "No .github/badges/nightly.json present — nothing to mirror."
          exit 0
      fi
      gh gist edit "${GIST_ID}" --filename nightly.json .github/badges/nightly.json
      echo "Mirrored .github/badges/nightly.json to gist ${GIST_ID}."
```

Key design choices:

- **Skip-cleanly-when-unset.** The step exits 0 (not 1) when
  either secret is missing so an unconfigured repo (or fork) does
  not fail the whole workflow while the maintainer sets up the
  gist + PAT out-of-band. The check runs inside the shell rather
  than as an `if:` on the step because GitHub Actions does not
  allow `secrets.*` references in step-level `if:` expressions.
- **Runs after the commit step, not before.** The in-repo commit
  is the canonical source of truth for the badge JSON (git-tracked,
  reviewable, revertable). The gist is a downstream mirror. If
  the mirror step ever fails, the canonical copy is unaffected.
- **`gh gist edit` (not `gh gist create`).** The gist must exist
  before the workflow can push to it. Bootstrapping a new gist
  from CI would require a token with broader scope than `gist`
  (to store the resulting gist ID somewhere), so one-time human
  bootstrap is the right factoring.
- **`--filename nightly.json`.** Names the entry inside the gist
  explicitly so the raw URL stays stable at `.../raw/nightly.json`
  regardless of the local file's directory prefix.
- **`GH_TOKEN` (not `GITHUB_TOKEN`).** `gh` reads `GH_TOKEN` in
  preference to `GITHUB_TOKEN`, so setting `GH_TOKEN` to the
  gist-scoped PAT overrides the workflow's own default token
  without needing `gh auth login`. This is the recommended
  pattern for using `gh` with a non-workflow identity.

### 2. `README.md` — comment out the currently-broken badge line

Wrapped the badge markdown in an HTML comment block with a TODO
explaining what the maintainer needs to substitute in before
uncommenting. The badge line is unchanged in shape apart from the
URL — `raw.githubusercontent.com/tegmentum/zenoh-wasm/main/.github/badges/nightly.json`
becomes `gist.githubusercontent.com/<GIST_USER>/<GIST_ID>/raw/nightly.json`.

Rationale for commenting out rather than shipping a placeholder
badge URL: shields.io renders `custom badge: resource not found`
when the endpoint URL 404s, which is worse UX than no badge at all
— a placeholder URL would keep the "broken badge" look until the
gist is provisioned. The comment block also documents the exact
edit the maintainer needs to make, so uncommenting is a one-diff
operation.

## User setup steps (one-time, out-of-band)

The agent cannot authenticate as a new identity to create the gist
or mint the PAT, so these steps require a maintainer session.

1. **Create the public gist.**
   - On the maintainer's own GitHub account (or a shared bot
     account), create a new **public** gist with a single file
     named `nightly.json`.
   - Seed the content with the current
     `.github/badges/nightly.json` value (any valid shields.io
     endpoint JSON works — the first workflow fire overwrites it):
     ```json
     {
       "schemaVersion": 1,
       "label": "nightly",
       "message": "no data",
       "color": "lightgrey"
     }
     ```
   - Record the 32-character hex gist ID from the URL
     (`https://gist.github.com/<user>/<GIST_ID>`).

2. **Mint a `gist`-scoped PAT.**
   - GitHub → Settings → Developer settings → Personal access
     tokens → Fine-grained tokens (or the classic PAT UI).
   - **Scope:** `gist` only. No other scopes needed.
   - **Expiration:** whatever the maintainer's policy allows;
     rotate on that cadence.
   - If using a fine-grained token: resource owner is the account
     that owns the gist; no repository access needed (gists are
     account-scoped, not repo-scoped).

3. **Add repo secrets.**
   - `tegmentum/zenoh-wasm` → Settings → Secrets and variables →
     Actions → New repository secret.
   - `NIGHTLY_BADGE_GIST_ID` = the 32-char gist ID.
   - `NIGHTLY_BADGE_GIST_PAT` = the PAT.

4. **Update README.md.**
   - Uncomment the badge line inside the `<!-- ... -->` block at
     the top of the README.
   - Replace `<GIST_USER>` with the gist owner's login.
   - Replace `<GIST_ID>` with the 32-char gist ID.
   - Delete the surrounding HTML-comment scaffolding and TODO note.
   - The resulting line should read:
     ```markdown
     [![Nightly](https://img.shields.io/endpoint?url=https://gist.githubusercontent.com/<user>/<id>/raw/nightly.json)](https://github.com/tegmentum/zenoh-wasm/issues?q=is%3Aissue+is%3Aopen+label%3Anightly-status)
     ```
   - Commit + push.

5. **Validate.**
   - Dispatch `nightly-status.yml` manually
     (`gh workflow run nightly-status.yml --ref main`).
   - The new "Mirror badge JSON to public gist" step should log
     `Mirrored .github/badges/nightly.json to gist <id>.` (or a
     `--filename nightly.json` no-op if the content already
     matches).
   - `curl -s https://gist.githubusercontent.com/<user>/<id>/raw/nightly.json`
     should return the current badge JSON.
   - `curl -s -L 'https://img.shields.io/endpoint?url=https://gist.githubusercontent.com/<user>/<id>/raw/nightly.json' | grep -oE 'aria-label="[^"]*"'`
     should print something like `aria-label="nightly: 3/4 green"`
     (not `custom badge: resource not found`).
   - Open the README on `github.com/tegmentum/zenoh-wasm` and
     verify the badge renders.

## Blast-radius / security notes

- **PAT scope.** `gist` is the narrowest scope that permits
  editing a gist. It does not grant repo, org, or user access. A
  leaked `gist`-scoped PAT can only read/write/delete gists owned
  by the identity that minted it — the blast radius is exactly
  "the badge JSON might be defaced" (which is trivially recoverable
  by re-running the workflow) plus "any other gists on that
  account might be defaced" (which is the reason to mint the PAT
  from a dedicated bot account rather than the maintainer's
  personal account, if the maintainer's personal account has
  sensitive gists).
- **Public gist visibility.** The gist contents (four keys of
  JSON: schemaVersion, label, message, color) are already exposed
  by the badge itself — publicising them via a gist adds no new
  information leak.
- **Secret handling in the workflow step.** `NIGHTLY_BADGE_GIST_ID`
  is not itself sensitive (gist IDs are public knowledge for
  public gists), but storing it as a secret rather than a plain
  workflow env keeps the two "things you configure per-repo"
  together in the Secrets UI and lets a maintainer disable the
  mirror simply by clearing one secret.

## Not in scope

- **Backfill the historical `.github/badges/nightly.json` values
  to the gist.** The gist only needs the current-state JSON;
  history lives in the git log on `main`.
- **Automate the one-time bootstrap.** The gist creation +
  PAT mint requires a human identity; a workflow cannot create a
  gist under a specific account without already having a PAT for
  that account, which is a circular dependency.
- **Remove the `contents: write` grant from the workflow.** The
  in-repo commit-push flow at `.github/badges/nightly.json` still
  runs. Removing it would lose the git-tracked history of badge
  transitions. Keep both — in-repo commit is canonical, gist is
  mirror.

## Verification

- `actionlint .github/workflows/nightly-status.yml` — clean.
- `python3 -c 'import yaml; yaml.safe_load(open(".github/workflows/nightly-status.yml"))'` — clean.
- `bash -n` on the new inline shell step (extracted stand-alone)
  — clean.
- README markdown syntax valid: the commented-out badge line is
  inside a well-formed HTML comment block; the surrounding prose
  renders as before.
- **Not** run live — end-to-end validation of the gist mirror is
  the user's follow-up after they complete the setup steps above,
  since the agent cannot authenticate as a new identity to create
  the gist + PAT.

## Retro

The chosen option (public gist mirror) is the smallest possible
delta that fixes the render — one workflow step, one HTML-comment
block in the README, one landing doc. No infrastructure. No repo
visibility change. Reversible in one commit if a better hosting
option lands later.

The one thing this milestone cannot do from the agent side is the
gist + PAT bootstrap; that lives in a maintainer session. The
landing doc's "User setup steps" section is written so a maintainer
can follow it end-to-end without further clarification.
