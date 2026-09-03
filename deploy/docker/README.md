# wasmos-httpd — Docker

A minimal, multi-stage Dockerfile for the `wasmos` binary. The image
contains only the host (`wasmos` CLI) — the `.wasm` component you want
to serve is supplied at run time, either by volume mount (recommended
for iteration) or by an extra `COPY` in a downstream Dockerfile
(recommended for immutable deploys).

## Build

Run from the **repository root** (the build context must include the
whole workspace so `cargo build -p wasmos-cli` can resolve path deps):

```bash
docker build -f deploy/docker/Dockerfile -t wasmos-httpd:local .
```

First build: 5–15 minutes depending on your machine. Subsequent builds
reuse the cargo registry + `target/` cache mounts baked into the
Dockerfile via `--mount=type=cache`.

## Run — volume-mount the .wasm (dev / iteration loop)

```bash
# Build the component you want to serve (host, one-shot):
cargo build --release -p wasmos-app-axum --target wasm32-wasip2

# Serve it. -p 8080:8080 publishes the container port. The bind mount
# makes rebuilds of the .wasm visible without rebuilding the image.
docker run --rm -p 8080:8080 \
  -v "$(pwd)/target/wasm32-wasip2/release:/app/dist:ro" \
  wasmos-httpd:local \
  http serve /app/dist/wasmos_app_axum.wasm --listen 0.0.0.0:8080

# Smoke test:
curl -s http://localhost:8080/
```

Notes:

- `--listen 0.0.0.0:8080` is **required** inside the container. The
  CLI's default is `127.0.0.1:8080`, which is only reachable from
  inside the container's own network namespace and would make
  `-p 8080:8080` look broken.
- The volume is mounted `:ro`. The wasmos process runs as the
  distroless `nonroot` user (uid 65532) and only needs read access.
- Bring-your-own routes.toml the same way:
  `-v "$(pwd)/routes.toml:/app/routes.toml:ro"`, then append
  `--routes /app/routes.toml`.

## Run — bake the .wasm into the image (production / immutable)

Write a tiny downstream Dockerfile:

```dockerfile
FROM wasmos-httpd:local
COPY wasmos_app_axum.wasm /app/app.wasm
CMD ["http", "serve", "/app/app.wasm", "--listen", "0.0.0.0:8080"]
```

```bash
docker build -t myapp:1.2.3 .
docker run --rm -p 8080:8080 myapp:1.2.3
```

That gives you a single, content-addressable artifact — no external
volume dependency, reproducible across every host. Prefer this in CI
and for anything that ships to production; prefer the bind mount for
edit-compile-reload iteration.

## Volume-mount vs. bake-in — when to pick which

| Situation | Pick |
|---|---|
| Local dev — recompiling the .wasm every few minutes | **Bind mount**. Rebuild the .wasm, no image rebuild. |
| CI end-to-end tests against a specific .wasm | **Bind mount**. Test artifact is a job input, not baked. |
| Production rollout, per-version image tag | **Bake**. Immutable, content-addressable, no drift. |
| Multi-tenant registry (`wasmos registry serve`) | **Bake** the registry default; **mount** or CAS user components. |
| TLS in front of the container | Mount cert + key `:ro`, pass `--tls-cert /tls/fullchain.pem --tls-key /tls/privkey.pem`. |

## TLS

Termination is done by wasmos itself (rustls, HTTP/1.1 only):

```bash
docker run --rm -p 8443:8443 \
  -v "$(pwd)/dist:/app/dist:ro" \
  -v "$(pwd)/tls:/tls:ro" \
  wasmos-httpd:local \
  http serve /app/dist/app.wasm \
    --listen 0.0.0.0:8443 \
    --tls-cert /tls/fullchain.pem \
    --tls-key  /tls/privkey.pem
```

Both `--tls-cert` and `--tls-key` must be supplied together (the CLI
enforces this).

## Runtime image choice

The runtime stage is `gcr.io/distroless/cc-debian12` (glibc + libgcc +
libstdc++, no shell). Two swaps you might want:

- **Need `docker exec` shell access?** Change the final `FROM` to
  `gcr.io/distroless/cc-debian12:debug` (adds busybox).
- **Distroless not workable at all** (air-gapped registry etc.)?
  Swap the final stage to `debian:stable-slim` and add
  `RUN useradd --system --uid 65532 --gid nogroup wasmos` before the
  `USER` line.

## Validation performed

- `docker` was available in the build environment but the image
  itself was **not built** as part of this deployment work (that's
  the operator's job, and it takes long enough that we don't want
  to bake it into a lint pass).
- The Dockerfile was reviewed manually against `Dockerfile` best
  practices: multi-stage, `--mount=type=cache` for cargo, `USER`
  set, exec-form `ENTRYPOINT`, no `sudo`, no `curl | sh`, no
  `apt-get install` without `--no-install-recommends` (not needed
  here — distroless has nothing to install into).
