#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 23 — real-browser `IndexedDBReplayStorage` smoke.
#
# Drives `crates/zenoh-wasm-npm-package/examples/browser-indexeddb-harness.html`
# through headless Chromium via `@playwright/test`, running four
# scenarios (round-trip + cap, persist-write, persist-read, TTL) to
# catch bugs that `fake-indexeddb` cannot (real transaction lifecycle,
# async-iterator boundary behaviour, and persistence across
# `page.goto`).
#
# This is the M21-verify punch-list item #7 landing: "Real-browser
# IndexedDBReplayStorage smoke".
#
# Prerequisites (checked at startup):
#   * Node.js >= 22.4 (for global fetch and top-level await).
#   * npm.
#   * Playwright + Chromium installed. If `@playwright/test` is missing
#     from node_modules, the script runs `npm install`. If Chromium
#     itself is missing, the script runs `npx playwright install
#     chromium` — this downloads ~150 MB on first use; cache it in CI.
#
# Environment overrides (forwarded to browser-indexeddb-smoke.mjs):
#   M23_BROWSER_TIMEOUT_MS   — per-scenario wait (default 15000)
#   M23_HEADLESS             — "0" to see the browser
#   M23_RUN_ID               — override run identifier
#   M23_PORT                 — force static-server port
#   M23_SKIP_PLAYWRIGHT_INSTALL — "1" to skip `playwright install chromium`
#                                even if the browser looks missing (CI
#                                path where a wrapper handles installs)
#
# Exit codes:
#   0 — all four scenarios passed.
#   1 — one or more scenarios failed.
#   2 — preflight (Node / npm / Playwright install) failed.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m23-browser-smoke-XXXXXX)}"
: "${M23_SKIP_PLAYWRIGHT_INSTALL:=}"

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m23-e2e] repo root:     $REPO_ROOT"
echo "[m23-e2e] package dir:   $PKG_DIR"
echo "[m23-e2e] log dir:       $LOG_DIR"

# ---- preflight ------------------------------------------------------
echo "[m23-e2e] step 1: preflight"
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

# ---- ensure npm deps + wrapper build --------------------------------
if [[ ! -d "${PKG_DIR}/node_modules" ]]; then
    echo "[m23-e2e] step 2a: npm install (missing node_modules)"
    (cd "$PKG_DIR" && npm install) 2>&1 | tee "$LOG_DIR/npm-install.log"
else
    echo "[m23-e2e] step 2a: node_modules present — skip npm install"
fi

if [[ ! -e "${PKG_DIR}/node_modules/@playwright/test/package.json" ]]; then
    echo "[m23-e2e] step 2b: installing @playwright/test devDep"
    (cd "$PKG_DIR" && npm install --save-dev '@playwright/test') 2>&1 | tee "$LOG_DIR/npm-install-playwright.log"
fi

if [[ ! -f "${PKG_DIR}/dist/replay-storage-indexeddb.js" ]]; then
    echo "[m23-e2e] step 2c: npm run build (missing dist)"
    (cd "$PKG_DIR" && npm run build) 2>&1 | tee "$LOG_DIR/npm-build.log"
else
    echo "[m23-e2e] step 2c: dist/replay-storage-indexeddb.js present — skip build"
fi

# ---- ensure Chromium is installed ------------------------------------
# Playwright ships a `playwright install` command. Running it is
# idempotent: if the browser is already cached under
# ~/Library/Caches/ms-playwright (or PLAYWRIGHT_BROWSERS_PATH) it
# reports "installed" and exits ~0 without a re-download.
#
# In CI where the runner has no cache: expect ~50-150 MB first time
# and cache the ms-playwright directory to skip subsequent downloads.
#
# Skip via M23_SKIP_PLAYWRIGHT_INSTALL=1 if the caller manages
# installs externally (e.g. a container base image).
if [[ -z "$M23_SKIP_PLAYWRIGHT_INSTALL" ]]; then
    echo "[m23-e2e] step 2d: playwright install chromium (idempotent)"
    (cd "$PKG_DIR" && npx --yes playwright install chromium) 2>&1 \
        | tee "$LOG_DIR/playwright-install.log" | tail -3 || {
        echo "  playwright install chromium FAILED — see $LOG_DIR/playwright-install.log" >&2
        exit 2
    }
else
    echo "[m23-e2e] step 2d: M23_SKIP_PLAYWRIGHT_INSTALL set — trusting caller-managed install"
fi

# ---- run smoke ------------------------------------------------------
SMOKE_LOG="$LOG_DIR/smoke.log"
echo "[m23-e2e] step 3: run browser-indexeddb-smoke.mjs (log=$SMOKE_LOG)"
set +e
(cd "$PKG_DIR" && node scripts/browser-indexeddb-smoke.mjs) 2>&1 | tee "$SMOKE_LOG"
SMOKE_RC=${PIPESTATUS[0]}
set -e

echo "[m23-e2e] step 4: verify (smoke exit=$SMOKE_RC)"
if [[ "$SMOKE_RC" -eq 0 ]] && grep -q "OK: all 4 scenarios passed" "$SMOKE_LOG"; then
    echo
    echo "m23 browser smoke OK"
    echo "logs preserved: $LOG_DIR"
    exit 0
fi

echo "FAIL: m23 browser smoke (rc=$SMOKE_RC)" >&2
echo "logs preserved: $LOG_DIR" >&2
exit "${SMOKE_RC:-1}"
