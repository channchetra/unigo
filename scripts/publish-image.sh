#!/usr/bin/env sh
# Build a multi-arch image locally and push it to your own registry.
# Nothing is built in GitHub Actions — run this from your machine (or a build
# box) after `docker login <registry>`.
#
# Usage:
#   IMAGE=sovichetra/unigo:latest scripts/publish-image.sh
#   IMAGE=sovichetra/unigo:0.1.0 scripts/publish-image.sh
#   IMAGE=registry.example.com/team/unigo:0.1.0 PLATFORMS=linux/amd64,linux/arm64 scripts/publish-image.sh
#
# The production Compose stacks pull sovichetra/unigo:latest by default; override
# UNIGO_IMAGE to pin a version tag or use your own registry image.
set -eu

if [ -z "${IMAGE:-}" ]; then
  echo "Set IMAGE to the target image reference, e.g. registry.example.com/team/unigo:0.1.0" >&2
  exit 1
fi
PLATFORMS="${PLATFORMS:-linux/amd64,linux/arm64}"
GEOIP_REF="${GEOIP_REF:-6858afa518899d27d086aae7a8ef6f2a6de0adad}"

docker buildx build \
  --platform "$PLATFORMS" \
  --build-arg "GEOIP_REF=${GEOIP_REF}" \
  -t "$IMAGE" \
  --push \
  "$@" \
  .

echo "Pushed ${IMAGE} (${PLATFORMS})"
