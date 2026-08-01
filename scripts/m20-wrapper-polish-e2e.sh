#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 20 — wrapper-polish-3 e2e (DEPRECATED shim, M22 fold).
#
# The M20-wrapper agent's deliverables were never merged to main — its
# worktree was force-removed before landing. Every item M20-wrapper
# intended to ship (PerKey / TTL replay storage, putWithAckBackoff
# totalTimeoutMs, onConcurrencyCollision + backoff observability) was
# subsequently re-implemented by M21-wrapper-polish, whose examples
# (perkey-ttl-example.mjs, observability-example.mjs) are what this
# script would exercise if it were live.
#
# The pre-M22 version of this script referenced two examples that
# never existed on main (put-with-ack-total-timeout-example.mjs and
# observability-hooks-example.mjs) and so has been failing since M20.
#
# This shim redirects to the M21 phases in the unified harness so any
# CI that references the old path keeps functioning against the actual
# post-M21 code. See docs/milestone-22-harness-fold.md for the fuller
# story.

set -Eeuo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
echo "[m20-wrapper-polish-e2e] DEPRECATED — running M21 phases instead" >&2
echo "[m20-wrapper-polish-e2e] see docs/milestone-22-harness-fold.md" >&2
exec "$HERE/wrapper-polish-e2e.sh" --phase m21 "$@"
