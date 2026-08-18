# Operator runbook — `[audit].storage_path` and the wasmos-audit substrate

**Audience:** operators standing up a WasmOS deployment that needs evidentiary logging.
**Scope:** the ADR-0016 audit story — configuring the substrate, monitoring boot, alerting on drift, provisioning + rotation, reading sealed records, and the fail-closed posture Chronos + capability-authority (and later component-manager + sql-service) rely on.

This is the operational counterpart to:

- **[`docs/adr/ADR-0016-wasmos-audit-v1.md`](../adr/0016-wasmos-audit-v1.md)** — the WIT + envelope contract; do not skim it, the load-bearing invariants explain *why* the operator surface behaves the way it does (trap-on-failure, closed schema, `wasmos-audit-cbor-v1` verifier dispatch tag).
- **[`crates/wasmos-audit/src/`](../../crates/wasmos-audit/src/)** — the trait + `SecureLogSink` + `SecureLogAdapter` composition.
- **[`src/audit_boot.rs`](../../src/audit_boot.rs)** — the runtime wiring this doc is about.

---

## 1. What the knob does

Two config fields live under `[audit]`, both optional:

| Field | Env override | Default | Effect |
|---|---|---|---|
| `storage_path` | `WASMOS_AUDIT_STORAGE_PATH` | *unset* | SQLite file path for the secure-log substrate. **When set**, every mutation Chronos + capability-authority (and future consumers) emit is CBOR-canonicalized under the ADR-0016 envelope, SHA-256 chain-hashed by `secure-log:log`, and appended to this file. **When unset**, everything is discarded through `NullAuditSink` with a boot-time `WARN`. |
| `tenant` | `WASMOS_AUDIT_TENANT` | `"default"` | Stream prefix. Every sealed record lands in `{tenant}:audit:{component-id}` — one stream per emitting subsystem per tenant. Cardinality is bounded by (tenants × registered subsystems). |

Config-body values win over env vars.

Configuration body example (JSON) as returned by the discovery-selected `wasmos:configuration/provider`:

```json
{
  "audit": {
    "storage_path": "/var/lib/wasmos/audit.sqlite3",
    "tenant": "acme-prod"
  },
  "chronos": { "storage_path": "/var/lib/wasmos/chronos.sqlite3" }
}
```

Or via env:

```sh
export WASMOS_AUDIT_STORAGE_PATH=/var/lib/wasmos/audit.sqlite3
export WASMOS_AUDIT_TENANT=acme-prod
```

---

## 2. What sink shape you get

The `AuditSinkSource` variant recorded in the boot event tells you which of three states the runtime landed in. All three are quiet-successful boots — the runtime never refuses to serve because of audit config. Alerting is your job.

| `AuditSinkSource` | When | On-disk state | Alertable? |
|---|---|---|---|
| `NullNoConfig` | `storage_path` absent from body **and** env. | None. | Yes, in production. Fine in dev / tests. |
| `SecureLogSqlite` | `storage_path` set, `SqliteSecureLogStore::open(path)` succeeded. | Real SQLite file at `path`, sealed rows flow. | No — this is the healthy state. |
| `NullSecureLogInitFailed("...")` | `storage_path` set, open failed (bad path, permissions, migration failure, sqlite driver error). Underlying error is captured in the payload. | None (open never got past migration). | **Yes, always.** Config is broken; audit events are being dropped on the floor. |

---

## 3. Monitor the boot event

The boot event `system.audit.wired` lands in the `wasmos.system.events.boot_events` projection on every boot, in phase `phase-6f` (adjacent to `phase-6e` chronos-wired). Payload shape:

```
sink=<label> tenant=<tenant> storage_path=<path-or-<none>> consumers=chronos,capability-authority
```

Where `<label>` is one of `null-no-config`, `secure-log-sqlite`, `null-secure-log-init-failed`.

Query it via the SqlService:

```sql
SELECT phase, event_code, message
FROM "wasmos.system.events.boot_events"
WHERE event_code = 'system.audit.wired';
```

**Recommended alerts:**

- **Warn** if `sink=null-no-config` on a production tenant.
- **Page** if `sink=null-secure-log-init-failed` — evidentiary events are being dropped. The underlying error text is in the operator log at boot; grep for `SecureLogAdapter open failed:` in stderr.

The `NullSecureLogInitFailed(String)` variant carries the error message internally; the boot-event label collapses to the stable slug `null-secure-log-init-failed` so alert rules can key off it without pattern-matching on error text.

---

## 4. Provision the storage path

The runtime does **not** auto-mkdir. If the parent directory doesn't exist, `SqliteSecureLogStore::open(path)` (via `SqliteGrantStore::open`'s pattern) returns `StoreError::Io(NotFound)` and audit boots into `NullSecureLogInitFailed`. **Create the parent yourself:**

```sh
mkdir -p /var/lib/wasmos
chmod 700 /var/lib/wasmos    # audit is evidentiary — restrict.
chown wasmos:wasmos /var/lib/wasmos
```

The SQLite file at `storage_path` is created on first boot (`OpenFlags::DEFAULT` = read/write/create). The schema is idempotent — restarts against the same file roll forward without a migration. Permissions:

```sh
chmod 600 /var/lib/wasmos/audit.sqlite3   # after first boot creates it
```

**Filesystem considerations:**

- **Local disk, SSD-preferred.** The append hot path is one prepared-statement INSERT per event. Chain-hashing is single-threaded per stream; SQLite WAL is on by default.
- **NFS / network filesystems.** SQLite's advisory locking is not reliable over NFS; a WAL-mode SQLite over NFS will corrupt under contention. Don't do it. Use local disk + a periodic backup snapshot instead.
- **tmpfs.** Fine for tests. Never in production — a reboot loses every sealed record.

---

## 5. Sizing and rotation

**Sizing.** Per-event overhead is dominated by the CBOR envelope (~200-400 bytes typical), the chain-hash column (32 bytes), and SQLite row overhead. Ballpark: **~1 KB/event**. Chronos's four emission sites (`job.create`, `job.update`, `job.delete`, `execution.blocked`) fire at operator-write rate (job lifecycle) plus one per policy-triggered block; capability-authority's three sites (`grant.create`, `grant.revoke`, `grant.sweep`) fire at grant-write rate. Estimate `writes/day × 1 KB`; multiply by retention target.

**Rotation.** v0.1 has **no built-in rotation**. Every append goes to one file forever. Options today:

1. **Segment closure + external copy.** The secure-log `close_segment(stream_id)` admin call seals the current segment, builds a Merkle root, and marks it complete. External tooling can then copy the closed segment to cold storage and prune from the live file. `wasmosctl audit close-segment --tenant=X --stream=Y` invokes this primitive against a composed provider component (ADR-0020); `wasmosctl audit list-segments --tenant=X --stream=Y` enumerates them for the copy-to-cold-storage script.
2. **Full-file rotation.** Stop the runtime, `mv audit.sqlite3 audit.sqlite3.$(date +%Y%m%d)`, restart. Simpler but drops the chain continuity across the rotation boundary — verifiers need to know they cross a boundary. Fine if your retention model is "one file per month."
3. **Do nothing.** For tenants with low audit volume this is often correct until the v0.2 rotation story lands.

Track `SELECT MAX(seqno), MAX(stream_id) FROM secure_log` growth to know when rotation matters.

---

## 6. Reading sealed records

The sealed rows are exposed via the wasmos admin control plane
(`wit/deps/wasmos-secure-log/control.wit`, graduated by ADR-0020). The
in-workspace `wasmosctl` CLI (`crates/wasmosctl/`) is the reference
consumer. Two supported ways to inspect, plus one fallback:

**(a) `wasmosctl audit` (preferred).** The CLI drives the ADR-0020
control-plane interface with typed arguments. Two backends, selected
implicitly by whether `--provider <path.wasm>` is present:

- `--provider` **absent** (default) — native backend, direct
  in-process access to the sqlite store. **Capability grants are NOT
  enforced** — appropriate for local operator tooling and rescue
  paths, NOT for anything downstream. Day-one workflow, works today.
- `--provider <path.wasm>` — composed wasm provider path. The `.wasm`
  is a `wac plug` composition of `crates/wasmos-secure-log-admin`
  plus a concrete `secure-log:log/*` runtime component (typically
  `~/git/secure-log/dist/secure-log-file.wasm` or the sqlite variant).
  Same subcommand surface, same LogError→ControlError bridge — the
  operator-visible substrate-side diagnostics are byte-identical to
  the native backend's. **Meaningful distinction from native
  (per ADR-0021):** the composed provider enforces capability grants
  at every op. Every control-op prefaces its substrate call with a
  gate that dispatches to `wasmos:host/capability-authority.check(...)`
  against the runtime's authority (ADR-0011); a grant that does not
  cover the requested op short-circuits with
  `AuditError::NotAuthorized(reason)` — an arm the native path
  never produces. Ops that name a tenant-scoped resource
  (via `stream-id { tenant, name }`) pass the tenant through as an
  ADR-0011 tenant-constraint, so a grant scoped to
  `{ tenant: "acme-prod" }` covers streams in that tenant only. The
  composed-wasm path is BOTH a supply-chain boundary (operator
  binary loads a sandboxed `.wasm` rather than touching the sqlite
  file directly) and a policy-enforcement boundary; the native
  backend is neither.

  Runtime dependency: the composed `.wasm` grows two `wasmos:host`
  imports (`invocation-context`, `capability-authority`) that the
  loader linker must satisfy with runtime-side impls. `wasmosctl`'s
  bare `Linker<()>` in `AuditClient::from_provider_bytes` does not
  wire these today; the composed path is expected to run inside a
  real `wasmos-runtime` embedder until `wasmosctl` grows a
  runtime-context flag.

  Recipe (per `crates/wasmos-secure-log-admin/README.md`):

  ```sh
  # build the admin-provider cdylib
  cargo build \
      --manifest-path crates/wasmos-secure-log-admin/Cargo.toml \
      --target wasm32-wasip2 --release

  # compose with a secure-log runtime component
  wac plug \
      --plug ~/git/secure-log/dist/secure-log-file.wasm \
      crates/wasmos-secure-log-admin/target/wasm32-wasip2/release/wasmos_secure_log_admin.wasm \
      -o dist/wasmos-secure-log-admin.composed.wasm

  # drive the composed provider through the CLI
  wasmosctl audit --provider dist/wasmos-secure-log-admin.composed.wasm \
      --store-config /var/lib/wasmos/audit.log \
      list-streams --tenant=acme-prod
  ```

Day-one workflow (native backend):

```sh
# Highest seqno in a stream.
wasmosctl audit --store-config /var/lib/wasmos/audit.sqlite3 \
  head --tenant=acme-prod --stream=audit:wasmos.chronos

# Last 20 entries, pretty-printed with hashes in hex.
wasmosctl audit --store-config /var/lib/wasmos/audit.sqlite3 \
  tail --tenant=acme-prod --stream=audit:wasmos.chronos --count=20

# One entry by seqno.
wasmosctl audit --store-config /var/lib/wasmos/audit.sqlite3 \
  read --tenant=acme-prod --stream=audit:wasmos.chronos --seqno=1234

# Chain integrity check across a range. Non-zero exit on tamper
# (distinct exit code 3 for AuditError::IntegrityViolation — batch
# scripts can branch on chain-broke vs generic operator error).
wasmosctl audit --store-config /var/lib/wasmos/audit.sqlite3 \
  verify --tenant=acme-prod --stream=audit:wasmos.chronos --from=1 --to=1000

# Enumerate streams under a tenant.
wasmosctl audit --store-config /var/lib/wasmos/audit.sqlite3 \
  list-streams --tenant=acme-prod
```

`--store-config` (or `WASMOS_SECURE_LOG_CONFIG`) is the sqlite path
for the native backend and is passed verbatim to
`control.open(config)` for the wasm backend. See ADR-0020 for the WIT
surface + `crates/wasmosctl/README.md` for the full subcommand set
and per-backend caveats.

Two operations require the composed wasm provider — the native
backend errors with a `Backend` diagnostic pointing at the composed
path on: `verify-segment-signature`, `verify-checkpoint-chain` (both
need a `CheckpointSigner` identity resolver only the composed
provider wires).

**(b) Direct SQL (fallback).** The schema is stable per ADR-0016:

```sh
sqlite3 /var/lib/wasmos/audit.sqlite3 \
  "SELECT seqno, stream_id, event_type, producer, hex(entry_hash), timestamp
   FROM secure_log
   WHERE stream_id = 'acme-prod:audit:wasmos.chronos'
   ORDER BY seqno DESC LIMIT 20;"
```

The direct-SQL recipe does NOT decode the CBOR envelope — the
`payload` column comes out as opaque bytes. `wasmosctl audit read`
decodes it and prints human-readable fields. Prefer (a) for anything
past a "does the row exist" check.

**(c) `secure-log` Rust API (rescue path).** In a rescue tool or a
temp binary, when the provider component is unavailable and the
CBOR envelope must be decoded programmatically:

```rust
use secure_log::{NativeSecureLog, SecureLog, encoder::CborEncoder};
use secure_log_sqlite::SqliteSecureLogStore;

let store = SqliteSecureLogStore::open("/var/lib/wasmos/audit.sqlite3")?;
let log = NativeSecureLog::new(Box::new(store), Box::new(CborEncoder));
let head = log.head("acme-prod:audit:wasmos.chronos")?.unwrap_or(0);
for seqno in (head.saturating_sub(20)..=head) {
    let entry = log.read(seqno)?;
    // entry.payload is the CBOR-encoded wasmos-audit envelope
    // per ADR-0016 §Encoding contract; decode with ciborium.
}
log.verify_chain("acme-prod:audit:wasmos.chronos", 1, head)?;
```

`payload_encoding` on every wasmos-emitted row is `"wasmos-audit-cbor-v1"` — verifiers dispatch decoding on that tag. A record with any other tag was written by a non-wasmos-audit component that happens to share the same secure-log file.

---

## 7. Failure modes

### 7a. Backend goes down mid-run

Per ADR-0016 §Load-bearing invariants #4, a failed audit is a failed invocation. `SecureLogSink::record` panics on any `SecureLogBackend::append` error. Chronos and capability-authority do **not** wrap `record` in `catch_unwind` — the panic propagates up the procedure invocation. The `SqlService::execute` boundary catches the panic and surfaces it as a `ProcedureError` to the caller.

Concrete symptoms of a wedged audit backend:

- Every `CALL wasmos.chronos.create-job(...)` starts returning errors mentioning "secure-log backend error".
- Every `CALL wasmos.capabilities.grant(...)` same.
- Read-side procedures (`get-job`, `list-jobs`, `list`, `check`) continue to work — they don't emit audit events.

The wasm-guest audit path (`wasmos-audit-provider`) traps with a structured diagnostic when `secure-log:log/log.append*` returns an error. The trap panic now formats the `log-error` variant with its named fields (`chain-broken(seqno=…, reason=…)`, `inclusion-mismatch(seqno=…, segment-id=…)`, `storage(msg)`, `invalid(msg)`, …) rather than echoing a bare diagnostic string. Operators reading the trap see the structured arm directly.

This is the intended posture. If you need a soft-degrade mode ("audit is best-effort, don't block writes"), that's a v0.2 configuration decision explicitly rejected in ADR-0016. The mitigation is provider-side redundancy, not silent degradation.

### 7b. Storage path fills up

SQLite append eventually starts returning `SQLITE_FULL` (extended code 13). Surfaces the same way as §7a — sealed writes stop, invocations fail. Monitor disk headroom on the audit filesystem and rotate before you hit the wall.

### 7c. Tenant mismatch across restarts

If you change `[audit].tenant` between boots, existing sealed records under the old tenant's stream namespace stay put — they don't move. New records land under the new tenant's streams. Rare but load-bearing to know: an operator investigating an incident that spans a tenant rename needs to query both stream prefixes.

### 7d. Config drift between subsystems

Chronos + capability-authority share the same `AuditSink` handle at boot. If they drift (one sees the real backend, the other sees NullAuditSink), that's a bug in `audit_boot::build_audit_wiring` — file it as a runtime bug, not an ops issue.

---

## 8. Migration path

**From `NullAuditSink` (default state) to `SecureLogSqlite`:**

1. Pick a `storage_path` per §4. Create the parent directory with the right permissions.
2. Set the env var **or** update the discovery-selected configuration provider's body. Restart the runtime.
3. Observe the boot event: `sink=secure-log-sqlite` in the message means the flip worked.
4. Emit a test event (e.g. create + delete one throwaway job). Verify the sealed row appears via §6.

Existing procedure invocations from before the migration have no audit records — the past is unrecoverable; the substrate is per-boot append-only. If backfill matters, do it via an external replay tool that fabricates synthetic records (and document that they were fabricated in the `producer` field so verifiers can distinguish).

**Downgrade path (revert to NullAuditSink):** unset `WASMOS_AUDIT_STORAGE_PATH` (and remove the config-body key), restart. The SQLite file stays on disk untouched; you can archive or delete it independently. Boot event will land on `sink=null-no-config`.

---

## 9. Interaction with other ADR-0016 out-of-scope items

Two operator concerns the ADR explicitly punts to follow-ups; both affect what this runbook can promise:

- **`wasmos:audit@0.1.0/provider` wasm-component variant.** When Chronos runs as a wasm-guest (ADR-0015 §Rollout S3), it will emit audit through the WIT surface rather than through the native `SecureLogAdapter`. The operator surface stays the same — the runtime picks the substrate. When that ships, this runbook grows a §10 for the wasm-guest path.
- **`wasmos:secure-log@0.1.0` admin control plane (ADR-0020, landed).** The WIT graduated from `wit/drafts/` to `wit/deps/wasmos-secure-log/control.wit`. `wasmosctl audit` (`crates/wasmosctl/`) is the reference consumer. Two backends land in the same subcommand set (see §6a): a native backend (default, direct sqlite access — works today, no capability enforcement) and a composed-wasm backend (`--provider <path.wasm>` — provider component at `crates/wasmos-secure-log-admin/` with the ADR-0021 policy layer wired in; supply-chain boundary AND policy-enforcement boundary against the runtime's `wasmos:host/capability-authority` impl).

---

## 10. What this runbook does NOT cover

- **Filesystem-level backup / disaster recovery** for the SQLite file. That's your existing backup strategy; the audit file is just a large SQLite that must be quiesced (or WAL-checkpointed) before snapshot for consistency.
- **AEAD encryption of the payload column.** The secure-log substrate supports `append_encrypted` under a master KEK; the wasmos-audit surface does not use it in v0.1 (envelope is plaintext CBOR). If your compliance model requires payload confidentiality, don't rely on this substrate as-shipped; wait for the v0.2 encryption story or use filesystem-level encryption underneath.
- **Cross-tenant policy** for shared deployments. `[audit].tenant` is a stream prefix, not a policy boundary. If you need per-tenant isolation guarantees (e.g. tenant A cannot read tenant B's audit records), that's an access-control layer that lives on top of the direct-SQL / `wasmosctl audit` read path, not in the substrate. The ADR-0020 control-plane interface's `stream-id { tenant, name }` shape gives the runtime a hook to enforce that policy — the wasmos-secure-log-admin provider's grant scoping (see ADR-0020 §Load-bearing invariants #5) is where the check lives, not in the substrate itself.
