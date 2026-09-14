# Contributing to wasmos-httpd

Thanks for your interest. This repository is small, moving fast, and
organized around two distinct concerns — running a `wasi:http/proxy`
application component (case 1, primary lane), and the case-2 spike that
compiles hyper's HTTP/1 machinery to `wasm32-wasip2`. Contributions in
either lane are welcome; please read the top-level [`README.md`](README.md)
first so your PR lands on the right side of that split.

## Prerequisites

- **Rust stable** with the `wasm32-wasip2` target:

  ```bash
  rustup toolchain install stable
  rustup target add wasm32-wasip2
  ```

- **[`wasm-tools`](https://github.com/bytecodealliance/wasm-tools)** —
  for inspecting and validating component artifacts:

  ```bash
  cargo install wasm-tools
  ```

- **[`wasmtime`](https://github.com/bytecodealliance/wasmtime)** —
  for `wasmtime serve` as an alternative host to `wasmos http serve`:

  ```bash
  # macOS
  brew install wasmtime
  # or via installer / cargo — see wasmtime.dev
  ```

## Build and Test

Straight from the README:

```bash
# Build the axum application component (wasm32-wasip2).
cargo build --release -p wasmos-app-axum --target wasm32-wasip2

# Build the wasmos CLI (host binary).
cargo build --release -p wasmos-cli

# Serve it via wasmtime's built-in wasi:http host.
wasmtime serve -Scli \
    target/wasm32-wasip2/release/wasmos-app-axum.wasm

# Or via the wasmos CLI (same wire, composes with registry + sessions).
./target/release/wasmos http serve \
    ./target/wasm32-wasip2/release/wasmos-app-axum.wasm \
    --listen 127.0.0.1:8080
```

Workspace-wide checks:

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace -- -D warnings
```

## Pull Request Workflow

1. **Fork** the repo and create a topic branch off `main`:
   `git checkout -b feat/short-description` (or `fix/…`, `docs/…`,
   `spike/…`).
2. **One topic per PR.** Small, focused diffs get reviewed faster and
   are easier to revert. If you find yourself touching both `crates/`
   and `browser/` in unrelated ways, split the PR.
3. **Run the full workspace checks** above locally before pushing. CI
   runs `cargo build --workspace`, `cargo test --workspace`,
   `cargo clippy --workspace -- -D warnings`, and a release build of
   `wasmos-app-axum` for `wasm32-wasip2` — save yourself a round-trip.
4. **Open the PR** against `main`. Describe *why* the change is needed
   (not just what changed), and link any related issue. If the change
   affects the case-1 vs case-2 split, say so explicitly.
5. Address review feedback with follow-up commits; we will squash on
   merge unless the history is worth keeping.

## Code Style

- **`rustfmt`** — run `cargo fmt --all` before committing. The default
  style is authoritative; no project-specific overrides.
- **`clippy`** — CI enforces `-D warnings`. Fix lints or, if a lint is
  genuinely wrong, `#[allow(...)]` on the smallest scope possible with a
  one-line justification comment.
- **Commits** — follow [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/)
  where practical (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`,
  `chore:`, `spike:`). Keep subjects under 72 characters.
- **No trailing whitespace, no tabs in Rust sources** — `rustfmt`
  handles both.

## Reporting Security Issues

Do **not** open a public issue for a suspected vulnerability. See
[`SECURITY.md`](SECURITY.md) for the private disclosure path.
