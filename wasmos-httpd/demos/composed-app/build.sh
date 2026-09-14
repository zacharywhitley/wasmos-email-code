#!/usr/bin/env bash
# One-command build for the composed-app demo.
#
# Single-stage composition pipeline (post-Improvement-#1):
#
#   `wasmos compose` (compose-core wac-graph path):
#     plan.json wires the router (as root) to the three real leaf apps
#     directly. Each leaf exports the stock
#     `wasi:http/incoming-handler@0.2.12`; each binding carries a
#     `rename` target that tells compose-core to match that export
#     against the router's custom-named handler import
#     (wasmos:composed-app/{static,axum,proxy}-handler@0.1.0) instead
#     of by interface identity. The wac_types::SubtypeChecker still
#     enforces structural compatibility — same fn shape, same resource
#     identities — so the wiring is safe.
#
# Historical note: the previous pipeline compiled three per-leaf
# adapter cdylibs under `adapters/`, ran `wac plug adapter+app` for
# each pair to erase the interface-identity collision, then invoked
# `wasmos compose` on the fused artifacts. See docs/upstream/compose-
# core-changes.md and the pre-Improvement-#1 build.sh in git history
# for the details. The adapter tree is now unreachable — the
# `binding.rename` primitive replaces it.
#
# Steps (in order — each fails fast on the first error):
#
#   1. Build the three real leaf apps (`wasmos-app-static`,
#      `wasmos-app-axum`, `wasmos-app-proxy`) as wasm32-wasip2
#      components from the root workspace.
#   2. Build the router leaf under `router/` (standalone crate).
#   3. Build `wasmos-cli` with `--features compose` so the
#      `wasmos compose` subcommand is available.
#   4. Regenerate `plan.json` with real SHA-256 digests for the router
#      and the freshly-built leaves. (PlanValidator rejects any
#      component whose plan digest doesn't match its bytes, so digests
#      are computed at build time.)
#   5. Run `wasmos compose plan.json -o dist/composed.wasm
#      --blob-dir dist/blobs` and print the resulting size + digest.
#
# Run:   ./build.sh
# Then:  ./smoke.sh
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$HERE/../.." && pwd)"
cd "$HERE"

# --- prerequisites ---------------------------------------------------
if ! command -v python3 >/dev/null 2>&1; then
  echo "error: python3 required for plan.json regeneration" >&2
  exit 127
fi

if ! rustup target list --installed 2>/dev/null | grep -qx wasm32-wasip2; then
  echo "info: adding wasm32-wasip2 target via rustup" >&2
  rustup target add wasm32-wasip2
fi

# --- 1. build the three real leaf apps -------------------------------
# All three live in the root workspace at $REPO_ROOT/crates/app-*. We
# invoke cargo with an explicit --manifest-path so this script works
# from any cwd.
echo "==> building wasmos-app-static (wasm32-wasip2)"
cargo build --release -p wasmos-app-static --target wasm32-wasip2 \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null

echo "==> building wasmos-app-axum (wasm32-wasip2)"
cargo build --release -p wasmos-app-axum --target wasm32-wasip2 \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null

echo "==> building wasmos-app-proxy (wasm32-wasip2)"
cargo build --release -p wasmos-app-proxy --target wasm32-wasip2 \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null

APP_STATIC="$REPO_ROOT/target/wasm32-wasip2/release/wasmos-app-static.wasm"
APP_AXUM="$REPO_ROOT/target/wasm32-wasip2/release/wasmos-app-axum.wasm"
APP_PROXY="$REPO_ROOT/target/wasm32-wasip2/release/wasmos-app-proxy.wasm"

# --- 2. build the router leaf ----------------------------------------
# Standalone crate — has its own [workspace] table in Cargo.toml, so
# `cargo build` here does NOT touch the root workspace's build graph.
echo "==> building composed-app-router (wasm32-wasip2)"
(cd "$HERE/router" && cargo build --release --target wasm32-wasip2 >/dev/null)

ROUTER="$HERE/router/target/wasm32-wasip2/release/composed_app_router.wasm"

for f in "$APP_STATIC" "$APP_AXUM" "$APP_PROXY" "$ROUTER"; do
  [[ -s "$f" ]] || { echo "error: expected $f but it's missing or empty" >&2; exit 1; }
done

# --- 3. build wasmos-cli --features compose --------------------------
WASMOS="$REPO_ROOT/target/release/wasmos"
# Detect a missing `compose` subcommand and rebuild in that case. A
# plain `test -x $WASMOS` would false-positive on a build that predates
# the compose feature; testing for the subcommand catches the drift.
if ! "$WASMOS" compose --help >/dev/null 2>&1; then
  echo "==> building wasmos-cli --features compose (release)"
  cargo build --release -p wasmos-cli --features compose \
      --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null
fi
[[ -x "$WASMOS" ]] || { echo "error: wasmos not built at $WASMOS" >&2; exit 1; }

# --- 4. regenerate plan.json with real digests -----------------------
# The plan's providers are the REAL leaf apps — each exports the stock
# wasi:http/incoming-handler@0.2.12, and each binding carries a
# `rename` target so compose-core wires that stock export into the
# router's custom-named handler import.
echo "==> regenerating plan.json with current wasm digests"
python3 - "$APP_STATIC" "$APP_AXUM" "$APP_PROXY" "$ROUTER" <<'PY' > plan.json
import sys, json, hashlib

def sha256_bytes(path):
    with open(path, "rb") as f:
        return list(hashlib.sha256(f.read()).digest())

static_p, axum_p, proxy_p, router_p = sys.argv[1:]

# compose-core's PlanValidator requires components to be listed in
# canonical (ascending id) order so plan digests are content-defined
# — sort the list before emitting rather than hand-ordering it (which
# reads oddly and drifts if any id changes).
components = sorted(
    [
        {
            "id": "wasmos:composed-app-router",
            "digest": sha256_bytes(router_p),
            "source": f"file://{router_p}",
        },
        {
            "id": "wasmos:app-static",
            "digest": sha256_bytes(static_p),
            "source": f"file://{static_p}",
        },
        {
            "id": "wasmos:app-axum",
            "digest": sha256_bytes(axum_p),
            "source": f"file://{axum_p}",
        },
        {
            "id": "wasmos:app-proxy",
            "digest": sha256_bytes(proxy_p),
            "source": f"file://{proxy_p}",
        },
    ],
    key=lambda c: c["id"],
)

plan = {
    "version": "1",
    "root": "wasmos:composed-app-router",
    "components": components,
    "bindings": [
        # Each leaf's real export is `wasi:http/incoming-handler@0.2.12`.
        # `rename` tells compose-core's wac-graph wiring loop to look up
        # the socket import by the target name instead of the plug's own
        # export name, side-stepping the interface-identity collision
        # that used to force a per-leaf adapter cdylib.
        {
            "consumer_id": "wasmos:composed-app-router",
            "import_name": "wasmos:composed-app/static-handler@0.1.0",
            "provider_id": "wasmos:app-static",
            "export_name": "wasi:http/incoming-handler@0.2.12",
            "rename": "wasmos:composed-app/static-handler@0.1.0",
        },
        {
            "consumer_id": "wasmos:composed-app-router",
            "import_name": "wasmos:composed-app/axum-handler@0.1.0",
            "provider_id": "wasmos:app-axum",
            "export_name": "wasi:http/incoming-handler@0.2.12",
            "rename": "wasmos:composed-app/axum-handler@0.1.0",
        },
        {
            "consumer_id": "wasmos:composed-app-router",
            "import_name": "wasmos:composed-app/proxy-handler@0.1.0",
            "provider_id": "wasmos:app-proxy",
            "export_name": "wasi:http/incoming-handler@0.2.12",
            "rename": "wasmos:composed-app/proxy-handler@0.1.0",
        },
    ],
    "secrets": [],
    "policy": {
        "determinism": "relaxed",
        "capabilities": [],
        "limits": {},
    },
}
json.dump(plan, sys.stdout, indent=2)
PY

# --- 5. compose via wasmos -------------------------------------------
# Fresh blob dir each run so we exercise the ingest path end-to-end (no
# emit-cache hits). compose-core re-ingests every source into the CAS
# and re-runs wac-graph under the hood.
BLOB_DIR="$HERE/dist/blobs"
OUT="$HERE/dist/composed.wasm"
mkdir -p "$HERE/dist"
rm -rf "$BLOB_DIR"

echo "==> composing via wasmos compose"
"$WASMOS" compose plan.json -o "$OUT" --blob-dir "$BLOB_DIR"

# --- 6. report -------------------------------------------------------
SIZE=$(wc -c <"$OUT" | tr -d ' ')
DIGEST=$(shasum -a 256 "$OUT" | awk '{print $1}')
echo ""
echo "composed artifact: $OUT"
echo "  size    $SIZE bytes"
echo "  sha256  $DIGEST"
echo ""
echo "next: ./smoke.sh"
