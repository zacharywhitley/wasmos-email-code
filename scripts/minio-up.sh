#!/usr/bin/env bash
# scripts/minio-up.sh
#
# Spin up a local MinIO container + create the wasmos-zerofs-smoke bucket
# so `cargo test --test e2e_zerofs_minio` has a live S3-compatible
# endpoint to talk to. Prints the exact env-var block to `source` into
# your shell before running the test.
#
# Idempotent: if a container named `wasmos-zerofs-minio` is already
# running, this script reuses it (skips `docker run`) and only recreates
# the bucket. Stop / remove with `scripts/minio-down.sh` or:
#   docker rm -f wasmos-zerofs-minio
#
# Requires: docker (or a Docker-compatible engine on the docker CLI).

set -euo pipefail

NAME="${WASMOS_MINIO_CONTAINER:-wasmos-zerofs-minio}"
IMAGE="${WASMOS_MINIO_IMAGE:-minio/minio:latest}"
MC_IMAGE="${WASMOS_MC_IMAGE:-minio/mc:latest}"
PORT_API="${WASMOS_MINIO_PORT_API:-9000}"
PORT_CONSOLE="${WASMOS_MINIO_PORT_CONSOLE:-9001}"
ACCESS_KEY="${WASMOS_ZEROFS_S3_ACCESS_KEY:-minioadmin}"
SECRET_KEY="${WASMOS_ZEROFS_S3_SECRET_KEY:-minioadmin}"
BUCKET="${WASMOS_ZEROFS_S3_BUCKET:-wasmos-zerofs-smoke}"
ENDPOINT="http://127.0.0.1:${PORT_API}"

if ! command -v docker >/dev/null 2>&1; then
    echo "error: docker not on PATH" >&2
    exit 1
fi

# Start (or reuse) the MinIO container.
if docker ps --format '{{.Names}}' | grep -qx "$NAME"; then
    echo "reusing existing MinIO container: $NAME" >&2
else
    # If a stopped container of the same name exists, remove it first
    # so `docker run` doesn't collide.
    if docker ps -a --format '{{.Names}}' | grep -qx "$NAME"; then
        docker rm -f "$NAME" >/dev/null
    fi
    echo "starting MinIO container $NAME on $ENDPOINT ..." >&2
    docker run -d --rm \
        --name "$NAME" \
        -p "${PORT_API}:9000" \
        -p "${PORT_CONSOLE}:9001" \
        -e "MINIO_ROOT_USER=${ACCESS_KEY}" \
        -e "MINIO_ROOT_PASSWORD=${SECRET_KEY}" \
        "$IMAGE" \
        server /data --console-address ":9001" >/dev/null
fi

# Wait for the API port to answer. MinIO's readiness probe is
# `/minio/health/live` on the API port.
echo -n "waiting for MinIO ready" >&2
for _ in $(seq 1 60); do
    if curl -fsS "${ENDPOINT}/minio/health/live" >/dev/null 2>&1; then
        echo " ok" >&2
        break
    fi
    echo -n "." >&2
    sleep 0.5
done
if ! curl -fsS "${ENDPOINT}/minio/health/live" >/dev/null 2>&1; then
    echo " timeout" >&2
    docker logs "$NAME" >&2 || true
    exit 1
fi

# Create the bucket via the `mc` client (also containerised so we don't
# require a local install). `mb --ignore-existing` is idempotent.
# --network host so mc can reach the API on 127.0.0.1:PORT_API from the
# perspective of a fresh container.
echo "creating bucket $BUCKET ..." >&2
docker run --rm --network host --entrypoint sh "$MC_IMAGE" -c "
    mc alias set wasmos-local ${ENDPOINT} ${ACCESS_KEY} ${SECRET_KEY} >/dev/null &&
    mc mb --ignore-existing wasmos-local/${BUCKET} >/dev/null &&
    echo 'bucket ready: ${BUCKET}'
" >&2

# Emit the env block the test needs. Consumers do:
#   eval \"\$(scripts/minio-up.sh)\"
#   cargo test --test e2e_zerofs_minio -- --nocapture
cat <<EOF
export WASMOS_ZEROFS_S3_ENDPOINT="${ENDPOINT}"
export WASMOS_ZEROFS_S3_ACCESS_KEY="${ACCESS_KEY}"
export WASMOS_ZEROFS_S3_SECRET_KEY="${SECRET_KEY}"
export WASMOS_ZEROFS_S3_BUCKET="${BUCKET}"
export WASMOS_ZEROFS_S3_REGION="us-east-1"
EOF
