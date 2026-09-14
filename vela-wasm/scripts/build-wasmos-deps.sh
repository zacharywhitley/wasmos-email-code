#!/usr/bin/env bash
# Build the @wasmos/* packages elena's host-component + dataset-ducklink
# depend on via file: (../../wasmos/packages/runtime-guest-bridge +
# transitive wasi-plugins). Runs as elena's postinstall so a fresh
# clone of elena works without needing the developer to run
# `pnpm build` in the sibling wasmos repo first.
#
# No-op when:
# - the sibling wasmos repo isn't present (this scripts drops a
#   warning and exits 0 so elena installs on machines without wasmos
#   still complete — the consuming packages will fail at build time
#   with a clear "module not found" error).
# - both dist/ trees are already present (skip TSC to keep the
#   install fast; delete the dist/ dirs to force a rebuild).
#
# Ships with elena-wasm/scripts/. See wasmos/packages/README.md for
# the design context.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
elena_root="$(cd "$script_dir/.." && pwd)"
wasmos_root="$(cd "$elena_root/../wasmos" 2>/dev/null && pwd || true)"

if [ -z "${wasmos_root}" ] || [ ! -d "${wasmos_root}/packages/runtime-guest-bridge" ]; then
  echo "postinstall: sibling wasmos repo not found at $elena_root/../wasmos — skipping @wasmos/* deps build."
  echo "postinstall: if you need @wasmos/host-component or @wasmos/dataset-ducklink, clone tegmentum/wasmos as a sibling and re-run."
  exit 0
fi

bridge_dist="${wasmos_root}/packages/runtime-guest-bridge/dist"
plugins_dist="${wasmos_root}/packages/wasi-plugins/dist"

if [ -d "${bridge_dist}" ] && [ -d "${plugins_dist}" ]; then
  echo "postinstall: @wasmos/{runtime-guest-bridge,wasi-plugins} dist/ present — skipping rebuild."
  echo "postinstall: delete those dist/ dirs to force a re-build on next install."
  exit 0
fi

echo "postinstall: building @wasmos/{runtime-guest-bridge,wasi-plugins} in $wasmos_root..."
# The `pnpm install` here fires each package's `prepare` script, which
# runs `tsc` and populates dist/. That IS the build — no separate
# `pnpm build` step is needed today. Keeping the postinstall wrapper
# in case a future pnpm changes the `prepare`-on-install behavior.
(cd "$wasmos_root" && pnpm install --filter @wasmos/wasi-plugins --filter @wasmos/runtime-guest-bridge)
echo "postinstall: @wasmos/* build complete."
