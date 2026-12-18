# ── Build stage ──────────────────────────────────────────────────────────────
FROM rust:1-slim-bookworm AS builder
WORKDIR /src

# ipverse/geo-ip-blocks commit pinned for reproducible builds; override with
# `--build-arg GEOIP_REF=<commit-or-tag>` to refresh the country IP blocks.
ARG GEOIP_REF=6858afa518899d27d086aae7a8ef6f2a6de0adad

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*

# UniGo embeds libSQL (bundled SQLite engine) and uses rustls, so no system
# OpenSSL is needed.
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY templates ./templates
COPY static ./static
COPY scripts ./scripts

RUN cargo build --release --locked \
    && sh scripts/fetch-geoip.sh /src/target/release/unigo /geoip/ipverse.bin

# ── Runtime stage ────────────────────────────────────────────────────────────
FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --home-dir /home/unigo unigo \
    && mkdir -p /data /usr/share/unigo/geoip \
    && chown -R unigo:unigo /data

COPY --from=builder /src/target/release/unigo /usr/local/bin/unigo
COPY --from=builder /geoip/ipverse.bin /usr/share/unigo/geoip/ipverse.bin

USER unigo
ENV UNIGO_DATA_DIR=/data \
    PORT=3000 \
    BIND_ADDR=0.0.0.0 \
    RUST_LOG=unigo=info \
    UNIGO_GEOIP_FILE=/usr/share/unigo/geoip/ipverse.bin

VOLUME ["/data"]
EXPOSE 3000

HEALTHCHECK --interval=30s --timeout=3s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:3000/health || exit 1

CMD ["unigo"]
