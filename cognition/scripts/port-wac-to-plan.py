#!/usr/bin/env python3
"""Port a compose-*-wit-components.sh script's wac composition to the
wasmos-compose plan-v1 pattern.

Reads the wac file in ~/git/wasmos/components/compositions/<name>-browser.wac
and the shell script at scripts/compose-<name>-wit-components.sh, then
emits:

  scripts/plan-composition/<name>-browser/cognition.toml
  scripts/plan-composition/<name>-browser/pipeline.wac
  scripts/compose-<name>-plan.sh

Usage:  python3 scripts/port-wac-to-plan.py <name> <stem> <capability>

  <name>        — composition name (e.g. "depth", "flow")
  <stem>        — output filename stem under web/public/runtime/
                  (e.g. "depth" → "depth.wit-composed.wasm")
  <capability>  — WIT interface the composed artifact exports
                  (advisory; written to cognition.toml's [[capability]]
                   block).

The APP source is read from scripts/compose-<name>-wit-components.sh's
APP= line.  The wasi-browser-* satisfiers list is parsed from the
preflight block.

Idempotent: regenerates all three outputs; existing files are
overwritten.
"""

import os
import re
import stat
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
WASMOS = Path(os.environ.get("WASMOS", f"{os.environ['HOME']}/git/wasmos"))


def parse_wac(wac_path: Path) -> tuple[list[str], str]:
    """Return (satisfier list, app root alias) from a wasmos wac file."""
    text = wac_path.read_text()
    satisfiers: list[str] = []
    for m in re.finditer(r"let\s+(\w+)\s*=\s*new\s+wasmos:wasi-browser-(\w+)\s*{", text):
        satisfiers.append(m.group(2))
    m = re.search(r"let\s+app\s*=\s*new\s+root:([\w-]+)\s*{", text)
    app_root = m.group(1) if m else None
    return satisfiers, app_root


def parse_src_script(script_path: Path) -> tuple[str, str]:
    """Return (APP path, OUT path) from compose-*-wit-components.sh."""
    text = script_path.read_text()
    m_app = re.search(r'APP="\$COGNITION/([^"]+)"', text)
    m_out = re.search(r'OUT="\$COGNITION/([^"]+)"', text)
    return (m_app.group(1) if m_app else None,
            m_out.group(1) if m_out else None)


# wasi-browser-* satisfier → wac spread signature.
SATISFIER_SPREADS = {
    "io": "{ ... }",
    "cli": "{ ... }",
    "clocks": "{ ... }",
    "fs": "{ ...io, ... }",
    "random": "{ ... }",
    "http": "{ ...io, ... }",
}


def emit_toml(name: str, app_filename: str, satisfiers: list[str], capability: str,
              plan_dir: Path) -> None:
    components = [f'"local:app" = "components/{app_filename}"']
    for s in satisfiers:
        components.append(f'"local:{s}" = "components/wasi_browser_{s}.wasm"')
    toml = f"""# Plan-v1 composition source for the {name} browser lane.
# Replaces compose-{name}-wit-components.sh's wac compose with
# cognitionc plan + submit-plan (wasmos-compose via wac-graph as
# library) per [[wac-compose-vs-wasmos-compose-resource-identity]].

[package]
format = "cognition-model-package"
format-version = "1"
name = "{name}-browser"
namespace = "cognition"
version = "0.1.0"
description = "{name} composed artifact + wasi-browser-* — composed via plan-v1 for the browser lane."

[[capability]]
interface = "{capability}"
implementation = "pipeline:composed"

[components]
{chr(10).join(components)}
"""
    (plan_dir / "cognition.toml").write_text(toml)


def emit_wac(name: str, satisfiers: list[str], plan_dir: Path) -> None:
    lets = "\n".join(
        f"let {s} = new local:{s} {SATISFIER_SPREADS[s]};" for s in satisfiers
    )
    spreads = "\n".join(f"    ...{s}," for s in satisfiers)
    wac = f"""package cognition:{name}-browser@0.1.0;

{lets}

let app = new local:app {{
{spreads}
    ...
}};

export app...;
"""
    (plan_dir / "pipeline.wac").write_text(wac)


def emit_shell(name: str, app_src: str, out: str, satisfiers: list[str]) -> Path:
    comp_dir = f"scripts/plan-composition/{name}-browser/components"
    satisfier_lines = "\n".join(
        f'cp -f "$WASMOS_WASIP2_RELEASE/wasi_browser_{s}.wasm"     "$COMPONENTS_DIR/"'
        for s in satisfiers
    )
    satisfier_preflight = " \\\n         ".join(
        f'"$WASMOS_WASIP2_RELEASE/wasi_browser_{s}.wasm"' for s in satisfiers
    )
    app_filename = Path(app_src).stem
    app_target_filename = f"{Path(app_src).stem}.wasm" if not app_src.endswith(".wasm") else Path(app_src).name
    # Convert dashes/dots to underscores for the staged component filename
    # (matches cognitionc's expected spelling).
    staged_name = app_target_filename.replace("-", "_").replace(".", "_")
    staged_name = re.sub(r"_wasm$", ".wasm", staged_name)
    sh = f"""#!/usr/bin/env bash
# Browser-compose {app_src} via wasmos-compose
# (cognitionc plan + submit-plan).  Sibling of
# compose-generate-via-ggml-webgpu-plan.sh.
#
# Output: {out}

set -euo pipefail

cd "$(dirname "$0")/.."

WASMOS="${{WASMOS:-$HOME/git/wasmos}}"
WASMOS_WASIP2_RELEASE="$WASMOS/components/target/wasm32-wasip2/release"
APP="{app_src}"
OUT="{out}"

PLAN_DIR="scripts/plan-composition/{name}-browser"
COMPONENTS_DIR="$PLAN_DIR/components"

COGNITIONC="${{COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}}"

for f in "$APP" \\
         {satisfier_preflight} \\
         "$COGNITIONC" ; do
    [ -e "$f" ] || {{ echo "error: missing $f" >&2; exit 2; }}
done

echo "==> staging components → $COMPONENTS_DIR/"
mkdir -p "$COMPONENTS_DIR"
cp -f "$APP" "$COMPONENTS_DIR/{staged_name}"
{satisfier_lines}

TARGET="target/wasm32-wasip1/release"
mkdir -p "$TARGET"
BLOB_DIR="$TARGET/{name}.plan-blobs"
mkdir -p "$BLOB_DIR"
for f in "$COMPONENTS_DIR"/*.wasm; do
    digest=$(shasum -a 256 "$f" | awk '{{print $1}}')
    cp -f "$f" "$BLOB_DIR/$digest"
done

PLAN_CBOR="$TARGET/{name}.plan.cbor"
"$COGNITIONC" plan "$PLAN_DIR" --resolve-digests --emit cbor > "$PLAN_CBOR"
mkdir -p "$(dirname "$OUT")"
"$COGNITIONC" submit-plan "$PLAN_CBOR" --blob-dir "$BLOB_DIR" --output "$OUT" 2>&1 | tail -5

echo "    composed: $OUT ($(du -h "$OUT" | cut -f1))"
echo "==> remaining imports:"
wasm-tools component wit "$OUT" | grep -E "^  import" || true
"""
    out_path = REPO / f"scripts/compose-{name}-plan.sh"
    out_path.write_text(sh)
    out_path.chmod(out_path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    return out_path


def port(name: str, stem: str, capability: str) -> None:
    wac_path = WASMOS / f"components/compositions/{name}-browser.wac"
    script_path = REPO / f"scripts/compose-{name}-wit-components.sh"
    if not wac_path.exists():
        print(f"skip {name}: missing {wac_path}")
        return
    if not script_path.exists():
        print(f"skip {name}: missing {script_path}")
        return
    satisfiers, _app_root = parse_wac(wac_path)
    app_src, out = parse_src_script(script_path)
    if not app_src or not out:
        print(f"skip {name}: couldn't parse APP/OUT from {script_path}")
        return
    plan_dir = REPO / f"scripts/plan-composition/{name}-browser"
    plan_dir.mkdir(parents=True, exist_ok=True)
    app_filename = Path(app_src).name.replace("-", "_").replace(".composed.wasm", ".wasm")
    # Keep .wasm suffix; replace other dots and dashes.
    app_filename = re.sub(r"\.(?!wasm$)", "_", Path(app_src).name).replace("-", "_")
    emit_toml(name, app_filename, satisfiers, capability, plan_dir)
    emit_wac(name, satisfiers, plan_dir)
    sh_path = emit_shell(name, app_src, out, satisfiers)
    print(f"ported {name}: {sh_path} + plan-composition/{name}-browser/")


if __name__ == "__main__":
    if len(sys.argv) != 4:
        print("usage: port-wac-to-plan.py <name> <stem> <capability>", file=sys.stderr)
        sys.exit(2)
    port(sys.argv[1], sys.argv[2], sys.argv[3])
