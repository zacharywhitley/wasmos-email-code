#!/usr/bin/env bash
# D7: publish rust-builder to Fly's private machine registry.
# Consumed by wasmos-exec-provider-flyio (D1) as the Machines
# API's `config.image`.
#
# Fly's registry is addressed as registry.fly.io; the push is
# scoped to a Fly org (not a Fly app — one image serves many apps).

set -euo pipefail

ORG=""
IMAGE_NAME="wasmos-build-agent"
VERSION="${WASMOS_IMAGE_VERSION:-$(git rev-parse --short HEAD 2>/dev/null || echo latest)}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --org)   ORG="$2"; shift 2 ;;
    --image) IMAGE_NAME="$2"; shift 2 ;;
    --tag)   VERSION="$2"; shift 2 ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
done
[[ -n "$ORG" ]] || { echo "--org required" >&2; exit 2; }
for t in flyctl docker; do
  command -v "$t" >/dev/null || { echo "missing $t" >&2; exit 2; }
done

REGISTRY="registry.fly.io"
IMAGE="$REGISTRY/$ORG/$IMAGE_NAME:$VERSION"

echo "==> flyctl auth token (resolve docker-auth)"
TOKEN=$(flyctl auth token)
echo "$TOKEN" | docker login "$REGISTRY" -u x --password-stdin

docker image inspect "wasmos-build-agent:$VERSION" >/dev/null 2>&1 || {
  echo "wasmos-build-agent:$VERSION not in local docker — build first" >&2
  exit 2
}
docker tag "wasmos-build-agent:$VERSION" "$IMAGE"
docker push "$IMAGE"

echo "==> done: $IMAGE"
echo
echo "Point FlyioConfig.machine_image at:"
echo "    $IMAGE"
