# kv-zenoh-cluster

Two-node exercise of `--kv-backend zenoh://…` on top of
`wasmos http serve` with a real Zenoh 1.9.0 data plane.

## What `smoke.sh` verifies

1. Two nodes boot on `:9300` and `:9301`, each opening a live
   `zenoh::Session` over TCP. Each node listens on its own port
   (`:7448` for A, `:7449` for B) and dials the other via
   `connect.endpoints`.
2. Each node's startup log carries `kv_backend=zenoh`,
   `kv_endpoints=[...]`, and `kv_node_id=<hex>` fields.
3. Same-node `PUT` + `GET` round-trips through each node.
4. **Cross-node reads succeed** — a value PUT on `:9300` is
   readable from `:9301` (and vice versa) after Zenoh's sample
   propagation. A short poll window absorbs the millisecond-scale
   propagation latency.
5. **Cross-node overwrites converge** — HLC-LWW ordering (writer B
   later wins over writer A at reader A).
6. **Cross-node deletes propagate** — a DELETE on one node is
   observable as a 404 on the other after propagation.
7. **Post-restart mesh recovery** — killing and restarting a node
   loses its local cache, but the restarted node reads through the
   mesh via `session.get`, hitting the surviving peer's queryable.
   This is the recovery path a fresh replica takes.

## Consistency & operational model

- **Consistency**: eventual, HLC-LWW (Zenoh's default sample
  timestamp handling). Concurrent cross-node writes to the same
  key converge on the last-written-wins per HLC.
- **Persistence**: NONE in peer mode. Each node's local cache is
  in-memory only. A `zenohd` router with a storage-manager plugin
  sidecar is the standard operator recipe for durable state; see
  the "follow-ups" section in `crates/cli/src/kv_zenoh.rs` module
  doc-comment.
- **Atomics** (`increment`): read-modify-write with LWW-loses
  semantics under a cross-node race. A CAS-queryable primitive is
  a documented follow-up.

## Endpoint syntax

`--kv-backend zenoh://tcp/127.0.0.1:7448,tcp/127.0.0.1:7449` —
the first endpoint is used as this node's LISTEN address (peers
dial in here) and every endpoint in the list is added to CONNECT
(this node dials out to potential peers). Self-connects are
deduplicated by Zenoh's transport layer.

For multicast-discovery peer mode: `--kv-backend zenoh://` (empty
tail). This works out-of-the-box on the same host and on networks
that pass multicast; loopback multicast on macOS is quirky, so
the two-node demo above uses explicit endpoints instead.

## Run

```sh
bash demos/kv-zenoh-cluster/smoke.sh
```

The script auto-builds `wasmos-app-kv` (wasm32-wasip2) and
`wasmos-cli` (native) on first run — subsequent runs reuse cached
release builds.
