#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 18 — Vite / Webpack / esbuild bundler examples end-to-end.
#
# For each of the three bundler examples under
#   crates/zenoh-wasm-npm-package/examples/bundlers/{vite,webpack,esbuild}/
# this script:
#   1. Ensures the wrapper package is built (dist/ exists).
#   2. Runs `npm install` in the example dir.
#   3. Runs `npm run build`.
#   4. Serves the built dist/ via a static file server.
#   5. Drives Firefox headless (via geckodriver) to open the page
#      pointed at a live zenohd, and waits for `#status=ok`.
#   6. Records bundle sizes and pass/fail per stage.
#
# Prerequisites (checked at startup):
#   * cargo (optional — only if zenohd needs building)
#   * Node.js >= 22.4 (for global WebSocket + JSPI)
#   * npm
#   * geckodriver + Firefox (macOS: /Applications/Firefox.app;
#     Linux: firefox on PATH). Set SKIP_BROWSER=1 to skip.
#
# Environment overrides:
#   ZENOH_WS_PORT   — default 7460 (avoids clashing with M7/M9/M16-a)
#   GECKODRIVER_PORT — default 4459
#   SKIP_BROWSER    — set to non-empty to skip Firefox tests
#   SKIP_INSTALL    — reuse existing node_modules if present
#   ONLY            — one of "vite", "webpack", "esbuild" to run just one
#   LOG_DIR         — where per-bundler logs land
#
# Exit codes:
#   0 — all requested bundlers passed
#   1 — a build/serve/browser assertion failed
#   2 — preflight failure
#   3 — wrapper package not built and cannot be built

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7460}"
: "${GECKODRIVER_PORT:=4459}"
: "${GECKODRIVER:=$(command -v geckodriver || true)}"
: "${LOG_DIR:=$(mktemp -d -t m18-e2e-XXXXXX)}"
: "${SKIP_BROWSER:=}"
: "${SKIP_INSTALL:=}"
: "${ONLY:=}"
: "${BROWSER_TIMEOUT_MS:=45000}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m18-e2e] repo root:        $REPO_ROOT"
echo "[m18-e2e] package dir:      $PKG_DIR"
echo "[m18-e2e] zenoh ws url:     $ZENOH_WS_URL"
echo "[m18-e2e] log dir:          $LOG_DIR"

# ---- preflight ----
echo "[m18-e2e] step 1: preflight"
for tool in node npm; do
    command -v "$tool" >/dev/null 2>&1 || { echo "  MISSING: $tool" >&2; exit 2; }
    echo "  ok: $tool"
done
NODE_VER="$(node --version | sed 's/^v//')"
NODE_MAJOR="${NODE_VER%%.*}"
echo "  ok: node v${NODE_VER}"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  Node >= 22 required for JSPI + WebSocket" >&2
    exit 2
fi

if [[ -z "$SKIP_BROWSER" ]]; then
    if [[ -z "$GECKODRIVER" ]]; then
        echo "  WARN: geckodriver missing — skipping browser tests" >&2
        SKIP_BROWSER=1
    else
        echo "  ok: geckodriver ($GECKODRIVER)"
    fi
fi

# ---- wrapper built? ----
if [[ ! -f "$PKG_DIR/dist/index.js" ]]; then
    echo "[m18-e2e] step 2: wrapper dist/ missing — running npm install + build"
    (cd "$PKG_DIR" && npm install --no-audit --no-fund && npm run build) || {
        echo "  FAIL: could not build wrapper" >&2
        exit 3
    }
else
    echo "[m18-e2e] step 2: wrapper dist/ present"
fi

# ---- zenohd ----
ZENOHD_BIN="$REPO_ROOT/upstream/zenoh/target/release/zenohd"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m18-e2e] zenohd missing at $ZENOHD_BIN" >&2
    echo "  build with: cargo build --release --package zenohd \\" >&2
    echo "              --manifest-path upstream/zenoh/Cargo.toml" >&2
    echo "  or symlink from a repo where it exists." >&2
    exit 2
fi

ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m18-e2e] step 3: start zenohd (ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="info" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!

GECKODRIVER_PID=""
SERVE_PID=""
cleanup() {
    local rc=$?
    if [[ -n "${SERVE_PID:-}" ]] && kill -0 "$SERVE_PID" 2>/dev/null; then
        kill "$SERVE_PID" 2>/dev/null || true
        wait "$SERVE_PID" 2>/dev/null || true
    fi
    if [[ -n "${ZENOHD_PID:-}" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    if [[ -n "${GECKODRIVER_PID:-}" ]] && kill -0 "$GECKODRIVER_PID" 2>/dev/null; then
        kill "$GECKODRIVER_PID" 2>/dev/null || true
        wait "$GECKODRIVER_PID" 2>/dev/null || true
    fi
    echo "[m18-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

for _ in $(seq 1 100); do
    grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null && break
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m18-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m18-e2e]   zenohd ready (pid=$ZENOHD_PID)"

# ---- geckodriver ----
if [[ -z "$SKIP_BROWSER" ]]; then
    GECKODRIVER_LOG="$LOG_DIR/geckodriver.log"
    echo "[m18-e2e] step 4: start geckodriver on :${GECKODRIVER_PORT}"
    "$GECKODRIVER" -p "$GECKODRIVER_PORT" > "$GECKODRIVER_LOG" 2>&1 &
    GECKODRIVER_PID=$!
    for _ in $(seq 1 30); do
        if curl -sS "http://127.0.0.1:${GECKODRIVER_PORT}/status" >/dev/null 2>&1; then
            break
        fi
        sleep 0.2
    done
    if ! curl -sS "http://127.0.0.1:${GECKODRIVER_PORT}/status" >/dev/null 2>&1; then
        echo "[m18-e2e] geckodriver never responded" >&2
        exit 4
    fi
    echo "[m18-e2e]   geckodriver ready (pid=$GECKODRIVER_PID)"
fi

# ---- helpers ----
BUNDLERS=(vite webpack esbuild)
if [[ -n "$ONLY" ]]; then
    BUNDLERS=("$ONLY")
fi

pass_summary=()
fail_summary=()

run_bundler() {
    local name="$1"
    local dir="$PKG_DIR/examples/bundlers/$name"
    local build_log="$LOG_DIR/$name.build.log"
    local browser_log="$LOG_DIR/$name.browser.log"

    if [[ ! -d "$dir" ]]; then
        echo "[m18-e2e] $name: DIR MISSING at $dir"
        fail_summary+=("$name: dir missing")
        return 1
    fi

    echo
    echo "===== $name ====="
    echo "[$name] install"
    if [[ -z "$SKIP_INSTALL" ]] || [[ ! -d "$dir/node_modules" ]]; then
        (cd "$dir" && npm install --no-audit --no-fund) >"$build_log" 2>&1 || {
            echo "  install FAIL — see $build_log"
            tail -20 "$build_log"
            fail_summary+=("$name: install")
            return 1
        }
    else
        echo "  (skipped — node_modules present, SKIP_INSTALL set)"
    fi
    echo "[$name] build"
    (cd "$dir" && npm run build) >>"$build_log" 2>&1 || {
        echo "  build FAIL — see $build_log"
        tail -20 "$build_log"
        fail_summary+=("$name: build")
        return 1
    }

    # size report — sum of all .wasm and .js sizes in dist/
    local dist_dir="$dir/dist"
    if [[ ! -d "$dist_dir" ]]; then
        echo "  dist/ MISSING after build"
        fail_summary+=("$name: dist missing")
        return 1
    fi

    local total=0
    local wasm_total=0
    local js_total=0
    for f in $(find "$dist_dir" -type f -name '*.wasm'); do
        local sz
        sz=$(wc -c <"$f" | tr -d ' ')
        total=$((total + sz))
        wasm_total=$((wasm_total + sz))
    done
    for f in $(find "$dist_dir" -type f -name '*.js'); do
        local sz
        sz=$(wc -c <"$f" | tr -d ' ')
        total=$((total + sz))
        js_total=$((js_total + sz))
    done
    printf "  size:   wasm=%d bytes  js=%d bytes  total=%d bytes\n" \
        "$wasm_total" "$js_total" "$total"

    # ---- browser test ----
    if [[ -n "$SKIP_BROWSER" ]]; then
        echo "  (skipping browser test — SKIP_BROWSER set)"
        pass_summary+=("$name: build")
        return 0
    fi

    # Serve dist/ with a tiny Node static server.
    local port
    port=$(node -e "const s=require('net').createServer();s.listen(0,()=>{console.log(s.address().port);s.close()})")
    local server_log="$LOG_DIR/$name.server.log"
    node "$REPO_ROOT/scripts/m18-static-server.mjs" "$dist_dir" "$port" \
        >"$server_log" 2>&1 &
    SERVE_PID=$!
    for _ in $(seq 1 30); do
        if curl -sS "http://127.0.0.1:${port}/index.html" -o /dev/null >/dev/null 2>&1; then
            break
        fi
        sleep 0.1
    done

    local page_url="http://127.0.0.1:${port}/index.html?ws=${ZENOH_WS_URL}"
    echo "  browser: $page_url"

    node "$REPO_ROOT/scripts/m18-browser-driver.mjs" \
        --url "$page_url" \
        --geckodriver "http://127.0.0.1:${GECKODRIVER_PORT}" \
        --timeout "$BROWSER_TIMEOUT_MS" \
        >"$browser_log" 2>&1
    local rc=$?

    kill "$SERVE_PID" 2>/dev/null || true
    wait "$SERVE_PID" 2>/dev/null || true
    SERVE_PID=""

    if [[ $rc -ne 0 ]]; then
        echo "  browser FAIL — see $browser_log"
        tail -30 "$browser_log"
        fail_summary+=("$name: browser")
        return 1
    fi
    echo "  browser OK — session opened + put + sub round-trip"
    pass_summary+=("$name: build + browser")
    return 0
}

set +e
for name in "${BUNDLERS[@]}"; do
    run_bundler "$name" || true
done

# ---- importmap (no bundler) ----
if [[ -z "$ONLY" || "$ONLY" == "importmap" ]]; then
    echo
    echo "===== importmap (no bundler) ====="
    if [[ -n "$SKIP_BROWSER" ]]; then
        echo "  (skipping — SKIP_BROWSER set)"
    else
        # The importmap page lives at examples/importmap-hello.html and
        # references /dist/... and /node_modules/... — so the static
        # server must be rooted at the PACKAGE root, not any bundler's
        # dist/.
        port=$(node -e "const s=require('net').createServer();s.listen(0,()=>{console.log(s.address().port);s.close()})")
        server_log="$LOG_DIR/importmap.server.log"
        browser_log="$LOG_DIR/importmap.browser.log"
        node "$REPO_ROOT/scripts/m18-static-server.mjs" "$PKG_DIR" "$port" \
            >"$server_log" 2>&1 &
        SERVE_PID=$!
        for _ in $(seq 1 30); do
            if curl -sS "http://127.0.0.1:${port}/examples/importmap-hello.html" -o /dev/null >/dev/null 2>&1; then
                break
            fi
            sleep 0.1
        done
        page_url="http://127.0.0.1:${port}/examples/importmap-hello.html?ws=${ZENOH_WS_URL}"
        echo "  browser: $page_url"
        node "$REPO_ROOT/scripts/m18-browser-driver.mjs" \
            --url "$page_url" \
            --geckodriver "http://127.0.0.1:${GECKODRIVER_PORT}" \
            --timeout "$BROWSER_TIMEOUT_MS" \
            >"$browser_log" 2>&1
        rc=$?
        kill "$SERVE_PID" 2>/dev/null || true
        wait "$SERVE_PID" 2>/dev/null || true
        SERVE_PID=""
        if [[ $rc -eq 0 ]]; then
            echo "  importmap OK — no bundler needed"
            pass_summary+=("importmap: bundler-less")
        else
            echo "  importmap FAIL — see $browser_log"
            tail -30 "$browser_log"
            fail_summary+=("importmap: bundler-less")
        fi
    fi
fi
set -e

echo
echo "===== summary ====="
for line in "${pass_summary[@]}"; do
    echo "  PASS  $line"
done
for line in "${fail_summary[@]}"; do
    echo "  FAIL  $line"
done

total=${#pass_summary[@]}
if [[ ${#fail_summary[@]} -eq 0 ]]; then
    echo
    echo "m18-bundlers-e2e OK: ${total} steps passed"
    exit 0
fi

echo
echo "m18-bundlers-e2e FAILED: ${#fail_summary[@]} bundler(s) failed"
exit 1
