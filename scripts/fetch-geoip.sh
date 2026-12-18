#!/usr/bin/env sh
# Download ipverse/geo-ip-blocks and compile the compact UniGo GeoIP index.
#
# Usage: scripts/fetch-geoip.sh [unigo-binary] [output-file]
# Env:   GEOIP_REF   ipverse/geo-ip-blocks commit/tag (default pinned below)
#
# Used by the Dockerfile and handy for local builds (`cargo build --release`
# then `sh scripts/fetch-geoip.sh` produces ./data/geoip/ipverse.bin, which the
# server loads automatically when present).
set -eu

GEOIP_REF="${GEOIP_REF:-6858afa518899d27d086aae7a8ef6f2a6de0adad}"
BIN="${1:-./target/release/unigo}"
OUT="${2:-./data/geoip/ipverse.bin}"

if [ ! -x "$BIN" ]; then
  echo "UniGo binary not found or not executable: $BIN" >&2
  echo "Build it first (cargo build --release) or pass the path as the first argument." >&2
  exit 1
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

echo "Downloading ipverse/geo-ip-blocks @ ${GEOIP_REF}..."
curl -fsSL "https://github.com/ipverse/geo-ip-blocks/archive/${GEOIP_REF}.tar.gz" -o "$TMP/geoip.tar.gz"
mkdir -p "$TMP/src"
tar -xzf "$TMP/geoip.tar.gz" -C "$TMP/src" --strip-components=1

mkdir -p "$(dirname "$OUT")"
"$BIN" geoip-build "$TMP/src/country" "$OUT"
