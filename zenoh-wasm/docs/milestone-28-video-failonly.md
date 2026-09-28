---
milestone: M28-video-failonly
date: 2026-08-01
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M27-video-capture
followup_milestones:
summary: |
  Fail-only WebM capture via driver-side rolling buffer — moves the
  pass/fail decision into the driver: videos live in a rolling buffer, are
  deleted on scenario success, and are only renamed to the final artifact
  on failure.
---
# Milestone 28 — Fail-only WebM capture via a driver-side rolling buffer

**Status:** Shipped. Test driver + CI-doc change; no source, WIT,
generated binding, or public API changes.

## Background

M27 landed opt-in per-scenario WebM video capture on cross-browser
`workflow_dispatch` re-runs. Every scenario recorded a video regardless
of pass/fail; the CI upload step then packed only *failed* cells into an
artifact and let the (still-recorded) passing videos drop on the floor
when the runner tore down `/tmp/`.

Total wasted work per green re-run: ~700 KB of WebM encoded, written,
and thrown away. The M27 landing doc closed with an explicit follow-up:

> **Failure-only video capture.** … a natural next step is to move the
> "was this a failure?" decision into the driver: keep videos in a
> rolling buffer, delete them on scenario success, only rename to the
> final `video-<browser>-<scenario>.webm` path on failure. Playwright's
> `Video.saveAs` + `Video.delete` support this directly and it would
> let the video artifact be small enough to enable always-on the same
> way M26 traces are today.

This milestone lands that decision.

## What ships

Two files change materially:

* `crates/zenoh-wasm-npm-package/scripts/browser-indexeddb-smoke.mjs` —
  every recorded video is now routed into a hidden
  `.buffer-<pid>-<ts>/` subdirectory under `M27_VIDEO_DIR`. After each
  scenario's `page.close()`, the driver inspects the pass/fail state
  and either calls `Video.saveAs('video-<browser>-<scenario>.webm')`
  (on fail — copies out to the friendly destination) or `Video.delete()`
  (on pass — discards the buffered recording). A top-level `finally`
  sweeps the buffer subdir at end-of-run so a mid-scenario crash cannot
  leak orphan hash-named `.webm` files.
* `.github/workflows/cross-browser.yml` — comments updated to reflect
  the semantic change on `M27_VIDEO`; the artifact upload path now
  explicitly excludes the `.buffer-*` subdir as belt-and-braces against
  a crashed run.

The `scripts/m24-cross-browser-e2e.sh` wrapper doc-comment picked up
the same semantic-change note. No behavioural change to the wrapper.

## Rolling buffer design

Playwright's `recordVideo: { dir }` is the only knob for choosing where
per-page videos land — there is no per-page override. To keep passing
videos out of the artifact-mounted `VIDEO_DIR` we point `recordVideo.dir`
at a hidden subdirectory `.buffer-<pid>-<ts>/` created under
`VIDEO_DIR`. The subdir lives on the same filesystem so `Video.saveAs`
into the parent is a cheap same-fs copy.

Per scenario, the driver:

1. `context.newPage()` — Playwright starts recording into
   `.buffer-.../<hash>.webm`.
2. Grabs `page.video()` up-front so the reference survives the page
   handle going away.
3. Runs the scenario, captures pass/fail into `scenarioStatus`.
4. `await page.close()` — finalises the WebM file.
5. Inspects `scenarioStatus`:
   * `ok`: `await video.delete()`. `delete()` internally waits for
     video finalisation, so the ordering is safe.
   * anything else (`fail`, `timeout`, `malformed`, `launch-fail`):
     `await video.saveAs(dest)` — writes the friendly artifact path.
     Followed by a `video.delete()` to remove the buffered source and
     keep the buffer dir empty.

The whole thing runs inside the existing per-scenario `finally` so a
mid-scenario exception (e.g. an `Error` thrown between `newPage()` and
the result-parsing block) still gets the same close-and-decide
treatment as an in-band failure.

`Video.saveAs` and `Video.delete` were already stable in the pinned
`@playwright/test` version — no dep bump needed.

## Semantic change on `M27_VIDEO`

The knob keeps its name for backward compatibility with wrappers and
CI environment already wiring it, but the meaning shifts:

| Version | `M27_VIDEO=on` behaviour |
| ------- | ------------------------ |
| M27     | Capture every scenario; keep all `.webm` files in `VIDEO_DIR`; CI conditionally uploads on failure. |
| M28     | Capture every scenario; keep `.webm` **only for failed scenarios**; passing scenarios' recordings are deleted before the driver moves on. |

`M27_VIDEO=on` on a fully-green run now produces zero `.webm` bytes.
Default is still off — nothing about M23 / M24 / M26 callers changes
when the knob is unset. An `M28_VIDEO` alias was considered and
rejected: two env var names for the same knob is confusing, and every
caller that already sets `M27_VIDEO=on` gets the cheaper new
behaviour for free.

## Workflow scheduling decision

`cross-browser.yml` runs on `push`, `pull_request`, and
`workflow_dispatch` — no `schedule:` trigger. Two options were
considered for the default-on knob now that videos are cheap:

1. Flip `enable_video`'s default to `true` on `workflow_dispatch`.
   Rejected: `enable_video` toggles nothing for a green run (fail-only
   capture guarantees that already) and only affects a red run's
   artifact contents. The existing "maintainers explicitly opt in when
   they need frame-accurate playback" UX from M27 is clearer than
   flipping the default and hoping maintainers notice.
2. Enable video by default on scheduled nightly runs. Rejected for
   now because the workflow has no `schedule:` trigger. Deferred to
   M29 (see follow-up below).

Landed choice: **keep the workflow_dispatch `enable_video` input
default-off; document the M29 follow-up in the workflow-level comment
and this doc**. The only workflow change beyond comments is the
artifact-upload path exclusion for the hidden buffer subdir, which is
insurance rather than a behavioural change.

## Verification

* `actionlint .github/workflows/cross-browser.yml` — no findings.
* Baseline (`M27_VIDEO` unset):
  * `scripts/m24-cross-browser-e2e.sh` — 12/12 pass across chromium,
    firefox, webkit. `[m28-smoke] video recording OFF` one-liner
    swaps in for the M27 message; nothing else changes.
  * `scripts/m23-browser-smoke-e2e.sh` — 4/4 pass, "OK: all 4
    scenarios passed" grep line preserved.
  * `scripts/m11-cross-session-e2e.sh` — preflight bails at "patch
    0022 not applied", matching this worktree's uninitialised
    `upstream/zenoh` (identical to the M25/M26/M27 landing notes).
* Video pass path (`M27_VIDEO=on`, all three browsers, no fault
  injection):
  * 12/12 pass, **0** `.webm` files produced. Buffer subdir removed
    on completion. Per-scenario "video recording ON (fail-only)" log
    line confirms the new mode.
* Video fail path — all timeouts (`M27_VIDEO=on
  M23_BROWSER_TIMEOUT_MS=1`):
  * 0/12 pass, **12** friendly-named `.webm` files produced
    (one per browser × scenario). Buffer subdir removed on
    completion. Each save logs `[m28-smoke] [<browser>]   video
    (fail): …`.
* Video mixed path — long-scenario timeout only
  (`M27_VIDEO=on M23_BROWSER_TIMEOUT_MS=150`; ttl sleeps 200 ms in the
  middle so it fails while roundtrip-cap / persist-write / persist-read
  pass in <150 ms):
  * 8/12 pass, 4 `.webm` files (chromium-ttl, webkit-ttl, plus
    firefox-ttl and firefox-roundtrip-cap under Firefox launch
    warm-up jitter). Every failed scenario has its video, every
    passing scenario's recording was discarded, buffer subdir empty.

## M29 follow-up

**Scheduled nightly video runs.** `cross-browser.yml` today ships no
`schedule:` trigger. Adding one (e.g. weekly at Sunday 03:00 UTC) with
`env.M27_VIDEO: on` unconditionally would give nightly Firefox/WebKit
regressions instant frame-accurate playback for free — the fail-only
buffer means green nightlies still produce zero video artifact bytes.
Deferred until the workflow gains a schedule trigger; the M27_VIDEO
plumbing lands ready for that flip.
