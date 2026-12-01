FROM rust:1-bookworm AS builder

WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 1000 --user-group --create-home --home-dir /app --shell /usr/sbin/nologin atul \
    && mkdir -p /app/data \
    && chown -R atul:atul /app

WORKDIR /app
COPY --from=builder /build/target/release/bot-atul /usr/local/bin/bot-atul

USER atul
ENTRYPOINT ["/usr/local/bin/bot-atul"]
