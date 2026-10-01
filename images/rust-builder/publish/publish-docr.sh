#!/usr/bin/env bash
# D7: publish rust-builder to DigitalOcean Container Registry.
# Consumed by wasmos-exec-provider-digitalocean (D4) via a snapshot
# built from a Droplet seeded with this image (DO's path is
# slightly different — the C2 rust-builder.ext4 becomes a Droplet
# snapshot; this script is for the parallel OCI-based deployment).

set -euo pipefail

REGISTRY=""
REPO=""
VERSION="${WASMOS_IMAGE_VERSION:-$(git rev-parse --short HEAD 2>/dev/null || echo latest)}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --registry) REGISTRY="$2"; shift 2 ;;  # e.g. registry.digitalocean.com/myreg
    --repo)     REPO="$2"; shift 2 ;;      # e.g. wasmos-build-agent
    --tag)      VERSION="$2"; shift 2 ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
done
[[ -n "$REGISTRY" && -n "$REPO" ]] || {
  echo "--registry and --repo required" >&2; exit 2
}
for t in doctl docker; do
  command -v "$t" >/dev/null || { echo "missing $t" >&2; exit 2; }
done

IMAGE="$REGISTRY/$REPO:$VERSION"

echo "==> doctl registry login"
doctl registry login

docker image inspect "wasmos-build-agent:$VERSION" >/dev/null 2>&1 || {
  echo "wasmos-build-agent:$VERSION not in local docker — build first" >&2
  exit 2
}
docker tag "wasmos-build-agent:$VERSION" "$IMAGE"
docker push "$IMAGE"

echo "==> done: $IMAGE"
echo
echo "DO's Droplets provider (D4) consumes a Droplet snapshot, not a"
echo "container image. For the Droplet path, use build-rootfs.sh"
echo "and `doctl compute image create-custom`."
echo "For the Kubernetes path (future), use this ref:"
echo "    $IMAGE"
