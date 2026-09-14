# syntax=docker/dockerfile:1.7

# ---- build stage ----------------------------------------------------------
FROM rust:1.85-bookworm AS build
WORKDIR /src

# Copy the whole workspace. Cargo needs the workspace manifest and all member
# crate manifests to resolve the dependency graph, and this project's manifest
# uses `members = ["crates/*"]`, so a scoped copy would need to enumerate
# every crate. Copying `.` is honest.
COPY . .

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release -p wasm-continuity-example-service-runner \
    && cp /src/target/release/wasm-continuity-service-runner /usr/local/bin/

# ---- runtime stage --------------------------------------------------------
FROM debian:bookworm-slim AS runtime

# glibc + CA bundle. Nothing else is needed — this binary talks plain HTTP
# and its only external I/O is the filesystem.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# Non-root runtime user. The mount targets below are chown'd to this uid.
RUN useradd --system --create-home --uid 65532 wcs

COPY --from=build /usr/local/bin/wasm-continuity-service-runner /usr/local/bin/

RUN install -d -o wcs -g wcs /var/lib/wasm-continuity /var/log/wasm-continuity

USER wcs

ENV WCS_BIND_ADDR=0.0.0.0:8080 \
    WCS_ENVELOPE_DIR=/var/lib/wasm-continuity/envelopes \
    WCS_AUDIT_PATH=/var/log/wasm-continuity/audit.jsonl

EXPOSE 8080

ENTRYPOINT ["/usr/local/bin/wasm-continuity-service-runner"]
