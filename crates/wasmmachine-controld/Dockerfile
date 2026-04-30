FROM rust:1.84-slim AS builder

WORKDIR /build

# Copy only native crates needed for controld
COPY crates/wasmmachine-types crates/wasmmachine-types
COPY crates/wasmmachine-controld crates/wasmmachine-controld
COPY crates/wireguard-core crates/wireguard-core

# Create a minimal workspace (excludes wasm-only crates)
RUN printf '[workspace]\nresolver = "2"\nmembers = [\n  "crates/wasmmachine-types",\n  "crates/wasmmachine-controld",\n  "crates/wireguard-core",\n]\n' > Cargo.toml

RUN cargo build --release -p wasmmachine-controld \
    && strip target/release/wasmmachine-controld

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=builder /build/target/release/wasmmachine-controld /usr/local/bin/wasmmachine-controld

EXPOSE 9090
ENV RUST_LOG=wasmmachine_controld=info
ENTRYPOINT ["wasmmachine-controld"]
CMD ["start"]
