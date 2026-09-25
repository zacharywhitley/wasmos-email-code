# Phase 5 Slice B — WIT resource dispatch: concrete work plan

**Status:** planned; not yet executed.

Phase 5 Slice A (`070bf9f42` + `2db759c8a` + `a3cbeb95b`) landed the WIT contracts and Rust-facing backends. Slice B wires the WIT-resource surface end-to-end so a guest component can drive execute + query through the ABI.

## The gap Slice B closes

Slice A ships:
- `wit/deps/wasmos-{sqlite,duckdb}/*.wit` — full resource-oriented WIT contracts (database / connection / statement / transaction / result-set / appender).
- `crates/wasmos-{sqlite,duckdb}` — Rust backends (`SqliteBackend` / `DuckdbBackend`) with `execute` + `query` returning wasmos:data batches.
- `SqliteService: Service` / `DuckdbService: Service` with `bind()` as a **documented no-op**.

What's missing: the HostCall handler that dispatches WIT method calls into the backends. Today, if a guest component imports `wasmos:sqlite/session.connection.execute`, the runtime has no handler to route the call to — `Service::bind` doesn't install one.

## Concrete work items

### B.1 — SqliteHost + DuckdbHost HostCall handlers

Each is a `HostCall` impl that dispatches by WIT method-name convention:

```text
[method]database.connect          — args: [db-resource]                     → connection-resource
[method]connection.execute        — args: [conn, sql, params]               → execution-result
[method]connection.query          — args: [conn, sql, params]               → result-set-resource
[method]connection.prepare        — args: [conn, sql]                       → statement-resource
[method]connection.begin          — args: [conn, mode]                      → transaction-resource
[method]statement.parameter-count — args: [stmt]                            → u32
[method]statement.schema          — args: [stmt]                            → option<schema>
[method]statement.execute         — args: [stmt, params]                    → execution-result
[method]statement.query           — args: [stmt, params]                    → result-set-resource
[method]transaction.execute       — args: [txn, sql, params]                → execution-result
[method]transaction.query         — args: [txn, sql, params]                → result-set-resource
[method]transaction.prepare       — args: [txn, sql]                        → statement-resource
[method]transaction.commit        — args: [txn]                             → ok
[method]transaction.rollback      — args: [txn]                             → ok
[method]result-set.schema         — args: [rs]                              → schema
[method]result-set.next-batch     — args: [rs]                              → option<batch>
[drop]connection / statement /    — args: [handle]                          → (finalise host state)
    transaction / result-set
```

Reference pattern: `crates/wasmos-compose-dynlink/src/lib.rs` (`[method]instance.invoke` dispatch) shows the working shape — read `HostCall::call`, match on `method`, unpack args, mint fresh resources via `ctx.new_host_resource(iface, resource_name, rep)`, recover reps via `ctx.resource_rep(value)`.

**DuckDB adds:**

```text
[method]connection.create-appender — args: [conn, schema, table]            → appender-resource
[method]appender.append-row        — args: [appender, row]                  → ok
[method]appender.flush             — args: [appender]                       → ok
[method]appender.close             — args: [appender]                       → ok
[drop]appender                     — args: [handle]                         → close if not already
```

### B.2 — Host resource lifecycle

Each service holds an internal registry keyed by `u32` rep:

```rust
struct SqliteState {
    next_rep: u32,
    connections: HashMap<u32, Arc<Mutex<rusqlite::Connection>>>,
    // Statement / Transaction / ResultSet share the connection they were
    // opened against; the state map holds the runtime-side handle plus
    // the parent conn's u32 rep so [drop] cascades correctly.
    statements: HashMap<u32, StatementEntry>,
    transactions: HashMap<u32, TransactionEntry>,
    result_sets: HashMap<u32, ResultSetEntry>,
}
```

Drop-hook semantics per design §22 (transaction drop = rollback) enforced at `[drop]transaction`: if `commit()` wasn't observed, the entry's SQLite side gets rolled back before removal from the map.

### B.3 — Streaming result-set

Two implementation options; both preserve the WIT contract:

- **B.3.a (simple)**: `[method]connection.query` runs the query to completion, buffers all batches. `next-batch()` pops one at a time; final call returns `none`. Bounded-memory only insofar as the caller's query is bounded; not incremental. Matches Slice A's materialised shape but at least honours the `next-batch()` semantic.
- **B.3.b (streaming)**: `[method]connection.query` stores a `MoveOwner<rusqlite::Rows>`-shaped iterator behind the resource. `next-batch()` reads a fixed batch-size (say, 1024 rows) from the iterator. Requires a self-referential lifetime dance (a `Statement<'conn>` and its `Rows<'stmt>` both tied to the connection) — solvable with `ouroboros`, `owning_ref`, or a manual `Box::leak` + drop-manual pattern.

**Recommendation:** ship B.3.a in Slice B; open a Slice B.5 for B.3.b if perf evidence supports it. Streaming without evidence is exactly the design §36 anti-pattern.

### B.4 — `SqliteService::bind` / `DuckdbService::bind` install the handler

Replace the current documented no-op with:

```rust
fn bind(&self, ctx: &mut ExecutionContext) -> RuntimeResult<()> {
    let host: Arc<dyn HostCall> = Arc::new(SqliteHost::new(self.backend.clone()));
    let existing = std::mem::take(&mut ctx.host_imports);
    ctx.host_imports = existing.register(INTERFACE_NAME, host);
    Ok(())
}
```

The `Arc<SqliteBackend>` is shared across every instance the service binds; per-instance state (open connections, active transactions) lives inside the `SqliteHost` handler's own `Mutex<SqliteState>`, one instance per `bind()` call.

Note: this means every call to `Service::bind` mints a fresh SqliteHost. Consumers that want a shared connection pool across instances thread it through `SqliteConfig` or the backend layer, not through `bind()`.

### B.5 — Testing

Two levels:

**B.5.a — direct HostCall invocation.** Build an `ExecutionContext`, register the service, pull the handler back out of `ctx.host_imports`, call `HostCall::call` directly with method-name + args. Verify:

- Database → connection → execute round-trip.
- Prepared statement → parameter binding.
- Transaction begin → commit → rollback.
- Result-set schema + next-batch until exhausted.
- Drop cascade — dropping a connection finalises outstanding statements.

This runs entirely in-process; no wasm fixture needed. Bounded scope, ~10-15 tests.

**B.5.b — wasm component fixture.** Build a small `.wasm` guest that:
1. Imports `wasmos:sqlite/session`.
2. Opens a database, creates a table, inserts a row, queries it back.
3. Prints the result.

Run it end-to-end via the `WasmtimeV48Runtime` + `ExecutionContext::with_services(&registry)`. This is the definition-of-done evidence for the design's §33 Phase 2 success criterion ("a simple component can be instantiated with a WasmOS service without application code touching `Store` or `Linker`") — extended to Phase 4 (SQLite).

Scope: needs a build.rs + cargo-component + a WIT-bindgen guest fixture. ~150-200 lines of guest code, some build machinery.

## Scope estimate

- B.1 + B.2 + B.3.a + B.4 for wasmos-sqlite: **~500 lines**, ~10-15 tests.
- Same for wasmos-duckdb + appender: **~500 lines**, ~10-15 tests.
- B.5.a: covered by the above.
- B.5.b: **~200 lines** guest fixture + **~50 lines** integration harness.
- Streaming (B.3.b) if opted in: **~200 additional lines** across both crates.

**Total Slice B ballpark: 1200-1500 lines of code + fixture + tests.** A full session's worth of focused engineering — not a follow-on-in-the-same-session addition.

## Invariants Slice B must preserve

- §2.1 (no wasmtime types in the public API) — check: `SqliteHost` / `DuckdbHost` use only `wasmos-runtime-api` and `wasmos-data` types.
- §5 (bounded-memory large result sets) — B.3.a fails this; B.3.b holds it. Document B.3.a's tradeoff in the crate docs so consumers know the current pipeline is materialise-then-stream.
- §7 (WIT resources determine guest-visible resource lifetime) — B.2's drop-cascade + B.1's `[drop]` hooks enforce this.
- §22 (dropping a transaction rolls back) — enforced at `[drop]transaction`.
- §35 (no dep on the wasmtime adapter crate) — `SqliteHost` / `DuckdbHost` depend only on `wasmos-data` + `wasmos-runtime-api` + `rusqlite` / `duckdb`.

## What Slice B doesn't do

- Consumer migration (that's Slice C).
- `wasmos:sql@1.0.0` reconciliation (either deprecate the existing package or keep it as a compatibility layer).
- Native SQLite embedding WasmOS (`sqlitelink` / `ducklink` native-side crates — those are downstream per design §38).
