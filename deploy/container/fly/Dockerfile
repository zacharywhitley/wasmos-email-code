# wasmos-daemon Fly.io Machines adapter — F3 of the container arc.
#
# Fly.io Machines are Firecracker microVMs — where the user originally
# wanted a "microVM" story. Each machine runs a single container image
# under a full Linux userspace (unlike CF's isolate-adjacent runtime).
#
# Same TCP-vs-UDS constraint as F2: Fly's [[services]] block expects
# an `internal_port` (TCP), and our daemon serves on a Unix socket
# only. Same fix as F2: alpine + socat bridging TCP 8080 → the daemon's
# UDS. The Dockerfile is deliberately close-to-identical to F2's
# because "wrap a UDS daemon in TCP for cloud deploy" is the same
# problem twice — refactor to a shared adapter if a third target
# needs it.
#
# Build (from repo root):
#   just build-daemon-x86_64-linux
#   docker build --platform linux/amd64 \
#       -f deploy/container/fly/Dockerfile \
#       -t wasmos-daemon-fly:latest .
#
# `fly deploy` runs an equivalent `docker build` automatically when
# `[build] dockerfile = "Dockerfile"` in fly.toml. The daemon ELF
# still needs to be present in target/x86_64-unknown-linux-musl/release/
# before `fly deploy` is invoked — same operator prerequisite as F1/F2.
#
# Persistence: unlike CF Containers' ephemeral disk, Fly Machines have
# native `[mounts]` for persistent volumes — see fly.toml. That means
# the audit chain actually survives across machine restarts on Fly,
# which is a meaningful upgrade over F2's "each cold-start mints a new
# bootstrap token" behavior.

# ---- builder: create writable dirs with the correct nonroot ownership -----
FROM alpine:3.20 AS builder
COPY target/x86_64-unknown-linux-musl/release/wasmos-daemon /wasmos-daemon
RUN mkdir -p /rootfs/usr/local/bin /rootfs/var/run/wasmos /rootfs/var/lib/wasmos && \
    cp /wasmos-daemon /rootfs/usr/local/bin/wasmos-daemon && \
    chmod 0755 /rootfs/usr/local/bin/wasmos-daemon && \
    chown -R 65532:65532 /rootfs/var/run/wasmos /rootfs/var/lib/wasmos

# ---- runtime -------------------------------------------------------------
#
# alpine:3.20 (~5 MiB) + socat (~200 KiB) + tini (~50 KiB) + the daemon
# ELF (~13 MiB). Final: ~20 MiB. Fits comfortably under Fly's default
# 512 MB machine memory + 1 GB rootfs.
FROM alpine:3.20

RUN apk add --no-cache socat tini ca-certificates && \
    addgroup -g 65532 -S nonroot && \
    adduser -u 65532 -G nonroot -S -H nonroot

# Match the F1 base env contract — operator recipes written against F1
# work unchanged on Fly.
ENV WASMOS_SOCKET=/var/run/wasmos/tegmentum.sock
ENV WASMOS_AUDIT_STORAGE_PATH=/var/lib/wasmos/audit.db
ENV XDG_RUNTIME_DIR=/var/run/wasmos

# TCP port socat listens on. Referenced by fly.toml `internal_port`
# — keep both in sync if you change it.
ENV WASMOS_FLY_TCP_PORT=8080

COPY --from=builder /rootfs/usr/local/bin/wasmos-daemon /usr/local/bin/wasmos-daemon
COPY --from=builder --chown=65532:65532 /rootfs/var/run/wasmos /var/run/wasmos
COPY --from=builder --chown=65532:65532 /rootfs/var/lib/wasmos /var/lib/wasmos

# Entrypoint kept out-of-line so `fly ssh console` operators can read
# what's actually running. Reused verbatim from F2 — the TCP-wrap
# problem is identical.
COPY deploy/container/fly/entrypoint.sh /usr/local/bin/entrypoint.sh
RUN chmod 0755 /usr/local/bin/entrypoint.sh

EXPOSE 8080

USER nonroot

# tini as PID 1: correct signal forwarding + zombie reaping on Fly
# machine shutdown (SIGTERM cascade via Firecracker's rc.stop).
ENTRYPOINT ["/sbin/tini", "--", "/usr/local/bin/entrypoint.sh"]
