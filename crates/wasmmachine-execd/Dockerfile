FROM rust:1.84-slim AS builder

WORKDIR /build

# Copy only native crates needed for execd
COPY crates/wasmmachine-types crates/wasmmachine-types
COPY crates/wasmmachine-execd crates/wasmmachine-execd

# Create a minimal workspace (excludes wasm-only crates)
RUN printf '[workspace]\nresolver = "2"\nmembers = [\n  "crates/wasmmachine-types",\n  "crates/wasmmachine-execd",\n]\n' > Cargo.toml

RUN cargo build --release -p wasmmachine-execd \
    && strip target/release/wasmmachine-execd

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*

# Install wasmtime for cell execution
RUN curl https://wasmtime.dev/install.sh -sSf | bash
ENV PATH="/root/.wasmtime/bin:${PATH}"

COPY --from=builder /build/target/release/wasmmachine-execd /usr/local/bin/wasmmachine-execd

EXPOSE 9091
ENV RUST_LOG=wasmmachine_execd=info
VOLUME ["/var/lib/wasmmachine/execd"]
ENTRYPOINT ["wasmmachine-execd"]
CMD ["start"]
