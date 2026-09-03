# syntax=docker/dockerfile:1.7
#
# Multi-stage build for the `wasmos` binary.
#
# Stage 1 (builder): rust:1-bookworm compiles the wasmos-cli crate.
#   The workspace contains crates that only build for wasm32-wasip2
#   (crates/app-*, crates/spike-case2*) — building them on the host
#   would need the wasm32-wasip2 target installed. We sidestep that
#   entirely by using `-p wasmos-cli`, which only pulls in the host
#   crates that its dependency graph actually needs.
#
# Stage 2 (runtime): gcr.io/distroless/cc-debian12 gives us glibc +
#   libgcc_s + libstdc++ (needed by rustls' ring + wasmtime's cranelift)
#   without a shell, package manager, or /bin/sh. Fine for `wasmos http
#   serve` since we don't shell out. If you need `docker exec sh` for
#   debugging, use the `:debug` variant of the same image, or swap the
#   final stage for `debian:stable-slim`.
#
# The image does NOT bake in a .wasm component. See ./README.md for the
# volume-mount vs. bake-in tradeoff.

ARG RUST_VERSION=1.83
ARG DEBIAN_CODENAME=bookworm

# ---- Stage 1: builder ------------------------------------------------
FROM rust:${RUST_VERSION}-${DEBIAN_CODENAME} AS builder

WORKDIR /src

# Copy the workspace. .dockerignore keeps target/, .git/, and demos/
# artifacts out of the context so this stays fast.
COPY . .

# --locked pins to the checked-in Cargo.lock (no network churn / no
# accidental resolver upgrades in the image). -p wasmos-cli avoids
# pulling wasm32-wasip2-only crates into the host build.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p wasmos-cli \
 && cp /src/target/release/wasmos /usr/local/bin/wasmos \
 && /usr/local/bin/wasmos --help >/dev/null

# ---- Stage 2: runtime ------------------------------------------------
FROM gcr.io/distroless/cc-debian12 AS runtime

# distroless/cc ships nonroot uid=65532; we run as that user so a
# volume-mounted /app/dist stays owned by the host user (mount with
# `:ro` if you want to be extra sure the wasm can't be modified from
# inside).
USER nonroot:nonroot

WORKDIR /app

COPY --from=builder /usr/local/bin/wasmos /usr/local/bin/wasmos

# Documented default. The CLI's own `--listen` default is
# 127.0.0.1:8080; supply `--listen 0.0.0.0:8080` at run time so the
# port is reachable from outside the container (see ./README.md).
EXPOSE 8080

# Use the exec form so signals reach the wasmos process directly
# (no /bin/sh wrapper in distroless anyway).
ENTRYPOINT ["/usr/local/bin/wasmos"]

# No CMD: the operator supplies the subcommand + args
# (e.g. `http serve /app/dist/foo.wasm --listen 0.0.0.0:8080`).
# `docker run wasmos-httpd:local` with no args prints `--help`.
