#!/usr/bin/env sh
# Build a multi-arch image locally and push it to your own registry.
# Nothing is built in GitHub Actions — run this from your machine (or a build
# box) after `docker login <registry>`.
#
# Usage:
#   IMAGE=registry.example.com/team/unigo:0.1.0 scripts/publish-image.sh
#   IMAGE=ghcr.io/youruser/unigo:latest PLATFORMS=linux/amd64,linux/arm64 scripts/publish-image.sh
#
# The Dokploy deployment can then reference that image via UNIGO_IMAGE, or you
# can skip registries entirely and let Dokploy build from your Git repo.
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
