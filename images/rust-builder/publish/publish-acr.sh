#!/usr/bin/env bash
# D7: publish rust-builder to Azure Container Registry.
# Consumed by wasmos-exec-provider-azure (D5) as the ACI
# container group's container image.

set -euo pipefail

REGISTRY=""
REPO=""
VERSION="${WASMOS_IMAGE_VERSION:-$(git rev-parse --short HEAD 2>/dev/null || echo latest)}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --registry) REGISTRY="$2"; shift 2 ;;  # e.g. wasmos.azurecr.io
    --repo)     REPO="$2"; shift 2 ;;      # e.g. wasmos-build-agent
    --tag)      VERSION="$2"; shift 2 ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
done
[[ -n "$REGISTRY" && -n "$REPO" ]] || {
  echo "--registry and --repo required" >&2; exit 2
}
for t in az docker; do
  command -v "$t" >/dev/null || { echo "missing $t" >&2; exit 2; }
done

IMAGE="$REGISTRY/$REPO:$VERSION"

# ACR login via `az acr login` resolves the registry name to a
# docker credential helper configuration.
echo "==> az acr login --name ${REGISTRY%.azurecr.io}"
az acr login --name "${REGISTRY%.azurecr.io}"

docker image inspect "wasmos-build-agent:$VERSION" >/dev/null 2>&1 || {
  echo "wasmos-build-agent:$VERSION not in local docker — build first" >&2
  exit 2
}
docker tag "wasmos-build-agent:$VERSION" "$IMAGE"
docker push "$IMAGE"

echo "==> done: $IMAGE"
echo
echo "Point AzureConfig.worker_image at:"
echo "    $IMAGE"
echo "Grant the ACI service principal AcrPull on the registry."
