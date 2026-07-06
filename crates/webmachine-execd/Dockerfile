FROM rust:1.84-slim AS builder

WORKDIR /build

# Copy only native crates needed for execd
COPY crates/webmachine-types crates/webmachine-types
COPY crates/webmachine-execd crates/webmachine-execd

# Create a minimal workspace (excludes wasm-only crates)
RUN printf '[workspace]\nresolver = "2"\nmembers = [\n  "crates/webmachine-types",\n  "crates/webmachine-execd",\n]\n' > Cargo.toml

RUN cargo build --release -p webmachine-execd \
    && strip target/release/webmachine-execd

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*

# Install wasmtime for cell execution
RUN curl https://wasmtime.dev/install.sh -sSf | bash
ENV PATH="/root/.wasmtime/bin:${PATH}"

COPY --from=builder /build/target/release/webmachine-execd /usr/local/bin/webmachine-execd

EXPOSE 9091
ENV RUST_LOG=webmachine_execd=info
VOLUME ["/var/lib/webmachine/execd"]
ENTRYPOINT ["webmachine-execd"]
CMD ["start"]
