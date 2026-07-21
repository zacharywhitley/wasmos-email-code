# Where this project sits

This document captures a positioning observation and its consequences.
It's not a roadmap. It records what the codebase _happens to be_ so
future contributors can see the shape without reconstructing it from
git history.

> **Historical note.** The daemon-and-client shape described below
> (`wasmos-daemon`, `wasmos-client`, `wasmosctl`, `manifest-runner`,
> `wasmos-rpc-codec`, `wasmtime-cli`) is preserved here because the
> design observation still applies. Those specific crates were split
> out of this workspace when the runtime layer was extracted; the
> current tree ships only the WIT contracts, the Rust `wasmos-runtime`
> library, the three adapter crates (`adapter-wasmtime` /
> `adapter-wamr` / `adapter-js`), and the `crates/host-wamr` host
> bindings. A daemon-shaped consumer of these primitives lives in a
> separate downstream project.

## The observation

The project has grown into a cross between two neighboring categories:

- **Docker-like** — a client/daemon split, long-lived named resource
  containers, an admin CLI (`ps`/`inspect`/`stop`-shaped), and
  submit-and-detach jobs that survive client disconnect.
- **WasmOS-like** — the unit of execution is a WebAssembly component
  with WASI Preview 2, scheduling is capability-token-based rather
  than uid/gid-based, and the runtime is pluggable via a WIT contract
  (`wasmos:runtime`) rather than a Linux kernel.

Neither label alone fits. The design is more principled than "docker
for wasm" because it started from the WIT contract (any conformant
backend works), and it's more operational than "wasmOS" because there
is a daemon, an admin CLI, session TTL, and a tamper-evident audit log.

## Docker-mapped elements

The daemon/client split maps naturally onto docker's operator model.

| Docker concept | This project |
| --- | --- |
| `dockerd` / socket | `wasmos-daemon` at `$XDG_RUNTIME_DIR/tegmentum.sock` |
| `docker` CLI | `wasmos-client` (native Rust library) + `wasmosctl` |
| container | session (`SessionState`) — named, resource-holding, survives client disconnect |
| container id | opaque `Handle` (u64) — daemon-side runtime / component / instance |
| `docker exec -d` | `invoke.submit → job-id`; poll / await / cancel / detach |
| `docker ps` | `wasmosctl sessions list` |
| `docker inspect` | `wasmosctl sessions inspect <name>` |
| `docker stop` | `wasmosctl sessions close <name>` |
| container logs | `tracing` on the hot path; `secure-log` audit stream for security events |
| dockerd config | HMAC signing secret + revocation denylist + audit DB in `$XDG_STATE_HOME/tegmentum/` |
| multi-tenancy | HMAC bearer tokens with scope claims (`runtime`, `invoke`, `admin`, …); sessions per token claim |

Two docker traits deliberately absent (see § Divergences):

- No image format. Callers ship raw `wasm` bytes; distribution is out
  of scope.
- No layered filesystem or overlay in the daemon itself. WASI
  preopens do the equivalent thin work when the guest only needs
  a scratch view. Real content-addressed layering + COW + durable
  object-store backing is available as a composed subsystem — see
  § Optional storage substrate.

## WasmOS-mapped elements

The kernel-like layer sits under the operational shell.

| WasmOS concept | This project |
| --- | --- |
| process | wasm instance (`InstanceEntry`) |
| binary format | WebAssembly component (or core module — daemon auto-detects) |
| syscalls | WASI Preview 2 (`wasi:cli/*`, `wasi:io/*`, …) linked on request when a `wasi` cap is granted |
| capability system | portable `Capability { name, scope }` records; scopes gated per-method by `check_scope` |
| process table | `JobRegistry` — one entry per submitted invocation |
| scheduler | tokio; wasmtime epoch-interruption trips a spinning guest on cancel |
| resource limits | `ResourceLimits { max_memory_bytes, cycle_budget }` → wasmtime `StoreLimits` + fuel |
| kernel audit / `auditd` | `secure-log`-backed tamper-evident stream at `audit.db`, hash-chained per session |
| driver/HAL split | `wasmos:runtime` frontend; `adapter-wasmtime` and `adapter-wamr` as swappable backends |
| pluggable exec engine | pick backend per invocation: `--backend {wasmtime,wamr,rpc}` |
| root of trust | optional `wasmos:tpm` binding (real TPM device, or `vtpm-wasm` virtual TPM) — see § Optional trust anchors |
| secret / key store | optional `wasmos:pkcs11` binding (HSM, smart card, or software provider) — see § Optional trust anchors |
| durable filesystem | optional `wasi:filesystem` provider backed by `zerofs-wasm` (S3 object store) — see § Optional storage substrate |
| copy-on-write / overlay | optional standalone COW decorator over any `wasi:filesystem` — see § Optional storage substrate |

Two wasmOS traits deliberately absent (see § Divergences):

- No inter-component IPC yet. Components are isolated; a channel
  resource type could be added on top of the existing handle machinery.
- No supervision policy. A job that traps terminates; there is no
  restart-on-fail, health probe, or budget-exhaustion policy engine.

## Deliberate divergences

Choices where we broke from both parents.

**Runtime-neutral by design.** Docker binds to a container runtime
(runc/containerd); a wasmOS binds to its kernel. `wasmos:runtime`
is a WIT contract, and both wasmtime and WAMR back it today. New
backends (WasmEdge, custom in-process) plug in the same way. The
frontend-portable / backend-swappable split is the load-bearing
architectural bet.

**Tokens, not uids.** No OS-level identity, no namespaces, no
per-user privilege. Authorization is a signed bearer token carrying
`{session, scopes, expires, jti}` in its claims. Verification is
constant-time HMAC-SHA256; revocation is a persisted jti denylist.
`admin` scope gates cross-session methods; `all` bypasses every check
for local single-tenant use. Sessions are just names; two tokens
can share a session and each is enforced against its own claims.

**Client can't be wasm.** In a security-conscious deployment the
whole point of the daemon is that the host process doesn't trust the
wasm runtime. If the client were itself a wasm component, you'd need
a runtime to drive the client, defeating the isolation. The client is
therefore a native Rust library (`wasmos-client`); the wasm runtime
lives only in the daemon process.

**Tamper-evident audit, not verbose logs.** Every RPC could be
hash-chained; the µs-per-append overhead would swamp the invoke hot
path. The audit log takes only auth success/failure, `TokenRevoke`,
`SessionClose`, and `PermissionDenied` — the events an attacker would
want to erase. Everything else stays in `tracing`.

**No image format.** Docker images bundle content, layers, and
metadata into a distribution artifact. Our unit is a bare wasm
component. Manifests (`manifest-runner`) express deployment intent
declaratively — control-plane component, controller, target, caps —
but they aren't a distribution format.

**No image registry.** No pull/push protocol, no Notary/cosign. If
we ever want distribution, a lightweight registry sits naturally on
top of the existing RPC (see § Growth forks).

## Optional trust anchors

The daemon does not require hardware. Everything the MVP does — HMAC
tokens, audit hash chain, session isolation — works with plain files
under `$XDG_STATE_HOME`. But when a deployment _has_ a hardware root
of trust or a key-management appliance, the same WIT-first pattern
that made the runtime backend pluggable extends to trust anchors.

Three neighboring WIT packages define the interfaces; the daemon
imports them opportunistically, and any conforming backend plugs in.

### TPM — `wasmos:tpm`

Package: [`tpm-wit`](../../tpm-wit). Two worlds:

- **`software-tpm`**: imports host-provided `storage` (NVRAM) + `io`
  (transport), exports `lifecycle`, `commands`, `state`, `config`,
  `tis`. This is the shape a component-based virtual TPM implements.
- **`ephemeral-tpm`**: same exports, no imports. Self-contained,
  in-memory. State dies with the instance. Right for tests.

Two ways to satisfy these worlds today:

- **Real TPM 2.0 device** — a native host wraps the platform's
  `/dev/tpmrm0` (or Windows TBS) behind the `commands` interface.
  The daemon calls the WIT surface without caring which physical
  chip is under it.
- **`vtpm-wasm`** — a Rust host that loads a wasm component
  implementing `ephemeral-tpm` and exposes every WIT function as a
  typed Rust method. Backed by libtpms compiled to wasm. Right for
  CI, for developer machines without a TPM, and for reproducible
  test fixtures where each run starts with a virgin TPM.

What the daemon would use a TPM for (none of this is wired yet):

- **Sealed session tokens**: bind the HMAC secret to a PCR value so
  a booted-into-different-state box can't decrypt it.
- **Quote-signed audit checkpoints**: sign audit-log segments with a
  TPM attestation key so a remote auditor sees "this checkpoint was
  produced on a machine in state X."
- **Boot ID as PCR-derived**: replace `secure-log`'s
  `detect_boot_id()` with a TPM-observed value, tying continuity
  breaks to hardware-visible reset events.

### PKCS#11 — `wasmos:pkcs11`

Package: [`pkcs11-wit`](../../pkcs11-wit). Modular by concern:
`core` (types + 97 error codes), `constants` (200+ CKM/CKA/CKO/CKK
values), `buffer`, `crypto` (encrypt/decrypt/sign/verify/derive/
digest, 40+ mechanism parameter types), `object`, `session`,
`token`, `util`, `registry`. `worlds/` composes these for guest and
provider shapes.

Same plug story as TPM: the daemon can import PKCS#11 without
knowing whether the backing token is a physical HSM, a smart card,
a YubiKey, or a software provider (SoftHSM). What the daemon would
use it for:

- **Long-lived signing keys**: audit-log checkpoint signing (see
  the `secure-log` follow-up in `wasmos-daemon/src/audit.rs`).
  Today's plan was a bare ed25519 keyfile at `$XDG_STATE_HOME/
  tegmentum/audit-sign.ed25519`; PKCS#11 replaces the keyfile with
  a token slot + PIN, keeping private material off disk.
- **Token minting from an HSM identity**: instead of an HMAC
  secret, session tokens could be short-lived signatures under an
  HSM key. Buys per-token non-repudiation.
- **Guest-facing crypto primitive**: expose PKCS#11 into the
  component graph via `caps::pkcs11` so a workload can sign / decrypt
  through a slot without the daemon marshaling every byte.

### Composition

TPM + PKCS#11 aren't alternatives to each other; a real deployment
often uses both:

```text
                daemon
                 │
   ┌─────────────┼─────────────┐
   ▼             ▼             ▼
wasmos:      wasmos:    wasmos:
runtime         tpm           pkcs11
   │             │             │
 pluggable    pluggable      pluggable
 backend      backend        backend
   │             │             │
 wasmtime /   real TPM /     HSM / smart-
 wamr /       vtpm-wasm      card / soft-
 rpc          (libtpms)      hsm
```

Both are opt-in. A daemon that imports neither still passes every
existing test. A daemon that imports one or both should surface that
in `RuntimeInfo.features` (e.g. `"tpm:2.0"`, `"pkcs11:v2.40"`) so
manifests can `require-feature` accordingly, matching how
`component-model` / `wasi:preview2` gate today.

## Optional storage substrate

Same pluggable pattern as trust anchors, but for durable data. WASI
preopens are the cheap default: the daemon hands the guest a subtree
of the host filesystem, and lifetime is the guest's problem.
Deployments that want content-addressed images, copy-on-write
overlays, or object-store-backed durability get there by composing
three neighboring projects into the caps map.

### `wasi:filesystem` provider — `zerofs-wasm`

Repo: [`zerofs-wasm`](../../zerofs-wasm). A ZeroFS component
(compiled to `wasm32-wasip2`) that _exports_ `wasi:filesystem` and
_imports_ an `object-store` interface. Any wasip2 program that does
ordinary file I/O — including a Rust `std::fs` program — can be
composed onto it and its writes land in a real object store,
durably, across process restarts. POSIX `fsync` semantics.

For the daemon this is a drop-in `wasi` cap backend: instead of
building the guest's `WasiCtxBuilder` from host preopens, hand it
the ZeroFS component's exported `wasi:filesystem` handle.

### S3 endpoint — `rustfs-wasm`

Repo: [`rustfs-wasm`](../../rustfs-wasm). An S3-compatible object
server (erasure-coded, single-node, versioned, bitrot-healing) as
two wasm components: a CLI (`wasi:cli/command`) and an HTTP proxy
(`wasi:http/proxy`). Wire the ZeroFS component's `object-store`
import at the S3 endpoint that `rustfs-wasm-proxy` serves and the
entire durable filesystem lives in-wasm — no external S3 dependency.

The two components meet at HTTP so they can also be split across a
machine boundary: run `rustfs-wasm-proxy` on shared infra, point
each daemon's zerofs at it via a `SECURE_LOG_RPC_URL`-shaped env
override. Same shape as our own `secure-log-store-remote`
composition.

### Copy-on-write / overlay — standalone

The overlay layer sits on its own, not inside any of the other
projects. Conceptually it's a `wasi:filesystem` **decorator**:
imports one filesystem (the read-only base), imports another
(the writable overlay), exports a merged `wasi:filesystem` where
reads fall through to the base until a write shadows them into
the overlay.

Keeping COW independent buys three things:

- **Base swappability.** The base can be zerofs (durable, S3),
  a bare host preopen, an in-wasm read-only image, or another
  COW output — nothing about the overlay logic cares.
- **Overlay swappability.** The overlay can be `tmpfs` (per-
  session, discarded on end), a second zerofs mount (durable but
  isolated), or a local scratch dir.
- **Reuse outside wasmachine.** A tegmentum session that doesn't
  want the whole machine-spec / admission story can still ask
  for `ro base + cow scratch` and get it.

No component in the repo group implements this today; it's the
missing piece the design calls for. When it lands the natural
shape is a `wasi:filesystem-overlay` component with a config
record — {`base: filesystem`, `overlay: filesystem`, `overlay-
persistence: ephemeral | durable`} — matching the three attach
modes wasmachine already documents.

### Content-addressed machines — wasmachine (`v86`)

Repo: [`v86` / WebMachine](../../v86). Machine-spec system with
content-addressed identity (`digest(spec)`), capability profiles,
admission before launch, and a first-class attach-mode model:

| Attach mode | Semantics | Reset behavior |
| --- | --- | --- |
| `ro` | Read-only, shared | No change needed |
| `rw` | Read-write, exclusive | Persists across reset |
| `cow` | Copy-on-write overlay | Overlay discarded on reset, base untouched |

Wasmachine's `cow` mode is one **consumer** of the standalone
overlay layer above — the attach model names the intent, the
overlay component implements it. Splitting the two lets a
tegmentum session ask for COW without buying into content-
addressed machine identity or admission flow, and lets wasmachine
consume the overlay without owning it.

The content-addressed side (digest identity, admission before
launch, bundle transport) is what wasmachine uniquely brings.
Overlay lifetime maps cleanly to tegmentum's own session concept
— a session dies, its overlay dies with it.

### Composition

Four layers, each independently opt-in and replaceable:

```text
                    guest workload (component)
                         │
                imports  ▼  wasi:filesystem
              ┌──────────────────────────────┐
              │  overlay decorator            │  (per-session lifetime)
              │  base + overlay → merged fs   │
              └────────┬──────────────┬───────┘
                       │              │
             base fs  ▼              ▼  overlay fs
     ┌───────────────────┐    ┌──────────────────┐
     │  zerofs (S3-backed) │  │  zerofs / tmpfs / │
     │  OR host preopen    │  │  scratch preopen  │
     │  OR wasmachine's    │  └──────────────────┘
     │  content-addressed  │
     │  rootfs artifact    │
     └────────┬───────────┘
              │  object-store  (only for zerofs)
              ▼
       ┌───────────────┐
       │  rustfs-wasm  │
       │  proxy (S3)   │
       └──────┬────────┘
              │  wasi:http (native or looped-back)
              ▼
       durable erasure-coded storage
```

Wasmachine, when it's in the picture, sits _beside_ this stack:
it names the base image (by digest), declares the overlay mode
(`ro` / `rw` / `cow`), and hands the concrete `wasi:filesystem`
handles to the overlay decorator. The daemon session bounds the
overlay's lifetime.

Configurations the design supports:

- **No storage subsystem.** WASI preopens on host FS — the default.
- **ZeroFS only.** Durable via external S3 (MinIO, AWS). No layering.
- **Overlay only.** Host-preopen base + tmpfs overlay. Cheap
  per-session scratch without any of the S3 machinery.
- **Full stack.** Content-addressed rootfs (via wasmachine or a
  digest-addressed zerofs mount), COW overlay, durable via
  in-wasm rustfs — no external S3 dependency, all wasm.

Feature strings surface in `RuntimeInfo`:
`"wasi:filesystem:zerofs"`, `"storage:overlay"`, `"storage:s3-native"`,
`"machine:content-addressed"`. Manifests `require-feature` the
pieces they need.

## Growth forks

Not commitments — just the coherent extensions the current
architecture would carry cleanly. Forks A and B are horizontal
(what shape the project takes on); fork C is vertical (what the
existing shape composes with).

### Fork A: wasmOS-ward

**Component-to-component IPC.** The daemon already has the resource-
handle machinery. Add a `channel` resource type: `Channel::pair() →
(send-endpoint, recv-endpoint)`, both are `Handle`s. Two instances
sharing a channel exchange typed messages by handle. The daemon owns
the routing table; capability tokens gate which sessions can attach.

Wire additions:

- New method tags in the `0x60..=0x6F` range (reserved): `ChannelNew`,
  `ChannelSend`, `ChannelRecv`, `ChannelClose`.
- New `Value` variants for typed messages, or reuse existing shapes.

**Supervision.** Jobs today just terminate. A supervisor could:

- Restart-on-trap under a max-retries policy.
- Enforce memory / cycle budgets after job start (currently only
  applied per instantiation).
- Report health via a WIT-defined `health-check` export.
- Publish lifecycle events through the audit stream.

Design questions to answer before shipping:

- Where does supervisor policy live — token claim, session
  attribute, per-invoke request?
- Does a supervised job get its own resource limits (separate from
  the parent runtime's)?
- Does restart preserve the instance's WASI ctx or spawn fresh?

### Fork B: docker-ward

**Image format.** A `.tegmentum` archive wrapping:

- The component bytes.
- A canonical WASI ctx template (args, env, preopens, caps).
- Required-features list (checked at load time, same as manifests).
- Metadata: name, version, signature.

Container images are OCI-shaped; we could layer on that (each layer
= one component, `wac plug`-composed) or use a flat single-file
archive. Flat is simpler; OCI gets distribution for free.

If wasmachine (§ Optional storage substrate) is in the picture, its
content-addressed `MachineSpec` is already this shape — kernel /
rootfs / tools / capabilities, all digest-verified, admission before
launch. The docker-ward fork may reduce to "adopt wasmachine's
manifest as the tegmentum image format" rather than inventing a new
one.

**Registry protocol.** Optional. If the archive format ends up flat
and content-addressed, the existing RPC gains:

- `RegistryPush` — client uploads an archive by digest.
- `RegistryPull` — client fetches by name+tag.
- `RegistryList` — inventory.

Method tags in the `0x70..=0x7F` range (reserved).

The registry could be per-daemon (single tenant, matches the current
model) or a shared external service (multi-daemon, needs distinct
identity model — the current bearer tokens don't federate).

### Fork C: hardware-backed

Not a fork in shape — the daemon stays the same shape as today —
but a fork in trust posture. Wire in `wasmos:tpm` and
`wasmos:pkcs11` per § Optional trust anchors and the daemon
becomes a valid participant in an attested / measured stack:

- Audit checkpoints signed by an HSM key (PKCS#11) rather than a
  bare keyfile.
- Session tokens sealed to a PCR (TPM) rather than authenticated
  by a filesystem-resident HMAC secret.
- Boot continuity derived from a hardware reset counter rather
  than a random-per-process nonce.

This is the fork that matters when the daemon is the trust
boundary for a workload the host application itself doesn't trust
— which is the original motivating case for the daemon existing at
all.

## Non-goals

- **Multi-machine orchestration.** Tegmentum is single-daemon. A
  cluster manager (kubernetes-shaped) would sit above.
- **Linux-specific features.** Namespaces, cgroups, seccomp are
  the wasm runtime's concern, not ours.
- **Language runtimes.** Guest language choice is a component
  concern; the daemon sees only wasm.
- **A shell.** WasmOS demos often ship a shell. There is no plan for
  one here; if operators want that they compose one as a component.

## Related shapes elsewhere

Not for comparison — just to name what already exists in the design
space.

- **WasmEdge daemon**: single-runtime, single-tenant, `wasmedge`
  binary. Closer to a direct wasmtime binary than to us.
- **Fermyon Spin**: application-shaped (HTTP triggers, cron), image
  registry, cloud-oriented. Docker-ward of us.
- **Wasmer runtime**: registry + package format + runtime. Docker-
  ward of us; less pluggable at the backend layer.
- **wasmCloud**: distributed actor model over wasm, lattice-based
  routing. WasmOS-ward of us; strong opinion on the actor shape.

We aren't any of these. What distinguishes tegmentum today is the
WIT-first backend split and the trust boundary the daemon draws for
callers that don't want to embed the wasm runtime in-process.
