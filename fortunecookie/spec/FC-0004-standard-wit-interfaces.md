# FC-0004 — Standard WIT Interfaces

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** FC-0001, FC-0003
- **Enables:** FC-0005, FC-0009, FC-0010

## Abstract

This document defines the standard WIT interfaces every FortuneCookie
component may export and every conformant runtime must provide. These
interfaces are the contract between issuers, components, and verifiers.

The package identifier is `fortunecookie:core@0.1.0`. It is versioned
independently from the artifact format (FC-0002) and the manifest schema
(FC-0003) so that interface evolution does not force envelope changes.

## Package

Every WIT file in this RFC belongs to the package:

```wit
package fortunecookie:core@0.1.0;
```

Host-provided capability interfaces are **not** a FortuneCookie-specific
package. As of FC-0009, capabilities are drawn from the existing WIT
ecosystem — `wasi:clocks`, `wasi:random`, `wasi:http`, `wasi:filesystem`,
and so on — plus a small set of FortuneCookie-specific interfaces
(`fortunecookie:evidence`, `fortunecookie:authorization`,
`fortunecookie:broker`) that pertain specifically to the authorization
model.

The `verifier` world below imports those packages directly. There is no
fictional `fortunecookie:capabilities` package.

## Types

All shared types live in the `types` interface.

```wit
interface types {
    /// UTF-8 label attached to a component instance.
    type name = string;

    /// A key in the attribute bag. Namespaced by reverse-DNS convention.
    /// Example: "com.example.department".
    type attribute-key = string;

    /// An attribute value. FortuneCookie deliberately does not embrace an
    /// open type universe; the concrete cases are stable and small.
    variant attribute-value {
        boolean(bool),
        integer(s64),
        string(string),
        bytes(list<u8>),
        list-string(list<string>),
    }

    record attribute {
        key:   attribute-key,
        value: attribute-value,
    }

    /// The output of `produce`.
    record attributes {
        entries: list<attribute>,
    }

    /// The output of `verify`.
    variant decision {
        allow,
        deny(deny-reason),
        abstain,
        challenge(challenge-request),
    }

    /// Machine-parseable failure information.
    record deny-reason {
        /// Short code, namespaced by reverse-DNS. Example:
        /// "com.example.mfa.too-old".
        code:    string,
        /// Free-form message aimed at operators.
        message: string,
    }

    /// A component may request additional evidence rather than denying
    /// outright. The requested evidence is opaque to the runtime and is
    /// consumed by the application. Runtimes MAY treat unresolved
    /// challenges as denials.
    record challenge-request {
        /// Namespaced code identifying the kind of evidence needed.
        code:    string,
        /// Free-form message.
        message: string,
        /// Opaque hints for the client (redirect URL, WebAuthn challenge,
        /// step-up token, etc.).
        params:  list<attribute>,
    }

    /// A human-readable explanation. Emitted by `explain`; MUST NOT
    /// influence the authorization decision.
    record explanation {
        summary: string,
        details: list<explanation-detail>,
    }

    record explanation-detail {
        /// Which component contributed this detail. May be empty.
        component: string,
        severity:  severity,
        message:   string,
    }

    enum severity {
        info,
        warning,
        error,
    }

    /// A digest identifying a component (SHA-256, 32 bytes).
    type component-id = list<u8>;

    /// Wall-clock time expressed as unix seconds. Sourced from the
    /// `clock` capability; components MUST NOT read a host clock
    /// directly.
    type posix-time = s64;
}
```

### Design notes

- **Attribute value variant.** The five cases (`boolean`, `integer`,
  `string`, `bytes`, `list-string`) cover every attribute observed in
  concrete deployments while keeping ABI stable. Rich types are
  discouraged; a component that wants structured data should namespace it
  and encode it as `bytes` (CBOR) with an out-of-band schema. This keeps
  the interface stable across languages that lack union types.
- **`decision` has four cases.** `allow`, `deny`, and `abstain` are the
  core; `challenge` is added in `0.1.0` to accommodate step-up MFA flows
  without forcing components to fake a `deny`. A runtime that does not
  implement `challenge` handling SHALL treat it as `deny` (FC-0005).
- **`explanation` is deliberately structural.** Verifiers can pass
  `explanation-detail` items into log pipelines without further parsing.

## Context resource

Every interface receives a `context` handle. It is a WIT `resource` owned
by the runtime; components hold borrows and cannot construct one.

```wit
interface context {
    use types.{name, attribute-key, attribute-value, attributes, posix-time, component-id};

    /// Runtime-provided execution context. The component receives a
    /// borrow; it MUST NOT retain the handle beyond the call.
    resource ctx {
        /// The component's own declared name (from the manifest).
        self-name: func() -> name;

        /// The cookie's identity (SHA-256 of the manifest).
        cookie-id: func() -> component-id;

        /// The runtime's wall-clock at the start of verification, as
        /// exposed by the `clock` capability. Fixed for the lifetime of
        /// one verification to keep constraint components deterministic.
        now: func() -> posix-time;

        /// Read an attribute produced by an earlier component. Returns
        /// `none` if the key is not present. Attributes are immutable
        /// within a single verification.
        get: func(key: attribute-key) -> option<attribute-value>;

        /// Read all attributes at once. Convenient for `explain`.
        all: func() -> attributes;

        /// The `config` map for this component, as declared in the
        /// manifest. Keys are strings; values follow the same variant as
        /// attribute-value.
        config: func(key: string) -> option<attribute-value>;

        /// Structured logging. Free-form; the runtime MAY discard, MAY
        /// route to an audit pipeline. MUST NOT influence the decision.
        log: func(severity: types.severity, message: string);
    }
}
```

`ctx` is a scarce host-owned handle. Runtimes SHALL create exactly one
`ctx` per component invocation. Retaining or serialising a `ctx` handle
across invocations SHALL fail component instantiation.

## Component interfaces

Each interface below is exported by a component; the runtime imports them
through the `verifier` world (defined next).

### `verify`

```wit
interface verify {
    use types.{decision};
    use context.{ctx};

    verify: func(c: borrow<ctx>) -> decision;
}
```

Constraint components export `verify`. A component that returns `deny`
short-circuits the graph (FC-0005). Components MAY read attributes via
`ctx.get`.

### `produce`

```wit
interface produce {
    use types.{attributes};
    use context.{ctx};

    produce: func(c: borrow<ctx>) -> attributes;
}
```

Attribute producers export `produce`. Returned attributes are merged into
the runtime's attribute bag (see FC-0005 §Attribute-bag semantics). A
producer that fails to obtain data SHOULD return an empty `attributes` and
optionally log; it MUST NOT `deny` implicitly.

### `explain`

```wit
interface explain {
    use types.{explanation};
    use context.{ctx};

    explain: func(c: borrow<ctx>) -> explanation;
}
```

Explanation components are invoked only after the decision is known. They
receive full access to the attribute bag via `ctx.all`. Their output does
not affect authorization.

### `delegate`

```wit
interface delegate {
    use types.{explanation};
    use context.{ctx};

    delegate: func(c: borrow<ctx>) -> delegation-result;

    variant delegation-result {
        ok(delegation-descriptor),
        err(explanation),
    }

    /// A delegate component describes how to attenuate the current
    /// authorization. The runtime — not the component — issues the
    /// resulting cookie.
    record delegation-descriptor {
        /// Additional components to include in the child cookie, by id.
        /// Bytes are expected to already be available in a component
        /// registry known to the runtime.
        additional-components: list<types.component-id>,

        /// Additional constraint config for the child cookie.
        config-overrides: list<config-override>,

        /// Optional stricter `expires` for the child cookie.
        expires-at: option<types.posix-time>,
    }

    record config-override {
        component: string,             // component name in the parent
        key:       string,
        value:     types.attribute-value,
    }
}
```

`delegate` is exported by components that participate in delegation. The
semantics — what the runtime does with a `delegation-descriptor` — are
specified in FC-0007.

## World

The runtime imports the FortuneCookie-specific interfaces plus a
minimum baseline of WASI. Additional capabilities are supplied per
component instance by the broker (FC-0010) based on effective grants
(FC-0009).

The baseline `verifier` world:

```wit
package fortunecookie:core@0.1.0;

world verifier {
    // FortuneCookie context and shared types.
    import types;
    import context;

    // Signature evidence for executable trust policy (FC-0006 § Stage 2).
    // Runtimes MAY omit this import in deployments that forbid Stage-2
    // trust evaluation.
    import fortunecookie:evidence/signatures@0.1.0;

    // Read-only view of the effective grants materialised for this
    // component instance (FC-0009).
    import fortunecookie:authorization/grants@0.1.0;

    // Baseline WASI capabilities. Every conformant runtime provides
    // these without a per-cookie grant (FC-0010 § Baseline imports).
    import wasi:clocks/wall-clock@0.2.6;
    import wasi:clocks/monotonic-clock@0.2.6;
    import wasi:random/random@0.2.6;

    // Component may export any subset of these role interfaces.
    export verify;
    export produce;
    export explain;
    export delegate;
}
```

### Per-component capability imports

Beyond the `verifier` baseline, a component's manifest declares which
additional capability interfaces it imports (FC-0003
§`component-decl.imports`). The broker materialises each into an
attenuated resource (FC-0010) and adds it to the target's import set at
instantiation time. Interfaces not authorised for the component are
absent from the import set — the guest cannot even name them.

### Exports

A component MUST export at least one of `verify`, `produce`, `explain`,
or `delegate`. A component MAY export multiple interfaces; the manifest
declares which role the runtime should invoke via
`component-decl.role`. Future extension may permit multi-role components;
version `0.1.0` treats each declaration as invoking a single role.

## Versioning

`fortunecookie:core` follows semantic versioning:

- Adding a new interface, or a new function to an interface, is a **minor**
  bump.
- Adding a new variant case to a `decision`, `attribute-value`,
  or similar type is a **minor** bump if the ABI extension rules of the
  WIT tooling can express it as an option; otherwise **major**.
- Removing or renaming anything is **major**.

Runtimes SHALL support at least one major version and MAY support several
concurrently. Manifests SHALL declare the exact interface version they
target — see FC-0003 (`components[].imports` may carry version pins in
future revisions).

## Determinism

Interfaces themselves impose no determinism requirement. Determinism is a
property of the invoking capability set (FC-0009) and of the runtime
scheduler (FC-0005). A component that only imports `clock` and reads no
other capability produces a deterministic decision for a fixed context.

## Security considerations

- **`ctx` must not leak host state.** Runtimes SHALL NOT expose host
  environment variables, filesystem paths, or process state through `ctx`
  or its accessors.
- **`log` is not audit.** The `ctx.log` output is diagnostic. Audit
  requirements SHOULD be met by the runtime observing the component's
  return value, not by trusting log content.
- **Return-value trust.** The runtime trusts the component's decision but
  it does not trust the component's memory. Runtimes SHOULD reset
  instance memory between verifications when reusing a compiled module.

## Open questions

- Should `attribute-value` gain a `record` case? Doing so complicates the
  cross-language story; keeping structured data in `bytes` with a
  side-band schema may be preferable.
- Should `verify` receive a strongly-typed subject/resource pair rather
  than routing everything through the attribute bag? The current shape
  keeps the interface tiny at the cost of one indirection.
- Should `explain` be a resource-yielding streaming interface for very
  large explanations? Deferred.

## References

- WIT — <https://component-model.bytecodealliance.org/design/wit.html>
- Wasmtime component model — <https://docs.wasmtime.dev/api/wasmtime/component/index.html>
- FC-0009 — Standard Capability Interfaces.
