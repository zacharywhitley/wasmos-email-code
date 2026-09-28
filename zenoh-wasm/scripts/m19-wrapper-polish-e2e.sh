#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 19 — wrapper-polish-2 e2e (thin shim, M22 fold).
#
# The four phases (A adaptive, B strict, C put-with-ack-backoff,
# D replay-queryable) now live in scripts/wrapper-polish-e2e.sh. This
# shim keeps external callers / CI that reference the old path working;
# it simply forwards to the unified harness with --phase m19.
#
# All legacy env toggles (M19_RUN_ADAPTIVE, M19_RUN_STRICT, ...) are
# still honoured — the unified harness reads the same variable names.
#
# For the fuller shape and phase-selector syntax, see:
#   scripts/wrapper-polish-e2e.sh --help
#   docs/milestone-22-harness-fold.md

set -Eeuo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec "$HERE/wrapper-polish-e2e.sh" --phase m19 "$@"
