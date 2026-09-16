# FC-0032 — Verified Capability and Human Authorization System

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** FC-0004, FC-0007, FC-0009, FC-0010, FC-0011, FC-0029, FC-0030, FC-0031
- **Enables:** A unified WasmOS authority-control subsystem that combines capability-based authorization, declarative policy, delegation, envelope verification, human approval, audit provenance, policy explanation, and Z3-based formal verification. Turns the existing FortuneCookie building blocks (grants, delegation, human approval, application security model) into a single verifiable-authority system whose fundamental promise is *"reachable_authority ⊆ authority_envelope"* — provable, not asserted.

## Change Log

- **0.1** (2026-09-15) — Initial. Introduces authority envelopes as first-class formal invariants, authority generations (immutable candidate → verify → commit), capability composition / derived-authority analysis, machine authority manifests, and Z3-backed formal verification of containment / delegation / approval / deny / expiration / tenant / credential-non-reachability properties. Names the trusted computing base and the ten-phase implementation sequence.

## Metadata

- **Target:** WasmOS
- **Primary language:** Rust
- **Interface model:** WebAssembly Component Model / WIT
- **Formal verification:** Z3 WebAssembly component
- **Identity provider:** TegmentumIAM

## Relationship to sibling specs

FC-0032 is the *architectural umbrella* over the existing FortuneCookie specs:

- **FC-0007** (delegation semantics) supplies the delegation-chain shape §25 formalises as a verification property.
- **FC-0009** (capability grant model) supplies the grant shape §7 lifts into a canonical `Grant` record.
- **FC-0010** (runtime capability broker) supplies the credential-brokering pattern §40 mandates.
- **FC-0011** (standard capability vocabulary) supplies the capability descriptors §6 makes security-metadata-bearing.
- **FC-0029 / FC-0030** (deferred authorization + human response) supply the pending-request + response infrastructure §18–§24 lift into asynchronous capability requests + human approval.
- **FC-0031** (application security model) supplies the canonical model, principals, capabilities, and issuance-rule AST §5–§8 refer to when discussing declarative policy.

FC-0032 does **not** replace any of those specs. It composes them and adds the missing pieces — **authority envelopes**, **authority generations**, **capability composition / derived authority**, and **Z3-backed formal verification** — that turn "policy enforcement" into "verifiable authority."

---

## Identity, Capability, and Policy Specification for TegmentumIAM and FortuneCookie

**Status:** Implementation Design
**Target:** WasmOS
**Primary language:** Rust
**Interface model:** WebAssembly Component Model / WIT
**Formal verification:** Z3 WebAssembly component
**Identity provider:** TegmentumIAM

---

# 1. Purpose

FortuneCookie is the WasmOS authority-control subsystem.

Its responsibility is not merely to answer:

> Is principal X allowed to perform operation Y?

It must answer the broader question:

> What authority does this component, agent, user, or machine possess, how did it obtain that authority, can the requested authority be safely composed with existing authority, and what must happen before additional authority can be exercised?

FortuneCookie therefore combines:

- capability-based authorization;
- declarative policy;
- capability delegation;
- authority-envelope verification;
- human authorization;
- asynchronous approval;
- audit/provenance;
- policy explanation;
- formal verification using Z3;
- runtime enforcement.

TegmentumIAM establishes identities and durable organizational authorization state.

FortuneCookie governs the exercise and delegation of authority inside WasmOS.

The distinction is:

```text
TegmentumIAM
    │
    ├── Who is this?
    ├── What organization/tenant owns it?
    ├── What roles/groups/claims does it possess?
    └── What durable authorization policy applies?
             │
             ▼
      FortuneCookie
             │
    ├── What authority is currently available?
    ├── May this capability be exercised?
    ├── May additional authority be delegated?
    ├── Does the requested authority exceed the authority envelope?
    ├── Does composition create unintended authority?
    ├── Is human authorization required?
    └── What evidence proves the decision?
```

FortuneCookie MUST default to no authority.

Authority MUST be explicitly granted, delegated, or approved.

---

# 2. Design Principles

## 2.1 Authority is data

Authority MUST have a canonical machine-readable representation.

Authorization MUST NOT depend upon arbitrary Rust callbacks or opaque application-specific code where a declarative policy can express the same semantics.

This is necessary for:

- static analysis;
- formal verification;
- auditing;
- semantic diffing;
- human explanation;
- reproducibility.

---

## 2.2 No ambient authority

A component receives only capabilities explicitly supplied through its Wasm component imports or equivalent WasmOS-mediated resources.

Credentials SHOULD NOT be exposed to components merely because the component is authorized to use the service associated with the credential.

For example:

```text
BAD

agent
 ├── GITHUB_TOKEN
 ├── TCP socket
 └── git
```

Prefer:

```text
GOOD

agent
 └── github:repository
          │
          ▼
    FortuneCookie
          │
          ▼
   credential broker
          │
          ▼
       GitHub
```

The agent possesses the semantic GitHub capability.

It does not possess the GitHub credential.

---

## 2.3 Separate identity, authority, policy, and mechanism

These concepts MUST remain distinct.

```text
Identity
   │
   │ "who"
   ▼
Principal

Policy
   │
   │ "under what conditions"
   ▼
Authority

Capability
   │
   │ "through what interface"
   ▼
Operation
```

---

## 2.4 Deny by default

Anything not explicitly authorized is denied.

Absence of policy MUST NOT imply permission.

Policy evaluation failures MUST fail closed unless an explicitly defined emergency policy says otherwise.

---

## 2.5 Human authorization is a capability transition

Human approval MUST NOT be implemented as a boolean escape hatch such as:

```text
approved = true
```

An approval authorizes a precisely defined authority transition:

```text
authority_before
      +
approved_delta
      =
authority_after
```

The approved delta MUST be immutable and auditable.

Changing the requested capability after approval invalidates the approval.

---

## 2.6 Verification and enforcement are separate

Runtime authorization asks:

> Is this operation permitted now?

Formal verification asks:

> Is there any operation represented by this authority state that violates its governing invariants?

Both are required.

```text
             Policy
               │
        ┌──────┴──────┐
        ▼             ▼
    Evaluator       Prover
        │             │
 runtime decision   invariants
        │             │
        └──────┬──────┘
               ▼
           Decision
```

---

# 3. Core Terminology

## Principal

An entity capable of possessing or requesting authority.

Examples:

- human user;
- Wasm component;
- agent;
- service;
- machine;
- organization;
- delegated workload.

Principal identity originates in TegmentumIAM or an explicitly trusted WasmOS identity source.

---

## Capability

A typed handle granting access to some authority-bearing interface.

Example:

```text
github:repository
```

---

## Action

A semantic operation provided by a capability.

Examples:

```text
github.repository.read
github.repository.commit
github.repository.create_pull_request
fhir.patient.read
filesystem.file.write
cognition.model.invoke
```

---

## Resource

The object upon which an action operates.

Examples:

```text
github://Tegmentum/WasmOS
fhir://hospital.example/Patient/*
fs:///workspace/**
model://llama/*
```

---

## Constraint

A restriction applied to authority.

Examples:

```text
branch = "agent/*"
path = "/src/**"
method = GET
max_bytes = 10MB
expires < 2026-09-16T00:00Z
```

---

## Grant

A statement that a principal may exercise an action against a resource subject to constraints.

---

## Authority Set

The complete set of actions reachable by a principal under current grants and delegation.

---

## Authority Envelope

The maximum permissible authority for a principal, component, machine, session, or organizational context.

An authority envelope is an invariant.

The active authority set MUST remain a subset of the envelope.

---

## Authority Delta

The difference between two authority states.

Used for:

- delegation;
- escalation;
- approval;
- policy changes;
- explanation.

---

## Capability Request

A request to acquire authority not presently possessed.

---

## Decision

The immutable result of evaluating a request.

Possible states include:

```text
ALLOW
DENY
REQUIRE_APPROVAL
DEFER
ERROR
```

---

# 4. High-Level Architecture

```text
                        ┌────────────────────┐
                        │   TegmentumIAM     │
                        │ identity / policy  │
                        └─────────┬──────────┘
                                  │
                                  ▼
┌───────────────┐       ┌───────────────────────┐
│ Wasm Component│──────▶│     FortuneCookie     │
│ / Agent       │       │                       │
└───────────────┘       │ Principal Resolver    │
                        │ Policy Store          │
                        │ Policy Evaluator      │
                        │ Authority Graph       │
                        │ Delegation Engine     │
                        │ Approval Engine       │
                        │ Verification Engine   │
                        │ Audit Ledger          │
                        │ Capability Broker     │
                        └──────┬─────────┬──────┘
                               │         │
                       ┌───────┘         └───────┐
                       ▼                         ▼
                ┌────────────┐             ┌──────────┐
                │ Z3 Wasm    │             │ Human UI │
                │ Component  │             │ / API    │
                └────────────┘             └──────────┘
                       │
                       ▼
               verification result
```

---

# 5. Core Data Model

All policy-bearing structures MUST have a deterministic canonical serialization.

Canonical CBOR is recommended for storage/signing/hashing.

Human-facing YAML/JSON MAY be accepted as authoring formats but MUST compile into the canonical internal representation before evaluation.

## 5.1 Principal

```rust
struct Principal {
    id: PrincipalId,
    kind: PrincipalKind,
    issuer: IdentityIssuer,
    tenant: Option<TenantId>,
    claims: BTreeMap<String, Value>,
}
```

Principal kinds:

```rust
enum PrincipalKind {
    Human,
    Agent,
    Component,
    Service,
    Machine,
    Organization,
}
```

---

# 6. Capability Descriptor

Each security-relevant WIT interface SHOULD have a FortuneCookie capability descriptor.

Example:

```text
capability github.repository {
    actions {
        read
        write
        create_branch
        create_pull_request
        merge
    }

    resource github.repository {
        owner: string
        repository: string
    }

    constraints {
        path: glob
        branch: glob
    }
}
```

The descriptor defines the security semantics of the interface.

WIT defines how software invokes an operation.

FortuneCookie metadata defines what authority that operation represents.

These MUST remain linked.

---

# 7. Grant Representation

Conceptually:

```rust
struct Grant {
    id: GrantId,

    subject: PrincipalSelector,

    capability: CapabilityId,
    actions: ActionSet,
    resources: ResourceSelector,

    constraints: Vec<Constraint>,

    delegation: DelegationPolicy,

    validity: ValidityInterval,

    provenance: Provenance,
}
```

Example authoring representation:

```yaml
grant:
  subject:
    component: agent

  capability: github.repository

  actions:
    - read
    - create_branch
    - create_pull_request

  resource:
    owner: Tegmentum
    repository: WasmOS

  constraints:
    branch: "agent/**"

  delegation:
    allowed: false
```

---

# 8. Authority Envelopes

Every security boundary SHOULD support a maximum authority envelope.

Example:

```yaml
authority-envelope:
  component: coding-agent

  allow:
    - capability: filesystem
      actions: [read, write]
      resource: "/workspace/**"

    - capability: github.repository
      actions: [read, create_branch, create_pull_request]
      resource: "Tegmentum/WasmOS"

    - capability: cognition.inference
      actions: [invoke]
      resource: "*"

  deny:
    - capability: network.raw
      actions: ["*"]

    - capability: credentials
      actions: ["*"]
```

No combination of runtime grants may result in authority outside this envelope.

This invariant MUST be formally checkable.

---

# 9. Formal Authority Model

FortuneCookie MUST compile authority into a normalized logical representation.

Conceptually, an operation is:

```text
Operation {
    principal
    capability
    action
    resource
    parameters
    context
}
```

Policy becomes a predicate:

```text
Allowed(operation)
```

The authority envelope becomes:

```text
MaximumAllowed(operation)
```

Containment is violated when:

```text
Allowed(operation)
AND
NOT MaximumAllowed(operation)
```

FortuneCookie asks Z3 whether this expression is satisfiable.

## Result: UNSAT

No counterexample exists in the modeled domain.

The proposed authority is contained by the envelope.

## Result: SAT

A counterexample exists.

FortuneCookie MUST retrieve the model and translate it into a semantic explanation.

Example:

```text
Verification failure

Proposed authority permits:

    capability: github.repository
    action: merge
    resource: Tegmentum/WasmOS
    branch: main

Maximum authority permits:

    read
    create_branch
    create_pull_request

Counterexample:
    github.repository.merge(Tegmentum/WasmOS, main)
```

## Result: UNKNOWN

UNKNOWN MUST NOT be interpreted as success.

The policy determines whether UNKNOWN means:

```text
DENY
```

or:

```text
REQUIRE_APPROVAL
```

The default MUST be DENY.

---

# 10. Verification Engine

Introduce:

```text
fortune-cookie-verifier
```

internally within the FortuneCookie subsystem.

Responsibilities:

1. Normalize policy.
2. Construct authority predicates.
3. Generate solver model.
4. Invoke Z3 component.
5. Interpret SAT/UNSAT/UNKNOWN.
6. Extract counterexamples.
7. Produce verification evidence.
8. Cache verification results.

The Z3 component MUST NOT directly determine runtime authorization.

It proves or disproves properties supplied by FortuneCookie.

---

# 11. Verification Properties

Initial implementation MUST support at least the following properties.

## V1 — Authority containment

```text
active_authority ⊆ authority_envelope
```

---

## V2 — Delegation containment

A principal cannot delegate authority it does not possess.

```text
delegated_authority ⊆ delegator_authority
```

unless an explicit policy authorizes an authority issuer to mint that capability.

---

## V3 — Approval containment

Human approval may authorize exactly the approved delta.

```text
post_approval
=
pre_approval ∪ approved_delta
```

No additional authority may appear.

---

## V4 — Deny invariants

Explicit safety invariants MUST remain unreachable.

Example:

```text
NOT reachable(credentials.raw)
NOT reachable(network.raw)
NOT reachable(github.merge(main))
```

---

## V5 — Expiration

Expired grants cannot contribute to authority.

---

## V6 — Tenant isolation

A principal operating under tenant A cannot acquire tenant B authority without an explicitly authorized cross-tenant grant.

---

## V7 — Credential non-reachability

Where credentials are brokered:

```text
semantic_capability
```

MUST NOT imply:

```text
credential.read
```

---

# 12. Capability Composition

This is one of the primary reasons for formal verification.

Individual capabilities can be safe while their composition is unsafe.

For example:

```text
A = filesystem.read(/secrets/github-token)

B = network.connect(github.com)

A + B
```

may effectively produce GitHub authority even though neither capability was described as GitHub authority.

FortuneCookie therefore needs the concept of **derived authority**.

---

# 13. Capability Implications

Capability descriptors MAY declare implications.

Example:

```text
filesystem.read("/credentials/github")
+
network.https("github.com")
=
derived github.raw_access
```

Or:

```text
process.exec("git-remote-https")
+
credential.use("github")
+
network.https("github.com")
=
derived github.repository_access
```

These relationships become solver constraints.

The system SHOULD distinguish:

```text
explicit authority
derived authority
```

in audit output.

---

# 14. WasmOS Advantage: Component Import Analysis

FortuneCookie SHOULD integrate with the WasmOS component loader.

Before instantiation:

```text
component
    │
    ▼
inspect WIT imports
    │
    ▼
resolve security descriptors
    │
    ▼
construct requested capability set
    │
    ▼
policy evaluation
    │
    ▼
formal verification
    │
    ▼
instantiate
```

This provides a static authority baseline.

For a component:

```text
imports:
    wasi:filesystem
    tegmentum:github/repository
    tegmentum:cognition/inference
```

FortuneCookie can determine that the component requires those capability classes before execution begins.

Dynamic resource narrowing occurs afterward.

Example:

```text
WIT capability:
    github.repository

runtime grant:
    github.repository:
        repository = Tegmentum/WasmOS
        actions = read
```

---

# 15. Machine Authority Manifest

WasmOS SHOULD be capable of generating an authority manifest for every machine.

Example:

```text
wasmos authority inspect machine://abc
```

Conceptual result:

```text
Machine: abc

Principal:
    agent://claude-code/4f8...

Explicit authority:

    filesystem
        read/write /workspace/**

    github.repository
        read Tegmentum/WasmOS
        create_pull_request Tegmentum/WasmOS

    cognition.inference
        invoke *

Derived authority:
    none

Credentials reachable:
    none

Raw network:
    none

Delegation:
    human approval only

Envelope verification:
    VERIFIED

Proof:
    sha256:...
```

This becomes an important WasmOS security artifact.

---

# 16. Runtime Authorization Flow

Every protected operation follows:

```text
component
    │
    ▼
capability invocation
    │
    ▼
FortuneCookie enforcement point
    │
    ▼
identify principal
    │
    ▼
normalize operation
    │
    ▼
evaluate current grants
    │
    ├──── denied ──────▶ DENY
    │
    ▼
check constraints
    │
    ├──── failed ──────▶ DENY
    │
    ▼
ALLOW
    │
    ▼
capability implementation
```

Formal verification SHOULD NOT require invoking Z3 for every filesystem read or similar operation.

Formal verification happens when the authority state changes.

Examples:

- component instantiation;
- grant addition;
- delegation;
- policy update;
- approval;
- capability acquisition;
- machine reconfiguration.

Runtime enforcement then operates against the verified authority state.

---

# 17. Authority State Generations

Every change to authority creates a new generation:

```text
generation 41
     │
     │ proposed grant
     ▼
generation 42 candidate
     │
     ▼
verify
     │
  ┌──┴──┐
UNSAT   SAT
  │      │
commit  reject/escalate
  │
  ▼
generation 42
```

Components MUST NOT observe unverified authority generations.

Each generation receives:

```text
authority_hash
policy_hash
verification_hash
timestamp
```

This provides deterministic provenance.

---

# 18. Capability Requests

Components MUST be able to request authority dynamically.

WIT concept:

```wit
interface authority {
    request: func(request: capability-request)
        -> future<request-result>;

    status: func(id: request-id)
        -> request-status;

    cancel: func(id: request-id)
        -> result<()>;
}
```

A request includes:

```text
capability
action
resource
constraints
reason
duration
```

Example:

```text
github.repository.write
resource = Tegmentum/WasmOS
branch = agent/fix-123
duration = 15 minutes
reason = "Commit requested source change"
```

---

# 19. Request Evaluation

```text
Capability Request
       │
       ▼
Already authorized?
       │
    yes ─────▶ ALLOW
       │
      no
       ▼
May policy grant automatically?
       │
    yes
       ▼
Construct candidate authority
       │
       ▼
Formal verification
       │
   verified ──▶ GRANT
       │
   violation
       ▼
Can approval authorize delta?
       │
      no ─────▶ DENY
       │
      yes
       ▼
REQUIRE_APPROVAL
```

---

# 20. Asynchronous Requests

Requests MUST NOT assume immediate resolution.

States:

```rust
enum RequestState {
    Submitted,
    Evaluating,
    WaitingForApproval,
    Approved,
    Denied,
    Granted,
    Expired,
    Cancelled,
    Failed,
}
```

A component MAY:

- await;
- poll;
- subscribe;
- continue other work.

FortuneCookie MUST support signaling when state changes.

---

# 21. Human Approval

An approval request MUST contain enough semantic information for a human to make a meaningful decision.

Minimum presentation:

```text
Requester:
    Claude Code

Requested authority:
    github.repository.write

Resource:
    Tegmentum/WasmOS

Scope:
    branch agent/fix-123

Duration:
    15 minutes

Current authority:
    github.repository.read

Authority change:
    + github.repository.write(agent/fix-123)

Credentials exposed:
    none

Raw network added:
    no

Formal verification:
    exceeds current envelope

Reason:
    "Commit requested source change"
```

The user MUST NOT receive vague prompts such as:

```text
Allow Claude additional GitHub access?
```

---

# 22. Approval Responses

Supported responses SHOULD include:

```text
approve_once
approve_until
approve_session
approve_scope
deny
deny_and_remember
modify
```

`modify` produces a new request and therefore requires reevaluation.

Example:

Agent requests:

```text
write Tegmentum/*
```

Human modifies:

```text
write Tegmentum/WasmOS
branch agent/*
expires 30 minutes
```

The modified authority MUST be independently verified.

---

# 23. Approval Routing

FortuneCookie MUST separate:

```text
approval request
```

from:

```text
approval transport
```

Possible transports:

- WasmOS UI;
- browser notification;
- mobile notification;
- email;
- messaging;
- CLI;
- enterprise approval service.

Conceptual interface:

```wit
interface approval-transport {
    deliver: func(request: approval-request)
        -> result<delivery-id>;

    revoke: func(delivery-id: delivery-id)
        -> result<()>;
}
```

Responses return through an authenticated FortuneCookie response endpoint.

---

# 24. Human Identity

Approval responses MUST themselves be authorized operations.

An approval MUST contain:

```text
request_id
approver_principal
decision
approved_delta
timestamp
nonce
authentication_context
signature/MAC
```

FortuneCookie MUST verify that the responding principal possesses authority to approve the requested delta.

A human being authenticated does NOT imply that human may approve every request.

---

# 25. Delegation

Delegation is explicit.

A grant specifies whether it can be delegated.

Example:

```yaml
delegation:
  allowed: true
  depth: 1

  actions:
    - read

  resources:
    - "Tegmentum/WasmOS"

  maximum_duration: 1h
```

A delegated grant MUST be no broader than:

```text
delegator authority
∩
delegation policy
∩
recipient authority envelope
```

This property SHOULD be formally verified.

---

# 26. Authority Provenance

Every grant MUST identify where it came from.

Example chain:

```text
TegmentumIAM organization policy
        ↓
Zach
        ↓
WasmOS machine
        ↓
Claude Code
        ↓
GitHub capability
```

A query SHOULD be able to answer:

```text
Why can Claude Code create this pull request?
```

with:

```text
Because:

1. TegmentumIAM identified Zach as tenant administrator.
2. Tenant policy permits delegation of github.create_pull_request.
3. Zach approved request FC-8912.
4. Approval was scoped to Tegmentum/WasmOS.
5. Approval expires at 17:42.
6. FortuneCookie verification generation 422 proved
   the resulting authority remained within machine envelope E17.
```

---

# 27. Explainability

Every decision MUST have a structured explanation.

Do not make explanation depend upon an LLM.

Example:

```rust
struct DecisionExplanation {
    decision: Decision,
    matched_grants: Vec<GrantId>,
    matched_denials: Vec<PolicyId>,
    failed_constraints: Vec<ConstraintFailure>,
    authority_delta: Option<AuthorityDelta>,
    verification: Option<VerificationResult>,
}
```

An LLM MAY turn this structure into natural language.

It MUST NOT determine the underlying explanation.

---

# 28. Verification Evidence

A successful verification produces:

```rust
struct VerificationEvidence {
    policy_hash: Hash,
    authority_hash: Hash,
    envelope_hash: Hash,

    property: VerificationProperty,

    solver: SolverIdentity,
    solver_result: SolverResult,

    model_version: u32,

    timestamp: Timestamp,
}
```

This record SHOULD be canonicalized and hashed.

Future versions MAY sign it.

---

# 29. Solver Boundary

The Z3 component MUST receive a restricted solver model rather than arbitrary solver programs supplied by untrusted agents.

Bad:

```text
agent → arbitrary SMT → Z3
```

Required:

```text
agent request
     ↓
FortuneCookie normalized policy
     ↓
trusted SMT compiler
     ↓
Z3 component
```

The policy-to-SMT compiler is therefore part of the trusted computing base.

---

# 30. Solver Resource Limits

Z3 evaluation MUST be bounded.

Each query MUST have configurable:

```text
timeout
fuel
memory limit
expression-size limit
```

A solver timeout produces:

```text
UNKNOWN
```

never:

```text
VERIFIED
```

Caching SHOULD make normal verification inexpensive.

---

# 31. Verification Cache

Verification results MAY be cached by:

```text
hash(
    model_version,
    policy,
    authority,
    envelope,
    verification_property
)
```

Only exact hash matches may reuse verification.

Any authority-affecting change invalidates the relevant cache entry naturally because its hash changes.

---

# 32. Policy Compiler

Implement a compilation pipeline:

```text
YAML / JSON / API
        │
        ▼
Parser
        │
        ▼
Policy AST
        │
        ▼
Validation
        │
        ▼
Normalized IR
       / \
      /   \
     ▼     ▼
Runtime   Solver
IR        IR
```

The normalized IR MUST be the semantic source of truth.

Runtime and solver behavior MUST derive from the same IR.

This prevents the verifier and runtime evaluator from silently implementing different policy semantics.

---

# 33. Policy IR

Initial IR SHOULD deliberately remain small.

Suggested predicates:

```text
principal
principal-kind
tenant

capability
action
resource

equals
in-set
prefix
glob

time-before
time-after

claim-equals

and
or
not
```

Do not initially add arbitrary scripting.

Every new predicate increases the formal semantic surface.

---

# 34. Policy Restrictions

The policy language SHOULD NOT be Turing complete.

Avoid:

```text
embedded JavaScript
embedded Python
arbitrary Wasm callbacks
arbitrary Rust plugins
```

inside the core authorization language.

If external policy functions are eventually required, they MUST be clearly marked as:

```text
unverified external predicate
```

and policies depending upon them cannot receive the same verification status.

---

# 35. Decision Categories

FortuneCookie SHOULD expose more than allow/deny:

```text
ALLOW
DENY
REQUIRE_APPROVAL
DEFER
ERROR
```

`DEFER` means the decision cannot currently be completed but may become decidable.

Examples:

- approver unavailable;
- external organizational authorization pending;
- required machine state unavailable.

This is distinct from `DENY`.

---

# 36. Audit Ledger

Every security-significant event MUST generate an audit event.

Examples:

```text
principal authenticated
capability requested
policy evaluated
verification executed
authority generation committed
request approved
request denied
grant created
grant revoked
grant expired
capability exercised
delegation performed
policy changed
```

Audit records SHOULD be append-only.

---

# 37. Audit Event

```rust
struct AuditEvent {
    id: EventId,
    timestamp: Timestamp,

    principal: PrincipalId,
    event_type: EventType,

    resource: Option<Resource>,
    action: Option<Action>,

    policy_generation: GenerationId,
    authority_generation: GenerationId,

    decision: Option<Decision>,

    provenance: Provenance,
}
```

High-frequency capability invocations MAY be sampled or aggregated according to explicit audit policy.

Authority transitions MUST NOT be sampled.

---

# 38. Revocation

Revocation MUST immediately create a new authority generation.

```text
generation N
     │
 revoke grant
     ▼
generation N+1
     │
 verify
     ▼
activate
```

Existing capability handles MUST NOT preserve revoked authority.

Therefore capability handles SHOULD reference logical authority checked against current state rather than containing irrevocable authorization state.

---

# 39. TOCTOU

Authorization MUST occur sufficiently close to execution that authority cannot change between authorization and privileged operation.

Preferred pattern:

```text
FortuneCookie broker
     │
authorize
     │
execute protected operation
```

rather than:

```text
authorize
     │
return token
     │
arbitrary delay
     │
execute
```

Where tokens are necessary, they MUST be short-lived, scoped, and generation-bound.

---

# 40. Credential Broker

FortuneCookie SHOULD mediate access to credentials through semantic operations.

Example:

```text
github capability
      │
      ▼
FortuneCookie
      │
      ▼
credential broker
      │
      ▼
GitHub credential
```

The calling component never receives the credential.

This enables the invariant:

```text
github.repository.write
≠
credential.github.read
```

---

# 41. Network Capability

Raw network authority MUST be treated as particularly powerful because it can undermine semantic enforcement layers.

Network authority SHOULD distinguish at least:

```text
raw socket
TCP endpoint
TLS endpoint
HTTP host
HTTP route
semantic service
```

These form progressively narrower authority.

Example:

```text
semantic github capability
```

is preferable to:

```text
HTTPS github.com
```

which is preferable to:

```text
TCP *:443
```

which is preferable to:

```text
raw network
```

Formal composition rules SHOULD account for these relationships.

---

# 42. Static + Dynamic Authority

FortuneCookie combines:

### Static authority

Derived from:

- WIT imports;
- component manifest;
- machine configuration;
- organization policy.

### Dynamic authority

Derived from:

- resource selection;
- temporary grants;
- delegation;
- human approval;
- runtime context.

The effective authority is:

```text
static capability surface
∩
dynamic grants
∩
policy
∩
authority envelope
```

---

# 43. WIT Interfaces

Initial FortuneCookie package SHOULD expose approximately:

```text
tegmentum:fortune-cookie/authority
tegmentum:fortune-cookie/requests
tegmentum:fortune-cookie/delegation
tegmentum:fortune-cookie/introspection
```

Administrative interfaces SHOULD be separate:

```text
tegmentum:fortune-cookie/admin
tegmentum:fortune-cookie/policy
tegmentum:fortune-cookie/audit
```

A normal component MUST NOT receive administrative interfaces.

---

# 44. Authority Interface

Conceptually:

```wit
interface authority {
    check: func(operation: operation) -> decision;

    request: func(request: capability-request)
        -> request-id;

    status: func(request: request-id)
        -> request-status;

    cancel: func(request: request-id)
        -> result<()>;
}
```

---

# 45. Introspection Interface

Components SHOULD be able to inspect their own authority.

```wit
interface introspection {
    current-authority: func() -> authority-summary;

    can: func(operation: operation) -> bool;

    explain: func(operation: operation)
        -> decision-explanation;
}
```

A component MUST NOT be able to inspect another principal's authority without explicit authorization.

---

# 46. Administrative Interface

Administrators require:

```text
list principals
list grants
create grant
revoke grant
inspect authority
inspect authority envelope
verify authority
inspect provenance
list pending approvals
resolve approval
inspect audit
```

These operations themselves pass through FortuneCookie authorization.

FortuneCookie does not bypass FortuneCookie.

---

# 47. CLI

Provide:

```text
wasmos auth ...
```

or an equivalent FortuneCookie namespace.

Required commands:

```text
wasmos auth whoami

wasmos auth can <action> <resource>

wasmos auth explain <action> <resource>

wasmos auth inspect <principal>

wasmos auth request ...

wasmos auth pending

wasmos auth approve <request>

wasmos auth deny <request>

wasmos auth grants

wasmos auth revoke <grant>

wasmos auth verify <principal>

wasmos auth envelope <principal>

wasmos auth provenance <grant>
```

Particularly important:

```text
wasmos auth verify
```

should answer:

```text
Authority generation: 422

Containment: VERIFIED
Delegation: VERIFIED
Tenant isolation: VERIFIED
Credential reachability: VERIFIED

Solver: Z3 ...
Policy: sha256:...
Authority: sha256:...
Envelope: sha256:...
```

---

# 48. TegmentumIAM Integration

TegmentumIAM owns:

- user/service identities;
- authentication;
- organizations;
- tenants;
- roles/groups;
- durable organizational policy;
- trusted identity assertions.

FortuneCookie consumes authenticated principal context from TegmentumIAM.

FortuneCookie owns:

- WasmOS runtime grants;
- capability instances;
- delegation;
- temporary authority;
- human approval workflow;
- authority generations;
- formal authority verification;
- runtime enforcement.

Do not duplicate IAM inside FortuneCookie.

---

# 49. Failure Semantics

Security-related failures fail closed.

Examples:

```text
IAM unavailable:
    cached identity valid? policy dependent
    otherwise DENY

policy corrupt:
    DENY

solver SAT:
    reject candidate authority or request approval if policy permits

solver UNKNOWN:
    DENY by default

solver unavailable:
    authority transition cannot be verified

audit storage unavailable:
    policy configurable, default deny for authority transitions
```

Existing verified authority MAY continue operating when the solver is unavailable because runtime operations do not require repeated solving.

New authority generations MUST NOT become active without required verification.

---

# 50. Bootstrapping

FortuneCookie creates an obvious bootstrap problem:

> Who authorizes the authorization system?

WasmOS MUST define a root authority established during machine provisioning.

Root authority SHOULD be minimal and explicit.

Example:

```text
machine-root
    │
    ├── configure TegmentumIAM trust
    ├── configure FortuneCookie policy
    └── delegate administrator authority
```

Root authority SHOULD NOT normally be available to workloads.

---

# 51. Trusted Computing Base

The initial FortuneCookie TCB consists of:

- WasmOS component linker/runtime;
- FortuneCookie normalized policy semantics;
- policy compiler;
- runtime policy evaluator;
- solver IR compiler;
- Z3 Wasm component;
- authority generation store;
- credential broker;
- trusted TegmentumIAM identity assertions.

Keep this surface deliberately small.

---

# 52. Testing Strategy

Testing MUST include semantic equivalence between runtime evaluation and solver evaluation.

For generated operations:

```text
runtime_policy(operation)
```

must agree with the corresponding solver predicate.

Use property-based testing extensively.

Required test categories:

### Parser tests

Authoring policy → AST.

### Normalization tests

Equivalent policies produce equivalent normalized IR.

### Runtime evaluator tests

Expected allow/deny behavior.

### Solver equivalence tests

Runtime semantics match solver semantics.

### Counterexample tests

Known violations produce expected witnesses.

### Delegation tests

Authority cannot increase unexpectedly.

### Composition tests

Known dangerous capability combinations are detected.

### Revocation tests

Revoked authority becomes unusable immediately.

### Concurrency tests

Authority generation transitions remain atomic.

### Approval tests

Approved delta exactly matches resulting authority.

### Adversarial tests

Attempt:

- scope widening;
- confused deputy;
- stale approval reuse;
- token reuse;
- tenant crossing;
- capability smuggling;
- credential extraction;
- alternate network path;
- solver timeout;
- malformed policies.

---

# 53. Fuzzing

Fuzz:

```text
policy parser
normalizer
policy diff
resource matcher
constraint evaluator
solver compiler
counterexample decoder
approval decoder
```

Particularly fuzz discrepancies between:

```text
runtime evaluator
```

and:

```text
solver representation
```

Any semantic divergence is a security defect.

---

# 54. Implementation Modules

Suggested internal structure:

```text
wasmos/
  fortune-cookie/
    src/
      principal/
      capability/
      policy/
        parser/
        ast/
        normalize/
        evaluator/
      authority/
        graph/
        generation/
        envelope/
        delta/
      verifier/
        ir/
        compiler/
        z3/
        counterexample/
        cache/
      request/
      approval/
      delegation/
      credential/
      audit/
      provenance/
      wit/
```

FortuneCookie remains a WasmOS subsystem rather than becoming an independently deployed security product.

---

# 55. Implementation Sequence

## Phase 1 — Canonical authority model

Implement:

- PrincipalId
- CapabilityId
- Action
- Resource
- Constraint
- Grant
- AuthoritySet
- AuthorityEnvelope
- AuthorityDelta

No solver integration yet.

The representation is the critical foundation.

---

## Phase 2 — Normalized policy IR

Implement:

```text
authoring format
→ AST
→ normalized IR
→ runtime evaluator
```

Establish deterministic serialization and hashing.

---

## Phase 3 — Authority generations

Implement immutable candidate generations and atomic activation.

```text
current
→ candidate
→ verify
→ commit
```

---

## Phase 4 — Z3 integration

Implement:

```text
Normalized IR
      ↓
Solver IR
      ↓
Z3
```

Start only with:

```text
authority containment
delegation containment
explicit deny invariants
```

Do not begin with arbitrary capability composition.

---

## Phase 5 — Counterexamples

Turn SAT models into FortuneCookie domain objects.

The implementation milestone is not merely:

```text
SAT
```

It is:

```text
SAT:

github.repository.merge
repo=Tegmentum/WasmOS
branch=main
```

---

## Phase 6 — Capability requests

Implement:

```text
request
evaluate
grant
deny
defer
```

with asynchronous state management.

---

## Phase 7 — Human approval

Implement:

- approval records;
- approver authorization;
- approved authority deltas;
- expiration;
- response authentication;
- WasmOS UI/CLI transport.

---

## Phase 8 — Delegation

Add delegation chains and formal delegation containment.

---

## Phase 9 — WasmOS component integration

Inspect component imports before instantiation.

Generate initial static capability requirements.

Prevent unapproved capability linking.

---

## Phase 10 — Derived authority

Add capability implication rules.

Start with security-sensitive combinations:

- credentials + network;
- filesystem secrets + network;
- process execution + credentials;
- raw network bypass of semantic capabilities.

Do not attempt to model arbitrary program behavior.

The objective is capability composition analysis, not whole-program verification.

---

# 56. Required First Milestone

The first end-to-end demonstration SHOULD be deliberately simple.

Component declares:

```text
github.repository
```

Machine policy permits:

```text
read Tegmentum/WasmOS
create_pull_request Tegmentum/WasmOS
```

Agent requests:

```text
merge Tegmentum/WasmOS main
```

FortuneCookie:

1. identifies the principal;
2. normalizes the request;
3. determines current authority does not contain `merge`;
4. constructs the candidate authority;
5. asks the Z3 component whether candidate authority remains inside the machine envelope;
6. receives SAT;
7. extracts:

```text
github.repository.merge(
    repository = Tegmentum/WasmOS,
    branch = main
)
```

8. refuses automatic escalation;
9. creates a human approval request if policy allows escalation;
10. shows the precise authority delta;
11. receives the human response;
12. verifies the approver;
13. creates the resulting candidate authority generation;
14. verifies it;
15. atomically commits or rejects it;
16. records the complete provenance chain.

That single scenario exercises nearly the entire architecture.

---

# 57. Security Invariant

The fundamental FortuneCookie invariant is:

```text
No component may exercise authority
that cannot be traced to an explicit,
currently valid, policy-authorized grant.
```

The stronger verified invariant is:

```text
reachable_authority(principal)
    ⊆
authority_envelope(principal)
```

subject to the semantics represented by the FortuneCookie formal model.

FortuneCookie MUST never describe this as proving that arbitrary agent behavior is safe.

It proves properties about the modeled authority system.

---

# 58. Architectural End State

The intended WasmOS security architecture becomes:

```text
                     TegmentumIAM
                          │
                     identity/trust
                          │
                          ▼
                    FortuneCookie
                          │
             ┌────────────┼────────────┐
             │            │            │
          policy      authority      approval
             │            │            │
             └────────────┼────────────┘
                          │
                          ▼
                   Formal Verifier
                          │
                          ▼
                     Z3 Component
                          │
                    SAT / UNSAT
                          │
                          ▼
                 Verified Authority
                          │
                          ▼
               WasmOS Capability Linker
                          │
              ┌───────────┼───────────┐
              ▼           ▼           ▼
           GitHub       FHIR       Filesystem
           WIT cap      WIT cap     WASI cap
              │           │           │
              └───────────┼───────────┘
                          ▼
                       Agent
```

The critical property is that the agent sits **below** the authority system.

It cannot simply choose another binary, protocol, credential, or transport to escape an L7 policy because those lower-level capabilities need not exist in its machine.

This turns WasmOS's Component Model isolation into an authorization primitive rather than merely a software-packaging mechanism.

---

# 59. Product-Level Property

FortuneCookie should ultimately allow WasmOS to answer a question that conventional agent sandboxes have substantial difficulty answering:

> **What can this machine do?**

The answer should be derived from:

```text
component imports
+
capability descriptors
+
TegmentumIAM identity
+
FortuneCookie grants
+
delegation
+
human approvals
+
derived capability relationships
+
authority envelopes
```

and be both:

```text
human inspectable
```

and:

```text
machine verifiable
```

The long-term target is therefore not simply **policy enforcement**.

It is **verifiable authority**.

That should be treated as the defining security abstraction of FortuneCookie.

---

# 60. Z3 WebAssembly Component

The Z3 Wasm component is external to this repository; a working build lives at `~/git/z3-wasm/` (see its `README.md` + `build.sh`). FortuneCookie's `verifier/z3/` module MUST speak to it through a stable WIT surface that lets an operator swap in a different SMT solver adapter without touching FortuneCookie's policy compiler or runtime evaluator. The concrete WIT contract lands with the first Phase-4 slice; this section pins the intent:

- **Solver interface (host → component):** `check_sat(problem: smt-problem) -> sat-result` — where `smt-problem` is the trusted-SMT-compiler output described in §29 and `sat-result` is `{ sat(model), unsat, unknown(reason) }`. The model shape is deliberately restricted to the domain vocabulary FortuneCookie's policy compiler emits.
- **Bounded execution (§30):** every invocation carries a `resource-limits` record naming timeout, fuel, memory, and expression-size caps. A component that exceeds any cap MUST return `unknown(exceeded-<what>)` rather than the raw solver's abort.
- **Adapter pattern (per ADR-0029):** the concrete Z3 wiring is a `security-model-verifier-z3-wasmos` adapter that layers over `wasmos-runtime-api::Runtime` — mirrors `security-model-predicate-wasmos` in shape. The pure-Rust decision core in `verifier/` never depends on wasmtime directly.
- **Determinism:** the same `smt-problem` MUST produce the same result across invocations. If Z3 introduces non-determinism (e.g. random seeds), the adapter pins them.
- **Provenance:** the `sat-result` includes a solver-identity + solver-version stamp that lands on the `VerificationEvidence` record described in §28.

See `~/git/z3-wasm/README.md` for the current status of the component build. Long-term the Z3 component is fetched through the WasmOS artifact-cache (§FC-0002) so a machine's TCB includes a specific content-addressed solver binary rather than "whatever Z3 the OS happens to have."
