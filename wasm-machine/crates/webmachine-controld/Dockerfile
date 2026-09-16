FROM rust:1.84-slim AS builder

WORKDIR /build

# Copy only native crates needed for controld
COPY crates/webmachine-types crates/webmachine-types
COPY crates/webmachine-controld crates/webmachine-controld
COPY crates/wireguard-core crates/wireguard-core

# Create a minimal workspace (excludes wasm-only crates)
RUN printf '[workspace]\nresolver = "2"\nmembers = [\n  "crates/webmachine-types",\n  "crates/webmachine-controld",\n  "crates/wireguard-core",\n]\n' > Cargo.toml

RUN cargo build --release -p webmachine-controld \
    && strip target/release/webmachine-controld

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=builder /build/target/release/webmachine-controld /usr/local/bin/webmachine-controld

EXPOSE 9090
ENV RUST_LOG=webmachine_controld=info
ENTRYPOINT ["webmachine-controld"]
CMD ["start"]
