# wasmos-daemon Cloudflare Containers adapter — F2 of the container arc.
#
# Cloudflare Containers expects the container to listen on TCP at the
# `defaultPort` declared by the Worker's Container subclass. The F1 base
# image (distroless-static) exposes the daemon on a Unix socket only, and
# has no shell to launch a second process. So this F2 image cannot simply
# `FROM wasmos-daemon-base` — the base's read-only distroless rootfs
# doesn't fit the "add socat + shell entrypoint" shape.
#
# Design (option A per F2 planning): alpine base + socat that bridges
# TCP 8080 -> /var/run/wasmos/tegmentum.sock, with the daemon still owning
# the socket. Rationale:
#   - No daemon changes (option B is a real crate-level feature, out of
#     F2 packaging scope; see wasmos-daemon/server.rs).
#   - No parallel build artifact (option C splits the build matrix; every
#     downstream cross-compile step becomes twice as long).
#   - Auth-passthrough works unchanged: socat proxies the raw HTTP
#     bytestream, so the `Authorization: Bearer <token>` header the CF
#     Worker forwards reaches the daemon intact (G3 requires this).
#
# Build (from repo root):
#   just build-daemon-x86_64-linux            # produces target/x86_64-.../wasmos-daemon
#   docker build --platform linux/amd64 \
#       -f deploy/container/cloudflare/Dockerfile \
#       -t wasmos-daemon-cloudflare:latest .
#
# `wrangler deploy` runs an equivalent `docker build` automatically when
# `image = "./Dockerfile"` in wrangler.jsonc — but the daemon ELF still
# needs to be present in target/x86_64-unknown-linux-musl/release/ before
# wrangler is invoked. This is the same operator prerequisite F1 has.

# ---- builder: create writable dirs with the correct nonroot ownership -----
#
# Distroless conventions used uid 65532. We keep the same uid here so
# ownership assumptions from the F1 base carry over to any tooling an
# operator already wrote (bind-mount chown recipes, K8s securityContext).
FROM alpine:3.20 AS builder
COPY target/x86_64-unknown-linux-musl/release/wasmos-daemon /wasmos-daemon
RUN mkdir -p /rootfs/usr/local/bin /rootfs/var/run/wasmos /rootfs/var/lib/wasmos && \
    cp /wasmos-daemon /rootfs/usr/local/bin/wasmos-daemon && \
    chmod 0755 /rootfs/usr/local/bin/wasmos-daemon && \
    chown -R 65532:65532 /rootfs/var/run/wasmos /rootfs/var/lib/wasmos

# ---- runtime -------------------------------------------------------------
#
# alpine:3.20 = ~5 MiB base + socat (~200 KiB) + tini (~50 KiB) + the
# daemon ELF (~13 MiB static-musl). Final image budget: ~20 MiB, still
# well under the F1 <25 MiB target when accounting for the F2-specific
# wrapper cost.
FROM alpine:3.20

# socat: TCP<->UDS bridge (the whole reason we're not FROMing the F1 base).
# tini: PID 1 that reaps zombies and forwards SIGTERM to both children,
#       otherwise `docker stop` / CF instance shutdown leaks the daemon.
# ca-certificates: not strictly needed by the daemon, but CF-hosted
#       workloads that use `wasmos.http.request` (once G-arc grows outbound
#       HTTP) will need them — cheap to include now.
RUN apk add --no-cache socat tini ca-certificates && \
    addgroup -g 65532 -S nonroot && \
    adduser -u 65532 -G nonroot -S -H nonroot

# Match the F1 base's env contract exactly — the daemon's paths.rs resolves
# every path against these, so any operator recipe written against F1 works
# unchanged when deployed to CF.
ENV WASMOS_SOCKET=/var/run/wasmos/tegmentum.sock
ENV WASMOS_AUDIT_STORAGE_PATH=/var/lib/wasmos/audit.db
ENV XDG_RUNTIME_DIR=/var/run/wasmos

# TCP port socat listens on. Referenced by src/index.ts `defaultPort` —
# keep both in sync if you change it. 8080 is arbitrary; CF Containers has
# no restriction other than "not privileged" (well below 1024).
ENV WASMOS_CF_TCP_PORT=8080

# Bring in the daemon + pre-owned writable dirs from the builder stage.
# Two COPY --from invocations: the daemon needs uid 0 exec, the state
# dirs need uid 65532 write — mixing them in one COPY loses the ownership.
COPY --from=builder /rootfs/usr/local/bin/wasmos-daemon /usr/local/bin/wasmos-daemon
COPY --from=builder --chown=65532:65532 /rootfs/var/run/wasmos /var/run/wasmos
COPY --from=builder --chown=65532:65532 /rootfs/var/lib/wasmos /var/lib/wasmos

# Entrypoint script. Kept out-of-line (not a `CMD sh -c "..."`) so
# operators can `docker exec` / `wrangler containers ssh` and read it to
# understand what's actually running.
COPY deploy/container/cloudflare/entrypoint.sh /usr/local/bin/entrypoint.sh
RUN chmod 0755 /usr/local/bin/entrypoint.sh

EXPOSE 8080

USER nonroot

# tini as PID 1: correct signal forwarding to socat + daemon on shutdown,
# and zombie reaping if either child ever forks.
ENTRYPOINT ["/sbin/tini", "--", "/usr/local/bin/entrypoint.sh"]
