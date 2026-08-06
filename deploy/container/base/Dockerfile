# wasmos-daemon base image — F1 of the container arc.
#
# Reusable across F2 (Cloudflare Containers), F3 (Fly.io Machines),
# F4 (generic Docker). Target-specific adapters FROM this image and
# layer their own wrangler/fly/compose config on top.
#
# Build sequence (two-step, run from the repo root):
#   just build-container-base
# which runs:
#   1. `just build-daemon-x86_64-linux`  — cross-compile the ELF via
#      cargo-zigbuild (macOS host → x86_64-unknown-linux-musl).
#   2. `docker build -f deploy/container/base/Dockerfile .`  — this file.
#
# No in-container Rust toolchain: the build happens outside so the
# image stays minimal (target: <25 MB). The tradeoff is the operator
# needs cargo-zigbuild locally; that's already required for the Nanos
# path (`just build-node-x86_64-linux`) so the requirement is not new.

# Builder stage — creates the two writable directories (/var/run/wasmos
# and /var/lib/wasmos) with the correct nonroot ownership so the
# distroless image doesn't need mkdir/chown at build time (it has no
# shell). Also strips the daemon ELF for size.
FROM alpine:3.20 AS builder
COPY target/x86_64-unknown-linux-musl/release/wasmos-daemon /wasmos-daemon
RUN mkdir -p /rootfs/usr/local/bin /rootfs/var/run/wasmos /rootfs/var/lib/wasmos && \
    cp /wasmos-daemon /rootfs/usr/local/bin/wasmos-daemon && \
    chmod 0755 /rootfs/usr/local/bin/wasmos-daemon && \
    chown -R 65532:65532 /rootfs/var/run/wasmos /rootfs/var/lib/wasmos

# distroless/static:nonroot — smallest possible runtime, no shell, no
# libc, runs as uid 65532 by default. Perfect for a static musl ELF
# that binds a Unix socket + writes to a state dir. If a target needs
# a shell for debug (e.g. `docker exec` sessions), FROM this image in
# a debug variant that layers busybox on top — do NOT add a shell here.
FROM gcr.io/distroless/static-debian12:nonroot

# Default socket path — /var/run/wasmos/tegmentum.sock. Operators
# bind-mount /var/run/wasmos:/var/run/wasmos to talk to the daemon
# from the host. The distroless nonroot user needs write access to
# this directory; ensure the host mount is chown'd 65532:65532.
ENV WASMOS_SOCKET=/var/run/wasmos/tegmentum.sock

# Default audit path — /var/lib/wasmos/audit.db. Operators bind-mount
# a persistent volume here so audit records survive container restarts.
# Same uid ownership requirement as WASMOS_SOCKET.
ENV WASMOS_AUDIT_STORAGE_PATH=/var/lib/wasmos/audit.db

# Point XDG_RUNTIME_DIR at the same volume as the socket so the daemon's
# bootstrap admin token (wasmos-daemon-<uid>.bootstrap-token) lands
# alongside `tegmentum.sock` instead of in /tmp — one bind-mount instead
# of two for the operator UX. `paths.rs` walks env -> XDG_RUNTIME_DIR ->
# /tmp fallback, so setting this here catches every uid variant the
# distroless base could resolve to.
ENV XDG_RUNTIME_DIR=/var/run/wasmos

# Bring in the daemon ELF and the pre-created writable dirs from the
# builder stage (ownership already set to uid 65532). Two COPY --from
# invocations because distroless doesn't let us COPY a whole subtree
# preserving ownership without --chown.
COPY --from=builder /rootfs/usr/local/bin/wasmos-daemon /usr/local/bin/wasmos-daemon
COPY --from=builder --chown=65532:65532 /rootfs/var/run/wasmos /var/run/wasmos
COPY --from=builder --chown=65532:65532 /rootfs/var/lib/wasmos /var/lib/wasmos

# No HEALTHCHECK here — distroless has no curl. Target-specific images
# add their own healthcheck via a wrapper that hits the Unix socket.
# For quick local probing from the host:
#   curl -s --unix-socket /var/run/wasmos/tegmentum.sock http://localhost/

USER nonroot
ENTRYPOINT ["/usr/local/bin/wasmos-daemon"]
CMD ["serve"]
