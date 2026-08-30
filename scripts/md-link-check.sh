#!/usr/bin/env bash
# md-link-check.sh — verify relative `[text](path[#anchor])` links in
# markdown files resolve to real files. Anchor part is stripped
# before the file-existence test; anchor-validity is nice-to-have
# but out of scope for this MVP.
#
# External URLs (http:// / https:// / mailto:) are skipped — network
# checks would make CI flaky. Absolute paths (`/foo/bar.md`) treated
# as repo-relative from the script's current working directory.
#
# Usage:
#     scripts/md-link-check.sh docs/design/runtime-abstraction/*.md \
#                              docs/adr/ADR-0029-*.md
#
# Fails-fast on the first broken link. Prints one line per input
# file (`OK …` on success, `!! …` on failure with which link
# broke).
#
# Called from `just doc-md-check` and the CI runtime-abstraction
# job — see `docs/design/runtime-abstraction/state-of-the-abstraction.md`.

set -eu

if [[ $# -eq 0 ]]; then
    echo "usage: md-link-check.sh <markdown-file> [more...]" >&2
    exit 2
fi

fail=0
total_files=0
total_links=0

# Extract [text](target) — parenthesised markdown links only.
# Reference-style links `[text][ref]` and autolinks `<url>` are
# skipped in this MVP; the runtime-abstraction docs use only
# inline links.
extract_targets() {
    local file=$1
    # sed regex extracts everything between the first '](' and the
    # matching ')'. Handles line-per-link cleanly; multi-link
    # lines split by the same regex.
    grep -oE '\]\([^)]+\)' "$file" | sed -E 's/^\]\(//; s/\)$//'
}

for md in "$@"; do
    if [[ ! -f "$md" ]]; then
        echo "!! $md: file not found" >&2
        fail=1
        continue
    fi
    total_files=$((total_files + 1))
    md_dir=$(dirname "$md")
    file_fail=0
    file_links=0
    while IFS= read -r target; do
        [[ -z "$target" ]] && continue

        # Skip external URLs — network checks are flaky.
        case "$target" in
            http://*|https://*|mailto:*|ftp://*|file://*) continue ;;
        esac

        # Strip anchor + query for the file-existence check.
        # `foo.md#bar` → `foo.md`.
        path_only=${target%%#*}
        path_only=${path_only%%\?*}

        # An empty path-only means the link is pure anchor
        # (`[foo](#bar)`) — target file is the linking file
        # itself, which trivially exists.
        [[ -z "$path_only" ]] && continue

        file_links=$((file_links + 1))

        # Resolve relative to the linking file's directory.
        if [[ "$path_only" = /* ]]; then
            resolved="${path_only#/}"
        else
            resolved="$md_dir/$path_only"
        fi

        if [[ ! -e "$resolved" ]]; then
            echo "!! $md: broken link '$target' (resolved to '$resolved')" >&2
            file_fail=1
        fi
    done < <(extract_targets "$md")
    total_links=$((total_links + file_links))
    if [[ $file_fail -eq 0 ]]; then
        echo "OK $md ($file_links links)"
    else
        fail=1
    fi
done

if [[ $fail -eq 0 ]]; then
    echo ""
    echo "md-link-check: PASSED ($total_files files, $total_links links)"
fi

exit "$fail"
