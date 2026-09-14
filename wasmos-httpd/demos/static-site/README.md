# demos/static-site — nginx as a lambda

A wasi:http/proxy component (`wasmos-app-static`) that serves files
out of a single wasi:filesystem preopen. The demo directory shape:

```
www/
  index.html          "<h1>hello from a wasm static server</h1>"
  style.css           "body { font-family: sans-serif; }"
  img/pixel.png       1x1 transparent PNG (checked in)
  nested/deeper.html  "<p>deeper</p>"
```

## Run recipe

Build the component + the CLI, then serve:

```sh
cargo build --release -p wasmos-app-static --target wasm32-wasip2
cargo build --release -p wasmos-cli

./target/release/wasmos http serve \
    target/wasm32-wasip2/release/wasmos-app-static.wasm \
    --listen 127.0.0.1:9099 \
    --preopen "$(pwd)/demos/static-site/www:/www"
```

Then in another shell:

```sh
curl -sf http://127.0.0.1:9099/index.html
curl -sf http://127.0.0.1:9099/               # falls back to index.html
curl -sf http://127.0.0.1:9099/style.css
curl -sf http://127.0.0.1:9099/img/pixel.png -o /tmp/pixel.png
curl -sf http://127.0.0.1:9099/nested/deeper.html
curl -s  -o /dev/null -w '%{http_code}\n' http://127.0.0.1:9099/nope   # 404
```

Or run `./demos/static-site/smoke.sh` to do all of the above
automatically and assert the expected bodies + `Content-Type` headers.

## What capability was granted

Exactly one: a read-only wasi:filesystem descriptor rooted at
`demos/static-site/www` on the host, visible to the guest as `/www`.
That is the entire "authority" this server has. No network egress, no
write access, no other filesystem access, no ambient credentials.
`wasmos http serve --help` documents the `--preopen HOST_PATH:GUEST_PATH`
syntax, which is repeatable and defaults to no preopens (i.e. no
filesystem access) if never passed.

## The framing

This is nginx as a lambda: a shared wasm component plus a capability
grant. The component doesn't know or care about the host directory
layout — swap `--preopen ./blog:/www` and the same binary serves a
blog; swap `--preopen ./api-docs:/www` and it serves API docs. The
"server" is a portable, capability-configured lambda you can hand to
any wasi:http host (wasmtime, a browser via a shim, another Wasm
runtime) and it behaves identically.
