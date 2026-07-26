#!/usr/bin/env bash
# scripts/wit-lint.sh
#
# WIT reserved-keyword identifier scan. Catches bare reserved-word
# field / param / function names — e.g. `from: string` unescaped, per
# the c4f5872 regression that made every `bindgen!` in root src/lib.rs
# fail to parse. WIT reserves these names; using one as an identifier
# requires a %-prefix (`%from: node-id`).
#
# Reserved-word list is the Component Model spec's WIT.md — see
# github.com/WebAssembly/component-model design/mvp/WIT.md. `to` is
# NOT reserved (verified — appears in real production WIT as a field
# name) and is deliberately excluded.
#
# Coverage:
#   - line-start fields (`from: string`)
#   - mid-line fields (`record e { from: id, to: id }`)
#   - function params (`open: func(from: string) -> ...`)
# Preceding-char check requires whitespace / `(` / `,` / start-of-
# line before the identifier so `%from:` and `sub.from: value` are
# not flagged.
#
# Known limitation: block comments (`/* ... */`) are not stripped —
# a bare reserved word inside a block comment CAN false-hit. Line
# comments (`//`) are stripped correctly.
#
# Usage:
#   scripts/wit-lint.sh path/to/foo.wit [more.wit ...]
#
# Exit status:
#   0  no hits (or no .wit args)
#   1  one or more hits — details on stderr
#   2  invocation error

set -euo pipefail

if [ $# -eq 0 ]; then
    echo "wit-lint: no files given (usage: wit-lint.sh <file.wit> ...)" >&2
    exit 2
fi

RESERVED='use|type|resource|func|record|enum|flags|variant|static|interface|world|import|export|package|include|as|with|stream|future|list|option|result|tuple|own|borrow|constructor|from|u8|u16|u32|u64|s8|s16|s32|s64|f32|f64|char|bool|string|error-context'

findings=()
scanned=0
for wf in "$@"; do
    if [ ! -f "$wf" ]; then
        continue
    fi
    scanned=$((scanned + 1))
    while IFS= read -r hit; do
        findings+=("$hit")
    done < <(awk -v RESERVED="$RESERVED" '
        BEGIN {
            n = split(RESERVED, kws, "|")
            for (i = 1; i <= n; i++) resv[kws[i]] = 1
        }
        {
            # Strip trailing line comments; block comments are a
            # known limitation.
            sub(/\/\/.*$/, "")
            orig = $0
            line = $0
            # Iterate every "<ident>:" match on the line.
            pos = 1
            while (match(line, /[A-Za-z_][A-Za-z0-9_-]*[[:space:]]*:/)) {
                rs = RSTART; rl = RLENGTH
                ident = substr(line, rs, rl)
                gsub(/[[:space:]:]/, "", ident)
                # Preceding char in the ORIGINAL line: allow start-
                # of-line, whitespace, "(", ",".
                abs_pos = pos + rs - 1
                if (abs_pos == 1) {
                    ok = 1
                } else {
                    prev = substr(orig, abs_pos - 1, 1)
                    ok = (prev == " " || prev == "\t" || prev == "(" || prev == ",")
                }
                if (ok && (ident in resv)) {
                    printf "%s:%d: %s\n", FILENAME, NR, orig
                    break
                }
                # Advance past this match to find any further ones.
                line = substr(line, rs + rl)
                pos = pos + rs + rl - 1
            }
        }
    ' "$wf")
done

if [ ${#findings[@]} -gt 0 ]; then
    {
        echo "wit-lint: found ${#findings[@]} bare reserved-word identifier(s):" >&2
        for f in "${findings[@]}"; do
            printf '  %s\n' "$f" >&2
        done
        echo >&2
        echo "wit-lint: WIT reserves these names; using one as a field / param" >&2
        echo "wit-lint: name requires a %-prefix (e.g. '%from: node-id')." >&2
        echo "wit-lint: See commit c4f5872 for the regression this catches." >&2
    }
    exit 1
fi

if [ "$scanned" -gt 0 ]; then
    echo "wit-lint: clean ($scanned .wit file(s) checked)."
fi
exit 0
