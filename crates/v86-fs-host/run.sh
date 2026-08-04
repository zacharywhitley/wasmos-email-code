#!/usr/bin/env bash
# Build the fs+http consumer + the ZeroFS-backed host, then run the consumer
# through the host's HOST-provided wasi:filesystem (backed by native ZeroFS) so
# it works ALONGSIDE wasi:http -- which pure `wac` composition cannot do.
#
# In-memory by default. To prove durability against real S3, set ZEROFS_S3_* and
# run repeatedly: the consumer's /data/run-counter.txt climbs across processes.
#
#   MinIO recipe (unique port 9003):
#     docker run -d --name zerofs-minio-fshost -p 9003:9000 \
#       -e MINIO_ROOT_USER=minioadmin -e MINIO_ROOT_PASSWORD=minioadmin \
#       minio/minio server /data
#     aws --endpoint-url http://localhost:9003 s3api create-bucket --bucket zerofs
#     export ZEROFS_S3_BUCKET=zerofs ZEROFS_S3_ENDPOINT=http://localhost:9003 \
#            ZEROFS_S3_REGION=us-east-1 \
#            AWS_ACCESS_KEY_ID=minioadmin AWS_SECRET_ACCESS_KEY=minioadmin
#     ./v86-fs-host/run.sh   # run a few times; watch run-counter climb
#     docker rm -f zerofs-minio-fshost   # when done
set -euo pipefail
cd "$(dirname "$0")/.."   # repo root

CONSUMER=target/wasm32-wasip1/debug/fshost_consumer.wasm

echo "==> building fs+http consumer (imports wasi:filesystem AND wasi:http)"
cargo component build -p fshost-consumer --target wasm32-wasip2

echo "==> building the ZeroFS-backed host"
cargo build -p v86-fs-host

echo "==> running the consumer through the host"
./target/debug/v86-fs-host "$CONSUMER"
