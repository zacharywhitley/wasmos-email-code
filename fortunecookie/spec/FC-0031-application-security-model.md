# FC-0031 — Application Security Model

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** FC-0004, FC-0007, FC-0009, FC-0011, FC-0029, FC-0030
- **Enables:** An explicit application-authored security-model layer that names principals, resources, capabilities, relationships, and issuance rules, compiles them into a content-addressed artifact, and lets FortuneCookies carry authority whose semantics are anchored to a specific model identity. Interposition at the WasmOS WIT boundary can then enforce capability possession without modifying protected components.

## Change Log

- **0.1** (2026-09-15) — Initial. Separates the three concerns that FortuneCookie's design keeps entangled today (identity resolution, authority representation, application security vocabulary), makes WIT the canonical capability vocabulary rather than a parallel authorization type system, and defines a compilation pipeline that emits an immutable model identity FortuneCookies can reference.

## Metadata

- **Target:** FortuneCookie / TegmentumIAM / WasmOS
- **Primary implementation language:** Rust
- **Component interface:** WIT / WebAssembly Component Model
- **Async baseline:** WASI 0.3
- **Audience:** FortuneCookie, TegmentumIAM, and WasmOS implementers

---

## Identity, Capability, and Policy Specification for TegmentumIAM and FortuneCookie

**Status:** Initial implementation design
**Audience:** FortuneCookie, TegmentumIAM, and WasmOS implementers
**Scope:** Security-model definition, compilation, identity integration, capability issuance, and runtime enforcement

---

# 1. Purpose

TegmentumIAM and FortuneCookie provide two major pieces of an authorization architecture:

- **TegmentumIAM** establishes and resolves identity.
- **FortuneCookie** represents, delegates, attenuates, and verifies authority.

Together they can answer:

1. **Who is this?**
2. **What may this identity do?**

What neither system currently provides is a standardized way for an application or platform to define the vocabulary against which those questions are answered.

An application needs to specify concepts such as:

- what kinds of principals exist,
- what resources exist,
- what operations can be performed,
- which relationships between principals and resources are meaningful,
- which identity attributes are relevant,
- what authority may be issued,
- under what conditions authority may be issued,
- what authority may be delegated,
- what attenuation is permitted,
- and which runtime facts may participate in authorization.

This document defines that missing layer.

The central design principle is:

> **Applications define a security model. TegmentumIAM resolves identities within that model. FortuneCookie carries and enforces authority within that model.**

The security model is primarily an **authoring and compilation artifact**, not a new runtime policy engine.

The design deliberately avoids creating another general-purpose authorization language comparable to XACML, Rego, Cedar, or Zanzibar's relation language.

Where possible, existing WebAssembly standards provide the vocabulary and execution mechanisms:

- **WIT** defines capability surfaces and their types.
- **WebAssembly components** implement executable authorization predicates.
- **WASI/WIT interfaces** expose standardized runtime context.
- **TegmentumIAM** resolves principals, attributes, credentials, and relationships.
- **FortuneCookie** represents portable authority and attenuation.

---

# 2. Architectural Principle

The architecture separates four concerns that must not collapse into one another:

```text
                   Security Model
                         |
            +------------+------------+
            |                         |
            v                         v
     Identity Schema           Capability Schema
            |                         |
            v                         v
     TegmentumIAM               FortuneCookie
            |                         |
            +------------+------------+
                         |
                         v
                Authorization Context
                         |
                         v
                 Runtime Decision
```

The layers answer different questions.

## 2.1 Security Model

Defines:

> What security concepts exist in this application?

Examples:

- `user`
- `service`
- `repository`
- `organization`
- `repository.read`
- `repository.write`
- `member-of`
- `owner`

It is the authoritative application-level security vocabulary.

## 2.2 TegmentumIAM

Answers:

> Which principal is participating, and what identity facts can be established about it?

Examples:

```text
principal = user:alice
organization = organization:tegmentum
member-of(alice, tegmentum) = true
```

TegmentumIAM does not decide the complete authorization policy merely because it possesses identity information.

## 2.3 FortuneCookie

Answers:

> What authority has been granted to this principal or bearer, and what restrictions apply to that authority?

Examples:

```text
repository.read(repo:wasmos)
repository.write(repo:wasmos)

expires-before(2026-10-01T00:00:00Z)
branch-prefix("feature/")
```

FortuneCookie is responsible for portable authority, cryptographic integrity, delegation, attenuation, and verification.

Its existing design uses signed WebAssembly components as executable authorization conditions rather than defining a dedicated caveat language.

## 2.4 Runtime

Answers:

> Given this principal, requested operation, presented authority, and current context, should this operation proceed?

This is where the other layers converge.

---

# 3. Non-Goals

The security-model layer MUST NOT become a second authorization runtime.

Specifically, version 1 MUST NOT attempt to provide:

- a general-purpose policy programming language,
- a replacement for WebAssembly authorization components,
- another identity provider,
- another token format,
- a centralized policy decision service,
- an unrestricted rules engine,
- an application-specific alternative to WIT,
- or an application-specific alternative to WASI.

Complex executable policy belongs in WebAssembly components.

The specification layer should remain declarative wherever practical.

---

# 4. WIT as the Capability Vocabulary

A critical observation is that an application's WIT interfaces already describe much of its authority surface.

Consider:

```wit
interface repository {
    read: func(repository: repository-id) -> result<data, error>;
    write: func(repository: repository-id, data: data) -> result<_, error>;
    merge: func(repository: repository-id, pull-request: pull-request-id)
        -> result<_, error>;
}
```

These operations describe things a component can do.

Therefore:

> **A capability should normally refer to a WIT operation rather than duplicate that operation in an authorization-specific namespace.**

Conceptually:

```text
capability = <WIT interface, WIT operation, resource constraints>
```

For example:

```text
tegmentum:git/repository.read
tegmentum:git/repository.write
tegmentum:git/repository.merge
```

This produces a direct relationship:

```text
WIT API
   |
   +-- read()  <---- FortuneCookie authority
   |
   +-- write() <---- FortuneCookie authority
   |
   +-- merge() <---- FortuneCookie authority
```

The API contract and authority contract cannot silently drift apart.

---

# 5. Security Model Package

A security model is distributed as a versioned package.

A package conceptually contains:

```text
security-model/
    model.toml
    identity/
        principals.toml
        attributes.toml
        relationships.toml
    wit/
        *.wit
    policy/
        *.wasm
```

The exact physical representation is an implementation detail. The logical model is normative.

The compiler MUST be capable of constructing the complete model from these inputs.

---

# 6. Model Identity

Every security model MUST have a stable identifier and version.

Example:

```toml
[model]
namespace = "ai.tegmentum.git"
version = "1.0.0"
```

The compiler MUST calculate a canonical cryptographic digest of the compiled model.

Conceptually:

```text
model-id =
    hash(canonical-compiled-security-model)
```

FortuneCookies SHOULD reference this identifier.

This prevents ambiguity concerning the semantics of a capability.

A capability is therefore not merely:

```text
repository.write
```

but effectively:

```text
<security-model-id, repository.write>
```

---

# 7. Principal Types

The security model MAY define principal categories.

Example:

```toml
[[principal]]
name = "user"

[[principal]]
name = "service"

[[principal]]
name = "agent"

[[principal]]
name = "organization"
```

A principal identifier is logically:

```text
<principal-type>:<principal-id>
```

Examples:

```text
user:alice
service:ci
agent:code-reviewer
organization:tegmentum
```

The identifier does not imply an authentication mechanism.

For example, `user:alice` might be established using:

- a passkey,
- OpenID Connect,
- an X.509 certificate,
- SSH credentials,
- hardware-backed credentials,
- or another mechanism.

Authentication belongs to TegmentumIAM.

---

# 8. Attributes

Principal types MAY define typed attributes.

Example:

```toml
[[attribute]]
principal = "user"
name = "department"
type = "string"

[[attribute]]
principal = "user"
name = "employment-status"
type = "string"

[[attribute]]
principal = "service"
name = "environment"
type = "string"
```

Attributes MUST be typed.

The initial implementation SHOULD support a deliberately small primitive type system:

```text
bool
string
u64
s64
datetime
bytes
principal
resource
```

Complex application structures SHOULD be defined in WIT rather than expanding this type system indefinitely.

---

# 9. Relationships

The model MAY define relationships between principals and/or resources.

Examples:

```toml
[[relationship]]
name = "member-of"
from = "user"
to = "organization"

[[relationship]]
name = "owns"
from = "user"
to = "repository"

[[relationship]]
name = "acts-for"
from = "agent"
to = "user"
```

Relationships describe meaningful predicates.

They do not inherently grant authority.

For example:

```text
member-of(alice, tegmentum)
```

does NOT automatically imply:

```text
alice may read tegmentum resources
```

A separate issuance rule must establish that implication.

This separation is essential.

---

# 10. Resources

Resources SHOULD primarily be derived from WIT types used as capability-bearing arguments.

For example:

```wit
type repository-id = string;
```

A security-model annotation can declare:

```toml
[[resource]]
name = "repository"
wit-type = "tegmentum:git/types.repository-id"
```

Resource instances then have canonical identities:

```text
repository:wasmos
repository:fortunecookie
repository:bonfire
```

The canonical representation MUST be deterministic.

---

# 11. Capability Definition

The compiler derives capability definitions from WIT operations.

Given:

```wit
interface repository {
    read: func(repository: repository-id) -> result<data, error>;
    write: func(repository: repository-id, data: data) -> result<_, error>;
}
```

the compiler can derive:

```text
tegmentum:git/repository.read
tegmentum:git/repository.write
```

The security model can annotate these operations.

Example conceptual syntax:

```toml
[[capability]]
operation = "tegmentum:git/repository.read"
resource-parameter = "repository"

[[capability]]
operation = "tegmentum:git/repository.write"
resource-parameter = "repository"
```

This identifies which operation parameter determines the protected resource.

---

# 12. Capability Instance

A capability definition is a type.

A capability instance identifies actual authority.

Example:

```text
tegmentum:git/repository.write(
    repository = repository:wasmos
)
```

A FortuneCookie can therefore express authority over:

```text
interface
operation
resource
constraints
```

Conceptually:

```text
Capability {
    model: <model-id>,
    interface: "tegmentum:git/repository",
    operation: "write",
    resource: "repository:wasmos",
    constraints: [...]
}
```

The actual binary representation SHOULD use canonical compact identifiers rather than strings.

---

# 13. Capability Sets

The authoring model MAY define named capability sets for convenience.

Example:

```toml
[capability-set.developer]
include = [
    "repository.read",
    "repository.write",
    "pull-request.create"
]

[capability-set.maintainer]
include = [
    "developer",
    "pull-request.approve",
    "pull-request.merge"
]
```

Capability sets are purely an authoring construct.

The compiler MUST expand them.

FortuneCookie does not need to understand the term `maintainer`.

The resulting token contains the actual authority.

This prevents runtime dependency on mutable role definitions.

---

# 14. Roles

Roles MAY exist as authoring conveniences, but MUST NOT become the fundamental runtime authorization primitive.

A role is effectively:

```text
role -> capability set
```

For example:

```text
developer ->
    repository.read
    repository.write
    pull-request.create
```

The compiler or issuer resolves this into concrete capabilities.

This means changing the definition of `developer` does not retroactively change previously issued FortuneCookies unless explicitly designed to do so.

That property is desirable for portable capability semantics.

---

# 15. Issuance Rules

The security model needs a limited mechanism for expressing when capabilities may be issued.

Example:

```text
if owns(subject, repository)
then issue repository.administer(repository)
```

Or:

```text
if member-of(subject, organization)
and repository.organization == organization
then issue repository.read(repository)
```

This is the point at which the design must resist becoming a general-purpose policy language.

The first implementation SHOULD support only a constrained rule algebra.

For example:

```text
all
any
not
attribute comparison
relationship predicate
constant
```

Anything requiring arbitrary computation MUST be delegated to a WebAssembly predicate.

---

# 16. Executable Predicates

Complex conditions are implemented as WebAssembly components.

For example:

```toml
[[issuance-rule]]
capability = "repository.write"
predicate = "sha256:..."
```

The referenced component implements a standardized WIT interface such as:

```wit
interface issuance-predicate {
    evaluate: func(
        subject: principal,
        resource: resource,
        context: context
    ) -> result<bool, error>;
}
```

The component is signed and content-addressed.

This preserves the original FortuneCookie principle:

> Arbitrary authorization semantics are executable WebAssembly rather than additions to an ever-growing policy DSL.

---

# 17. Identity Resolution

Issuance predicates and declarative issuance rules access identity through TegmentumIAM interfaces.

Conceptually:

```wit
interface identity {
    resolve-principal: func() -> result<principal, error>;

    attribute: func(
        principal: principal,
        attribute: attribute-id
    ) -> result<option<value>, error>;

    relationship: func(
        subject: principal,
        relationship: relationship-id,
        object: entity
    ) -> result<bool, error>;
}
```

This is illustrative rather than the final WIT definition.

The important invariant is:

> Authorization code consumes identity through an explicit capability-bearing interface.

Policy components do not receive unrestricted access to the TegmentumIAM database.

---

# 18. Runtime Context

Authorization frequently depends on facts that are neither identity nor static resource metadata.

Examples:

- current time,
- request origin,
- transport security,
- HTTP method,
- request path,
- workload identity,
- machine identity,
- execution environment.

Where an appropriate WASI interface exists, authorization components SHOULD consume that interface rather than introducing an authorization-specific duplicate.

For example, time should normally come from a clock interface rather than:

```text
authorization.current-time()
```

This follows the existing FortuneCookie design principle that standardized WASI interfaces should provide leaf runtime inputs where possible.

---

# 19. Attenuation

A fundamental FortuneCookie invariant is:

> Delegation may reduce authority but MUST NOT increase it.

Suppose the original authority is:

```text
repository.write(repository:wasmos)
```

A delegate may produce:

```text
repository.write(repository:wasmos)
AND
branch starts-with "feature/"
```

and subsequently:

```text
repository.write(repository:wasmos)
AND
branch starts-with "feature/"
AND
expires-before 2026-09-20
```

It MUST NOT transform that authority into:

```text
repository.administer(repository:wasmos)
```

or:

```text
repository.write(repository:any)
```

The security model compiler MUST provide sufficient type and resource information for the FortuneCookie implementation to verify structural attenuation where possible.

Executable constraints remain conjunctive restrictions.

---

# 20. Delegation Policy

Some authority may be non-delegable.

Capability annotations SHOULD support:

```toml
delegation = "none"
```

or:

```toml
delegation = "attenuating"
```

The initial implementation SHOULD avoid complicated delegation hierarchies.

Recommended V1 semantics are:

```text
none
attenuating
```

`attenuating` means the capability can be delegated only with equal or narrower authority.

---

# 21. Binding Authority to Identity

FortuneCookies may be bearer capabilities or identity-bound capabilities.

Bearer:

```text
holder = *
```

Identity-bound:

```text
holder = user:alice
```

Delegated agent authority could be:

```text
holder = agent:claude-code-instance-123
```

with provenance showing:

```text
user:alice
    |
    +-- delegated -->
             agent:claude-code-instance-123
```

TegmentumIAM establishes the holder identity.

FortuneCookie verifies that the presented authority is bound appropriately.

This creates a clean distinction:

```text
TegmentumIAM:
    "This caller is X."

FortuneCookie:
    "X possesses authority Y."

Security model:
    "Y means operation Z over resource R."
```

---

# 22. Compilation Pipeline

The security model SHOULD be compiled ahead of time.

```text
WIT packages
      +
identity definitions
      +
resource annotations
      +
capability annotations
      +
issuance rules
      +
policy components
      |
      v
Security Model Compiler
      |
      +----------------------+
      |                      |
      v                      v
Canonical Model        Generated Artifacts
      |                      |
      |             +--------+---------+
      |             |        |         |
      v             v        v         v
 model hash      WIT     IAM config   SDK
```

The compiler performs:

1. WIT resolution.
2. Interface validation.
3. Principal-type validation.
4. Resource validation.
5. Relationship validation.
6. Capability extraction.
7. Capability-set expansion.
8. Issuance-rule validation.
9. Predicate interface validation.
10. Delegation validation.
11. Canonicalization.
12. Model hashing.
13. Artifact generation.

---

# 23. Canonical Intermediate Representation

The compiler SHOULD lower authoring inputs into a canonical IR.

Example conceptual structure:

```text
SecurityModel {
    namespace
    version

    principals[]
    attributes[]
    relationships[]

    resources[]

    capabilities[]

    issuance_rules[]

    predicates[]
}
```

All names MUST resolve to stable IDs during compilation.

For example:

```text
repository.write
```

might become:

```text
capability-id = 0x7A392...
```

The ID SHOULD be derived deterministically from canonical semantic identity rather than compiler insertion order.

---

# 24. Generated WIT

The compiler MAY generate WIT interfaces needed by the authorization runtime.

For example:

```wit
record principal {
    model: model-id,
    principal-type: principal-type-id,
    identifier: list<u8>,
}

record capability {
    model: model-id,
    operation: capability-id,
    resource: option<resource>,
}
```

The exact representation should be developed alongside the FortuneCookie token format rather than frozen prematurely.

---

# 25. Generated Application Bindings

The compiler SHOULD generate strongly typed application bindings.

Instead of:

```rust
authorize("repository.write", "wasmos")
```

the desired developer experience is closer to:

```rust
auth.repository()
    .write(repository_id)
    .authorize()?;
```

or interception at the WIT boundary such that application code does not explicitly call authorization at all.

That second model is preferable where practical.

---

# 26. WIT Boundary Enforcement

Because authority corresponds directly to WIT operations, WasmOS can enforce authorization at component boundaries.

Conceptually:

```text
Caller
   |
   | repository.write(repo)
   v
WasmOS boundary
   |
   +--> resolve caller identity
   |
   +--> locate FortuneCookie
   |
   +--> verify capability
   |
   +--> evaluate constraints
   |
   +--> ALLOW -----------------> target component
   |
   +--> DENY
```

This is considerably stronger architecturally than relying on every application to remember:

```text
if authorized(...) {
    perform_operation();
}
```

The long-term goal SHOULD therefore be:

> **Capability enforcement at WIT boundaries.**

---

# 27. Interposition

This model aligns naturally with WasmOS interface interposition.

An authorization interposer can implement the same interface as the target component:

```text
caller
   |
   v
repository interface
   |
   v
authorization interposer
   |
   v
real repository component
```

The proxy:

1. identifies the requested WIT operation,
2. identifies the resource arguments,
3. obtains caller identity,
4. obtains presented FortuneCookie authority,
5. verifies authority,
6. invokes the underlying component if authorized.

This means existing components need not contain FortuneCookie-specific authorization code.

---

# 28. Issuance

Authorization enforcement and capability issuance are separate operations.

Issuance flow:

```text
Caller
   |
   v
Authenticate
   |
   v
TegmentumIAM
   |
   v
Principal
   |
   v
Requested Capability
   |
   v
Security Model
   |
   +--> identity predicates
   +--> relationship predicates
   +--> executable predicates
   |
   v
Issuance Decision
   |
   v
FortuneCookie
```

The issuer signs the resulting FortuneCookie.

---

# 29. Requesting Authority

Clients SHOULD request concrete authority.

Example:

```text
request:
    repository.write(repository:wasmos)
```

rather than:

```text
request:
    developer
```

Human-facing tooling MAY expose roles or capability sets, but the protocol should operate on concrete authority.

This makes requests explicit and auditable.

---

# 30. Least-Authority Issuance

Issuers SHOULD issue the narrowest authority sufficient to satisfy a request.

For example, if an agent needs to create one pull request, it should receive:

```text
repository.write(repo)
    restricted-to branch X

pull-request.create(repo)
```

rather than:

```text
repository.administer(repo)
```

The security-model compiler SHOULD expose enough metadata for issuance tooling to determine whether requested authority is broader than necessary.

Automated least-authority derivation can be added later.

---

# 31. Human Approval

Some issuance rules require a human decision.

The rule model therefore needs an explicit deferred outcome:

```text
allow
deny
pending
```

For example:

```text
agent requests repository.merge(repo)
             |
             v
       issuance rule
             |
             v
      human approval
             |
        +----+----+
        |         |
      allow      deny
```

`pending` integrates with FortuneCookie's asynchronous human-response/approval infrastructure (FC-0029, FC-0030).

The security model identifies that approval is required; the asynchronous subsystem handles:

- contacting the approver,
- correlation,
- persistence,
- response delivery,
- timeout,
- cancellation,
- and eventual continuation.

The policy layer MUST NOT assume that authorization decisions are always synchronous.

---

# 32. Decision Model

Authorization APIs SHOULD therefore use a result richer than boolean.

Conceptually:

```text
Decision =
    Allow
    Deny(reason)
    Pending(request-id)
    Indeterminate(error)
```

These states MUST remain distinct.

In particular:

```text
Indeterminate != Deny
Pending != Deny
```

Infrastructure may choose fail-closed behavior, but the underlying reason must remain observable.

---

# 33. Audit Model

Every decision SHOULD produce structured audit information.

Minimum fields:

```text
timestamp
security-model-id
principal
requested-capability
resource
fortune-cookie-id
decision
issuer
delegation-chain
evaluated-constraints
```

Sensitive predicate internals SHOULD NOT automatically be logged.

Audit events should identify predicate components by content identity.

Example:

```text
predicate sha256:ABC... -> satisfied
```

rather than leaking internal inputs.

---

# 34. Provenance

FortuneCookie should preserve authority provenance.

Example:

```text
organization:tegmentum
        |
        | issued
        v
user:alice
        |
        | delegated
        v
agent:claude-code
        |
        | attenuated
        v
repository.write(
    repo=wasmos,
    branch=feature/foo
)
```

This chain should be inspectable.

Human-facing tooling should be able to answer:

```text
Why does this agent have this capability?
```

with a concrete derivation.

---

# 35. Security Model Evolution

Security models are immutable once identified by digest.

Changing:

- principal definitions,
- resource definitions,
- capability semantics,
- issuance semantics,
- predicate identities,

produces a new model identity.

Old FortuneCookies continue referencing their original model.

Runtime policy determines whether old models remain accepted.

For example:

```text
accepted-models:
    ai.tegmentum.git@1.2.*
```

or explicit hashes.

This prevents silent semantic reinterpretation of previously issued authority.

---

# 36. Revocation

Security-model versioning does not solve revocation.

Revocation is a separate FortuneCookie concern (see FC-0013, FC-0024).

Potential mechanisms include:

- short-lived capabilities,
- revocation lists,
- issuer epochs,
- key rotation,
- online status checks,
- resource epochs.

The security-model layer SHOULD permit declaration of revocation requirements but SHOULD NOT implement revocation itself.

---

# 37. Failure Semantics

Authorization MUST fail closed when required information cannot be established.

Examples:

```text
unknown capability -> deny
unknown model -> deny
invalid signature -> deny
missing required identity -> deny
unavailable required predicate -> indeterminate/fail closed
malformed resource -> deny
predicate trap -> indeterminate/fail closed
```

The externally enforced result may be denial while preserving the internal distinction between explicit denial and infrastructure failure.

---

# 38. Determinism

Authorization predicates SHOULD be deterministic unless explicitly declared otherwise.

The security model SHOULD describe required host capabilities.

Example:

```text
predicate:
    requires:
        - wasi:clocks/monotonic-clock
        - tegmentum:iam/identity
```

The verifier can therefore determine the execution requirements before invoking the predicate.

A predicate MUST NOT acquire ambient authority simply because it is WebAssembly.

Its imports define its authority.

---

# 39. Predicate Capability Discipline

Authorization predicates are themselves capability-bearing programs.

This is important.

A predicate that determines:

```text
may Alice read patient record X?
```

must not automatically receive:

```text
all patient records
network access
filesystem access
environment variables
```

The runtime MUST instantiate predicates with the minimum imports required by their declared contract.

This applies FortuneCookie's own capability philosophy recursively to its authorization machinery.

---

# 40. Trust

The security model does not remove verifier trust.

As established in the FortuneCookie design, a malicious verifier can choose not to enforce a token at all.

Therefore:

> FortuneCookie provides portable distributed authorization, not cryptographic enforcement against a verifier that deliberately ignores authorization.

WasmOS boundary enforcement significantly improves the practical trust boundary because enforcement can be moved out of application code and into controlled infrastructure.

It does not alter the fundamental trust model.

---

# 41. CLI

The first implementation SHOULD provide a CLI.

Tentative command surface:

```text
fc-model check
fc-model build
fc-model inspect
fc-model hash

fc-model capabilities
fc-model principals
fc-model relationships

fc-model explain <capability>
```

Example:

```text
$ fc-model capabilities

repository.read
repository.write
repository.merge
pull-request.create
pull-request.approve
```

And:

```text
$ fc-model explain repository.merge

Operation:
    tegmentum:git/repository.merge

Resource:
    repository

Delegation:
    attenuating

Issuance:
    maintainer
    OR owner(repository)
    OR approval(repository-owner)
```

---

# 42. Static Validation

The compiler MUST reject at least:

- references to nonexistent WIT operations,
- nonexistent resource types,
- nonexistent principal types,
- invalid relationship endpoints,
- recursive capability-set expansion,
- invalid predicate component interfaces,
- unsupported predicate imports,
- duplicate canonical identifiers,
- invalid delegation declarations,
- malformed issuance rules,
- ambiguous resource bindings,
- and noncanonical model definitions.

Warnings SHOULD identify authority definitions that appear dangerously broad.

---

# 43. Implementation Components

The implementation should initially be separated into the following modules.

## 43.1 `security-model-core`

Contains:

- canonical IR,
- IDs,
- principal definitions,
- relationship definitions,
- capability definitions,
- issuance-rule AST,
- serialization,
- canonicalization.

No Wasmtime or other runtime dependency should be required.

## 43.2 `security-model-wit`

Contains:

- WIT parsing,
- operation extraction,
- resource binding,
- WIT validation,
- generated WIT.

It SHOULD depend on generic WebAssembly/WIT tooling rather than a particular runtime wherever possible.

## 43.3 `security-model-compiler`

Contains:

- source loading,
- semantic analysis,
- capability-set expansion,
- predicate validation,
- canonical model construction,
- artifact generation.

## 43.4 `security-model-iam`

TegmentumIAM integration:

- principal resolution,
- attribute queries,
- relationship queries,
- identity-bound issuance.

## 43.5 `security-model-fc`

FortuneCookie integration:

- capability encoding,
- model references,
- issuance,
- constraint attachment,
- delegation validation,
- verification.

## 43.6 `security-model-interposer`

WasmOS integration:

- WIT operation interception,
- caller identification,
- resource extraction,
- FortuneCookie lookup,
- verification,
- decision enforcement.

## 43.7 `fc-model`

CLI and developer tooling.

---

# 44. Dependency Direction

Dependencies MUST flow downward:

```text
             fc-model
                |
        security-model-compiler
                |
       +--------+---------+
       |                  |
security-model-wit   security-model-core
                          ^
                          |
              +-----------+-----------+
              |                       |
      security-model-iam      security-model-fc
                                      ^
                                      |
                         security-model-interposer
```

`security-model-core` MUST NOT depend on:

- TegmentumIAM,
- FortuneCookie,
- WasmOS,
- or a WebAssembly runtime.

This preserves the security model as a portable specification.

---

# 45. Initial End-to-End Demonstrator

The first demonstrator SHOULD use a deliberately small Git-like interface.

WIT:

```wit
interface repository {
    read: func(repository: repository-id) -> result<contents, error>;

    write: func(
        repository: repository-id,
        path: string,
        data: list<u8>
    ) -> result<_, error>;

    merge: func(
        repository: repository-id,
        pull-request: pull-request-id
    ) -> result<_, error>;
}
```

Principals:

```text
user
agent
```

Relationships:

```text
owns(user, repository)
acts-for(agent, user)
```

Capabilities:

```text
repository.read
repository.write
repository.merge
```

Test scenario:

```text
Alice owns repository:wasmos.

Alice authenticates through TegmentumIAM.

Alice requests:
    repository.write(wasmos)

FortuneCookie is issued.

Alice delegates to agent A with:

    repository.write(wasmos)
    AND branch == feature/foo
    AND expires < T

Agent A attempts write(feature/foo).

ALLOW.

Agent A attempts write(main).

DENY.

Agent A attempts merge().

DENY.

Agent A requests merge authority.

PENDING HUMAN APPROVAL.

Alice approves.

A separate merge FortuneCookie is issued.

Agent A calls merge().

ALLOW.
```

This single scenario exercises nearly the entire architecture.

---

# 46. Required V1 Invariants

Implementation should not be considered complete until these invariants are mechanically tested.

**I1 — Stable semantics**

Every capability references an immutable security-model identity.

**I2 — WIT correspondence**

Every runtime capability maps to an actual WIT operation.

**I3 — Explicit resources**

Resource-scoped capabilities identify their protected resource unambiguously.

**I4 — Identity separation**

Authentication alone never implies authority.

**I5 — Authority separation**

Possession of a FortuneCookie does not change the caller's TegmentumIAM identity.

**I6 — No authority amplification**

Delegation cannot create authority absent from the parent capability.

**I7 — Constraint monotonicity**

Delegation can add restrictions but cannot remove parent restrictions.

**I8 — Explicit predicate authority**

Policy WebAssembly receives only declared imports.

**I9 — Fail closed**

Unknown or unverifiable authority cannot produce `Allow`.

**I10 — Boundary enforcement**

The reference WasmOS integration can enforce authorization without modifying the protected component.

**I11 — Provenance**

An issued/delegated capability can explain its authority chain.

**I12 — Asynchrony**

An issuance decision may become `Pending` without being represented as denial or failure.

---

# 47. Implementation Sequence

Implementation should proceed vertically rather than attempting to build the complete language first.

### Phase 1 — Canonical Model

Implement:

- model identity,
- principals,
- resources,
- capabilities,
- canonical IR,
- deterministic IDs,
- canonical serialization,
- model hashing.

Deliverable:

```text
security-model source -> canonical model
```

### Phase 2 — WIT Extraction

Implement:

- WIT parsing,
- operation discovery,
- resource annotations,
- capability generation.

Deliverable:

```text
WIT -> capability vocabulary
```

### Phase 3 — FortuneCookie Integration

Implement:

- model ID in FortuneCookie,
- capability IDs,
- resource instances,
- identity binding,
- basic verification.

Deliverable:

```text
FortuneCookie grants WIT operation authority
```

### Phase 4 — TegmentumIAM Integration

Implement:

- principal resolution,
- attributes,
- relationships,
- issuance context.

Deliverable:

```text
identity -> capability issuance
```

### Phase 5 — Issuance Rules

Implement only:

```text
all
any
not
attribute comparison
relationship
predicate
approval
```

Do not expand the language without a demonstrated requirement.

### Phase 6 — Wasm Predicates

Implement:

- predicate WIT,
- component validation,
- import declaration,
- sandboxed execution,
- content identity,
- signature verification.

### Phase 7 — Delegation and Attenuation

Implement:

- parent authority checking,
- resource narrowing,
- constraint conjunction,
- delegation provenance.

### Phase 8 — WasmOS Interposition

Implement automatic enforcement at WIT boundaries.

This is the point at which the architecture becomes operationally compelling:

```text
calling an interface requires possessing authority for that interface.
```

### Phase 9 — Async Approval

Integrate the pending-request/human-response infrastructure (FC-0029, FC-0030):

```text
request -> pending -> approval -> issuance
```

### Phase 10 — Tooling

Add:

- inspection,
- explanation,
- visualization,
- generated SDKs,
- audit inspection,
- authority-chain inspection.

---

# 48. Questions Deliberately Deferred

The following should remain open until the initial vertical implementation provides evidence.

### Exact authoring syntax

TOML is used illustratively in this document.

The semantic model should be implemented before committing to syntax.

### Binary token encoding

FortuneCookie's canonical binary representation should be addressed independently.

### Full role semantics

Roles should initially remain compile-time capability sets.

### Resource hierarchies

Do not initially assume:

```text
organization/*
repository/*
directory/*
file/*
```

requires a generalized hierarchy language.

Add resource containment only when demonstrated.

### Zanzibar-style relation traversal

Relationships are useful, but recursive graph authorization should not be introduced merely because the model contains relationships.

### General policy DSL

Explicitly deferred.

### Automatic least-authority inference

Useful eventually, unnecessary for V1.

---

# 49. Architectural Consequence

This architecture produces a useful unification.

WIT currently means:

> This component exposes these operations.

With FortuneCookie integration it additionally means:

> These are the operations over which authority can exist.

TegmentumIAM establishes:

> This is the principal requesting the operation.

FortuneCookie establishes:

> This principal or bearer possesses authority for this operation.

WasmOS establishes:

> The operation cannot cross this component boundary unless that authority is valid.

The resulting model is:

```text
               WIT
                |
        defines operations
                |
                v
           Capability
                |
      +---------+---------+
      |                   |
      v                   v
TegmentumIAM         FortuneCookie
      |                   |
   identity             authority
      |                   |
      +---------+---------+
                |
                v
          WasmOS boundary
                |
          allow / deny /
             pending
```

That is substantially different from attaching another policy engine to applications.

The interface definition itself becomes the basis of the authority model.

---

# 50. Design Rule

The implementation should use the following rule whenever ambiguity arises:

> **Identity facts belong to TegmentumIAM. Authority belongs to FortuneCookie. Operations and types belong to WIT. Arbitrary authorization computation belongs in WebAssembly. The security model exists only to describe how those pieces relate.**

If functionality can naturally live in one of those existing layers, it should not be duplicated in the security-model language.

This is the primary constraint preventing the specification layer from growing into another monolithic IAM/policy framework.

---

# 51. Definition of Success

The first implementation is successful when an application developer can:

1. define an ordinary WIT interface,
2. identify its protected resource parameters,
3. define the application's principal and relationship vocabulary,
4. define simple issuance rules,
5. compile that into an immutable security model,
6. authenticate a caller through TegmentumIAM,
7. issue a FortuneCookie granting a subset of the WIT operations,
8. delegate and attenuate that authority,
9. call the protected WIT interface through WasmOS,
10. have WasmOS automatically enforce the FortuneCookie at the interface boundary,
11. defer selected issuance decisions to a human,
12. and inspect exactly **who authorized whom to do what, to which resource, under which constraints, and why**.

At that point the missing specification layer is no longer merely configuration around FortuneCookie and TegmentumIAM.

It provides a coherent security architecture in which:

> **WIT defines what can be done, TegmentumIAM establishes who is acting, FortuneCookie proves what authority they possess, WebAssembly evaluates complex conditions, and WasmOS enforces the result.**

---

# 52. Aggressive Narrowness

One implementation choice to preserve very aggressively is the narrowness of the specification language. The moment the implementation starts adding loops, arbitrary functions, sophisticated graph traversal, or dozens of policy operators, that is a warning that logic belongs in a Wasm predicate instead.

That boundary is what keeps this from turning into another authorization framework with its own programming language.
