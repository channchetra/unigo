#!/usr/bin/env sh
# Build the UniGo image locally (single-arch, for this machine).
#
# Usage:
#   scripts/build-image.sh                       # tags unigo:prod
#   IMAGE=registry.example.com/team/unigo:0.1.0 scripts/build-image.sh
#   GEOIP_REF=<ipverse-commit> scripts/build-image.sh
#
# The build downloads the pinned ipverse/geo-ip-blocks dataset and bakes the
# compiled GeoIP index into the image. No CI service is involved.
set -eu

IMAGE="${IMAGE:-unigo:prod}"
GEOIP_REF="${GEOIP_REF:-6858afa518899d27d086aae7a8ef6f2a6de0adad}"

docker build \
  --build-arg "GEOIP_REF=${GEOIP_REF}" \
  -t "$IMAGE" \
  "$@" \
  .

echo "Built ${IMAGE}"
