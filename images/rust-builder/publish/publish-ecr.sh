#!/usr/bin/env bash
# D7: publish rust-builder to AWS Elastic Container Registry.
# Consumed by wasmos-exec-provider-aws (D3) as the task
# definition's container image.
#
# Usage:
#   ./publish-ecr.sh --region us-east-1 --repo wasmos-build-agent
#
# Required env/args:
#   AWS_PROFILE or default creds that can push to ECR
#   --region  AWS region
#   --repo    ECR repository name (must exist; use `aws ecr
#             create-repository` once)
#   WASMOS_IMAGE_VERSION  tag (defaults to git short sha)

set -euo pipefail

REGION=""
REPO=""
VERSION="${WASMOS_IMAGE_VERSION:-$(git rev-parse --short HEAD 2>/dev/null || echo latest)}"
OCI_TARBALL=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --region) REGION="$2"; shift 2 ;;
    --repo)   REPO="$2"; shift 2 ;;
    --tag)    VERSION="$2"; shift 2 ;;
    --tarball) OCI_TARBALL="$2"; shift 2 ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
done
[[ -n "$REGION" && -n "$REPO" ]] || {
  echo "--region and --repo are required" >&2; exit 2
}
for t in aws docker; do
  command -v "$t" >/dev/null || { echo "missing $t" >&2; exit 2; }
done

ACCOUNT=$(aws sts get-caller-identity --query Account --output text)
REGISTRY="$ACCOUNT.dkr.ecr.$REGION.amazonaws.com"
IMAGE="$REGISTRY/$REPO:$VERSION"

echo "==> ECR login"
aws ecr get-login-password --region "$REGION" \
  | docker login --username AWS --password-stdin "$REGISTRY"

if [[ -n "$OCI_TARBALL" ]]; then
  echo "==> loading OCI tarball"
  docker load -i "$OCI_TARBALL"
  # Expect the tarball to name the image after rust-builder:$VERSION.
  docker tag "wasmos-build-agent:$VERSION" "$IMAGE"
else
  echo "==> building from image at ../rust-builder.ext4 via OCI wrap"
  echo "NOTE: a sibling oci-wrap.sh step is pending. For now, build" >&2
  echo "the OCI image via your usual Dockerfile + docker buildx, tag" >&2
  echo "as wasmos-build-agent:$VERSION, then re-run with --tarball" >&2
  echo "or against the local docker image store." >&2
  docker image inspect "wasmos-build-agent:$VERSION" >/dev/null || {
    echo "image wasmos-build-agent:$VERSION not in local docker" >&2
    exit 2
  }
  docker tag "wasmos-build-agent:$VERSION" "$IMAGE"
fi

echo "==> pushing $IMAGE"
docker push "$IMAGE"
echo "==> done: $IMAGE"
echo
echo "Point AwsConfig.task_definition's container.image at:"
echo "    $IMAGE"
