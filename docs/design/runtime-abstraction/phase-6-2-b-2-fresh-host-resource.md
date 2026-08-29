# Phase 6.2.b.2 — fresh-host-resource api surface

**Status:** design ready for disposition, 2026-08-29.
**Discovered during:** [Phase 6.2.c datalink-dynlink rewrite](./phase-6-2-datalink-dynlink-disposition.md) attempt — the crate's `resolve-by-id` needs to return a fresh host-created resource handle to the guest, which the abstraction's `Value::Resource` shape can't express today.
**Blocks:** Phase 6.2.c execution; blocked-on: user disposition of the four options below.

## The gap

`Value::Resource { store_id, handle_id }` (Phase 5.2) is asymmetric
in support:

- **Guest-created, host-received:** works. The adapter's lift path
  (`Val::Resource(ra) → Value::Resource`) registers the `ResourceAny`
  in the store's handle table on the way in; the lower path consumes
  it on the way back out. Phase 5.2's counter fixture exercises this
  end-to-end.

- **Host-created, guest-received:** NOT supported. When a HostCall
  returns `Value::Resource { store_id, handle_id }` to construct a
  FRESH handle, the adapter's lower path
  (`take_resource(store_id, handle_id)`) fails because there's no
  pre-registered `ResourceAny` — the machinery expects the handle to
  already be in the store's table from an earlier lift.

`compose:dynlink/linker.resolve-by-id` and `resolve-by-digest` both
need the missing direction: the host receives an id/digest, decides
which provider to serve, mints a fresh opaque handle, and returns it
to the guest. Under wasmtime the pattern is
`ResourceDynamic::new_own(rep, discriminant)` →
`.try_into_resource_any(store)` — the host owns the rep, wasmtime
allocates the guest-visible handle.

## Wasmtime primitives available (confirmed present)

- `ResourceType::host_dynamic(payload: u32)` — creates a nominally-
  distinct resource type identified by a u32 discriminant. Already
  used by Phase 6.2.b's adapter to auto-register resource types
  declared on HostImports-covered interfaces.
- `ResourceDynamic::new_own(rep: u32, ty: u32) -> ResourceDynamic` —
  constructs a fresh owned resource against a host_dynamic type.
- `ResourceDynamic::try_into_resource_any(self, store) -> ResourceAny` —
  converts to the untyped shape wasmtime uses for `Val::Resource(_)`.

So the low-level flow exists. The abstraction needs to expose it as
an api-level primitive.

## Four options

### Option F1 — `HostCallContext` param on `HostCall::call`

```rust
#[async_trait]
pub trait HostCall: Send + Sync + 'static {
    async fn call(
        &self,
        ctx: &mut HostCallContext,   // NEW
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>>;
}

pub struct HostCallContext { /* opaque */ }
impl HostCallContext {
    pub fn new_host_resource(
        &mut self,
        interface: &str,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<Value>;
}
```

**Wins:** the context is a natural extension point for other
adapter-side services (WASI ctx access, cancellation tokens, tracing
spans, cross-call state). Fresh-resource-creation becomes one method
among several.

**Costs:** every existing `HostCall` implementation breaks. Requires
migration across every consumer. Signature is more complex.

### Option F2 — `Value::Resource { store_id: 0, ... }` sentinel

Reserve `store_id = 0` as the "fresh resource" signal; the adapter's
`NEXT_STORE_ID` starts at 1. When lowering, if the adapter sees
`Value::Resource { store_id: 0, handle_id }`, it interprets
`handle_id` as a request "allocate a fresh resource with this rep on
the current interface" (which... requires the adapter to know
WHICH interface + resource_name — inferable from the surrounding
method dispatch context, but implicit).

**Wins:** no api change; existing Value variant reused.

**Costs:** magic-value coupling; the intent is implicit (rep vs
handle_id conflated); the adapter has to infer interface/resource
from dispatch context, which is fragile. Rejected on clarity grounds
even before evaluating correctness.

### Option F3 — `Value::HostResource { interface, resource_name, rep }` variant — RECOMMENDED

Add a new Value variant, distinct from `Value::Resource`, that
carries the specification for constructing a fresh host-owned
handle:

```rust
pub enum Value {
    // ... existing variants
    Resource { store_id: u64, handle_id: u64 },
    HostResource {
        interface: String,
        resource_name: String,
        rep: u32,
    },
}
```

**Marshal path:**

- **Lower** (Value → Val, host → guest):
  - `Value::Resource {..}` → existing path (take from store's table).
  - `Value::HostResource { interface, resource_name, rep }`:
    1. Look up `discriminant = state.host_resource_types[(interface, resource_name)]` (new AdapterHostState field, populated by `wire_host_imports` at instantiate time).
    2. Construct `let rd = ResourceDynamic::new_own(rep, discriminant);`
    3. Convert `let ra = rd.try_into_resource_any(&mut store)?;`
    4. Return `Val::Resource(ra)`.
    5. Optionally also register `ra` in the state's handle table so subsequent flow lifts back to `Value::Resource` cleanly (round-trip identity).

- **Lift** (Val → Value, guest → host): unchanged — always produces
  `Value::Resource` (the lift side can't tell if a resource is
  "fresh" from wasmtime's perspective — it's just a `Val::Resource(ra)`
  that goes through `register_resource`).

**Wins:**
- Zero breaking change to `HostCall` — HostCall impls that don't
  return resources are unchanged.
- Explicit at the emit site: `Value::HostResource { ... }` is
  self-documenting about what's happening.
- Adapter change is bounded: one lookup table on AdapterHostState +
  one new marshal arm.
- Round-trip clean: `Value::HostResource → Val::Resource → Value::Resource`
  is the expected asymmetry — the host emits a construction request;
  what comes back later is a live handle.

**Costs:**
- One more Value variant to serialize/deserialize + document.
- Asymmetry with `Value::Resource` may confuse readers — mitigated
  by clear doc comments.
- `interface` + `resource_name` are strings (allocation cost) — but
  this is called per-fresh-handle, not per-invoke, so it's cold.

### Option F4 — per-interface method-response marshalling hook

Extend HostImports registration to include return-type descriptors:

```rust
impl HostImports {
    pub fn register_with_return_types(
        self,
        iface: &str,
        handler: Arc<dyn HostCall>,
        return_types: HashMap<String, ReturnType>,
    ) -> Self;
}

pub enum ReturnType {
    Resource { resource_name: String },
    ResourceInResult { resource_name: String },
    Bytes,
    // ...
}
```

The adapter uses this metadata to auto-wrap the HostCall's return
values.

**Wins:** HostCall stays completely abstract — no need to construct
`Value::HostResource` at emit time.

**Costs:**
- Consumer wires up a return-type map for every method that returns
  a resource. Verbose and error-prone.
- Doesn't compose with `result<..>` / `option<..>` shapes — need
  richer descriptor.
- More api surface than F3 without a clear benefit for this consumer.

## Recommendation

**Reversal after implementation-sketch investigation: F1 (HostCallContext),
NOT F3.**

The initial draft of this doc recommended F3 for "smallest breaking
change" reasoning. Sketching F3's implementation surfaced a plumbing
complication that reverses the cost analysis:

- **F3's marshal-fn plumbing.** `value_to_wasmtime` currently takes
  `&mut AdapterHostState`, not `StoreContextMut`. But `ResourceDynamic::
  try_into_resource_any(&mut store)` requires the raw store context.
  Threading the store context through the marshal fn's recursive
  descent (nested Records / Lists / Options / Results can carry
  `Value::HostResource`) means changing every marshal-fn signature +
  every recursive call site + every call-site test setup. The test
  changes are especially painful — value::tests currently constructs
  AdapterHostState standalone with `AdapterHostState::build(None, ...)`;
  a StoreContextMut requires a full Store built through the runtime.
  Estimate: ~200 lines of restructuring across value.rs + host_imports.rs
  + instance.rs + tests, plus a subtle refactor of the recursive
  marshal path.

- **F1's "every consumer breaks" is really one consumer.** The concern
  was that changing HostCall::call's signature would ripple through
  every existing impl. Grepping the workspace + peer repos:
    * `runtime/wasmtime/{v48,edge}/tests/host_imports.rs::BumpHandler`
      (the crate's own echo test) — one impl.
    * datalink-dynlink is being rewritten from scratch — it hasn't
      committed to a HostCall shape yet.
    * No other consumer has adopted HostImports/HostCall in
      production code.
  So the "ripple" is one internal test. That's not a real cost.

- **F1's cleanliness compounds.** The context lives only during
  HostCall::call. Fresh-resource allocation happens inline: adapter
  allocates ResourceAny (with the store context in hand),
  registers it in state.resources (returning fresh store_id +
  handle_id), and hands back a Value::Resource. When the HostCall
  later returns the Value::Resource in its result vec, the
  standard Value::Resource marshal path (take_resource →
  Val::Resource) just works. No new Value variant, no new marshal
  arm, no plumbing complications.

- **F1 is extensible.** Future adapter → HostCall context needs
  (WASI ctx access, cancellation tokens, tracing spans, whatever
  Phase 7+ workloads uncover) become additive methods on
  HostCallContext. F3's Value variant addition doesn't extend.

**Decision: F1.** Options F2 rejected on clarity, F3 rejected on
implementation cost after investigation, F4 rejected as overreach.

## Concrete F1 implementation plan (supersedes the F3 plan below)

### `runtime/api/src/host_imports.rs`

New public shape:

```rust
/// The adapter-provided context threaded through
/// [`HostCall::call`]. Exposes adapter services the HostCall needs
/// during dispatch — fresh-host-resource allocation today; future
/// additions (WASI ctx access, cancellation tokens, tracing spans)
/// grow the trait additively.
pub struct HostCallContext<'a> {
    inner: &'a mut dyn HostCallCtxImpl,
}

/// Adapter-facing trait — implemented by each runtime adapter to
/// expose per-call services to the HostCall. **Not for consumer
/// use.** Consumers only ever see the opaque [`HostCallContext`]
/// wrapper.
pub trait HostCallCtxImpl {
    /// Allocate a fresh host-owned resource handle bound to the
    /// given `rep`, returning a [`Value::Resource`] the HostCall
    /// can include in its return vec. The adapter registers the
    /// underlying wasmtime `ResourceAny` in its per-store handle
    /// table; the returned Value::Resource carries the store_id +
    /// a fresh handle_id.
    ///
    /// `interface` + `resource_name` MUST match a resource type
    /// registered on the currently-instantiating HostImports
    /// interface. Returns [`RuntimeError`] if no such type is known
    /// to the adapter (e.g. the interface isn't in HostImports, or
    /// the resource name doesn't appear in that interface's WIT
    /// exports).
    fn new_host_resource(
        &mut self,
        interface: &str,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<Value>;
}

impl<'a> HostCallContext<'a> {
    /// **Adapter-facing.** Construct a context wrapping an adapter's
    /// [`HostCallCtxImpl`]. Consumers should NEVER call this — they
    /// receive contexts through [`HostCall::call`].
    pub fn new(inner: &'a mut dyn HostCallCtxImpl) -> Self {
        Self { inner }
    }

    /// Allocate a fresh host-owned resource handle. See
    /// [`HostCallCtxImpl::new_host_resource`] for semantics.
    pub fn new_host_resource(
        &mut self,
        interface: &str,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        self.inner.new_host_resource(interface, resource_name, rep)
    }
}

#[async_trait]
pub trait HostCall: Send + Sync + 'static {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,   // NEW
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>>;
}
```

### `runtime/wasmtime/{v48,edge}/src/host_state.rs`

`AdapterHostState` gains one field (populated by wire_host_imports):

```rust
/// Phase 6.2.b.2 — map from (interface, resource_name) to the
/// discriminant assigned at wire_host_imports time. Consulted by
/// HostCallContext::new_host_resource for fresh handle allocation.
pub(crate) host_resource_types: HashMap<(String, String), u32>,
```

### `runtime/wasmtime/{v48,edge}/src/host_imports.rs`

Two changes:

1. Inside `wire_host_imports`'s per-interface loop, when registering
   a resource type via `linker_iface.resource_async`, also insert
   `((iface_name, method), discriminant)` into a returned
   `HashMap<(String, String), u32>`. The instantiate path installs
   this map into `AdapterHostState.host_resource_types`.

2. The `func_new_async` closure that dispatches to `handler.call`
   now constructs a `HostCallContext` wrapping a fresh
   `HostCallCtxAdapter<'_>` (an adapter-side struct implementing
   `HostCallCtxImpl` over `&mut StoreContextMut + &mut AdapterHostState`)
   and passes it into `handler.call(&mut ctx, ...)`.

3. The `HostCallCtxAdapter::new_host_resource` impl:
   ```rust
   fn new_host_resource(&mut self, iface: &str, res: &str, rep: u32) -> RuntimeResult<Value> {
       let key = (iface.to_string(), res.to_string());
       let discriminant = self.state.host_resource_types.get(&key)
           .ok_or_else(|| RuntimeError::msg(format!("no resource type registered for {iface}/{res}")))?;
       let rd = ResourceDynamic::new_own(rep, *discriminant);
       let ra = rd.try_into_resource_any(&mut *self.store)
           .map_err(|e| RuntimeError::msg(format!("try_into_resource_any: {e}")))?;
       let (store_id, handle_id) = self.state.register_resource(ra);
       Ok(Value::Resource { store_id, handle_id })
   }
   ```

### `runtime/api/src/value.rs`

No changes. Value::Resource stays as-is (already Phase 5.2-shaped).

### `runtime/wasmtime/{v48,edge}/src/value.rs`

No changes. Value → Val marshal stays as-is (the fresh handles are
already in state.resources by the time value_to_wasmtime runs on
the return path).

### The one internal test

`runtime/wasmtime/{v48,edge}/tests/host_imports.rs::BumpHandler`
gains one arg on its HostCall impl:

```rust
#[async_trait]
impl HostCall for BumpHandler {
    async fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,   // NEW: unused in this test
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        // ... unchanged
    }
}
```

Two adapter tests (v48 + edge). ~2 lines of change each.

### New unit tests

Adapter-level (both v48 + edge, in tests/host_imports.rs or a new
tests/host_resource_creation.rs):

- `new_host_resource_allocates_fresh_resource_reachable_via_value_resource` —
  register a HostImports with a resource-declaring interface;
  register a HostCall that in its `.call` calls
  `ctx.new_host_resource(iface, res, rep)`; verify the returned
  Value::Resource successfully round-trips to a Val::Resource on
  the return path.
- `new_host_resource_missing_type_rejected` — call
  `ctx.new_host_resource` with an interface/resource name that
  isn't registered; expect clean RuntimeError.
- Optional end-to-end: bring in a WAT fixture that imports an
  interface with a resource + method, guest calls resolve() → host
  mints handle → guest calls method(handle) → host validates the
  round-trip works.

### Blast radius

- `wasmos-runtime-api`: HostCall trait signature change (breaking:
  1 arg added to call). New HostCallContext + HostCallCtxImpl types.
- `runtime/wasmtime/v48` + `edge` (sync'd): AdapterHostState field,
  wire_host_imports return type change + population,
  HostCallCtxAdapter struct + impl, closure inside func_new_async
  builds the context.
- `runtime/wasmtime/{v48,edge}/tests/host_imports.rs`: BumpHandler
  impl gains one arg.
- Datalink-dynlink 6.2.c: unblocked. Retry with
  `ctx.new_host_resource(LINKER_INTERFACE, "instance", rep)` inside
  `resolve_by_id` / `resolve_by_digest`.

---

## (OBSOLETE) Original F3 implementation plan

The sections below detail the F3 plan the initial draft recommended.
Kept for reference; the F1 plan above is what will land.

## Concrete F3 implementation plan

### `runtime/api/src/value.rs`

```rust
pub enum Value {
    // ... existing variants
    Resource { store_id: u64, handle_id: u64 },

    /// A specification for a fresh host-created resource handle to
    /// return to the guest.
    ///
    /// Distinct from [`Value::Resource`]:
    ///   - `Resource` is a live handle carrying (store_id, handle_id)
    ///     — either received from the guest, or received-and-being-
    ///     passed-back.
    ///   - `HostResource` is a construction request: "please create
    ///     a fresh handle of the named type in this store, backed by
    ///     the given `rep`."
    ///
    /// The adapter's lower path handles both: `Resource` is looked
    /// up in the store's handle table (consumed); `HostResource` is
    /// materialized on-the-fly (a new `ResourceAny` allocated via
    /// wasmtime's `ResourceDynamic::new_own`), then optionally
    /// registered so subsequent lift produces a `Resource` pointing
    /// at the same underlying handle.
    ///
    /// The adapter's lift path NEVER produces `HostResource` —
    /// wasmtime's `Val::Resource(ra)` always lifts to `Resource`.
    HostResource {
        /// The WIT interface name the resource belongs to (must
        /// match a registered HostImports interface, e.g.
        /// `"compose:dynlink/linker@0.1.0"`).
        interface: String,
        /// The resource name within that interface (e.g. `"instance"`
        /// for compose:dynlink/linker's `resource instance`).
        resource_name: String,
        /// The host-defined `rep` for this resource. Meaningful only
        /// to the emitting HostCall — the abstraction passes it
        /// through opaquely.
        rep: u32,
    },
}
```

`Value::kind()` gains the `"host-resource"` arm.

### `runtime/wasmtime/{v48,edge}/src/host_state.rs`

`AdapterHostState` gains one field:

```rust
/// Phase 6.2.b.2 — map from (interface, resource_name) to the
/// discriminant assigned at wire_host_imports time. Consulted by
/// Value::HostResource marshalling on lower.
pub(crate) host_resource_types: HashMap<(String, String), u32>,
```

Populated by `wire_host_imports` at instantiate time: when the
adapter registers a resource via `linker_iface.resource_async(name,
ResourceType::host_dynamic(discriminant), ...)`, it also inserts
`((iface_name, name), discriminant)` into this map.

### `runtime/wasmtime/{v48,edge}/src/host_imports.rs`

`wire_host_imports` grows one line inside the Resource-handling
branch: after assigning the discriminant and before the
`.resource_async` call, insert into the store's
`host_resource_types` map.

Since `wire_host_imports` currently takes an `&HostImports` and a
`&mut Linker<AdapterHostState>` — but NOT the `AdapterHostState`
itself — we need to thread state access somehow. Options:

1. Pass an `&mut AdapterHostState` argument (existing callers add
   the arg).
2. Return the `HashMap<(String, String), u32>` from
   `wire_host_imports` and have the caller install it into the
   state before store construction.

Option 2 is cleaner (wire_host_imports stays as a pure "compute the
linker plan" fn; the state gets built with the plan's output).
Landing shape:

```rust
pub(crate) fn wire_host_imports(
    engine: &wasmtime::Engine,
    linker: &mut Linker<AdapterHostState>,
    component: &Component,
    imports: &HostImports,
) -> RuntimeResult<HashMap<(String, String), u32>> { ... }
```

The caller (runtime.rs's `instantiate`) receives the map and puts
it into the AdapterHostState during store construction.

### `runtime/wasmtime/{v48,edge}/src/value.rs`

The lower half's Value match gains one arm:

```rust
Value::HostResource { interface, resource_name, rep } => {
    let key = (interface.clone(), resource_name.clone());
    let discriminant = state.host_resource_types.get(&key).ok_or_else(|| {
        RuntimeError::msg(format!(
            "Value::HostResource: no resource type registered for \
             interface={interface:?} resource_name={resource_name:?} — \
             either the interface isn't in HostImports or wasmtime's \
             linker didn't declare this resource type"
        ))
    })?;
    let rd = wasmtime::component::ResourceDynamic::new_own(*rep, *discriminant);
    // Requires &mut StoreContextMut, which we don't currently thread
    // through the marshal fn. TODO: change value_to_wasmtime to
    // accept an additional `&mut StoreContextMut<'_, AdapterHostState>`
    // parameter, OR provide a helper on AdapterHostState that
    // exposes the store context.
    let ra = rd.try_into_resource_any(/* store */).map_err(|e| RuntimeError::msg(...))?;
    // Optional: register `ra` in state.resources so subsequent lift
    // round-trips cleanly.
    let (_store_id, _handle_id) = state.register_resource(ra);
    Val::Resource(ra)
}
```

**Complication:** the current `value_to_wasmtime` takes
`&mut AdapterHostState`, not the `StoreContextMut` needed to convert
`ResourceDynamic → ResourceAny`. `try_into_resource_any` requires an
`AsContextMut`. This is a plumbing challenge: the marshal is
currently store-context-free (operates on `state.data_mut()` from
inside host_imports.rs's closure). We may need to thread the store
context through the marshal call or restructure the marshal path.

Investigation needed at implementation time; if the plumbing is
complex, an alternative is to have `Value::HostResource` marshalling
happen in a separate, store-context-aware, step outside the main
Value → Val translation.

### Unit tests

- `host_resource_lowers_via_dynamic_registration` — construct a
  `Value::HostResource { interface: "test:iface", resource_name: "thing", rep: 42 }`
  where "test:iface" has a registered resource type; lower; verify
  the resulting `Val::Resource(_)` has the expected type + rep.
- `host_resource_missing_type_rejected` — no registered resource
  type for the interface/name pair; expect clean
  `RuntimeError::msg("no resource type registered")`.
- `host_resource_round_trips_to_resource_on_lift` — after lower,
  lift back through the store's table; verify we get
  `Value::Resource { store_id, handle_id }` pointing at the same
  underlying handle.

## Blast radius

- `wasmos-runtime-api`: one new Value variant + kind() arm + module
  doc update.
- `runtime/wasmtime/v48` + `edge` (sync'd): AdapterHostState field,
  wire_host_imports signature change + population, value.rs lower
  arm (with the store-context plumbing complication resolved), 3
  unit tests each. Estimate ~100-150 lines per adapter.
- Downstream (workspace crates): the Value variant addition is
  additive; no exhaustive matches in the workspace would break per
  the Phase 5.3 grep. Verify by workspace check.
- Datalink-dynlink 6.2.c: unblocked. Retry with `Value::HostResource`
  in `resolve_by_id` / `resolve_by_digest`.
