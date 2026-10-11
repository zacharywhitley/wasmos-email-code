#!/usr/bin/env bash
# Bundle every wire-contract Markdown file into a single
# portable docs/index.html — client-side rendered via
# marked.js. Sibling of xet-wasm/scripts/build-docs-html.sh.
#
# Scoped to workspace-root docs/*.md + per-crate
# docs/*.md so the larger docs/spec/ tree (architectural
# design corpus, not consumer wire contracts) stays out.
#
# Run:
#   scripts/build-docs-html.sh          # write docs/index.html
#   scripts/build-docs-html.sh --check  # regen to temp + diff
#                                       # against committed;
#                                       # exit 1 on drift

set -euo pipefail

check_only=0
if [[ "${1:-}" == "--check" ]]; then
    check_only=1
elif [[ $# -gt 0 ]]; then
    echo "unknown argument: $1" >&2
    exit 2
fi

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo_root"

committed="docs/index.html"
if (( check_only )); then
    out="$(mktemp -t docs-index-check.XXXXXX.html)"
    trap 'rm -f "$out"' EXIT
else
    out="$committed"
fi
title="cognition — wire-contract docs"

# Wire-contract docs only. cognition/docs/ hosts a big
# design corpus (perf investigations, milestone plans,
# architectural specs) — those are not the schemas
# consumer tooling parses. Only the workspace-root
# docs/README.md index + per-crate docs/*.md go in.
mapfile -t md_files < <(
    { [[ -f docs/README.md ]] && echo docs/README.md;
      find crates/*/docs -maxdepth 1 -name '*.md' 2>/dev/null; } \
    | LC_ALL=C sort
)

if [[ ${#md_files[@]} -eq 0 ]]; then
    echo "no markdown files found under docs/ or crates/*/docs/" >&2
    exit 1
fi

escape_js() {
    python3 -c 'import json, sys; print(json.dumps(sys.stdin.read()), end="")' \
        < "$1"
}

cat > "$out" <<HTML
<!doctype html>
<meta charset="utf-8">
<title>$title</title>
<meta name="viewport" content="width=device-width, initial-scale=1">
<style>
:root { --fg: #1a1a1a; --muted: #666; --bg: #fff; --code-bg: #f5f5f5; --border: #ddd; --link: #0057b7; }
@media (prefers-color-scheme: dark) {
    :root { --fg: #ddd; --muted: #888; --bg: #1a1a1a; --code-bg: #262626; --border: #333; --link: #6ba8ff; }
}
* { box-sizing: border-box; }
body { font: 15px/1.5 -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif; color: var(--fg); background: var(--bg); margin: 0; }
main { max-width: 900px; margin: 0 auto; padding: 2rem 1.5rem; }
nav { position: sticky; top: 0; background: var(--bg); border-bottom: 1px solid var(--border); padding: 0.75rem 1.5rem; }
nav ul { list-style: none; padding: 0; margin: 0; display: flex; flex-wrap: wrap; gap: 0.75rem 1.25rem; font-size: 13px; }
nav a { color: var(--link); text-decoration: none; }
nav a:hover { text-decoration: underline; }
h1, h2, h3, h4 { line-height: 1.25; }
h1 { font-size: 1.75rem; border-bottom: 2px solid var(--border); padding-bottom: 0.5rem; margin-top: 2rem; }
h2 { font-size: 1.35rem; margin-top: 2rem; }
h3 { font-size: 1.15rem; }
pre { background: var(--code-bg); padding: 0.75rem 1rem; overflow: auto; border-radius: 4px; }
code { background: var(--code-bg); padding: 0.1rem 0.35rem; border-radius: 3px; font-size: 90%; }
pre code { background: none; padding: 0; }
table { border-collapse: collapse; margin: 1rem 0; font-size: 90%; }
th, td { border: 1px solid var(--border); padding: 0.4rem 0.75rem; text-align: left; }
th { background: var(--code-bg); }
a { color: var(--link); }
.doc-section { margin-top: 4rem; }
.doc-section > h1:first-child { margin-top: 0; }
.doc-path { color: var(--muted); font-size: 12px; font-family: monospace; margin-bottom: 0.5rem; }
</style>
<nav>
<ul>
HTML

for f in "${md_files[@]}"; do
    anchor="doc-$(echo "$f" | tr -c '[:alnum:]' '-')"
    printf '<li><a href="#%s">%s</a></li>\n' "$anchor" "$f" >> "$out"
done

cat >> "$out" <<HTML
</ul>
</nav>
<main>
<script src="https://cdnjs.cloudflare.com/ajax/libs/marked/12.0.2/marked.min.js"></script>
<script>
const docs = [
HTML

for f in "${md_files[@]}"; do
    anchor="doc-$(echo "$f" | tr -c '[:alnum:]' '-')"
    escaped=$(escape_js "$f")
    printf '  { anchor: %s, path: %s, source: %s },\n' \
        "$(python3 -c 'import json,sys; print(json.dumps(sys.argv[1]))' "$anchor")" \
        "$(python3 -c 'import json,sys; print(json.dumps(sys.argv[1]))' "$f")" \
        "$escaped" \
        >> "$out"
done

cat >> "$out" <<'HTML'
];
for (const d of docs) {
    const section = document.createElement('section');
    section.id = d.anchor;
    section.className = 'doc-section';
    const pathDiv = document.createElement('div');
    pathDiv.className = 'doc-path';
    pathDiv.textContent = d.path;
    section.appendChild(pathDiv);
    const body = document.createElement('div');
    body.innerHTML = marked.parse(d.source);
    section.appendChild(body);
    document.querySelector('main').appendChild(section);
}
</script>
</main>
HTML

if (( check_only )); then
    if ! diff -q "$committed" "$out" >/dev/null 2>&1; then
        echo "$committed is out of sync with the current docs/*.md content." >&2
        echo "Run: scripts/build-docs-html.sh" >&2
        exit 1
    fi
    echo "$committed matches ${#md_files[@]} inlined markdown files"
else
    echo "wrote $out ($(wc -c < "$out") bytes, ${#md_files[@]} markdown files inlined)"
fi
