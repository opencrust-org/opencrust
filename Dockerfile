FROM rust:1.98-slim-bookworm AS builder
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev ca-certificates \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
COPY assets/ assets/
# Compile the embedded WhatsApp sidecar and the audited npm lockfile.
COPY sidecar/whatsapp-web/index.mjs sidecar/whatsapp-web/package.json sidecar/whatsapp-web/package-lock.json sidecar/whatsapp-web/
RUN cargo build --locked --release --package opencrust --bin opencrust

FROM ubuntu:24.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get upgrade -y --no-install-recommends \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates libssl3t64 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /build/target/release/opencrust /usr/local/bin/opencrust
RUN useradd -m -s /bin/bash opencrust
USER opencrust
WORKDIR /home/opencrust
RUN opencrust --version
EXPOSE 3888
ENTRYPOINT ["opencrust"]
CMD ["start", "--host", "0.0.0.0"]
