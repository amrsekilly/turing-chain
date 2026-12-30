# Multi-stage build for Turing Chain (TRNG) v0.5.0
FROM rust:1-bookworm AS builder

WORKDIR /src
COPY Cargo.toml ./
COPY crates ./crates
COPY site/explorer.html ./site/explorer.html
COPY site/dashboard.html ./site/dashboard.html

RUN cargo build --release --bin turingd --bin turing-cli --bin turing-gateway

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --create-home --home-dir /data --uid 1000 turing

COPY --from=builder /src/target/release/turingd /usr/local/bin/turingd
COPY --from=builder /src/target/release/turing-cli /usr/local/bin/turing-cli
COPY --from=builder /src/target/release/turing-gateway /usr/local/bin/turing-gateway

USER turing
WORKDIR /data

EXPOSE 8545 8787 9001
VOLUME ["/data"]

HEALTHCHECK --interval=10s --timeout=3s --start-period=5s --retries=3 \
  CMD curl -fsS http://127.0.0.1:8545/health || exit 1

ENTRYPOINT ["turingd"]
CMD ["--role", "leader", "--data-dir", "/data", "--listen", "0.0.0.0:8545", "--p2p-listen", "0.0.0.0:9001"]
