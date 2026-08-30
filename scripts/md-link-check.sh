#!/usr/bin/env bash
# md-link-check.sh — verify relative `[text](path[#anchor])` links in
# markdown files resolve to real files + (when present) real
# anchors.
#
# ## What's checked
#
#   * File existence: for `[text](path.md)` the target path must
#     exist relative to the linking file's dir. Absolute paths
#     (`/foo/bar.md`) treated as repo-relative from cwd.
#   * Anchor existence: for `[text](path.md#anchor)` the anchor
#     must match one of the GitHub-style anchors derived from the
#     target file's `#`-headings. Bare-anchor links
#     `[text](#anchor)` target the linking file itself.
#
# ## Anchor derivation (approximates GitHub's rules)
#
#   * Lowercase.
#   * Runs of non-alphanumerics → single `-`.
#   * Leading + trailing `-` trimmed.
#   * Not perfect for emoji / non-ASCII headings, but covers the
#     runtime-abstraction docs' ASCII-heading convention.
#
# ## Fenced-code awareness
#
# `#`-prefixed lines inside fenced code blocks (Rust doctest
# hidden `# use foo;` lines, shell snippets) are NOT treated as
# headings. `target_anchors()` uses an awk state machine that
# toggles `in_fence` on any line starting with ``` and only
# emits headings when `in_fence == 0`. Matches CommonMark for
# ASCII cases; nested code fences (backtick fences inside tilde
# fences and vice versa) fall back to plain toggling.
#
# ## What's skipped
#
#   * External URLs (http:// / https:// / mailto: / ftp:// /
#     file://) — network-flaky.
#   * Reference-style links `[text][ref]` — the docs use only
#     inline links today.
#
# ## Usage
#
#     scripts/md-link-check.sh docs/design/runtime-abstraction/*.md \
#                              docs/adr/ADR-0029-*.md
#
# Fails-fast on the first broken link. Per-file `OK …` / `!! …`
# output; `PASSED (N files, N links)` summary on success.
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
# skipped; the runtime-abstraction docs use only inline links.
extract_targets() {
    local file=$1
    grep -oE '\]\([^)]+\)' "$file" | sed -E 's/^\]\(//; s/\)$//'
}

# Turn "## Foo Bar (Baz)" into "foo-bar-baz". Approximates
# GitHub's anchor-derivation rules for ASCII headings; emoji /
# unicode headings won't match but the runtime-abstraction docs
# stick to ASCII.
heading_to_anchor() {
    local raw=$1
    # Strip leading '#'+space markup (grep already filtered to
    # heading lines, but multi-level `###` needs stripping).
    raw=$(printf '%s' "$raw" | sed -E 's/^#+[[:space:]]*//')
    # Lowercase.
    raw=$(printf '%s' "$raw" | tr '[:upper:]' '[:lower:]')
    # Runs of non-alphanumerics → single `-`. Match on the
    # character set to keep multi-byte-safe on typical LC_ALL=C.
    raw=$(printf '%s' "$raw" | sed -E 's/[^a-z0-9]+/-/g')
    # Trim leading/trailing '-'.
    raw=$(printf '%s' "$raw" | sed -E 's/^-+//; s/-+$//')
    printf '%s' "$raw"
}

# List every heading's derived anchor in a file, one per line.
# Cached only per invocation (bash lacks a nice map-of-arrays);
# call is cheap enough at the docs' scale.
#
# Fenced-code awareness: an awk state machine toggles `in_fence`
# on any line starting with ``` (backtick-fenced blocks — the
# only shape our docs use) and skips headings inside a fence.
# This filters out doctest hidden lines like `# use foo;` that
# the earlier grep-only version treated as headings.
#
# `printf '%s\n'` on the tail — `heading_to_anchor` uses `printf
# '%s'` internally (no trailing newline, so callers can `x=$(…)`
# without a chomp), so we add the newline explicitly here to
# keep one-anchor-per-line.
target_anchors() {
    local target=$1
    awk '
        /^```/    { in_fence = !in_fence; next }
        !in_fence && /^#+[[:space:]]/ { print }
    ' "$target" | while IFS= read -r line; do
        printf '%s\n' "$(heading_to_anchor "$line")"
    done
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

        # Skip external URLs.
        case "$target" in
            http://*|https://*|mailto:*|ftp://*|file://*) continue ;;
        esac

        # Split into path + anchor. `foo.md#bar` → path=foo.md,
        # anchor=bar. Bare `#bar` → path="", anchor=bar.
        if [[ "$target" == *"#"* ]]; then
            path_only="${target%%#*}"
            anchor="${target#*#}"
            # Strip any trailing query — `foo.md?x=1#bar` shape.
            path_only=${path_only%%\?*}
        else
            path_only=${target%%\?*}
            anchor=""
        fi

        # Bare-anchor link — target file IS the linking file.
        if [[ -z "$path_only" ]]; then
            file_links=$((file_links + 1))
            if [[ -n "$anchor" ]]; then
                if ! target_anchors "$md" | grep -qxF "$anchor"; then
                    echo "!! $md: broken anchor '#$anchor' (no matching heading in this file)" >&2
                    file_fail=1
                fi
            fi
            continue
        fi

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
            continue
        fi

        # File exists; validate the anchor (if any) against the
        # target file's headings. Only check markdown targets —
        # anchors in non-markdown files (e.g. HTML) would need a
        # different parser.
        if [[ -n "$anchor" && "$resolved" == *.md ]]; then
            if ! target_anchors "$resolved" | grep -qxF "$anchor"; then
                # Print a compact expected-set for the error msg
                # so a fixer sees the candidate headings.
                expected=$(target_anchors "$resolved" | head -5 | paste -sd, -)
                echo "!! $md: broken anchor '$target' (target file has no heading matching '#$anchor'; sample of expected: [$expected...])" >&2
                file_fail=1
            fi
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
