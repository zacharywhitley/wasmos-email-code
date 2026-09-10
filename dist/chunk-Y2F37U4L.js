// src/continuity-fence.ts
var FenceError = class _FenceError extends Error {
  info;
  constructor(info) {
    super(_FenceError.message(info));
    this.name = "FenceError";
    this.info = info;
  }
  static message(info) {
    switch (info.kind) {
      case "quiescing":
        return `workload is quiescing at generation ${info.sinceGeneration.value}; no mutations permitted`;
      case "fenced":
        return `workload was fenced at generation ${info.atGeneration.value}; authority has been released`;
      case "invalid-transition":
        return `invalid transition from ${info.from.tag} to ${info.to}`;
    }
  }
};
var FenceGuard = class {
  state;
  _workloadId;
  /**
   * Construct a fresh guard in the [`active`] state at `generation`.
   */
  constructor(workloadId, generation) {
    this._workloadId = workloadId;
    this.state = { tag: "active", generation };
  }
  /** The workload this guard belongs to. Stable across every transition. */
  workloadId() {
    return this._workloadId;
  }
  /** Current state. Cheap snapshot — the returned value is not live-updated. */
  currentState() {
    return this.state;
  }
  /**
   * `Active → Quiescing`. Called by the substrate at the start of
   * freeze. Any other starting state throws an `invalid-transition`
   * [`FenceError`].
   */
  quiesce() {
    if (this.state.tag !== "active") {
      throw new FenceError({
        kind: "invalid-transition",
        from: this.state,
        to: "quiesce"
      });
    }
    this.state = { tag: "quiescing", sinceGeneration: this.state.generation };
  }
  /**
   * `Quiescing → Active`. Called by the substrate when a handoff
   * aborts before commit (transport failure, destination rejection).
   * Any other starting state throws an `invalid-transition`
   * [`FenceError`].
   */
  resume() {
    if (this.state.tag !== "quiescing") {
      throw new FenceError({
        kind: "invalid-transition",
        from: this.state,
        to: "resume"
      });
    }
    this.state = { tag: "active", generation: this.state.sinceGeneration };
  }
  /**
   * `Quiescing → Fenced`. Called by the substrate on receipt of the
   * destination's activation ack. The generation carried in `Fenced`
   * is the CURRENT generation (the one the source held) — the
   * destination's activated generation is `source + 1` and lives on
   * the destination's own guard, not this one. Any other starting
   * state throws an `invalid-transition` [`FenceError`].
   *
   * On success the caller (SubstrateProtocol) is responsible for
   * emitting the `SourceFenced` audit event; this class deliberately
   * has no coupling to the audit sink.
   */
  commitFence() {
    if (this.state.tag !== "quiescing") {
      throw new FenceError({
        kind: "invalid-transition",
        from: this.state,
        to: "commit-fence"
      });
    }
    this.state = { tag: "fenced", atGeneration: this.state.sinceGeneration };
  }
  /**
   * Called by the workload before every mutation. Returns the
   * current active generation on success, or throws a [`FenceError`]
   * describing why the mutation must not proceed.
   *
   * Never returns `invalid-transition` — that variant is reserved
   * for transition attempts, not query attempts.
   */
  verifyActive() {
    switch (this.state.tag) {
      case "active":
        return this.state.generation;
      case "quiescing":
        throw new FenceError({
          kind: "quiescing",
          sinceGeneration: this.state.sinceGeneration
        });
      case "fenced":
        throw new FenceError({
          kind: "fenced",
          atGeneration: this.state.atGeneration
        });
    }
  }
};

// src/kv-protocol.ts
var _enc = new TextEncoder();
var _dec = new TextDecoder();
function committed(previous) {
  return { tag: "committed", val: { previous } };
}
function rejected(reason) {
  return { tag: "rejected", val: { reason } };
}
var uncertain = { tag: "uncertain" };
function unknownNamespaceError(name) {
  return { tag: "unknown-namespace", val: name };
}
function internalError(message) {
  return { tag: "internal", val: message };
}
var KvProtocol = class {
  namespaces = /* @__PURE__ */ new Map();
  journal = /* @__PURE__ */ new Map();
  opOrder = [];
  armedFailure;
  /**
   * Declare a namespace. Idempotent — redeclaring is a no-op
   * (matches the WIT contract).
   */
  createNamespace(namespace) {
    if (!this.namespaces.has(namespace)) {
      this.namespaces.set(namespace, /* @__PURE__ */ new Map());
    }
    return { tag: "ok" };
  }
  /**
   * Read `key` from `namespace`. The `operationId` is journalled so
   * a replay returns the same recorded outcome; reads are journalled
   * so a caller can reconcile a `get` whose response was lost.
   * `idempotencyKey` is opaque metadata echoed into the journal for
   * profile-layer bookkeeping (currently unused by the primitive).
   */
  get(namespace, key, operationId, idempotencyKey) {
    void idempotencyKey;
    return this.applyMutation(namespace, operationId, () => {
      const bucket = this.namespaces.get(namespace);
      const value = bucket.get(key);
      return committed(value === void 0 ? void 0 : copyBytes(value));
    });
  }
  /**
   * Write `value` at `key` in `namespace`. Returns the previous
   * value under `committed.previous` (or `undefined` if the key was
   * unset). Value bytes are copied on ingress so the caller can
   * reuse / mutate their buffer freely.
   */
  put(namespace, key, value, operationId, idempotencyKey) {
    void idempotencyKey;
    return this.applyMutation(namespace, operationId, () => {
      const bucket = this.namespaces.get(namespace);
      const prior = bucket.get(key);
      bucket.set(key, copyBytes(value));
      return committed(prior === void 0 ? void 0 : copyBytes(prior));
    });
  }
  /**
   * Delete `key` from `namespace`. Returns the removed value under
   * `committed.previous` (or `undefined` if the key was unset).
   */
  delete(namespace, key, operationId, idempotencyKey) {
    void idempotencyKey;
    return this.applyMutation(namespace, operationId, () => {
      const bucket = this.namespaces.get(namespace);
      const prior = bucket.get(key);
      bucket.delete(key);
      return committed(prior === void 0 ? void 0 : copyBytes(prior));
    });
  }
  /**
   * Look up the recorded outcome of a previously-issued operation
   * by `operationId`. Returns `undefined` if the host has no record
   * of that id — either it was never issued or the journal has been
   * pruned. Used by profile code to reconcile
   * `effect-status::indeterminate` after a handoff.
   */
  lookupOp(operationId) {
    const rec = this.journal.get(operationId);
    if (rec === void 0) return void 0;
    return cloneOutcome(rec);
  }
  /**
   * Snapshot `namespace` (data map + operation journal) to an opaque
   * byte blob. The encoding is host-defined; guests MUST treat the
   * bytes as opaque.
   *
   * This impl serialises as UTF-8 JSON of the [`KvSnapshotPayload`]
   * shape — the journal is snapshot-scoped globally (the journal is
   * shared across namespaces in this impl, matching the Rust
   * reference) so a snapshot of *any* namespace carries the full
   * journal. That mirrors the Rust `snapshot()` semantics; a future
   * per-namespace scoping would require partitioning the journal
   * during apply which is out of scope for the MVP.
   */
  snapshotNamespace(namespace) {
    if (!this.namespaces.has(namespace)) {
      return { tag: "err", val: unknownNamespaceError(namespace) };
    }
    const payload = {
      version: 1,
      namespaces: namespacesToJson(this.namespaces),
      journal: journalToJson(this.journal),
      opOrder: [...this.opOrder]
    };
    let bytes;
    try {
      bytes = _enc.encode(JSON.stringify(payload));
    } catch (e) {
      return { tag: "err", val: internalError(`snapshot encode: ${errText(e)}`) };
    }
    return { tag: "ok", val: bytes };
  }
  /**
   * Restore `namespace` from `snapshot` bytes previously produced by
   * `snapshotNamespace`. Overwrites any existing data + journal for
   * the entire store (see snapshotNamespace's namespace-scoping note).
   *
   * Returns `internal` error if the bytes aren't valid UTF-8 JSON,
   * don't match the [`KvSnapshotPayload`] shape, or reference a
   * `version` this host does not recognise.
   */
  restoreNamespace(namespace, snapshot) {
    let payload;
    try {
      const text = _dec.decode(snapshot);
      payload = JSON.parse(text);
    } catch (e) {
      return {
        tag: "err",
        val: internalError(`restore decode: ${errText(e)}`)
      };
    }
    if (typeof payload !== "object" || payload === null || payload.version !== 1 || typeof payload.namespaces !== "object" || typeof payload.journal !== "object" || !Array.isArray(payload.opOrder)) {
      return {
        tag: "err",
        val: internalError(`restore: malformed snapshot payload`)
      };
    }
    void namespace;
    this.namespaces.clear();
    for (const [name, entries] of Object.entries(payload.namespaces)) {
      const bucket = /* @__PURE__ */ new Map();
      for (const [key, byteArr] of Object.entries(entries)) {
        bucket.set(key, new Uint8Array(byteArr));
      }
      this.namespaces.set(name, bucket);
    }
    this.journal.clear();
    for (const [opId, journalled] of Object.entries(payload.journal)) {
      this.journal.set(opId, journalOutcomeFromJson(journalled));
    }
    this.opOrder.length = 0;
    for (const id of payload.opOrder) {
      if (typeof id === "string") this.opOrder.push(id);
    }
    return { tag: "ok" };
  }
  // -------------------------------------------------------------------------
  // Test hooks — matches the Rust reference impl's `inject_failure` /
  // `journal_ids` surface so cross-impl parity tests can share the
  // same test vectors.
  // -------------------------------------------------------------------------
  /**
   * Arm the next mutating [`get`](Self::get) / [`put`](Self::put) /
   * [`delete`](Self::delete) call to simulate a failure at `point`.
   * Consumed on use; replays that hit the journal do not consume it.
   */
  injectFailure(point) {
    this.armedFailure = point;
  }
  /** Op ids in the order they were first applied. Test / reconciliation aid. */
  journalIds() {
    return [...this.opOrder];
  }
  // -------------------------------------------------------------------------
  // Internal helpers
  // -------------------------------------------------------------------------
  /**
   * Shared entry point for the three mutating verbs. Handles the
   * journal short-circuit, namespace-existence check, and armed
   * failure injection — the caller's closure is only invoked when
   * the store is about to be consulted / mutated.
   */
  applyMutation(namespace, operationId, apply) {
    const existing = this.journal.get(operationId);
    if (existing !== void 0) {
      return { tag: "ok", val: cloneOutcome(existing) };
    }
    if (!this.namespaces.has(namespace)) {
      return { tag: "err", val: unknownNamespaceError(namespace) };
    }
    const armed = this.armedFailure;
    this.armedFailure = void 0;
    if (armed === "before-commit") {
      return {
        tag: "err",
        val: internalError("injected pre-commit failure")
      };
    }
    const outcome = apply();
    this.journal.set(operationId, cloneOutcome(outcome));
    this.opOrder.push(operationId);
    if (armed === "after-commit-before-ack") {
      return { tag: "ok", val: uncertain };
    }
    return { tag: "ok", val: cloneOutcome(outcome) };
  }
};
function makeKvImports(protocol) {
  return {
    "create-namespace": (namespace) => protocol.createNamespace(namespace),
    get: (namespace, key, operationId, idempotencyKey) => protocol.get(namespace, key, operationId, idempotencyKey),
    put: (namespace, key, value, operationId, idempotencyKey) => protocol.put(namespace, key, value, operationId, idempotencyKey),
    delete: (namespace, key, operationId, idempotencyKey) => protocol.delete(namespace, key, operationId, idempotencyKey),
    "lookup-op": (operationId) => protocol.lookupOp(operationId),
    "snapshot-namespace": (namespace) => protocol.snapshotNamespace(namespace),
    "restore-namespace": (namespace, snapshot) => protocol.restoreNamespace(namespace, snapshot)
  };
}
function namespacesToJson(nsMap) {
  const out = {};
  for (const [name, bucket] of nsMap) {
    const inner = {};
    for (const [key, value] of bucket) {
      inner[key] = Array.from(value);
    }
    out[name] = inner;
  }
  return out;
}
function journalToJson(journal) {
  const out = {};
  for (const [opId, outcome] of journal) {
    out[opId] = journalOutcomeToJson(outcome);
  }
  return out;
}
function journalOutcomeToJson(o) {
  switch (o.tag) {
    case "committed":
      return {
        tag: "committed",
        previous: o.val.previous === void 0 ? null : Array.from(o.val.previous)
      };
    case "rejected":
      return { tag: "rejected", reason: o.val.reason };
    case "uncertain":
      return { tag: "uncertain" };
  }
}
function journalOutcomeFromJson(j) {
  switch (j.tag) {
    case "committed":
      return committed(j.previous === null ? void 0 : new Uint8Array(j.previous));
    case "rejected":
      return rejected(j.reason);
    case "uncertain":
      return uncertain;
  }
}
function cloneOutcome(o) {
  switch (o.tag) {
    case "committed":
      return committed(o.val.previous === void 0 ? void 0 : copyBytes(o.val.previous));
    case "rejected":
      return rejected(o.val.reason);
    case "uncertain":
      return uncertain;
  }
}
function copyBytes(b) {
  const out = new Uint8Array(b.length);
  out.set(b);
  return out;
}
function errText(e) {
  if (e instanceof Error) return e.message;
  return String(e);
}

// src/continuity-protocol.ts
var SubstrateProtocol = class {
  fence;
  onAudit;
  _auditLog = [];
  constructor(options) {
    this.fence = options.fence;
    this.onAudit = options.onAuditEvent;
  }
  /**
   * Live view of the audit-event log. Mutations by the substrate
   * driver (`.length = 0` to clear between tests) are visible to
   * every holder because this returns the backing array itself.
   * Test callers that want an immutable snapshot should `slice()`.
   */
  get auditLog() {
    return this._auditLog;
  }
  /** Fence guard the protocol consults. Exposed so tests can drive transitions. */
  get fenceGuard() {
    return this.fence;
  }
  /**
   * `emit-audit-event(event)` — WIT signature is void (fire-and-forget).
   * Pushes the event into the in-memory log and forwards to
   * `onAuditEvent` if configured. Forwarder throws are swallowed so
   * the guest never observes an audit-path failure.
   */
  emitAuditEvent(event) {
    this._auditLog.push(event);
    if (this.onAudit) {
      try {
        this.onAudit(event);
      } catch {
      }
    }
  }
  /**
   * `verify-active() -> result<generation, continuity-error>`.
   *
   * Consults the fence guard. `Active` returns
   * `{ tag: 'ok', val: <generation> }`; `Quiescing` /  `Fenced` map
   * to `{ tag: 'err', val: <continuity-error> }`. Never throws — the
   * guest MUST be able to observe the error variant deterministically
   * so it can cease side effects.
   *
   * Mapping (matches Rust's semantic-model collapse from
   * `FenceError` to `ContinuityError`):
   *
   *   - `active(g)`      → `ok(g)`
   *   - `quiescing(g)`   → `err(rejected(reason))` — the workload is
   *     mid-freeze; a mutation attempt is a policy rejection.
   *   - `fenced(g)`      → `err(generation-regression(...))` — the
   *     source has been superseded by a later destination; carry
   *     the source's last-held generation as both envelope and
   *     destination so the guest can see the boundary without a
   *     separate destination-generation lookup.
   */
  verifyActive() {
    try {
      const gen = this.fence.verifyActive();
      return { tag: "ok", val: gen };
    } catch (e) {
      if (e instanceof FenceError) {
        return { tag: "err", val: fenceErrorToContinuityError(e) };
      }
      return {
        tag: "err",
        val: {
          tag: "internal",
          val: `verify-active: unexpected error: ${errText2(e)}`
        }
      };
    }
  }
};
function fenceErrorToContinuityError(err) {
  switch (err.info.kind) {
    case "quiescing":
      return {
        tag: "rejected",
        val: `workload is quiescing at generation ${err.info.sinceGeneration.value}; no mutations permitted`
      };
    case "fenced":
      return {
        tag: "generation-regression",
        val: {
          envelope: err.info.atGeneration,
          destination: err.info.atGeneration
        }
      };
    case "invalid-transition":
      return {
        tag: "internal",
        val: `verify-active: unexpected invalid-transition from FenceGuard`
      };
  }
}
var ContinuityKvProtocol = class {
  kv;
  constructor(options) {
    this.kv = options.kv;
  }
  /**
   * `create-namespace(namespace) -> result<_, kv-error>`.
   *
   * Delegates to the primitive. Primitive-level errors are re-tagged
   * into the profile's narrower `ContinuityKvError` variant.
   */
  createNamespace(namespace) {
    const primitiveResult = this.kv.createNamespace(namespace);
    if (primitiveResult.tag === "ok") return { tag: "ok" };
    return {
      tag: "err",
      val: primitiveErrorToProfileError(primitiveResult.val)
    };
  }
  /**
   * `apply(op) -> result<kv-op-outcome, kv-error>`.
   *
   * Journalled by the primitive — replays of a previously-seen
   * `op.id` return the recorded outcome without re-mutating.
   */
  apply(op) {
    const primitiveResult = dispatchKvOp(this.kv, op);
    if (primitiveResult.tag === "err") {
      return {
        tag: "err",
        val: primitiveErrorToProfileError(primitiveResult.val)
      };
    }
    return { tag: "ok", val: primitiveOutcomeToProfileOutcome(primitiveResult.val) };
  }
  /**
   * `lookup-op(op-id) -> option<kv-op-outcome>`.
   *
   * `undefined` maps to WIT `option::none`; a recorded outcome maps
   * to `option::some(kv-op-outcome)` after re-tagging through the
   * profile's variant surface.
   */
  lookupOp(opId) {
    const rec = this.kv.lookupOp(opId);
    if (rec === void 0) return void 0;
    return primitiveOutcomeToProfileOutcome(rec);
  }
};
function dispatchKvOp(kv, op) {
  switch (op.kind.tag) {
    case "get":
      return kv.get(op.kind.val.namespace, op.kind.val.key, op.id, op.idempotencyKey);
    case "put":
      return kv.put(
        op.kind.val.namespace,
        op.kind.val.key,
        op.kind.val.value,
        op.id,
        op.idempotencyKey
      );
    case "delete":
      return kv.delete(op.kind.val.namespace, op.kind.val.key, op.id, op.idempotencyKey);
  }
}
function primitiveErrorToProfileError(err) {
  switch (err.tag) {
    case "unknown-namespace":
      return { tag: "unknown-namespace", val: err.val };
    case "internal":
      return { tag: "internal", val: err.val };
    case "key-not-found":
      return { tag: "internal", val: `key-not-found: ${err.val}` };
  }
}
function primitiveOutcomeToProfileOutcome(outcome) {
  switch (outcome.tag) {
    case "committed":
      return { tag: "committed", val: { previous: outcome.val.previous } };
    case "rejected":
      return { tag: "rejected", val: { reason: outcome.val.reason } };
    case "uncertain":
      return { tag: "uncertain" };
  }
}
function makeSubstrateImports(protocol) {
  return {
    "emit-audit-event": (event) => protocol.emitAuditEvent(event),
    "verify-active": () => protocol.verifyActive()
  };
}
function makeContinuityKvImports(protocol) {
  return {
    "create-namespace": (namespace) => protocol.createNamespace(namespace),
    apply: (op) => protocol.apply(op),
    "lookup-op": (opId) => protocol.lookupOp(opId)
  };
}
function errText2(e) {
  if (e instanceof Error) return e.message;
  return String(e);
}

export {
  FenceError,
  FenceGuard,
  committed,
  rejected,
  uncertain,
  unknownNamespaceError,
  internalError,
  KvProtocol,
  makeKvImports,
  SubstrateProtocol,
  ContinuityKvProtocol,
  makeSubstrateImports,
  makeContinuityKvImports
};
//# sourceMappingURL=chunk-Y2F37U4L.js.map