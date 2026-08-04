#!/usr/bin/env bash
# integration-test.sh — WasmOS-on-Nanos + swtpm CRB integration test.
#
# Executes the 13-step sequence in
# docs/design/nanos-tpm-crb-transport.md §8.2 against a running node
# that already has:
#   - swtpm-launch.sh started for ${NODE_ID}
#   - qemu-launch-with-tpm.sh running the WasmOS image
#   - a control channel to invoke wasmos-security probes / TPM commands
#     (mechanism TBD in Phase N3 — likely wasmosctl over an ssh or
#     virtio-serial channel)
#
# This script is SCAFFOLD ONLY — each step is a stub that prints its
# intent and returns success. Wire the actual invocations once Phase
# N3 (`wasmos-platform-nanos`) lands and exposes a `wasmosctl tpm ...`
# subcommand or equivalent RPC.
#
# Exit codes:
#   0   all 13 steps passed
#   1   any step failed
#   2   preconditions not met
#   77  skipped (e.g. control channel not wired yet — the current
#       default)

set -euo pipefail

NODE_ID="${1:-node-1}"
STATE_ROOT="${WASMOS_TPM_ROOT:-.state/tpm}"
STATE_DIR="${STATE_ROOT}/${NODE_ID}"
SOCKET="${STATE_DIR}/swtpm.sock"

# ---------- Preconditions -------------------------------------------------

if ! [[ -S "${SOCKET}" ]]; then
    echo "integration-test.sh: ERROR — swtpm socket ${SOCKET} not present." >&2
    echo "  Start it with: ./swtpm-launch.sh ${NODE_ID}" >&2
    exit 2
fi

WASMOSCTL="${WASMOSCTL:-wasmosctl}"
if ! command -v "${WASMOSCTL}" >/dev/null 2>&1; then
    echo "integration-test.sh: SKIP — '${WASMOSCTL}' not found." >&2
    echo "  Set WASMOSCTL to the client binary path." >&2
    exit 77
fi

# When Phase N3 lands, replace `false` below with `true` to arm the
# actual invocations.
CONTROL_CHANNEL_WIRED="${CONTROL_CHANNEL_WIRED:-false}"
if [[ "${CONTROL_CHANNEL_WIRED}" != "true" ]]; then
    echo "integration-test.sh: SKIP — control channel not yet wired." >&2
    echo "  Set CONTROL_CHANNEL_WIRED=true once the wasmosctl tpm subcommand exists." >&2
    exit 77
fi

# ---------- Test-step helpers ---------------------------------------------

step()      { echo; echo "==== STEP $1: $2 ===="; }
should()    { echo "    -> $*"; }
# shellcheck disable=SC2329
# run_or_die is intentionally defined but unused in this scaffold —
# the concrete `${WASMOSCTL}` invocations below are commented out
# until Phase N3 wires the control channel. Once armed, the
# `run_or_die "${WASMOSCTL}" tpm ...` calls become live and this
# suppression can be removed.
run_or_die(){ if ! "$@"; then echo "FAIL: $*" >&2; exit 1; fi; }

# ---------- The 13-step sequence (design doc §8.2) ------------------------

# STEP 1: Discover CRB device.
step 1 "discover CRB device"
should "expect nanos_tpm_status.state != TPM_STATE_UNINITIALIZED"
# run_or_die "${WASMOSCTL}" tpm status --node "${NODE_ID}"

# STEP 2: Execute TPM startup.
step 2 "execute TPM2_Startup(TPM_SU_CLEAR)"
should "expect TPM_RC_SUCCESS on first call; TPM_RC_INITIALIZE OK on repeat"
# run_or_die "${WASMOSCTL}" tpm startup --node "${NODE_ID}"

# STEP 3: Request TPM capabilities.
step 3 "request TPM capabilities (TPM2_GetCapability)"
should "verify manufacturer / firmware-version / supported algorithms"
# run_or_die "${WASMOSCTL}" tpm get-capability --node "${NODE_ID}"

# STEP 4: Request random bytes.
step 4 "request 32 random bytes (TPM2_GetRandom)"
should "verify response length == 32; verify entropy plausibility"
# run_or_die "${WASMOSCTL}" tpm random --node "${NODE_ID}" --bytes 32

# STEP 5: Read PCR values.
step 5 "read PCR bank"
should "verify at least SHA-256 bank present; record initial digest"
# run_or_die "${WASMOSCTL}" tpm pcr-read --node "${NODE_ID}" --bank sha256

# STEP 6: Extend an allocated test PCR.
step 6 "extend a policy-designated test PCR"
should "expect TPM_RC_SUCCESS"
# run_or_die "${WASMOSCTL}" tpm pcr-extend --node "${NODE_ID}" \
#     --pcr 23 --digest deadbeefdeadbeef...

# STEP 7: Read the changed PCR.
step 7 "read the extended PCR and confirm it changed"
should "expect a different digest than STEP 5's snapshot"

# STEP 8: Create and load a transient signing key.
step 8 "create + load a transient RSA/ECC signing key under the endorsement hierarchy"
should "capture the key's public portion for STEP 10"
# run_or_die "${WASMOSCTL}" tpm create-primary --node "${NODE_ID}" --alg ecc

# STEP 9: Sign a digest.
step 9 "sign a test digest with the STEP 8 key"
should "capture the signature bytes"
# run_or_die "${WASMOSCTL}" tpm sign --node "${NODE_ID}" --digest ...

# STEP 10: Verify the signature outside the guest.
step 10 "verify the signature externally against STEP 8's public portion"
should "use openssl / tpm2-tools verifier on the host; exit 0 iff valid"

# STEP 11: Force a timeout.
step 11 "force a driver timeout by wedging swtpm (SIGSTOP) or sending an oversized command"
should "expect nanos_sys_tpm_command to return -ETIMEDOUT"

# STEP 12: Recover or report deterministic failure.
step 12 "call the recovery path and confirm state returns to READY (or is durably marked UNHEALTHY)"
should "expect health probe to reflect the outcome; no unikernel reboot"
# run_or_die "${WASMOSCTL}" tpm recover --node "${NODE_ID}"

# STEP 13: Reboot and confirm persistent TPM state.
step 13 "shut down the guest, restart QEMU+swtpm, confirm the extended PCR value persists"
should "swtpm state directory ${STATE_DIR} must be reused across reboots"

echo
echo "integration-test.sh: all 13 steps enumerated (scaffold — not yet executing)."
exit 0
