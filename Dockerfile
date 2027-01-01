FROM rust:1.98-slim-bookworm AS builder
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev ca-certificates \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
# The WhatsApp wrapper embeds both files at compile time.
COPY sidecar/whatsapp-web/index.mjs sidecar/whatsapp-web/package.json sidecar/whatsapp-web/
RUN cargo build --locked --release --package opencrust --bin opencrust

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libssl3 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /build/target/release/opencrust /usr/local/bin/opencrust
RUN useradd -m -s /bin/bash opencrust
USER opencrust
WORKDIR /home/opencrust
# The gateway serves /assets relative to its working directory.
COPY assets/ assets/
RUN opencrust --version && test -s assets/webchat/main.js && test -s assets/webchat/styles.css
EXPOSE 3888
ENTRYPOINT ["opencrust"]
CMD ["start", "--host", "0.0.0.0"]
