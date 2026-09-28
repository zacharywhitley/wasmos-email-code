---
milestone: M27-video-capture
date: 2026-08-01
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M26-trace-uploads
followup_milestones:
  - M28-video-failonly
  - M29-ci-polish
summary: |
  Opt-in WebM video capture on `workflow_dispatch` re-runs — adds real 25
  fps playback beyond the trace-zip's ~2 fps JPEG filmstrip, gated on
  `workflow_dispatch` so scheduled runs are unaffected.
---
# Milestone 27 — Opt-in WebM video capture on workflow_dispatch re-runs

**Status:** Shipped. Test driver + CI change; no source, WIT, generated
binding, or public API changes.

## Background

M26 landed always-on per-scenario Playwright traces on the cross-browser
IndexedDB matrix. The trace zips include a JPEG filmstrip at Playwright's
default cadence (~2 frames/s) which is enough to see roughly which action
broke, but not enough for a "did the harness paint anything at all?" or
"did the CSS regression hide the result pane?" question — those need
real 25 fps playback.

The M26 landing doc closed with an explicit follow-up:

> **Video capture opt-in.** Trace zips include a JPEG filmstrip sampled
> at Playwright's default cadence (a couple frames per second). For a
> "harness is doing something visually weird" bug — say, the result
> element appears but paints as blank because a CSS bug hides it — a
> proper WebM video via `recordVideo: { dir }` on `newContext` would
> show it at real time. Cost is meaningful … so gate behind
> `M27_VIDEO=on` and only enable it in CI on the retry of a
> workflow_dispatch re-run, not on every push.

This milestone lands that. Video capture is off by default on push /
pull_request builds. A maintainer who needs frame-accurate playback of
a failed matrix cell re-runs the workflow via workflow_dispatch and
ticks `enable_video`.

## What ships

Three files change:

* `crates/zenoh-wasm-npm-package/scripts/browser-indexeddb-smoke.mjs` —
  driver gains `M27_VIDEO` / `M27_VIDEO_DIR` env knobs, refactors the
  scenario loop to open one Page per scenario (Playwright records one
  video per Page), and renames each video from Playwright's
  auto-generated hash to `video-<browser>-<scenario>.webm` post-close.
* `scripts/m24-cross-browser-e2e.sh` — forwards the two env vars and
  defaults `M27_VIDEO_DIR` to `$LOG_DIR/videos/` (kept in a subdirectory
  so the workflow's dedicated video upload step targets exactly the
  video payload).
* `.github/workflows/cross-browser.yml` — adds a `workflow_dispatch`
  input `enable_video`, wires it into the matrix job env as `M27_VIDEO`,
  and adds a second `upload-artifact` step per matrix cell that packs
  `videos/` into `m27-<browser>-videos` when video was captured AND the
  cell failed.

The knob defaults to off so M23 / M24 / M26 callers see byte-identical
behaviour when `M27_VIDEO` is unset — this milestone is strictly
additive.

## Per-scenario Page: the required refactor

Playwright records ONE video per `Page`. The M23 driver used a single
page and navigated it via `page.goto(...)` between scenarios — that
would yield a single 4-scenario video per browser run with no way to
tell which segment was the failing scenario.

The refactor: keep ONE `BrowserContext` per browser (so the persist
pair keeps sharing an IDB origin) but open a fresh `context.newPage()`
per scenario and close it in the scenario's `finally`. Each page's
video is then flushed by `context.close()` at end-of-browser, and the
driver renames each auto-generated file (Playwright picks an opaque
hash) to `video-<browser>-<scenario>.webm` for 1:1 correlation with
`smoke.log`.

Why not accept ONE video per whole browser run as a simpler alternative
(the fallback the milestone brief allowed)? Two reasons:

1. The refactor is small. `context.newPage()` was one call already; the
   change is moving it into the scenario loop and adding `page.close()`
   in the existing `finally`. ~25 net LOC.
2. Per-scenario videos land in the same naming convention as M26's
   trace zips (`trace-<browser>-<scenario>.zip` alongside
   `video-<browser>-<scenario>.webm`), so a maintainer opens a failed
   run's artifacts and gets a matched pair per scenario without a
   mental mapping step.

IDB origin scope survives the switch — the same-context, same-origin
guarantee that made the persist pair work over `page.goto()` in M23
also works across `context.newPage()` in the same context. Verified
locally in all three browsers (see verification section).

## Browser applicability

The milestone brief recommended Chromium-only for M27, noting Firefox
and WebKit video capture "can be flakier". Empirically, all three
engines produced valid `WebM` (VP8 1280x720 25 fps) on the local
`M27_VIDEO=on` test — no per-engine flakiness, no per-engine flag
divergence. The workflow_dispatch input therefore applies to every
matrix cell rather than gating video per engine: opt-in captures all
three or none.

Rationale for keeping the input a single boolean rather than a
per-engine matrix parameter: if Chromium's video is enough to diagnose
a Chromium failure, the maintainer doesn't need Firefox / WebKit
videos at all; if the bug is engine-specific, they'll want the video
from *that* engine, and a single boolean gets them all three at
roughly the same cost.

## Cost analysis

Local run, 12 videos across 3 browsers × 4 scenarios:

| Browser  | 4 videos total | Per scenario |
| -------- | -------------- | ------------ |
| Chromium | ~150 KB        | 3-70 KB      |
| Firefox  | ~270 KB        | 6-100 KB     |
| WebKit   | ~265 KB        | 3-95 KB      |

Total across all three engines: ~700 KB per opt-in run — much smaller
than the M26 doc's initial ~30 MB estimate because each scenario
completes in ~100-300 ms and Playwright's WebM encoder stops recording
when the page closes. Even accounting for CI runners being 2-4x slower
than a warm laptop and multi-second scenarios, worst case is a few MB
per failed matrix cell, well under GitHub Actions' 500 MB / 7 day
retention window used in `m24-<browser>-logs`.

The reason to keep video opt-in despite the small measured size:
`persist-read` videos are tiny (3-6 KB) because the scenario finishes
almost instantly, but the *upper bound* on video size scales with
`M23_BROWSER_TIMEOUT_MS` (15 s default). A stuck scenario on a real
regression could sit at the timeout wall recording the whole 15 s at
720p, and doing that on every PR would generate needless artifact
churn.

## Failure-mode: videos flush on scenario failure

Playwright writes videos to disk when `context.close()` returns.
Verified with a forced timeout (`M23_BROWSER_TIMEOUT_MS=1`):

* All 4 scenarios timed out as expected.
* All 4 videos were flushed to `$LOG_DIR/videos/` — the driver's
  outer-scope `finally` around the scenario loop guarantees
  `context.close()` runs even when every scenario fails, and per-page
  `page.close()` calls in the scenario's inner `finally` mean each
  page's video is finalized independently.

## Artifact packaging

The M26 `m24-<browser>-logs` artifact continues to pack `$LOG_DIR`
(smoke.log, playwright-install logs, trace zips). Its glob is
extended to exclude `videos/` so the video payload doesn't get
uploaded twice.

The M27 `m27-<browser>-videos` artifact is uploaded only when both
conditions hold: the matrix cell failed AND `M27_VIDEO=on`. On a
routine push / pull_request build the second condition is false (the
env resolves to empty because `github.event.inputs.enable_video` is
unset on non-dispatch triggers) and no video upload step runs — no
noise in the "no files found" logs. On a workflow_dispatch re-run with
the box ticked, one video artifact per failing browser lands beside
the existing trace/log artifact.

## Using the videos

1. Re-run a failed workflow via **Run workflow** → tick
   `Capture WebM video (heavier artifact; opt-in on re-runs)`.
2. When the run fails again with video capture on, scroll to the
   **Artifacts** section of the run summary.
3. Download `m27-<browser>-videos.zip` for the failing browser.
4. Extract; each `.webm` file plays in Chrome/Firefox/Safari directly,
   or via `ffplay video-<browser>-<scenario>.webm` locally.
5. Cross-reference filenames with `smoke.log` from the sibling
   `m24-<browser>-logs.zip` — the scenario name is embedded in both,
   so the video for the failing scenario is one filename lookup away.

## Verification

* `actionlint .github/workflows/cross-browser.yml` — no findings.
* Baseline (`M27_VIDEO` unset):
  * `scripts/m24-cross-browser-e2e.sh` — 12/12 pass across chromium,
    firefox, webkit. No video directory created. Wrapper log gains
    a `[m24-e2e] video: off (dir=…)` one-liner; nothing else changes.
  * `scripts/m23-browser-smoke-e2e.sh` — 4/4 pass, "OK: all 4
    scenarios passed" line preserved.
  * `scripts/m11-cross-session-e2e.sh` — preflight bails at "patch
    0022 not applied", matching this worktree's uninitialised
    `upstream/zenoh` (identical to the M25/M26 landing notes).
* Video baseline (`M27_VIDEO=on`, all three browsers):
  * 12/12 pass, 12 `.webm` files produced. Total payload ~700 KB.
  * Every video probes as `codec_name=vp8 width=1280 height=720
    r_frame_rate=25/1` via `ffprobe`. Valid Playwright WebM format.
* Failure smoke (`M27_VIDEO=on M23_BROWSER_TIMEOUT_MS=1`):
  * All 4 scenarios timed out AND all 4 videos flushed — the driver's
    finally-block ordering (page.close in scenario finally,
    context.close in browser finally) is correct.

## M28 follow-up

**Failure-only video capture.** Today the workflow_dispatch input
records video for every scenario, and the artifact only uploads when
the cell fails — so on a passing re-run the ~700 KB of videos are
recorded, written, and then discarded. That's still cheap enough to
ignore, but a natural next step is to move the "was this a failure?"
decision into the driver: keep videos in a rolling buffer, delete them
on scenario success, only rename to the final `video-<browser>-<scenario>.webm`
path on failure. Playwright's `Video.saveAs` + `Video.delete` support
this directly and it would let the video artifact be small enough to
enable always-on the same way M26 traces are today. Deferred until
the trigger of always-on video (a CSS regression the trace filmstrip
missed) actually happens.
