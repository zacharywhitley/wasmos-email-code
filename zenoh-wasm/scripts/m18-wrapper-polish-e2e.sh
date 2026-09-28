#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 18 — wrapper-polish e2e (thin shim, M22 fold).
#
# The four phases (A high-rate, B backoff, C replay-on-reconnect,
# D put-with-ack) now live in scripts/wrapper-polish-e2e.sh. This shim
# keeps external callers / CI that reference the old path working; it
# simply forwards to the unified harness with --phase m18.
#
# All legacy env toggles (M18_RUN_HIGH_RATE, M18_INCLUDE_PUT_ACK,
# M18_HIGH_RATE_HZ, ...) are still honoured — the unified harness reads
# the same variable names.
#
# For the fuller shape and phase-selector syntax, see:
#   scripts/wrapper-polish-e2e.sh --help
#   docs/milestone-22-harness-fold.md

set -Eeuo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec "$HERE/wrapper-polish-e2e.sh" --phase m18 "$@"
