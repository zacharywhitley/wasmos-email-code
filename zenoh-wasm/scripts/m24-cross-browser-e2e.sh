#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 24 — cross-browser real-browser `IndexedDBReplayStorage`
# smoke.
#
# Extends M23 by driving the same four scenarios across Chromium,
# Firefox, and WebKit via Playwright's uniform launcher API.
# Backward-compatible: with no `M24_BROWSERS` set the driver defaults to
# Chromium only, which is exactly the M23 behaviour. Any of the three
# engines can be selected in isolation or combined comma-separated:
#
#     M24_BROWSERS=chromium
#     M24_BROWSERS=firefox
#     M24_BROWSERS=chromium,firefox
#     M24_BROWSERS=chromium,firefox,webkit
#
# The M23 script (`scripts/m23-browser-smoke-e2e.sh`) is kept as the
# "minimum viable smoke" default (fast Chromium-only). M24's runner adds
# the extra `npx playwright install` steps for Firefox and WebKit.
#
# Prerequisites (checked at startup):
#   * Node.js >= 22.4 (for global fetch and top-level await).
#   * npm.
#   * Playwright browsers installed. If any of chromium/firefox/webkit
#     is missing from the Playwright cache the script will run
#     `npx playwright install <name>` — Firefox is ~150 MB, WebKit is
#     ~200 MB on first fetch; cache these in CI.
#
# Environment overrides (forwarded to browser-indexeddb-smoke.mjs):
#   M24_BROWSERS               — comma-separated engines to run
#                                (default: chromium,firefox,webkit)
#   M23_BROWSER_TIMEOUT_MS     — per-scenario wait (default 15000)
#   M23_HEADLESS               — "0" to see the browsers
#   M23_RUN_ID                 — override run identifier
#   M23_PORT                   — force static-server port
#   M24_SKIP_PLAYWRIGHT_INSTALL — "1" to skip `playwright install`
#                                 even if browsers look missing (CI
#                                 path where a wrapper handles installs)
#   M26_TRACE                  — "on" to record a Playwright trace per
#                                scenario. Traces land in $LOG_DIR as
#                                `trace-<browser>-<scenario>.zip` and are
#                                opened at https://trace.playwright.dev/
#                                (or via `npx playwright show-trace`).
#                                Default off — M23/M24 callers unchanged.
#   M27_VIDEO                  — "on" to capture a WebM video per
#                                scenario. Videos land in
#                                $LOG_DIR/videos/ as
#                                `video-<browser>-<scenario>.webm` and
#                                the CI workflow uploads that directory
#                                as a distinct artifact (kept separate
#                                from smaller trace zips). Default off.
#                                M28 semantic change: only FAILED
#                                scenarios produce a .webm artifact.
#                                Passing scenarios record into a hidden
#                                rolling-buffer subdir under $M27_VIDEO_DIR
#                                and get deleted the instant the scenario
#                                returns ok — so a green run with video
#                                ON produces zero video bytes.
#
# Exit codes:
#   0 — every browser passed every scenario.
#   1 — one or more browser/scenario pairs failed.
#   2 — preflight (Node / npm / Playwright install) failed.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m24-cross-browser-XXXXXX)}"
: "${M24_SKIP_PLAYWRIGHT_INSTALL:=}"
: "${M24_BROWSERS:=chromium,firefox,webkit}"
: "${M26_TRACE:=}"
: "${M27_VIDEO:=}"
export M24_BROWSERS
export M26_TRACE
export M27_VIDEO
# Route trace output into $LOG_DIR so the CI upload-artifact step packs
# them alongside smoke.log without needing a second upload block. Only
# meaningful when M26_TRACE=on; harmless (unread) otherwise. Absolute
# path so it survives the driver's `cd $PKG_DIR`.
export M26_TRACE_DIR="$LOG_DIR"
# M27 videos land in a dedicated subdir so the workflow's separate
# video upload step can grab only the .webm payload without dragging in
# smoke.log / trace zips a second time. Absolute path (same reason as
# M26_TRACE_DIR). Only used when M27_VIDEO=on.
export M27_VIDEO_DIR="$LOG_DIR/videos"

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m24-e2e] repo root:     $REPO_ROOT"
echo "[m24-e2e] package dir:   $PKG_DIR"
echo "[m24-e2e] log dir:       $LOG_DIR"
echo "[m24-e2e] browsers:      $M24_BROWSERS"
echo "[m24-e2e] trace:         ${M26_TRACE:-off} (dir=$M26_TRACE_DIR)"
echo "[m24-e2e] video:         ${M27_VIDEO:-off} (dir=$M27_VIDEO_DIR)"

# ---- preflight ------------------------------------------------------
echo "[m24-e2e] step 1: preflight"
for tool in node npm; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "  MISSING: $tool" >&2
        exit 2
    fi
    echo "  ok: $tool"
done

NODE_VER="$(node --version | sed 's/^v//')"
NODE_MAJOR="${NODE_VER%%.*}"
echo "  ok: node v${NODE_VER}"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  Node >= 22 required for the harness driver" >&2
    exit 2
fi

# Reject unknown browser names up front so we don't waste time
# installing / building only to bail in the driver.
IFS=',' read -r -a REQUESTED_BROWSERS <<< "$M24_BROWSERS"
for b in "${REQUESTED_BROWSERS[@]}"; do
    case "$b" in
        chromium|firefox|webkit) ;;
        "") ;;  # ignore trailing commas
        *)
            echo "  unknown browser: '$b' (expected chromium, firefox, or webkit)" >&2
            exit 2
            ;;
    esac
done

# ---- ensure npm deps + wrapper build --------------------------------
if [[ ! -d "${PKG_DIR}/node_modules" ]]; then
    echo "[m24-e2e] step 2a: npm install (missing node_modules)"
    (cd "$PKG_DIR" && npm install) 2>&1 | tee "$LOG_DIR/npm-install.log"
else
    echo "[m24-e2e] step 2a: node_modules present — skip npm install"
fi

if [[ ! -e "${PKG_DIR}/node_modules/@playwright/test/package.json" ]]; then
    echo "[m24-e2e] step 2b: installing @playwright/test devDep"
    (cd "$PKG_DIR" && npm install --save-dev '@playwright/test') 2>&1 | tee "$LOG_DIR/npm-install-playwright.log"
fi

if [[ ! -f "${PKG_DIR}/dist/replay-storage-indexeddb.js" ]]; then
    echo "[m24-e2e] step 2c: npm run build (missing dist)"
    (cd "$PKG_DIR" && npm run build) 2>&1 | tee "$LOG_DIR/npm-build.log"
else
    echo "[m24-e2e] step 2c: dist/replay-storage-indexeddb.js present — skip build"
fi

# ---- ensure requested browsers are installed ------------------------
# `playwright install <name>` is idempotent: if the browser is already
# cached under ~/Library/Caches/ms-playwright (or PLAYWRIGHT_BROWSERS_PATH)
# it reports "installed" and exits ~0 without a re-download.
#
# Firefox: ~150 MB first time. WebKit: ~200 MB first time — Playwright
# ships an Apple-signed WebKit binary on macOS.
#
# Skip via M24_SKIP_PLAYWRIGHT_INSTALL=1 if the caller manages installs
# externally (e.g. a container base image).
if [[ -z "$M24_SKIP_PLAYWRIGHT_INSTALL" ]]; then
    for b in "${REQUESTED_BROWSERS[@]}"; do
        [[ -z "$b" ]] && continue
        echo "[m24-e2e] step 2d[$b]: playwright install $b (idempotent)"
        (cd "$PKG_DIR" && npx --yes playwright install "$b") 2>&1 \
            | tee "$LOG_DIR/playwright-install-${b}.log" | tail -3 || {
            echo "  playwright install $b FAILED — see $LOG_DIR/playwright-install-${b}.log" >&2
            exit 2
        }
    done
else
    echo "[m24-e2e] step 2d: M24_SKIP_PLAYWRIGHT_INSTALL set — trusting caller-managed install"
fi

# ---- run smoke ------------------------------------------------------
SMOKE_LOG="$LOG_DIR/smoke.log"
echo "[m24-e2e] step 3: run browser-indexeddb-smoke.mjs (log=$SMOKE_LOG)"
set +e
(cd "$PKG_DIR" && node scripts/browser-indexeddb-smoke.mjs) 2>&1 | tee "$SMOKE_LOG"
SMOKE_RC=${PIPESTATUS[0]}
set -e

# Expected pass count = 4 scenarios * N browsers.
EXPECTED_BROWSER_COUNT=0
for b in "${REQUESTED_BROWSERS[@]}"; do
    [[ -z "$b" ]] && continue
    EXPECTED_BROWSER_COUNT=$((EXPECTED_BROWSER_COUNT + 1))
done
EXPECTED_PASSES=$((4 * EXPECTED_BROWSER_COUNT))

echo "[m24-e2e] step 4: verify (smoke exit=$SMOKE_RC, expected=$EXPECTED_PASSES passes)"
if [[ "$SMOKE_RC" -eq 0 ]] && \
    grep -q "OK: all ${EXPECTED_PASSES}/${EXPECTED_PASSES} scenarios passed" "$SMOKE_LOG"; then
    echo
    echo "m24 cross-browser smoke OK (${EXPECTED_PASSES}/${EXPECTED_PASSES} across ${EXPECTED_BROWSER_COUNT} browser(s))"
    echo "logs preserved: $LOG_DIR"
    exit 0
fi

echo "FAIL: m24 cross-browser smoke (rc=$SMOKE_RC)" >&2
echo "logs preserved: $LOG_DIR" >&2
exit "${SMOKE_RC:-1}"
