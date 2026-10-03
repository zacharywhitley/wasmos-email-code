# wasmos-cli-login Hardening (OPENED 2026-10-03)

## Trigger

Cobalt Campaign IX Slice 4 walk resumed after TegmentumIAM
persistence completion `579fc91`. Cobalt-side OAuth
Authorization Code + PKCE flow against the now-durable
TegmentumIAM completed end-to-end on the server side
(iam-server log confirms `/oauth/authorize` → 303 →
`/oauth/token` → 200). But the client-side `cobalt login`
reports *"credential persisted (expires in 3600s)"* while
the macOS Keychain remains empty for service `cobalt-cli` —
and the user confirms no Keychain Access permission prompt
was ever shown.

Executable evidence:

- `cobalt login` terminal output: `credential persisted
  (expires in 3600s)` + `refresh_token: absent`
- `security find-generic-password -s cobalt-cli` returns
  `SecKeychainSearchCopyNext: The specified item could not
  be found in the keychain` (both with and without the
  derived store-key account filter)
- Direct derived key probe
  (`d2FzbW9zLWNsaS1sb2dpbh9odHRwOi8vMTI3LjAuMC4xOjE4MjAwLx9keW4t...`
  computed via Python base64) also returns NoEntry
- Independent `keyring v3.6.3` smoke test (standalone Rust
  binary, service `cobalt-cli-rust-probe`) prompts for
  approval and round-trips a secret correctly, proving the
  macOS backend and keyring crate work on this machine

So the defect is NOT the keyring crate itself and NOT the
macOS Keychain — it is somewhere between
`LoginFlow::run()`'s `store.put(...)?` call (returning
`Ok`) and the actual macOS Keychain write.

## Working rule (verbatim · carried from the IAM
persistence pivot)

> *Build outward; go downward when outward development
> proves the foundation insufficient.*

Cobalt's Slice-4 walk is outward development; it has
produced executable evidence that two layers of the
wasmos login foundation need completion.

## Falsifier (sealed for this effort)

> *After `cobalt login` prints `credential persisted`,
> `cobalt status` (same server URL) MUST report
> `Credential authenticated` without any further user
> action, and a `security find-generic-password -s
> cobalt-cli` MUST return a non-NoEntry result.*

Negative control: deleting the keychain entry with
`security delete-generic-password` and re-running `cobalt
status` MUST flip Credential from `authenticated` to
`none` (proving status reads the real keychain).

## In scope (bounded)

### W1 · Loopback HTTP response Content-Length mismatch

`identity-wasm/wasmos-cli-login/src/loopback.rs:38-46`:
hardcoded `Content-Length: 180` but body is 202 bytes
(Python verified). Safari surfaces "cannot parse response"
on the loopback callback page. Does NOT block the OAuth
flow because the CLI extracts the code before writing its
reply. Classification: cosmetic UX defect. Fix: compute
length at build time via `const fn` or embed via a macro;
or just correct the 180 → 202.

### W2 · KeyringStore::put returns Ok without writing

The core blocker. `LoginFlow::run` calls `store.put(&key,
&cred).await?` → `KeyringStore::put` → `keyring::Entry::
set_password` → `Ok(())`, yet no entry lands in the
keychain and no permission prompt is shown.

Two hypotheses still live:
1. **Code-path bypass**: cobalt's binary uses a path that
   returns Ok before actually hitting macOS Security
   framework (less likely — code is linear and
   straightforward).
2. **ACL ghost**: a prior cobalt build's ACL approval is
   silently satisfying new writes without actually
   persisting them (possible macOS quirk — would be a
   platform bug but needs isolation to confirm).

Isolation test: a Rust binary that constructs
`KeyringStore::for_service("cobalt-cli")` with a real
`PersistedCredential` and calls `put` + `get` + queries
`security find-generic-password` to verify behavior
independent of cobalt-cli's command flow.

### W3 (deferred classification) · Default 30s timeout

`identity-wasm/wasmos-cli-login/src/config.rs:156`
default is `Duration::from_secs(30)`. Cobalt overrides to
120s, which is adequate when auth is quick; became visible
earlier in session when admin-UI dance took longer.
Non-blocking under correct admin UI; defer unless the
restart falsifier re-surfaces it.

## Out of scope

- OAuth protocol logic (verified GREEN end-to-end against
  TegmentumIAM)
- Browser launcher behavior (works)
- The macOS Keychain backend itself (verified GREEN in
  isolation)
- Linux Secret Service / Windows Credential Manager paths
  (platform-specific; evidence is macOS-only right now)
- Composed `iam_provider_native_sqlite` behavior (that
  effort already closed at `579fc91`)

## Return path

When the falsifier passes, resume
`project-cobalt-campaign-ix-slice-4-blocked-checkpoint`'s
Resumption Procedure from Cobalt HEAD `6e7dda96`. The two
Cobalt-side corrective waves (`4a0c5321`, `1916bbb0`) and
the TegmentumIAM persistence completion (`579fc91`) are
already landed; this hardening unblocks the step 3
(`cobalt login`) through step 7 (seal) tail.
