# Wasmtime supply-chain freeze policy

Closes item **#11** on the Phase 3 isolation-policy sign-off checklist:
"`cargo audit` clean on the wasmtime tree; 30-day patch SLO on advisories."

## Scope

This policy governs every crate the workspace resolves through the
wasmtime tree — that is, any crate whose dependency path includes one
of:

- `wasmtime`
- `wasmtime-wasi` / `wasmtime-wasi-http` / `wasmtime-wasi-io`
- `wasmtime-internal-*` (component-macro, cache, cranelift, fiber,
  jit-icache-coherence, jit-debug, unwinder, winch, wit-bindgen,
  cache-store, …)
- `wasmtime-environ`
- `cranelift-*` (codegen, codegen-meta, entity, frontend, native,
  bforest, bitset)
- `winch-codegen`
- `pulley-interpreter`

Together these crates form the compiled JIT + runtime our embedded
cell backend consumes at admission time — a vulnerability in any of
them is a host-runtime bug.

The policy applies to **every crate in `Cargo.lock`**, not just the
wasmtime tree — but the SLO is stricter for the wasmtime tree. Non-
wasmtime advisories are still fail-by-default; see the exception
process below.

## Workspace pin

The workspace pins wasmtime at **45.0.x** (see `Cargo.toml`
`[workspace.dependencies]`). Rationale:

- 45.0.0 was the first release with wasi 0.3 draft rc-2026-03-15
  support, which the v86 component embeds directly. Older majors
  don't expose that draft; newer majors haven't been validated end
  to end against the virtiofs cold-boot repro (see
  `docs/virtiofs-root-coldboot-hang.md:190`) and the wasip3 migration
  matrix (see `docs/wasip3-migration.md:165`).
- The workspace resolves exactly one major version at a time.
  `deny.toml` `[[bans.deny]]` rules escalate any Cargo.lock that
  smuggles in a second wasmtime major to a hard error.

Bumping the pin is a single-commit change: bump `Cargo.toml`, run
`cargo update -p wasmtime -p wasmtime-wasi -p wasmtime-wasi-http`,
then widen the `[[bans.deny]]` version ranges in `deny.toml` to match.
The bump PR must include a fresh `scripts/supply-chain.sh` run in the
commit body.

## 30-day patch SLO

From the day RustSec publishes an advisory that affects any crate
transitively consumed by the wasmtime tree, we ship a patched
`Cargo.lock` within **30 days**.

The playbook is intentionally short:

1. **Detect.** `scripts/supply-chain.sh` runs weekly on `main` and on
   every PR that touches `Cargo.lock`. It exits non-zero on any
   advisory not already listed in `.cargo/audit.toml` / `deny.toml`.
2. **Bump.** If the fix is a patch or minor version, land
   `cargo update -p <crate>` and re-run the script. If it's a major
   bump, open a tracking issue.
3. **Verify.** Full workspace test pass (`cargo test --workspace`) +
   wasi component build (`cargo check --release --target
   wasm32-wasip1 -p v86-component`) + the isolation-policy test suite
   (`cargo test -p webmachine-execd --test isolation`).
4. **Merge.** Land the bump PR.

Missing the SLO requires an owner-signed exception in
`.cargo/audit.toml` (mirrored in `deny.toml` `[advisories.ignore]`),
with a stated resolution date. See "Exceptions" below.

## Cadence

- **Every PR touching `Cargo.lock`** — `scripts/supply-chain.sh` runs
  in CI. Blocking.
- **Weekly on `main`** — `scripts/supply-chain.sh --stale=false` on a
  scheduled CI job. Failure opens a tracking issue, doesn't roll back
  `main`.
- **Local dev** — run `scripts/supply-chain.sh` before opening a PR
  that touches `Cargo.lock`. `--stale` is fine when offline.

## Exceptions

Any advisory that can't be fixed inside the 30-day window is added to
the ignore lists in **both** `.cargo/audit.toml` and `deny.toml`,
with:

1. **Owner** — the person who committed the exception, in a
   `reason = "..."` comment.
2. **Rationale** — why we accept the risk (transitive-only, guest-side
   sandbox, compile-time proc-macro, etc.).
3. **Expiration date** — an inline `expires: YYYY-MM-DD` comment. An
   entry past its expiration date must be either renewed with a new
   rationale or removed by resolving the underlying issue.

`scripts/supply-chain.sh` does not currently enforce expiration
programmatically; the honor system + PR review is the enforcement
mechanism. A future revision may add an `expires` linter.

Current exceptions (as of the initial policy landing):

| Advisory | Crate | Route | Expires |
| --- | --- | --- | --- |
| RUSTSEC-2024-0384 | `instant 0.1.13` (unmaintained) | `v86-devices → wstd 0.6 → futures-lite → fastrand 1.x → instant` | 2026-10-06 |
| RUSTSEC-2026-0173 | `proc-macro-error2 2.0.1` (unmaintained) | `v86-devices → smoltcp 0.13 → defmt 1.0 → defmt-macros → proc-macro-error2` | 2026-10-06 |

Both are guest-side (wasm32-wasip2) transitive deps. `instant` will
drop out when we bump `wstd` to 0.7. `proc-macro-error2` is a
build-time proc-macro and never linked into the guest binary; it will
drop out when smoltcp 0.14 lands the defmt 1.0 migration.

## Rollback / emergency unpin

If a wasmtime bump breaks a downstream consumer and we need to unpin
under time pressure:

1. Revert the `Cargo.toml` version bump.
2. Widen the `deny.toml` `[[bans.deny]]` ranges to accept the old and
   new majors *simultaneously* — this is the only case where duplicate
   wasmtime resolution is allowed.
3. Add a **ledger entry** to this document under "Emergency unpin
   ledger" (see below) — date, commit sha, reason, target resolution
   date.
4. Follow up with a proper bump or downgrade PR within 14 days.

### Emergency unpin ledger

*(empty — no emergencies to date.)*

## License hygiene follow-up

`scripts/supply-chain.sh` runs `cargo deny check licenses` as an
**informational-only** pass. Several workspace-internal crates —
`webmachine-{controld, daemon, execd, types, webauthn}` and the
vendored `wireguard-core` path dep — don't yet declare
`license.workspace = true`. That's a Cargo-manifest hygiene issue,
not a real supply-chain risk (the workspace-wide license is
BSD-2-Clause per `[workspace.package]`), so we surface it as a
warning rather than block CI.

Tracking: adopt `license.workspace = true` on each internal crate,
then flip `--with-licenses` on by default in the script and drop
this section. Expected in the same milestone as the wasmtime 46 bump.

## Related files

| File | Role |
| --- | --- |
| `.cargo/audit.toml` | cargo-audit config — ignore list + expirations |
| `deny.toml` | cargo-deny config — advisories + bans + licenses + sources |
| `scripts/supply-chain.sh` | Local + CI gate |
| `Cargo.toml` `[workspace.dependencies]` | The wasmtime pin itself |
| `crates/webmachine-execd/tests/isolation.rs` | Phase 3 isolation-policy test suite (item #1-#4 of the same checklist) |
