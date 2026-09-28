#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 21 — wrapper-polish (post-M20) e2e (thin shim, M22 fold).
#
# The two phases (A perkey-ttl, B observability) now live in
# scripts/wrapper-polish-e2e.sh. This shim keeps external callers / CI
# that reference the old path working; it simply forwards to the
# unified harness with --phase m21.
#
# All legacy env toggles (M21_RUN_PERKEY_TTL, M21_RUN_OBSERVABILITY)
# are still honoured — the unified harness reads the same variable
# names.
#
# For the fuller shape and phase-selector syntax, see:
#   scripts/wrapper-polish-e2e.sh --help
#   docs/milestone-22-harness-fold.md

set -Eeuo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec "$HERE/wrapper-polish-e2e.sh" --phase m21 "$@"
