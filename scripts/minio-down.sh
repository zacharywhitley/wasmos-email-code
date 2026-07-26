#!/usr/bin/env bash
# scripts/minio-down.sh
#
# Stop and remove the MinIO container started by scripts/minio-up.sh.

set -euo pipefail

NAME="${WASMOS_MINIO_CONTAINER:-wasmos-zerofs-minio}"

if ! command -v docker >/dev/null 2>&1; then
    echo "error: docker not on PATH" >&2
    exit 1
fi

if docker ps -a --format '{{.Names}}' | grep -qx "$NAME"; then
    docker rm -f "$NAME" >/dev/null
    echo "removed container: $NAME" >&2
else
    echo "no container named $NAME" >&2
fi
