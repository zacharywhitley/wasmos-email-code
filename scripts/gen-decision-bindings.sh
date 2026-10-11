#!/usr/bin/env bash
# gen-decision-bindings.sh — regenerate the JS/TS bindings
# for the Cognition Decision Models capability.
#
# Runs `wit-js-bindgen` against the canonical WIT at
# `wit/deps/tegmentum-cognition-decision/` and writes the
# emitted `decision-world.mjs` + `.d.ts` under
# `web/src/decision/`.  The hand-authored `index.js` +
# `index.d.ts` at that same path wrap the generated
# surface with the ergonomic client — they are NOT
# regenerated, only the two `decision-world.*` files are.
#
# Idempotent; safe to re-run.  A `git diff web/src/decision/`
# after a WIT edit shows what needs review.

set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
wit_dir="${repo_root}/wit/deps/tegmentum-cognition-decision"
out_dir="${repo_root}/web/src/decision"

if ! command -v wit-js-bindgen >/dev/null 2>&1; then
    echo "wit-js-bindgen not on PATH; install from https://github.com/tegmentum/wit-js-bindgen" >&2
    exit 1
fi

if [[ ! -d "${wit_dir}" ]]; then
    echo "missing WIT source at ${wit_dir}" >&2
    exit 1
fi

mkdir -p "${out_dir}"

tmp="$(mktemp -d)"
trap 'rm -rf "${tmp}"' EXIT

wit-js-bindgen \
    --world decision-world \
    --out "${tmp}/decision.mjs" \
    "${wit_dir}"

# wit-js-bindgen writes into a directory named after the
# --out target with `<world>.mjs` and `<world>.d.ts` inside.
# Flatten that back to the expected filenames.
cp "${tmp}/decision.mjs/decision-world.mjs" "${out_dir}/decision-world.mjs"
cp "${tmp}/decision.mjs/decision-world.d.ts" "${out_dir}/decision-world.d.ts"

echo "wrote:"
echo "  ${out_dir}/decision-world.mjs"
echo "  ${out_dir}/decision-world.d.ts"
