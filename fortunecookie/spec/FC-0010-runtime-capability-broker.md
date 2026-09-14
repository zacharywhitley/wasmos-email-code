# FC-0010 — Runtime Capability Broker

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** FC-0001, FC-0004, FC-0005, FC-0006, FC-0009
- **Enables:** FC-0011, FC-0012

## Abstract

This document specifies the **capability broker**: the runtime component
that converts authorised grant descriptions (FC-0009) into actual Component
Model resources, imports, and instances. It defines the two instantiation
models (static import construction and dynamic acquisition), the shape of
typed broker interfaces, host enforcement responsibilities, capability
lifetime and revocation, and the audit surface.

The broker is where FortuneCookie's portable authorization touches the
Component Model's non-portable capability discipline. Anything above the
broker is data; anything below the broker is a concrete host binding.

## Motivation

FC-0009 draws a hard line between grant descriptions (portable, signed
data) and actual capabilities (Component Model resources with lifetime).
The broker is the crossing. It exists because:

- The Component Model requires imports to be present at instantiation
  and refuses runtime import mutation for a good reason: the guest is
  sandboxed by absence, not by convention.
- Grants must be attenuated at the boundary. Handing the guest an
  unrestricted resource and asking it to respect a "path prefix"
  metadata field is not capability security.
- The runtime carries the trust root. The guest cannot decide what
  materialising a grant does — it can only receive whatever the host
  chooses to hand it.

The broker therefore owns three things: the mapping from grants to typed
host resources, the enforcement of the constraints on those resources,
and the audit trail that ties every issued capability back to a cookie.

## Instantiation models

Version `0.1` defines two models. Runtimes SHOULD support both; a runtime
that supports only one SHALL declare that fact in its conformance
statement.

### Static instantiation

The runtime evaluates the FortuneCookie first, then constructs the target
component's imports from the effective grants, then instantiates the
target.

```
┌──────────────────────────┐
│ Evaluate FortuneCookie   │  → effective grants (FC-0009)
└────────────┬─────────────┘
             │
             ▼
┌──────────────────────────┐
│ Broker materialises      │  → typed resource handles per interface
└────────────┬─────────────┘
             │
             ▼
┌──────────────────────────┐
│ Build target's import    │  → import set contains only granted
│ set                      │    interfaces, backed by attenuated
└────────────┬─────────────┘    resources
             │
             ▼
┌──────────────────────────┐
│ Instantiate target       │
└──────────────────────────┘
```

Static instantiation is the default and the strongest model. The guest
never sees an unauthorized interface, because it was never linked in.
"Unauthorized" and "absent" collapse into the same fact.

### Dynamic acquisition

A running component may request additional capabilities from the broker
at execution time:

```
component calls broker.request(...)
        │
        ▼
runtime evaluates cookie and grant
        │
        ▼
broker materialises resource
        │
        ▼
handle returned to the caller
```

Dynamic acquisition is useful for:

- long-running components where all resources cannot be known up front;
- user-mediated consent flows where a resource is granted after a
  user action;
- late-bound resources (a database connection to a tenant chosen at
  runtime);
- expiring grants that need periodic refresh;
- delegated capabilities issued by another running component.

Runtimes SHALL treat dynamic acquisition failures as `deny` rather than
as `abstain`. A component that receives `deny` from a broker request
SHALL NOT interpret that as an execution error.

## Broker interface

The broker exposes a small root interface plus a collection of **typed
broker interfaces**, one per capability that can be materialised. The
Component Model's typing makes a fully generic capability resource
awkward — resources cannot dynamically type themselves — so version
`0.1` mandates typed brokers.

### Root interface

```wit
package fortunecookie:broker@0.1.0;

interface broker {
    use fortunecookie:core/types.{explanation, component-id};
    use fortunecookie:authorization/grants.{
        interface-id,
        constraint,
        effective-grant,
    };
    use fortunecookie:authorization/authorizer.{requested-grant};

    /// The `session` resource represents a single verification's grant
    /// context. It is issued to the target component when the broker
    /// wires imports; guests hold a borrow.
    resource session {
        /// Cookie id of the FortuneCookie that produced this session.
        cookie-id: func() -> component-id;

        /// Every effective grant available in this session.
        grants: func() -> list<effective-grant>;

        /// Look up the effective grant for a specific interface,
        /// if any.
        grant-for: func(iface: interface-id) -> option<effective-grant>;
    }

    variant request-error {
        not-authorized(explanation),
        not-available,      // the runtime cannot provide this interface at all
        invalid-request,    // the requested grant is malformed
        expired,            // the cookie or grant expired mid-request
        rate-limited,
    }

    /// Dynamic acquisition. The runtime evaluates the request against
    /// the cookie active in the session, produces (or refuses) an
    /// effective grant, and materialises the capability via the
    /// interface's typed broker (§Typed brokers).
    request: func(
        session: borrow<session>,
        req: requested-grant,
    ) -> result<effective-grant, request-error>;
}
```

`request` is the dynamic-acquisition entry point. The static path bypasses
this interface — imports are constructed by the runtime and the guest
receives them at instantiation.

See also: FC-0015, which specifies the runtime-side registry that
answers "which broker owns this `interface-id`?" for both the static
and dynamic paths.

### Typed brokers (illustrative)

Each interface that can be materialised has a typed broker. This RFC
specifies broker shapes for the FC-0009 §Standard capability vocabulary
entries; FC-0011 catalogues additional interfaces.

```wit
package fortunecookie:broker@0.1.0;

/// Filesystem access, materialised into a WASI descriptor.
interface filesystem-broker {
    use fortunecookie:broker/broker.{session};
    use fortunecookie:authorization/grants.{effective-grant};
    // Note: the returned type is the WASI filesystem descriptor
    // resource. Its exact identity depends on the WASI version
    // active in the runtime; FC-0011 pins the vocabulary version.

    variant filesystem-error {
        not-authorized,
        path-not-found,
        read-only,
        io-error(string),
    }

    grant-directory: func(
        session: borrow<session>,
        grant: borrow<effective-grant>,
    ) -> result<wasi:filesystem/types.descriptor, filesystem-error>;
}

/// HTTP outbound access, attenuated by authority allowlist, method
/// allowlist, path prefix, and body-size caps.
interface http-broker {
    use fortunecookie:broker/broker.{session};
    use fortunecookie:authorization/grants.{effective-grant};

    resource restricted-outgoing-handler {
        /// Perform an outbound request. The runtime enforces the
        /// grant's constraints on this call — hostnames, methods,
        /// path prefix, body size — before hitting the network.
        handle: func(
            request: wasi:http/types.outgoing-request,
        ) -> result<wasi:http/types.future-incoming-response, http-error>;
    }

    variant http-error {
        not-authorized,
        authority-blocked(string),
        method-blocked(string),
        path-blocked(string),
        body-too-large,
        transport-error(string),
    }

    grant-outgoing-http: func(
        session: borrow<session>,
        grant: borrow<effective-grant>,
    ) -> result<restricted-outgoing-handler, http-error>;
}

/// PKCS#11 session, useful for executable trust-policy components that
/// verify signatures under hardware roots (FC-0006 §Stage 2).
interface pkcs11-broker {
    use fortunecookie:broker/broker.{session};
    use fortunecookie:authorization/grants.{effective-grant};

    resource restricted-pkcs11-session {
        find-key:  func(id: list<u8>) -> result<key-handle, pkcs11-error>;
        verify:    func(
            key: borrow<key-handle>,
            mechanism: string,
            digest: list<u8>,
            signature: list<u8>,
        ) -> result<bool, pkcs11-error>;
    }

    resource key-handle;

    variant pkcs11-error {
        not-authorized,
        slot-unavailable,
        key-not-found,
        mechanism-not-supported,
        device-error(string),
    }

    grant-session: func(
        session: borrow<session>,
        grant: borrow<effective-grant>,
    ) -> result<restricted-pkcs11-session, pkcs11-error>;
}
```

Additional typed brokers (identity, TPM, KMS, cloud metadata, database)
land in FC-0011.

### The typed broker pattern

Every typed broker follows the same shape:

1. It takes a `borrow<session>` to identify the verification.
2. It takes a `borrow<effective-grant>` — the grant that authorises the
   materialisation.
3. It returns either a typed resource attenuated to the grant, or an
   interface-specific error.

The returned resource is the actual capability. The broker owns
enforcement — every method on the resource re-checks the grant
constraints before performing the underlying operation.

## Static import construction

For static instantiation, the runtime:

1. Evaluates the FortuneCookie per FC-0005.
2. Collects the effective grants from the aggregated `authorizer` output.
3. For each grant, invokes the corresponding typed broker to
   materialise the resource.
4. Constructs the target component's import set:
   - Each interface listed by an effective grant maps to the resource
     the broker returned.
   - Each interface not listed by any effective grant is *absent* from
     the import set. Instantiation fails cleanly if the target imports
     an interface not authorised.
5. Instantiates the target with the constructed import set.

The failure mode is important: a target component that requires an
unauthorised interface fails at instantiation, not at first use. This
matches the Component Model's own semantics.

### Baseline imports

Some interfaces are so foundational that every FortuneCookie-instantiated
component receives them without an explicit grant. Version `0.1` fixes
this baseline:

| Interface                                | Baseline? |
| ---------------------------------------- | --------- |
| `wasi:clocks/wall-clock@0.2.3`           | Yes       |
| `wasi:clocks/monotonic-clock@0.2.3`      | Yes       |
| `wasi:random/random@0.2.3`               | Yes       |
| `fortunecookie:core/types@0.1.0`         | Yes       |
| `fortunecookie:core/context@0.1.0`       | Yes       |
| `fortunecookie:evidence/signatures@0.1.0`| Optional (per runtime) |

Everything else is opt-in and requires a corresponding effective grant.
Runtimes SHOULD document the baseline in their conformance statement.

## Dynamic acquisition

Dynamic acquisition uses `broker.request`. When called:

1. The runtime re-evaluates the cookie's authorization graph if the
   graph declares authorizers whose grants depend on runtime state.
2. Attenuates the requested grant against the cookie's effective grant
   set. A request that widens what the cookie authorised returns
   `request-error::not-authorized`.
3. Invokes the interface's typed broker to materialise the capability.
4. Emits an audit event (§Audit).
5. Returns the effective grant description; the caller then uses the
   typed broker directly to obtain the resource handle.

Dynamic acquisition does not create new authority. It surfaces
already-authorised authority at a later time.

## Enforcement responsibilities

The broker enforces constraints at the level where they are meaningful:

- **Path prefixes** — the broker anchors the WASI filesystem descriptor
  at the requested root and rejects operations that resolve outside
  the root, including via symlinks and relative paths. The guest cannot
  "cheat" by re-reading the path constraint.
- **Authority allowlists** — the broker resolves the request URL before
  dispatch and rejects if the resolved authority is not in the
  allowlist. It also rejects Host-header shenanigans that would let
  the guest smuggle a request to a disallowed authority.
- **Method allowlists** — the broker inspects the request method and
  rejects disallowed methods.
- **Body-size caps** — the broker caps request and response body
  streams before they reach the guest's memory.
- **Time bounds** — the broker refuses any operation whose grant has
  passed `expires-at`.

For every constraint defined in FC-0009's vocabulary, FC-0011 SHALL
specify how the broker enforces it. Enforcement SHALL be host-side; a
constraint that only exists as metadata on the guest side is not a
constraint.

## Capability lifetime

A capability's lifetime is bounded by:

- the lifetime of the WebAssembly component instance that holds it,
- the grant's `expires-at` (FC-0009),
- explicit revocation (§Revocation),
- the runtime's operational lifetime.

Runtimes SHALL invalidate capability resources when any of these bounds
is reached. An invalidated resource:

- SHALL return the interface's "not authorized" or "expired" error on
  every subsequent method call,
- SHOULD be droppable by the guest without error,
- SHALL NOT be silently replaced by a fresh resource.

The Component Model's resource system already delivers most of this.
The broker's responsibility is to check freshness on every method call,
not to rely on the guest to notice a stale handle.

## Revocation

FC-0009 defines when a grant is revoked. FC-0010 defines what the broker
does about it:

1. **On grant expiration.** The broker refuses to materialise the grant
   and invalidates any live capability derived from it. Invalidation
   SHOULD occur within the runtime's configured revocation-check
   interval (recommended default: 1 second).
2. **On cookie revocation.** The runtime signals the broker with the
   revoked cookie id. The broker invalidates every capability whose
   `grant-provenance.cookie-id` matches.
3. **On signer revocation.** The runtime signals the broker with the
   revoked signer. The broker invalidates every capability whose
   `grant-provenance.signers` no longer contains a trusted signer.
4. **On host policy change.** The broker reevaluates active grants
   against the new policy. Newly disallowed grants are revoked.

Revocation is emitted as an audit event (§Audit). Guests that hold
revoked capabilities discover the fact on their next call, receiving
the interface's "not authorized" error.

## Audit

The broker emits an audit event for every non-trivial action:

- **materialised** — a grant was converted into a capability.
- **denied** — a request was refused.
- **rejected** — an operation against a live capability was refused
  because it violated a constraint.
- **revoked** — a live capability was invalidated.
- **expired** — an active grant reached `expires-at`.

Each event carries:

```wit
package fortunecookie:broker@0.1.0;

interface audit {
    use fortunecookie:core/types.{posix-time, component-id};
    use fortunecookie:authorization/grants.{effective-grant, interface-id};

    variant event-kind {
        materialised,
        denied,
        rejected,
        revoked,
        expired,
    }

    record event {
        kind:       event-kind,
        at:         posix-time,
        cookie-id:  component-id,
        instance:   string,               // component instance identifier
        interface:  interface-id,
        grant:      option<effective-grant>,
        details:    string,               // human-readable, structured optional
    }

    /// The runtime pushes events. The guest cannot read the sink.
    emit: func(evt: event);
}
```

The audit interface is imported by the runtime, not the guest. Guests
that need to reason about their own capability usage read
`grants.list()` (FC-0009); they do not have access to `emit`.

### Sink implementations

The runtime provides a sink for the audit interface. What "sink" means
is a runtime configuration choice; FC-0010 recognises three tiers:

- **Ephemeral** — stdout, stderr, or a rotating log file. Adequate
  for development and low-stakes deployments. `emit` is
  fire-and-forget; a lost event is not detectable after the fact.

- **Durable** — an append-only log file with a persistence guarantee
  (fsync, retained rotation). Sufficient when the deployment cares
  about surviving a crash but not about proving to a third party
  that the log has not been altered after the fact.

- **Tamper-evident** — a hash-chained, Merkle-sealed, externally-
  signed log. Required for regulated deployments (finance,
  healthcare, government) where the audit trail is itself a
  compliance artifact and where an operator or an insider must not
  be able to selectively delete, reorder, or backdate events.

The reference runtime (FC-0012) implements the ephemeral and durable
tiers via `fc-audit`'s `StdoutSink` and `FileSink`. The tamper-
evident tier is implemented by the `fc-audit-secure-log` adapter
crate, which plugs a `secure-log` backend into `fc_audit::AuditSink`:
every event's canonical CBOR bytes become the payload of a
hash-chained secure-log entry, and secure-log's segment closure and
externally-signed checkpoints provide the compliance-grade
non-repudiation properties.

Runtimes that support tamper-evident audit SHALL:

- Record every event kind defined above with no runtime-configured
  suppression.
- Segregate audit streams per audience (see FC-0003
  `metadata.fc.audience`), so that a single tenant's evidence can
  be extracted without leaking others'.
- Support periodic segment closure and externally-signed checkpoints
  at a runtime-configured interval. Checkpoints SHOULD carry a
  signature from a signer separate from the FortuneCookie signing
  identity so that an attacker who compromises the FC signing key
  cannot also silently rewrite the audit trail.
- Surface a distinct "audit sink dropped an event" counter (per
  `AuditSink::dropped`) so silent audit loss is observable.

## Interaction with delegation

A delegated cookie (FC-0007) inherits its parent's effective grants
subject to attenuation. Concretely:

- The delegate's `authorizer.authorize()` output is intersected with the
  parent's effective grant set.
- A delegate cannot introduce a grant not present in its parent.
- A grant present in both is materialised with the *narrower* of the
  two attenuations.
- Provenance for a delegated capability names the delegate cookie in
  `grant-provenance.cookie-id` and the ancestry hash in
  `delegation-chain`.

The broker enforces this intersection; a delegate that appears to widen
its parent's grants is a `manifest-error`.

## Conformance

A conforming FortuneCookie runtime SHALL:

- implement static instantiation for at least the baseline interfaces
  above,
- implement the typed brokers for every interface it advertises in its
  §Baseline table,
- enforce every constraint defined in the FC-0009 vocabulary for the
  interfaces it advertises,
- invalidate capabilities on expiration and revocation,
- emit audit events for the five event kinds,
- expose `grants.list()` to guest components that receive at least one
  effective grant.

A runtime MAY implement dynamic acquisition. If it does, it SHALL
document the maximum end-to-end latency between `broker.request` and a
returned effective grant so callers can budget for it.

A runtime SHALL NOT expose the underlying host resource to a guest
holding a broker-materialised handle. If the runtime possesses a broader
underlying capability (e.g., unrestricted filesystem root), it SHALL
provide only the attenuated wrapper.

## Security considerations

- **The broker is inside the TCB.** A buggy or dishonest broker
  invalidates every constraint FC-0009 defines. Runtimes SHOULD keep
  the broker small and well-audited.
- **Constraint enforcement is host code.** A constraint expressed only
  in the grant's `constraints` list, without host-side enforcement in
  the corresponding typed broker, is not a constraint.
- **Dynamic acquisition is a lateral-movement risk.** A component that
  can request a new capability at runtime, if compromised, can request
  everything its cookie authorises. Runtimes SHOULD support a policy
  that restricts dynamic acquisition to specific interfaces, or
  disables it entirely.
- **Provenance visibility is deliberate.** Guests can see the cookie
  id and signers of the capability they hold. That is intended — it
  enables in-guest audit — but applications with confidentiality
  requirements around cookie identity SHOULD consider it.
- **Audit-sink integrity.** The runtime, not the guest, controls the
  audit sink. A malicious guest can trigger noisy events but cannot
  suppress or forge them.

## Open questions

- **Composed brokers.** How should a runtime compose multiple broker
  implementations (e.g., different filesystem backends)? Deferred to a
  follow-on RFC once real deployments surface concrete needs.
- **Broker-side rate limiting.** Rate limits are per-broker today
  (`http-error::rate-limited`); should they be first-class grant
  constraints instead?
- **Capability transfer.** Component Model resource types don't
  naturally allow one guest to hand a resource to another. Cross-guest
  capability delegation is deferred.
- **Fair scheduling.** When many components hold `http` capabilities,
  should the broker enforce fair sharing between them, or is that
  entirely a below-broker concern?

## References

- FC-0004 — Standard WIT Interfaces.
- FC-0005 — Execution Model.
- FC-0006 — Signature and Evidence Model.
- FC-0009 — Capability Grant Model.
- FC-0011 — Standard Capability Vocabulary.
- FC-0015 — Broker Registry.
- WebAssembly Component Model — <https://component-model.bytecodealliance.org/>.
- WASI Preview 2 — <https://github.com/WebAssembly/WASI>.
