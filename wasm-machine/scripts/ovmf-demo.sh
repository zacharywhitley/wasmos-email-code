#!/usr/bin/env bash
# Interactive OVMF UEFI Shell demo.
# Boots the custom OVMF RELEASE build, waits for the Shell prompt,
# then drives it with a small sequence of commands.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"

# Drip-feed commands with delays so OVMF's Shell is fully initialized
# and in its ReadKeyStroke loop before bytes arrive.
{
    sleep 8
    printf "ver\r"
    sleep 2
    printf "map\r"
    sleep 2
    printf "echo Hello from v86 UEFI\r"
    sleep 2
    printf "smbiosview\r"
    sleep 3
    printf "exit\r"
    sleep 2
} | V86_MODE=ovmf \
    V86_OVMF=${V86_OVMF:-/assets/OVMF_CODE_IA32_v86_dbg.fd} \
    V86_MAX_CYCLES=${V86_MAX_CYCLES:-500000} \
    "$REPO_ROOT/scripts/run.sh"
