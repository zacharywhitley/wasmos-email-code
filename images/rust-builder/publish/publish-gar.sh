#!/usr/bin/env bash
# D7: publish rust-builder to GCP Artifact Registry.
# Consumed by wasmos-exec-provider-gcp (D2) as the GCE instance's
# container image source.
#
# Usage:
#   ./publish-gar.sh --project my-proj --region us-central1 \
#                    --repo wasmos --image wasmos-build-agent

set -euo pipefail

PROJECT=""
REGION=""
REPO=""
IMAGE_NAME=""
VERSION="${WASMOS_IMAGE_VERSION:-$(git rev-parse --short HEAD 2>/dev/null || echo latest)}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --project) PROJECT="$2"; shift 2 ;;
    --region)  REGION="$2"; shift 2 ;;
    --repo)    REPO="$2"; shift 2 ;;
    --image)   IMAGE_NAME="$2"; shift 2 ;;
    --tag)     VERSION="$2"; shift 2 ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
done
[[ -n "$PROJECT" && -n "$REGION" && -n "$REPO" && -n "$IMAGE_NAME" ]] || {
  echo "--project, --region, --repo, --image required" >&2; exit 2
}
for t in gcloud docker; do
  command -v "$t" >/dev/null || { echo "missing $t" >&2; exit 2; }
done

REGISTRY="$REGION-docker.pkg.dev/$PROJECT/$REPO"
IMAGE="$REGISTRY/$IMAGE_NAME:$VERSION"

echo "==> gcloud auth configure-docker"
gcloud auth configure-docker "$REGION-docker.pkg.dev" --quiet

docker image inspect "wasmos-build-agent:$VERSION" >/dev/null 2>&1 || {
  echo "wasmos-build-agent:$VERSION not in local docker — build the OCI image first" >&2
  exit 2
}
docker tag "wasmos-build-agent:$VERSION" "$IMAGE"
docker push "$IMAGE"

echo "==> done: $IMAGE"
echo
echo "Point GcpConfig.image_family (or build-rootfs.sh --image-ref)"
echo "at this GAR image when provisioning the GCE instance template."
