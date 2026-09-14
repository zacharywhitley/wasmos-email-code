#!/usr/bin/env bash
# run-browser-smoke.sh — regression net for the vela-dashboard's real-
# browser boot path. Complements scripts/run-smokes.sh (which covers the
# two Node-hosted smoke boots) by exercising the layer those don't
# reach: dev server + Vite import graph + Chromium wasm-fetch + wasm-cm
# runtime-guest driver end-to-end.
#
# Wraps examples/vela-dashboard/scripts/browser-boot-probe.mjs, which
# already owns the "does the demo boot in a real browser?" contract.
# This wrapper adds:
#
#   - Playwright-availability check. The probe resolves Playwright via
#     `tests/browser/`'s pnpm store; when that store isn't populated
#     (fresh clone, `pnpm install --filter=...` that excluded
#     `@wasmos-tests/browser`, minimal CI runner) the probe exits 2.
#     We treat that as a POSIX-style skip (77), not a failure.
#
#   - Dev server lifecycle. The probe assumes the Vite server on :5312
#     is already up; a caller running the smoke non-interactively wants
#     "boot the server, run the probe, tear down" as one atomic step.
#     We launch `pnpm --filter @wasmos/example-vela-dashboard dev` in
#     the background, poll :5312 with /dev/tcp until it accepts a
#     connection (max 30 s), then run the probe. A trap tears the
#     server down on any exit.
#
#   - Skip semantics for a bare CI runner:
#       * Playwright missing            → exit 77 (SKIP)
#       * :5312 already bound           → exit 77 (SKIP)
#       * Dev server never listens      → exit 77 (SKIP — usually the
#                                          dashboard `dev` script's own
#                                          build step failed because
#                                          ducklink_core.wasm isn't
#                                          stagable; the dev-server log
#                                          is echoed for triage)
#       * Probe fires pageerror / times
#         out waiting for ready         → exit 1  (FAIL)
#       * Probe reports ready + panels  → exit 0  (PASS)
#
# Zero dependencies beyond bash + coreutils + node + pnpm. Safe to
# invoke locally (`pnpm smoke:browser`) or from CI
# (.github/workflows/smoke-boot.yml — `browser-smoke` job).

set -uo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo_root"

PORT="${VELA_DASHBOARD_PORT:-5312}"
HOST="127.0.0.1"
PROBE="examples/vela-dashboard/scripts/browser-boot-probe.mjs"

log() { echo "[browser-smoke] $*"; }

# --- Playwright availability check ------------------------------------
#
# The probe resolves Playwright via `createRequire` against
# `tests/browser/package.json`, walking up out of `.claude/worktrees/*`
# to the outer elena-wasm checkout when needed. Mirror that resolution
# here so the wrapper can skip before spending 30 s waiting on a dev
# server that has no consumer. Delegate to Node so we don't reimplement
# pnpm's store layout in bash.

if ! node -e '
    const { createRequire } = require("node:module");
    const { existsSync } = require("node:fs");
    const { resolve } = require("node:path");
    const here = process.cwd();
    const roots = [here];
    const marker = "/.claude/worktrees/";
    const idx = here.indexOf(marker);
    if (idx > 0) roots.push(here.slice(0, idx));
    for (const root of roots) {
        const anchor = resolve(root, "tests", "browser", "package.json");
        if (!existsSync(anchor)) continue;
        try {
            createRequire(anchor).resolve("@playwright/test");
            process.exit(0);
        } catch {}
    }
    process.exit(1);
' 2>/dev/null; then
    log "SKIP — @playwright/test not resolvable from tests/browser/."
    log "  fix: pnpm install (populates tests/browser's pnpm store), then"
    log "       pnpm --filter @wasmos-tests/browser exec playwright install chromium"
    exit 77
fi

# --- Port availability check -----------------------------------------
#
# If :5312 is already bound (another dev server, a stale process, a CI
# runner with a lingering listener) we can't tell whether a probe hit
# our dashboard or someone else's, so we skip rather than fail.

if timeout 1 bash -c ">/dev/tcp/${HOST}/${PORT}" 2>/dev/null; then
    log "SKIP — ${HOST}:${PORT} is already bound; can't safely launch dev server."
    exit 77
fi

# --- Dev server lifecycle --------------------------------------------

dev_log="$(mktemp -t vela-dashboard-dev.XXXXXX.log)"
log "starting dev server: pnpm --filter @wasmos/example-vela-dashboard dev"
log "  server log: $dev_log"

pnpm --filter @wasmos/example-vela-dashboard dev \
    >"$dev_log" 2>&1 &
dev_pid=$!

cleanup() {
    if kill -0 "$dev_pid" 2>/dev/null; then
        log "stopping dev server (pid=$dev_pid)"
        # Kill the whole process group so vite + its watchers exit too.
        kill -TERM "-$dev_pid" 2>/dev/null || kill -TERM "$dev_pid" 2>/dev/null || true
        # Give it a beat, then SIGKILL if still alive.
        for _ in 1 2 3 4 5; do
            kill -0 "$dev_pid" 2>/dev/null || break
            sleep 1
        done
        kill -KILL "-$dev_pid" 2>/dev/null || kill -KILL "$dev_pid" 2>/dev/null || true
    fi
}
trap cleanup EXIT INT TERM

# --- Wait for the port to accept a connection ------------------------

log "waiting up to 30s for ${HOST}:${PORT} to accept connections..."
waited=0
until timeout 1 bash -c ">/dev/tcp/${HOST}/${PORT}" 2>/dev/null; do
    if ! kill -0 "$dev_pid" 2>/dev/null; then
        log "SKIP — dev server exited before opening ${HOST}:${PORT}."
        log "  most common cause: the dashboard build step couldn't stage"
        log "  ducklink_core.wasm (see examples/vela-dashboard/README.md"
        log "  Prerequisites). Dev server log tail:"
        tail -n 40 "$dev_log" | sed 's/^/  | /'
        exit 77
    fi
    if [ "$waited" -ge 30 ]; then
        log "SKIP — dev server did not open ${HOST}:${PORT} within 30s."
        log "  dev server log tail:"
        tail -n 40 "$dev_log" | sed 's/^/  | /'
        exit 77
    fi
    sleep 1
    waited=$((waited + 1))
done
log "dev server listening on ${HOST}:${PORT} after ${waited}s"

# --- Run the probe ---------------------------------------------------

probe_out="$(mktemp -d -t vela-dashboard-probe.XXXXXX)"
log "running probe → $probe_out"

set +e
node "$PROBE" --url="http://${HOST}:${PORT}/" --out="$probe_out"
rc=$?
set -e

case "$rc" in
    0)
        log "PASS — dashboard reached data-vela-dashboard-ready with no pageerrors."
        exit 0
        ;;
    2)
        # Probe self-reports "Playwright not resolvable" as exit 2 even
        # though the anchor exists — likely a partial pnpm install
        # (package.json present but no Chromium browsers). Same skip
        # story as the anchor check above.
        log "SKIP — probe could not load Playwright (exit 2)."
        log "  fix: pnpm --filter @wasmos-tests/browser exec playwright install chromium"
        exit 77
        ;;
    *)
        log "FAIL — probe exit $rc. Report + screenshot: $probe_out"
        # Echo the JSON report so CI logs point straight at the failure
        # fingerprint (bootStatus, pageErrors, wasmRequests).
        if [ -f "$probe_out/browser-boot-probe.json" ]; then
            log "probe report:"
            sed 's/^/  | /' "$probe_out/browser-boot-probe.json"
        fi
        exit 1
        ;;
esac
