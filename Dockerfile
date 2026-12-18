# ── Build stage ──────────────────────────────────────────────────────────────
FROM rust:1-slim-bookworm AS builder
WORKDIR /src

# UniGo embeds SQLite (bundled) and uses rustls, so no system OpenSSL is needed.
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY templates ./templates
COPY static ./static

RUN cargo build --release --locked

# ── Runtime stage ────────────────────────────────────────────────────────────
FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --home-dir /home/unigo unigo \
    && mkdir -p /data \
    && chown -R unigo:unigo /data

COPY --from=builder /src/target/release/unigo /usr/local/bin/unigo

USER unigo
ENV UNIGO_DATA_DIR=/data \
    PORT=3000 \
    BIND_ADDR=0.0.0.0 \
    RUST_LOG=unigo=info

VOLUME ["/data"]
EXPOSE 3000

HEALTHCHECK --interval=30s --timeout=3s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:3000/health || exit 1

CMD ["unigo"]
