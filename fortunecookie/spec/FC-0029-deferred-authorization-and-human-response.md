# FC-0029 — Deferred Authorization and Human Response

- **Status:** Proposed
- **Version:** 0.1
- **Depends on:** FC-0004, FC-0005, FC-0007, FC-0009, FC-0010,
  FC-0011, FC-0017, FC-0025, FC-0026
- **Enables:** Agentic and distributed authorization flows where a
  decision must wait on a human, a credential, an external
  condition, or a time constraint; safe autonomous tooling that can
  prepare an action without possessing authority to execute it.
- **Companion:** FC-0030 (Human Resolution Transport) — separates
  challenge *delivery* (best-effort, transport-plural) from
  *authorization response* (authenticated, transport-singular) so
  the `HumanResolver` introduced here stays free of transport
  concerns.

## Change Log

- **0.1** (2026-09-14) — Initial. Adds a first-class `waiting`
  outcome alongside `allow` / `deny`, backed by durable
  authorization requests that survive future/stream loss, host
  restart, and UI disconnect. Human review is modelled as one form
  of parameter resolver (with typed challenge fields), not a
  special-cased approval flag. WASI 0.3 futures/streams provide the
  live view; polling by request ID is always available. Capability
  issuance binds to operation hash + policy version, supporting
  one-shot and bounded delegated capabilities.

## Metadata

- **Target:** FortuneCookie / WasmOS
- **Primary implementation language:** Rust
- **Component interface:** WIT / WebAssembly Component Model
- **Async baseline:** WASI 0.3
- **Audience:** FortuneCookie and WasmOS implementers

---

# 1. Summary

FortuneCookie currently models authorization primarily as a decision that can be made from information available at evaluation time:

```text
request
   │
   ▼
policy
   │
   ├── allow
   └── deny
```

This is insufficient for agentic and distributed systems.

Many legitimate authorization decisions cannot be resolved synchronously because one or more required facts are not presently available. Examples include:

- a human must review and approve an operation;
- a human must supply additional parameters;
- a credential must be acquired or unlocked;
- an external service must become available;
- an external policy condition must resolve;
- another principal must attest to something;
- a resource must become available;
- a time constraint must become true;
- an asynchronous verification process must complete.

FortuneCookie SHALL add a first-class third authorization outcome:

```text
WAITING
```

`WAITING` means:

> Authorization has neither succeeded nor failed. One or more satisfiable authorization requirements currently lack values.

A waiting authorization is represented by a **durable authorization request**. The request survives the execution context that created it and can subsequently be:

- awaited using WASI 0.3 asynchronous primitives;
- observed as an event stream;
- polled by request ID;
- resumed after restart;
- satisfied by humans or other resolvers;
- reevaluated when facts change;
- cancelled;
- expired.

Human approval SHALL be implemented as one form of **parameter resolver**, not as a special-purpose boolean approval facility.

This permits policies to request structured human input such as:

```text
reviewed_diff = true
approval_scope = one-shot
force_draft = true
comment = "Reviewed upstream contribution."
```

rather than merely:

```text
approved = true
```

Once all required parameters are satisfied, FortuneCookie reevaluates the policy and may issue a capability.

The architecture therefore becomes:

```text
                 ┌──────────────┐
                 │   request    │
                 └──────┬───────┘
                        │
                        ▼
                 ┌──────────────┐
                 │    policy    │
                 │  evaluation  │
                 └──────┬───────┘
                        │
             ┌──────────┼──────────┐
             │          │          │
             ▼          ▼          ▼
           ALLOW       DENY      WAITING
                                   │
                                   ▼
                           unsatisfied facts
                                   │
                     ┌─────────────┼─────────────┐
                     │             │             │
                     ▼             ▼             ▼
                   human       credential     external
                  response       resolver      resolver
                     │             │             │
                     └─────────────┼─────────────┘
                                   │
                                   ▼
                              reevaluate
                                   │
                         ┌─────────┴─────────┐
                         ▼                   ▼
                       ALLOW                DENY
                         │
                         ▼
                 capability issuance
```

The core abstraction is therefore **deferred capability negotiation**.

---

# 2. Motivation

## 2.1 Immediate motivating use case

Consider an agent operating on GitHub.

The desired policy may be:

```text
github.read(*)                       ALLOW
github.write(tegmentum/*)            ALLOW
github.create-pr(tegmentum/*)        ALLOW
github.create-pr(external/*)         HUMAN REVIEW
github.release(*)                    HUMAN REVIEW
```

An agent should be able to prepare:

```text
create_pull_request {
    repo: "bytecodealliance/wasm-tools",
    head: "...",
    base: "main",
    title: "...",
    body: "..."
}
```

without possessing authority to cause the external side effect.

FortuneCookie evaluates the request and discovers:

```text
required parameter:
    human.reviewed-diff

current value:
    unavailable
```

This is not a denial.

The fact is potentially satisfiable.

FortuneCookie therefore creates a durable authorization request:

```text
request: fc_req_01...
status: waiting

requirements:
    human.reviewed-diff
    human.approval-scope
```

A human response surface can display the request and return structured values.

After the response:

```text
human.reviewed-diff = true
human.approval-scope = one-shot
```

FortuneCookie reevaluates the original operation.

If policy now succeeds, FortuneCookie issues the exact capability needed to perform it.

---

# 3. Design principles

The implementation SHALL follow these principles.

## 3.1 Unavailable is not false

A required authorization fact can have at least three meaningful states:

```text
known(value)
unavailable-but-satisfiable
unavailable-and-unsatisfiable
```

An unavailable value MUST NOT silently become:

```text
false
```

and MUST NOT automatically become:

```text
deny
```

unless policy explicitly says that absence is denial.

---

## 3.2 Authorization is separate from execution

FortuneCookie decides whether authority may be granted.

It SHOULD NOT itself perform arbitrary GitHub, cloud, filesystem, deployment, healthcare, or other external operations.

The logical sequence is:

```text
operation description
        │
        ▼
FortuneCookie
        │
        ▼
capability
        │
        ▼
operation-specific executor
```

A GitHub adapter, for example, consumes a FortuneCookie capability authorizing a specific GitHub action.

---

## 3.3 Preparation is not execution

Agent-facing APIs SHOULD distinguish:

```text
read
prepare
execute
```

An agent may have broad authority to prepare an action without having authority to execute it.

For example:

```text
prepare(create-pr)     ALLOW
execute(create-pr)     HUMAN
```

This distinction is fundamental to safe autonomous tooling.

---

## 3.4 Human review is a resolver

Human approval SHALL NOT be special-cased into the authorization engine as:

```text
if needs_approval {
    ...
}
```

Instead a policy may require parameters whose resolver happens to be human.

Conceptually:

```text
require:
    reviewed-diff: bool

resolver:
    human
```

This keeps the mechanism general.

---

## 3.5 Durable state and live async state are separate

WASI 0.3 `future<T>`, `stream<T>`, and `async func` provide the live asynchronous component interface.

They do not constitute the durable queue.

The durable object is identified independently:

```text
authorization-request-id
```

The request state MUST survive:

- destruction of a component instance;
- loss of a future;
- loss of a stream subscriber;
- runtime restart;
- host restart;
- network disconnect;
- UI disconnect.

A future or stream is simply a live view over durable state.

---

## 3.6 Capabilities, not behavioral promises

Security MUST NOT depend on:

```text
"Claude was told not to do this."
```

The invariant is:

> A caller unable to obtain the necessary FortuneCookie capability cannot perform the mediated operation.

Prompt instructions may express desired behavior but are not authorization boundaries.

---

# 4. Goals

The initial implementation SHALL provide:

1. durable authorization requests;
2. a first-class `waiting` state;
3. typed unsatisfied requirements;
4. structured human-response requirements;
5. submission and validation of human responses;
6. policy reevaluation after requirement satisfaction;
7. one-shot and bounded delegated capability issuance;
8. WASI 0.3 future-based completion;
9. event-stream observation;
10. synchronous status polling;
11. expiration;
12. cancellation;
13. idempotent response submission;
14. durable audit history;
15. multiple concurrent requirements;
16. support for multiple resolvers;
17. resolver-independent policy semantics;
18. explicit provenance for supplied facts.

---

# 5. Non-goals

The first implementation SHALL NOT attempt to provide:

- a complete workflow engine;
- arbitrary BPMN-style orchestration;
- general-purpose task scheduling;
- distributed transactions with external systems;
- an opinionated graphical approval application;
- GitHub-specific policy semantics;
- email/Slack/Teams transports built directly into FortuneCookie;
- arbitrary executable code in response schemas;
- indefinite delegation without explicit policy support;
- implicit conversion of an unavailable parameter into an allow or deny decision.

FortuneCookie may provide primitives upon which those systems are constructed.

---

# 6. Terminology

## Authorization request

A durable attempt to acquire authority to perform a described operation.

## Operation

The action for which authority is being requested.

Examples:

```text
github.create-pull-request
aws.deploy
npm.publish
ehr.break-glass-access
secret.read
```

## Subject

The principal requesting authority.

Examples:

```text
user:zach
agent:claude-code/session-918
component:forge/github
service:release-bot
```

## Requirement

A fact or parameter necessary to complete policy evaluation.

## Unsatisfied requirement

A requirement for which no acceptable value is currently available.

## Resolver

A mechanism capable of supplying a value for an unsatisfied requirement.

Examples:

```text
human
credential-provider
attestation-service
external-condition
time
service
```

## Human challenge

A structured request for one or more values that a human is authorized to provide.

## Response

Values supplied in response to a challenge.

## Fact

A typed value used during policy evaluation.

## Decision

One of:

```text
allowed
denied
waiting
```

## Capability

The authority issued after successful authorization.

## Durable request ID

An opaque globally unique identifier used to recover an authorization request independent of a component instance.

---

# 7. High-level architecture

```text
                        ┌─────────────────┐
                        │      Caller     │
                        │ agent/component │
                        └────────┬────────┘
                                 │
                                 │ authorize(operation)
                                 ▼
                     ┌─────────────────────────┐
                     │      FortuneCookie      │
                     │     Request Service     │
                     └───────────┬─────────────┘
                                 │
                    ┌────────────▼────────────┐
                    │     Policy Evaluator    │
                    └────────────┬────────────┘
                                 │
           ┌─────────────────────┼─────────────────────┐
           │                     │                     │
           ▼                     ▼                     ▼
        ALLOWED                DENIED               WAITING
           │                                           │
           ▼                                           ▼
   capability issuer                         Requirement Manager
                                                       │
                                             ┌─────────┴────────┐
                                             │                  │
                                             ▼                  ▼
                                      Human Resolver      Other Resolvers
                                             │
                                             ▼
                                      Human Endpoint
                                             │
                                             ▼
                                          response
                                             │
                                             ▼
                                      Fact insertion
                                             │
                                             ▼
                                        reevaluation
```

Durability is underneath all authorization-request state:

```text
FortuneCookie
      │
      ▼
Authorization Store
      │
      ├── request
      ├── operation
      ├── requirements
      ├── responses
      ├── decisions
      ├── audit events
      └── issued capabilities
```

The storage layer SHALL be abstract.

A WasmOS deployment SHOULD provide a Continuity-backed implementation.

FortuneCookie itself SHOULD NOT require Continuity at its public WIT boundary.

---

# 8. Request lifecycle

The normative lifecycle is:

```text
CREATED
   │
   ▼
EVALUATING
   │
   ├──────────────► ALLOWED
   │
   ├──────────────► DENIED
   │
   └──────────────► WAITING
                        │
                        ├── requirement satisfied
                        │       │
                        │       ▼
                        │   EVALUATING
                        │
                        ├── timeout ─────► EXPIRED
                        │
                        └── cancel ──────► CANCELLED
```

An `EVALUATING` request may transition back to `WAITING` if reevaluation discovers additional requirements.

Therefore the legal transition:

```text
WAITING
   │
   ▼
EVALUATING
   │
   ▼
WAITING
```

MUST be supported.

This permits multi-stage authorization.

Example:

```text
Stage 1:
    manager approval

Stage 2:
    HSM credential unlock

Stage 3:
    final capability issuance
```

---

# 9. Request states

Recommended internal state:

```rust
enum RequestState {
    Created,
    Evaluating,
    Waiting,
    Allowed,
    Denied,
    Expired,
    Cancelled,
}
```

Terminal states are:

```text
ALLOWED
DENIED
EXPIRED
CANCELLED
```

Once terminal, a request MUST NOT transition to another state.

A new authorization request is required for another attempt.

---

# 10. Decision semantics

The policy evaluator SHALL return:

```rust
enum Evaluation {
    Allow(Grant),
    Deny(Denial),
    Wait(Vec<Requirement>),
}
```

`Wait` means:

> The policy cannot yet make a terminal decision because one or more potentially satisfiable requirements lack acceptable values.

A policy engine MUST NOT produce `Wait` for requirements known to be impossible to resolve.

Those SHOULD produce `Deny`.

---

# 11. Requirements

A requirement describes missing information.

Conceptually:

```rust
struct Requirement {
    id: RequirementId,
    name: String,
    value_type: ValueType,
    description: Option<String>,
    resolver: ResolverDescriptor,
    constraints: Vec<Constraint>,
    status: RequirementStatus,
}
```

Recommended statuses:

```rust
enum RequirementStatus {
    Unsatisfied,
    Resolving,
    Satisfied,
    Rejected,
    Expired,
}
```

A satisfied requirement stores:

```rust
struct SatisfiedValue {
    value: Value,
    provenance: Provenance,
    supplied_at: Timestamp,
    expires_at: Option<Timestamp>,
}
```

---

# 12. Fact provenance

Every asynchronously supplied authorization fact MUST carry provenance.

Example:

```text
fact:
    human.reviewed-diff = true

provenance:
    resolver = human
    principal = user:zach
    challenge = challenge-4811
    supplied_at = ...
    authentication_context = ...
```

A policy may constrain provenance.

For example:

```text
require human approval where:
    human.identity.role == maintainer
    authentication.assurance >= 2
```

This means a bare boolean supplied by an untrusted caller cannot masquerade as human approval.

---

# 13. Human response model

A human challenge SHALL consist of:

1. descriptive information;
2. typed fields;
3. validation constraints;
4. authentication requirements;
5. expiration;
6. target request;
7. optional display metadata.

The challenge MUST NOT rely on UI-specific implementation details.

Example logical structure:

```text
challenge:
    title: "Approve external pull request"

    description:
        "The agent is requesting permission to create a pull
         request against bytecodealliance/wasm-tools."

    fields:
        reviewed_diff:
            type: boolean
            required: true
            must_equal: true

        approval_scope:
            type: choice
            values:
                - one-shot
                - repository-session
                - repository-1h

        force_draft:
            type: boolean
            default: true

        comment:
            type: text
            required: false
            max_length: 1024
```

---

# 14. Human-response field types

Initial implementation SHOULD support:

```text
boolean
string
integer
choice
multi-choice
duration
confirmation
```

Potential future types:

```text
date
time
timestamp
principal
resource
signature
file/hash
credential-reference
```

Do not use unconstrained JSON as the primary response representation.

Typed values permit:

- validation;
- portable UI generation;
- policy evaluation;
- safe serialization;
- predictable audit;
- capability derivation.

---

# 15. Human response is not inherently approval

A challenge may ask for information without asking the human to approve anything.

For example:

```text
"Why is break-glass access required?"
```

may supply:

```text
override_reason = "Patient actively deteriorating."
```

Policy may separately decide whether that reason plus the identity and context is sufficient.

Similarly:

```text
deployment_window = 15 minutes
```

is not itself approval.

This separation MUST remain explicit.

---

# 16. Proposed WIT package organization

The exact package namespace may be adjusted to match existing FortuneCookie conventions.

Illustrative package:

```wit
package tegmentum:fortunecookie@0.2.0;
```

Recommended interfaces:

```text
types
authorization
requests
responses
events
capabilities
```

World:

```wit
world client {
    import authorization;
    import requests;
    import responses;
    import events;
}
```

The WIT below describes the intended semantic shape. During implementation, syntax SHOULD be validated against the repository's actual WASI 0.3 toolchain before freezing the interface.

---

# 17. Core WIT types

```wit
interface types {
    type request-id = string;
    type requirement-id = string;
    type challenge-id = string;
    type capability-id = string;

    record operation {
        namespace: string,
        action: string,
        resource: option<string>,
        parameters: list<named-value>,
    }

    record named-value {
        name: string,
        value: value,
    }

    variant value {
        boolean(bool),
        signed(s64),
        unsigned(u64),
        string(string),
        duration-ms(u64),
        strings(list<string>),
    }

    enum request-state {
        created,
        evaluating,
        waiting,
        allowed,
        denied,
        expired,
        cancelled,
    }

    record denial {
        code: string,
        message: option<string>,
    }

    variant authorization-outcome {
        allowed(capability-reference),
        denied(denial),
        waiting(waiting-state),
    }

    record capability-reference {
        id: capability-id,
    }

    record waiting-state {
        request: request-id,
        requirements: list<requirement>,
    }
}
```

---

# 18. Requirement WIT

```wit
interface requirements {
    use types.{requirement-id};

    enum requirement-status {
        unsatisfied,
        resolving,
        satisfied,
        rejected,
        expired,
    }

    variant resolver-kind {
        human(human-resolver),
        credential(credential-resolver),
        external(external-resolver),
        time(time-resolver),
    }

    record requirement {
        id: requirement-id,
        name: string,
        description: option<string>,
        status: requirement-status,
        resolver: resolver-kind,
    }

    record human-resolver {
        challenge-id: string,
    }

    record credential-resolver {
        credential-type: string,
    }

    record external-resolver {
        resolver-name: string,
    }

    record time-resolver {
        not-before-unix-ms: u64,
    }
}
```

The resolver model SHOULD be extensible.

Avoid forcing every future resolver into the initial variant if the existing FortuneCookie extensibility architecture provides a better registry mechanism.

---

# 19. Human challenge WIT

```wit
interface human {
    use types.{challenge-id, request-id, value};

    enum field-kind {
        boolean,
        string,
        signed,
        unsigned,
        choice,
        multi-choice,
        duration,
        confirmation,
    }

    record choice-option {
        value: string,
        label: string,
    }

    record field {
        name: string,
        label: string,
        description: option<string>,
        kind: field-kind,
        required: bool,
        options: list<choice-option>,
        default-value: option<value>,
    }

    record challenge {
        id: challenge-id,
        request: request-id,
        title: string,
        description: option<string>,
        fields: list<field>,
        expires-at-unix-ms: option<u64>,
    }

    record response-value {
        name: string,
        value: value,
    }

    record response {
        challenge: challenge-id,
        values: list<response-value>,
    }
}
```

Validation constraints may initially be represented internally and expanded into WIT once concrete use cases establish the correct abstraction.

---

# 20. Authorization API

Recommended shape:

```wit
interface authorization {
    use types.{operation, authorization-outcome};

    authorize: async func(op: operation)
        -> result<authorization-outcome, authorization-error>;
}
```

Important behavior:

If policy can immediately decide:

```text
authorize()
    -> allowed
```

or:

```text
authorize()
    -> denied
```

If policy requires asynchronous satisfaction:

```text
authorize()
    -> waiting {
         request: ...
         requirements: ...
       }
```

The initial `authorize()` SHOULD NOT remain suspended for an indefinite human interaction.

Creating the durable request and returning its ID is preferable.

This prevents an arbitrary human delay from pinning the original invocation.

---

# 21. Why authorize should return WAITING rather than await forever

The following interface appears attractive:

```wit
authorize: func(operation)
    -> future<authorization-decision>;
```

but MUST NOT be the only durable API.

An approval can take hours or days.

The requesting component may terminate.

The host may restart.

Therefore FortuneCookie SHALL return a durable request identity once deferred authorization is required.

The caller may then explicitly obtain a completion future:

```text
request.wait()
```

if it wants live waiting semantics.

---

# 22. Request API

Recommended interface:

```wit
interface requests {
    use types.{request-id, request-state, authorization-outcome};

    get: func(id: request-id)
        -> result<request-snapshot, request-error>;

    wait: func(id: request-id)
        -> future<result<authorization-outcome, request-error>>;

    cancel: async func(id: request-id)
        -> result<_, request-error>;

    record request-snapshot {
        id: request-id,
        state: request-state,
        outcome: option<authorization-outcome>,
        created-at-unix-ms: u64,
        updated-at-unix-ms: u64,
        expires-at-unix-ms: option<u64>,
    }
}
```

`get()` provides polling.

`wait()` provides live asynchronous completion.

The two MUST observe the same durable request state.

---

# 23. Event stream API

A caller may need more than terminal completion.

Example events include:

```text
request-created
evaluation-started
requirement-added
challenge-created
response-received
requirement-satisfied
reevaluation-started
capability-issued
request-denied
request-expired
```

Recommended shape:

```wit
interface events {
    use types.{request-id};

    subscribe: func(id: request-id)
        -> result<stream<request-event>, request-error>;
}
```

The event stream is a live subscription.

It is NOT the audit store.

Dropping a stream MUST NOT alter the request.

---

# 24. Durable event sequence

Every state-changing authorization event SHOULD receive a monotonically increasing sequence number within the request:

```text
1 request-created
2 evaluation-started
3 requirement-added
4 challenge-created
5 response-received
6 requirement-satisfied
7 reevaluation-started
8 capability-issued
9 request-allowed
```

This supports:

- deterministic audit;
- resumption;
- debugging;
- event replay;
- duplicate detection.

A future API MAY permit:

```text
subscribe(request, after_sequence)
```

for reconnectable event consumption.

That is preferable to pretending a live WIT stream itself is durable.

---

# 25. Response API

Human-facing components SHALL submit responses through an authenticated FortuneCookie endpoint.

Conceptual WIT:

```wit
interface responses {
    use human.{response};
    use types.{request-id};

    submit-human-response: async func(response: response)
        -> result<response-result, response-error>;

    record response-result {
        request: request-id,
        accepted: bool,
    }
}
```

Submission SHALL:

1. authenticate the responding principal;
2. resolve the challenge;
3. verify challenge is active;
4. verify request is non-terminal;
5. validate response schema;
6. validate authorization of responder;
7. canonicalize values;
8. persist response atomically;
9. attach provenance;
10. satisfy relevant facts;
11. append audit event;
12. trigger reevaluation.

---

# 26. Idempotency

Response submission MUST be idempotent.

Human interfaces commonly retry requests because of:

- network retries;
- browser refresh;
- mobile reconnect;
- proxy retry;
- duplicate notification handling.

Each response SHOULD have an idempotency identifier:

```text
response-id
```

A repeated submission with the same ID and identical payload SHALL return the previous result.

A repeated submission with the same ID and different payload SHALL fail.

---

# 27. Concurrent response handling

Two human responders may attempt to satisfy the same challenge.

FortuneCookie MUST serialize satisfaction of a requirement.

Recommended rule:

> The first valid committed response wins unless policy explicitly defines multi-party authorization.

Subsequent responses SHALL receive a deterministic result such as:

```text
challenge-already-satisfied
```

Do not silently replace the original response.

Multi-party approval, when implemented, SHALL use explicit cardinality requirements such as:

```text
2-of-3 maintainers
```

rather than relying on racing responses.

---

# 28. Reevaluation

Any change to authorization facts MAY trigger reevaluation.

Examples:

- human response;
- credential acquired;
- external check completed;
- timer reached;
- attestation supplied.

The reevaluator SHALL load:

```text
original operation
original subject
current context
persisted facts
fact provenance
policy version
```

and evaluate again.

Reevaluation MAY discover additional requirements.

Example:

```text
initial:
    needs human approval

after human approval:
    needs signing credential

after credential:
    allow
```

Therefore requirements are not necessarily known upfront.

---

# 29. Policy versioning

Every request MUST record the policy identity/version against which it is evaluated.

Recommended fields:

```text
policy-id
policy-version
policy-hash
```

The implementation MUST define behavior when policy changes while a request waits.

Recommended default:

> Reevaluate against current policy, while retaining the original policy version in the audit trail.

This is safer than allowing stale waiting requests to bypass newly tightened policy.

For high-assurance deployments, policy MAY specify:

```text
pin-policy-version = true
```

if deterministic historical evaluation is necessary.

This MUST be explicit.

---

# 30. Operation immutability

Once a durable authorization request is created, the operation being authorized MUST be immutable.

A response approving:

```text
create PR X
```

must not later authorize:

```text
create PR Y
```

The request SHALL store a canonical digest of the operation:

```text
operation_hash
```

Capability issuance SHALL bind to that operation or to an explicitly approved derived scope.

---

# 31. Prepared actions

For external side effects, FortuneCookie SHOULD integrate with a prepared-action pattern.

Example:

```text
Forge component:
    prepare create-pr
          │
          ▼
    prepared-action
          │
          ▼
    FortuneCookie authorize
```

The prepared action SHOULD contain a canonical description of:

- action;
- target;
- arguments;
- immutable content hashes where possible.

For a PR:

```text
repository
base branch
head commit SHA
title hash
body hash
diff/tree hash
```

This prevents time-of-check/time-of-use confusion.

If the underlying prepared action changes, authorization SHOULD become invalid.

---

# 32. Human review binding

If a policy requires a human to review an artifact, FortuneCookie MUST be able to bind the response to the artifact actually reviewed.

For example:

```text
reviewed_diff = sha256:ABC...
```

is superior to:

```text
reviewed_diff = true
```

The UI can present the diff and submit:

```text
reviewed-artifact-hash = ABC...
confirmation = true
```

Execution later verifies that the action still references `ABC`.

This SHOULD be implemented for high-risk prepared actions.

---

# 33. Capability issuance

After successful evaluation, FortuneCookie issues a capability.

A capability SHOULD contain or cryptographically bind:

```text
issuer
subject
operation
resource
constraints
issued_at
expires_at
request_id
policy_version
provenance
```

A capability may be:

### One-shot

Valid for one exact operation.

### Scoped

Valid for a class of operations.

Example:

```text
github.create-pr
repository = bytecodealliance/wasm-tools
```

### Temporally bounded

Example:

```text
valid for one hour
```

### Session bounded

Example:

```text
valid while agent session 918 remains active
```

---

# 34. Human-selected delegation

A human response MAY influence the capability scope if policy allows it.

Example challenge:

```text
Approval scope:

[ ] this action only
[ ] this repository for this session
[ ] this repository for one hour
```

The human response supplies:

```text
scope = repository-1h
```

Policy then determines whether that requested delegation is permitted.

The human interface itself MUST NOT be able to create arbitrary authority.

In other words:

```text
human asks for scope
        │
        ▼
policy constrains scope
        │
        ▼
capability issued
```

not:

```text
human-selected scope
        │
        ▼
unconditionally trusted
```

---

# 35. Resolver architecture

Resolvers SHOULD implement a common internal contract:

```rust
trait Resolver {
    fn kind(&self) -> ResolverKind;

    async fn begin(
        &self,
        request: &AuthorizationRequest,
        requirement: &Requirement,
    ) -> Result<ResolutionHandle, ResolverError>;

    async fn status(
        &self,
        handle: &ResolutionHandle,
    ) -> Result<ResolutionStatus, ResolverError>;

    async fn cancel(
        &self,
        handle: &ResolutionHandle,
    ) -> Result<(), ResolverError>;
}
```

Possible implementations:

```text
HumanResolver
CredentialResolver
TimeResolver
ExternalResolver
AttestationResolver
```

Resolvers should produce facts, not authorization decisions.

Authorization remains the policy engine's responsibility.

---

# 36. Resolver states

A resolver may report:

```rust
enum ResolutionStatus {
    Waiting,
    Satisfied(SatisfiedValue),
    Rejected(String),
    Failed(ResolverFailure),
}
```

`Failed` is distinct from policy denial.

For example:

```text
notification transport unavailable
```

does not necessarily mean:

```text
authorization denied
```

The requirement may remain waiting and retry.

---

# 37. Retry semantics

A resolver SHOULD expose a retry policy.

Conceptually:

```rust
enum RetryPolicy {
    None,
    Poll(Duration),
    Signal,
    SignalOrPoll(Duration),
}
```

Examples:

### Human

```text
SignalOrPoll
```

The normal path is a submitted response, while polling provides recovery.

### External provisioning system

```text
Poll(30 seconds)
```

### Credential broker with callbacks

```text
Signal
```

### Time requirement

```text
Signal
```

through a timer.

---

# 38. Signaling

When a requirement becomes satisfied, the resolver or response handler SHALL signal the request manager.

Conceptually:

```rust
request_manager.fact_available(
    request_id,
    requirement_id,
    value,
    provenance,
)
```

The request manager:

1. persists the supplied fact;
2. marks requirement satisfied;
3. emits event;
4. schedules reevaluation.

Signaling MUST be safe to repeat.

---

# 39. Polling

Every durable request SHALL remain inspectable even if signaling fails.

This produces an important invariant:

> Signaling improves latency; polling guarantees recoverability.

A caller may always:

```text
requests.get(request_id)
```

to discover current state.

Resolver implementations using external services MAY also poll their dependencies.

---

# 40. Async waiting

For callers that remain alive:

```text
decision = await requests.wait(request_id)
```

The runtime SHALL wake the future when the durable request reaches a terminal state.

WASI 0.3's native futures are appropriate for this live completion path.

Implementation requirement:

A lost future MUST NOT lose authorization progress.

Calling `wait()` again against the same request ID MUST work.

---

# 41. Stream observation

A live event consumer may use:

```text
stream = events.subscribe(request_id)
```

to observe progress.

Example:

```text
challenge-created
response-received
reevaluating
allowed
```

The stream SHOULD terminate when the request becomes terminal.

Stream loss MUST NOT affect request processing.

---

# 42. Expiration

Requests SHOULD support expiration.

Expiration may come from:

- global FortuneCookie defaults;
- policy;
- resolver;
- operation class.

Example:

```text
external PR approval:
    expires in 24 hours
```

When expiration occurs:

```text
WAITING -> EXPIRED
```

All active resolver work SHOULD be cancelled where feasible.

No capability SHALL be issued afterward.

A late human response SHALL return:

```text
request-expired
```

---

# 43. Cancellation

The requesting principal MAY cancel a waiting request if policy permits.

Cancellation:

```text
WAITING -> CANCELLED
```

Cancellation MUST:

- persist terminal state;
- cancel active resolvers where possible;
- wake futures;
- close event streams;
- reject subsequent responses;
- create an audit event.

---

# 44. Authorization-request persistence

Recommended logical records:

```text
authorization_requests
authorization_requirements
authorization_facts
authorization_challenges
authorization_responses
authorization_events
issued_capabilities
```

Possible schema:

```text
authorization_requests
----------------------
id
subject
operation_blob
operation_hash
state
policy_id
policy_version
policy_hash
created_at
updated_at
expires_at
terminal_reason
version
```

```text
authorization_requirements
--------------------------
request_id
requirement_id
name
resolver_kind
resolver_state
status
created_at
updated_at
expires_at
```

```text
authorization_facts
-------------------
request_id
requirement_id
name
typed_value
provenance
created_at
expires_at
```

```text
authorization_events
--------------------
request_id
sequence
event_type
event_body
created_at
```

The storage implementation MAY be event-sourced internally, but full event sourcing is not required for the first implementation.

---

# 45. Continuity integration

Within WasmOS, Continuity is the preferred durable backing mechanism.

FortuneCookie SHOULD define an internal persistence abstraction such as:

```rust
trait AuthorizationStore {
    async fn create_request(...);
    async fn load_request(...);
    async fn compare_and_set_state(...);
    async fn put_requirement(...);
    async fn put_fact(...);
    async fn append_event(...);
    async fn record_response(...);
}
```

Then implement:

```text
MemoryAuthorizationStore
ContinuityAuthorizationStore
```

Potentially later:

```text
SqliteAuthorizationStore
PostgresAuthorizationStore
```

This keeps FortuneCookie reusable outside a full WasmOS deployment.

---

# 46. Atomicity requirements

The following operations MUST be atomic from the authorization system's perspective:

### Response acceptance

```text
validate response
+
persist response
+
persist fact
+
mark requirement satisfied
+
append event
```

### Terminal decision

```text
persist decision
+
issue/record capability
+
mark request terminal
+
append event
```

A crash MUST NOT produce:

```text
capability issued
request still waiting
```

or:

```text
human response accepted
fact missing
```

Use store transactions or equivalent compare-and-swap state transitions.

---

# 47. Optimistic concurrency

Each request SHOULD maintain an internal revision/version.

Example:

```text
request.version = 17
```

Mutations operate:

```text
update where version = 17
set version = 18
```

This prevents racing:

- human responses;
- expiration;
- cancellation;
- resolver callbacks;
- reevaluations.

---

# 48. Request ownership and authorization

Possession of a request ID MUST NOT imply authority to:

- inspect the request;
- answer a challenge;
- cancel the request;
- observe sensitive events.

All operations against a request SHALL themselves be authorization-controlled.

For example:

```text
fortunecookie.request.read
fortunecookie.request.respond
fortunecookie.request.cancel
fortunecookie.request.subscribe
```

Request IDs should nevertheless be high-entropy and unguessable.

---

# 49. Human authentication

The Human Resolver SHALL accept responses only from authenticated human principals.

The challenge SHOULD optionally specify responder constraints:

```text
specific user
role
group
organization
assurance level
number of responders
```

Example:

```text
responder:
    principal = user:zach
```

or:

```text
responder:
    role = release-manager
```

The transport authenticating the user is separate from the challenge schema.

---

# 50. Human endpoint abstraction

FortuneCookie SHALL NOT require one particular human interface.

A human endpoint may be:

```text
WasmOS desktop UI
Vela web UI
CLI
mobile client
browser extension
Slack integration
Teams integration
email-derived workflow
```

All consume the same challenge and submit the same typed response.

This is a major reason the challenge schema belongs in FortuneCookie rather than individual applications.

---

# 51. Notification versus authorization

Notification transport and authorization state MUST be separate.

Example:

```text
challenge persisted
        │
        ├── web notification failed
        └── request remains WAITING
```

Failure to notify a human is not denial.

A later UI can enumerate outstanding challenges.

---

# 52. Queue semantics

The human “queue” is a view over unresolved challenges.

It does not need to be a second independent queue data structure.

Conceptually:

```text
SELECT challenges
WHERE resolver = human
  AND status = waiting
  AND responder includes current_principal
ORDER BY created_at;
```

This avoids synchronization problems between:

```text
authorization request state
```

and:

```text
human queue state
```

The queue is derived from durable FortuneCookie requests.

---

# 53. Human work queue API

A future interface may expose:

```wit
list-human-work: func(filter: work-filter)
    -> result<list<human-work-item>, error>;
```

Each item contains:

```text
request
challenge
operation summary
requesting principal
created time
expiration
risk/context metadata
```

This enables Vela, CLI, or other interfaces to render an inbox.

---

# 54. Policy example: GitHub external PR

Conceptual policy:

```text
rule github-external-pr {
    when operation == "github.create-pull-request"

    if resource.owner == "tegmentum" {
        allow
    }

    require human.reviewed-diff {
        type = bool
        must_equal = true

        resolver = human {
            principal = "user:zach"
        }
    }

    require human.scope {
        type = enum(
            "one-shot",
            "repository-session",
            "repository-1h"
        )

        resolver = same-human
    }

    allow capability {
        scope = derive(human.scope)
    }
}
```

Initial evaluation:

```text
WAITING
```

Challenge:

```text
Create pull request against bytecodealliance/wasm-tools?

Diff:
  <artifact ABC>

[ ] I reviewed the diff.

Scope:
  (x) This PR only
  ( ) This repository for this session
  ( ) This repository for one hour
```

Response:

```text
reviewed-diff = true
scope = one-shot
reviewed-artifact = ABC
```

Reevaluation:

```text
ALLOW
```

Capability:

```text
github.create-pull-request
repo = bytecodealliance/wasm-tools
operation_hash = XYZ
use_count = 1
expires = +10 minutes
provenance.request = fc_req_...
```

---

# 55. Execution flow: GitHub

The intended Wasmachine integration is:

```text
git component
     │
     │ local repo mechanics
     ▼
forge component
     │
     │ prepare(create-pr)
     ▼
prepared forge action
     │
     ▼
FortuneCookie
     │
     ├── ALLOW ─────────────────────┐
     │                              │
     ├── DENY                       │
     │                              │
     └── WAITING                    │
            │                       │
            ▼                       │
       human queue                  │
            │                       │
            ▼                       │
        response                    │
            │                       │
            ▼                       │
       reevaluation                 │
            │                       │
            └──── ALLOW ────────────┤
                                    ▼
                          capability presented
                                    │
                                    ▼
                             GitHub executor
                                    │
                                    ▼
                                  GitHub
```

GitHub credentials SHOULD reside behind the executor rather than being directly available to the requesting component.

This is what makes the approval boundary enforceable rather than advisory.

---

# 56. Security invariants

The implementation SHALL preserve the following invariants.

## FC-DA-1

No waiting request is implicitly treated as allowed.

## FC-DA-2

No waiting request is implicitly treated as denied unless policy explicitly says unavailable facts imply denial.

## FC-DA-3

Only authenticated and authorized resolvers may satisfy requirements.

## FC-DA-4

A human response is cryptographically/auditably attributable to the authenticated responding principal.

## FC-DA-5

A capability issued from a deferred request is bound to the operation and approved scope.

## FC-DA-6

Mutation of the prepared operation invalidates operation-specific authorization.

## FC-DA-7

Loss of a future or event subscriber does not alter authorization state.

## FC-DA-8

Restart of FortuneCookie or the calling component does not lose a durable waiting request.

## FC-DA-9

Duplicate resolver responses cannot cause duplicate capability issuance.

## FC-DA-10

Terminal requests never return to non-terminal states.

## FC-DA-11

A request ID is not itself an authorization credential.

## FC-DA-12

All terminal authorization decisions are auditable.

---

# 57. Failure handling

## Resolver unavailable

Remain waiting where policy allows.

Record:

```text
resolver-failure
```

Retry according to resolver policy.

## Store unavailable

Do not issue authority.

Fail closed.

## Policy evaluator unavailable

Do not issue authority.

Request may remain evaluating/retryable.

## Notification failure

Do not deny.

Challenge remains durable.

## Malformed response

Reject response.

Request remains waiting.

## Unauthorized responder

Reject response and audit attempt.

## Expired response

Reject response.

## Capability issuer failure after allow

Do not expose partially issued authority.

Retry terminalization atomically.

---

# 58. Audit model

Every meaningful transition SHOULD generate an audit event.

Minimum events:

```text
request-created
evaluation-started
evaluation-waiting
requirement-created
resolver-started
human-challenge-created
human-response-submitted
human-response-rejected
requirement-satisfied
reevaluation-started
decision-allowed
decision-denied
capability-issued
request-expired
request-cancelled
resolver-failed
```

Audit entries SHOULD include:

```text
request-id
sequence
timestamp
subject
actor
operation-hash
policy-id/version
event type
structured metadata
```

Secrets MUST NOT be embedded indiscriminately in audit metadata.

---

# 59. Observability

Metrics SHOULD include:

```text
fortunecookie_authorization_requests_total
fortunecookie_authorization_waiting
fortunecookie_authorization_allowed_total
fortunecookie_authorization_denied_total
fortunecookie_authorization_expired_total

fortunecookie_requirement_wait_seconds
fortunecookie_human_response_seconds
fortunecookie_policy_evaluations_total
fortunecookie_reevaluations_total

fortunecookie_resolver_failures_total
fortunecookie_duplicate_responses_total
```

Useful dimensions:

```text
operation namespace
operation action
resolver kind
policy
terminal outcome
```

Do not place sensitive resource names or principals into high-cardinality metrics by default.

---

# 60. Compatibility with synchronous callers

Not every FortuneCookie consumer will immediately support WASI 0.3 async.

A compatibility API MAY expose:

```text
authorize()
    -> allowed | denied | waiting(request-id)
```

and:

```text
get-request(request-id)
```

Such clients can poll.

Therefore deferred authorization does not require every client to adopt native async immediately.

WASI 0.3 consumers SHOULD use futures/streams where appropriate.

---

# 61. Recommended internal Rust model

Illustrative:

```rust
pub struct AuthorizationRequest {
    pub id: RequestId,
    pub subject: Principal,
    pub operation: Operation,
    pub operation_hash: Digest,

    pub state: RequestState,

    pub policy: PolicyRef,

    pub requirements: Vec<Requirement>,

    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub expires_at: Option<Timestamp>,

    pub revision: u64,
}
```

```rust
pub enum Evaluation {
    Allow(Grant),
    Deny(Denial),
    Wait(Vec<RequirementSpec>),
}
```

```rust
pub struct Requirement {
    pub id: RequirementId,
    pub name: String,
    pub resolver: ResolverSpec,
    pub status: RequirementStatus,
    pub value: Option<SatisfiedValue>,
}
```

```rust
pub struct SatisfiedValue {
    pub value: Value,
    pub provenance: Provenance,
    pub supplied_at: Timestamp,
    pub expires_at: Option<Timestamp>,
}
```

---

# 62. Request manager

Introduce a central:

```text
AuthorizationRequestManager
```

Responsibilities:

- create requests;
- persist state;
- coordinate evaluation;
- instantiate resolvers;
- accept facts;
- trigger reevaluation;
- manage expiration;
- wake future subscribers;
- publish live events;
- perform terminal transitions.

It MUST NOT contain operation-specific logic such as GitHub semantics.

---

# 63. Wake-up mechanism

The request manager needs a local wake registry for live consumers:

```text
request-id -> waiters/subscribers
```

When persistent state changes:

```text
persist first
then notify
```

Never:

```text
notify
then persist
```

Otherwise a caller may wake and observe stale state.

After process restart the in-memory waiter registry is empty, but durable requests remain correct.

New callers can re-register using request ID.

---

# 64. Multi-node behavior

If FortuneCookie can run on multiple WasmOS nodes, state changes on one node must wake subscribers on another.

Continuity or the WasmOS event substrate SHOULD provide notification.

However correctness SHALL NOT depend solely on cross-node signals.

Subscribers or hosts SHOULD be capable of recovering through durable state checks.

Again:

> signaling is an optimization; durable state is authority.

---

# 65. Human response parameter validation

Validation SHALL occur at multiple layers.

## Structural validation

```text
required field present
type correct
choice exists
string length valid
```

## Authentication validation

```text
response supplied by authenticated principal
```

## Authorization validation

```text
principal is permitted to answer challenge
```

## Semantic validation

```text
reviewed artifact hash matches challenge
requested duration <= allowed maximum
```

## Policy validation

The supplied values still do not automatically authorize the operation.

Policy is reevaluated.

---

# 66. Challenge freshness

Human challenges may become stale.

Example:

A PR diff changes while waiting.

Options:

1. prepared-action hash makes the existing request invalid;
2. resolver marks challenge superseded;
3. new challenge is generated.

The default SHOULD be:

> If a fact explicitly refers to an artifact hash, changing the artifact requires a new authorization request or new challenge.

Never silently reuse approval for changed content.

---

# 67. Human-response transport security

Human interfaces SHOULD receive only the minimum context necessary to make the decision.

A challenge may refer to additional resources by capability-protected references rather than embedding sensitive data.

Example:

```text
diff-ref = artifact:ABC
```

The reviewer UI separately obtains permission to inspect `artifact:ABC`.

This avoids embedding arbitrary secrets in queue payloads.

---

# 68. Generalization beyond humans

The same model supports:

## Credential acquisition

```text
requirement:
    aws-production-credential

resolver:
    credential-broker
```

## External attestation

```text
requirement:
    signed-build-provenance

resolver:
    attestation-service
```

## Time

```text
requirement:
    deployment-window-open

resolver:
    clock
```

## External condition

```text
requirement:
    CI-passed

resolver:
    github-checks
```

## Multi-factor workflow

```text
requirement:
    physical-security-key-signature

resolver:
    webauthn
```

This validates the decision to implement a general resolver architecture rather than an approval-specific queue.

---

# 69. Healthcare applicability

The same mechanism can support high-value clinical/security operations.

Example:

```text
operation:
    health.break-glass-access

requirements:
    human.override-reason
    human.confirm-emergency
    identity.assurance-level
```

Response:

```text
override-reason =
    "Emergency treatment; normal authorization unavailable."

confirm-emergency = true
```

FortuneCookie retains:

- patient-context scope;
- actor;
- reason;
- policy version;
- duration;
- complete audit trail.

This is not required for the first implementation but SHOULD influence abstraction quality.

---

# 70. Implementation stages

## Stage 1 — Durable deferred request core

Implement:

- request ID;
- request persistence abstraction;
- states;
- `Allow / Deny / Wait`;
- requirements;
- polling;
- expiration;
- cancellation;
- audit events.

Acceptance criteria:

- policy can return an unsatisfied synthetic requirement;
- request enters `WAITING`;
- process can restart;
- `get(request-id)` still returns correct state.

---

## Stage 2 — Resolver framework

Implement:

- resolver trait;
- resolver registry;
- requirement lifecycle;
- fact insertion;
- reevaluation trigger;
- retry policy;
- resolver failure handling.

Provide a deterministic test resolver.

Acceptance criteria:

- resolver asynchronously satisfies requirement;
- request reevaluates;
- request transitions to allowed.

---

## Stage 3 — Human resolver

Implement:

- challenge schema;
- typed response fields;
- human responder constraints;
- response validation;
- idempotent response submission;
- fact provenance;
- human work listing.

Acceptance criteria:

- waiting request creates challenge;
- valid response satisfies requirement;
- invalid responder rejected;
- duplicate response safe;
- reevaluation succeeds.

---

## Stage 4 — WASI 0.3 async surface

Implement:

- `wait(request-id) -> future<...>`;
- request event stream;
- wake registry;
- terminal completion behavior.

Acceptance criteria:

- live caller can await request;
- human response wakes waiter;
- lost waiter does not affect request;
- second waiter can reconnect.

---

## Stage 5 — Continuity durability

Implement reference persistent store backed by Continuity.

Validate:

- host restart;
- WasmOS node restart;
- resolver restart;
- delayed response;
- concurrent response.

---

## Stage 6 — Capability derivation

Implement:

- one-shot capability issuance;
- bounded scope;
- duration constraints;
- request provenance;
- operation-hash binding.

Acceptance criteria:

- approved action receives capability;
- changed action cannot reuse capability;
- one-shot capability cannot be replayed.

---

## Stage 7 — Forge/GitHub integration

Use GitHub as the first substantial consumer.

Policy:

```text
read(*)                         allow
mutate(tegmentum/*)             allow
create-pr(external/*)           human
comment(external/*)             human
release(*)                      human
```

Use prepared actions and immutable operation hashes.

Acceptance criteria:

- agent can prepare external PR;
- agent cannot execute it directly;
- FortuneCookie produces human challenge;
- human approves;
- exact prepared PR executes;
- modified PR requires fresh authorization.

---

# 71. Test matrix

At minimum implement tests for:

### Immediate decisions

```text
allow immediately
deny immediately
```

### Deferred

```text
one missing requirement
multiple missing requirements
sequential requirements
```

### Human response

```text
valid response
wrong responder
missing field
wrong type
invalid choice
expired challenge
duplicate response
racing responders
```

### Lifecycle

```text
cancel while waiting
expire while waiting
respond racing expiration
respond racing cancellation
```

### Persistence

```text
restart while waiting
restart after response before reevaluation
restart during terminalization
```

### Async

```text
await terminal result
subscriber disconnect
reconnect waiter
multiple waiters
event stream terminal close
```

### Security

```text
guess request ID
inspect unauthorized request
answer unauthorized challenge
alter operation after approval
reuse capability
use expired capability
```

### Policy changes

```text
policy tightens while waiting
policy loosens while waiting
policy removes requirement
policy adds requirement
```

---

# 72. Example end-to-end trace

Agent asks to create an upstream pull request:

```text
T0
agent:
    authorize github.create-pr(
        bytecodealliance/wasm-tools,
        operation_hash=ABC
    )
```

FortuneCookie:

```text
T1
policy evaluation:
    human.reviewed-upstream-pr unavailable

decision:
    WAITING
```

Persistent request:

```text
T2
request = FC-913

state = WAITING

requirements:
    R1 human.reviewed = unsatisfied
    R2 human.scope = unsatisfied
```

Human resolver creates:

```text
T3
challenge = HC-522

fields:
    reviewed: confirmation
    scope: choice
```

Agent receives:

```text
T4
WAITING FC-913
```

Agent may:

```text
await wait(FC-913)
```

or terminate.

Human UI lists:

```text
T5
Pending:
    External GitHub PR
    bytecodealliance/wasm-tools
```

Human responds:

```text
T6
reviewed = true
scope = one-shot
reviewed_hash = ABC
```

FortuneCookie:

```text
T7
response persisted
requirements satisfied
reevaluate
```

Policy:

```text
T8
ALLOW

grant:
    github.create-pr
    target = bytecodealliance/wasm-tools
    operation_hash = ABC
    use_count = 1
```

FortuneCookie:

```text
T9
capability issued
request FC-913 -> ALLOWED
```

Live waiter wakes.

Disconnected caller can later:

```text
get(FC-913)
```

and observe:

```text
ALLOWED
```

GitHub executor accepts the capability only for operation `ABC`.

---

# 73. Architectural consequence

This changes FortuneCookie's conceptual model from:

```text
policy engine
```

to:

```text
capability negotiation and authorization broker
```

The complete flow becomes:

```text
principal wants authority
        │
        ▼
FortuneCookie evaluates available facts
        │
        ├── enough facts ──────────────► allow / deny
        │
        └── insufficient facts
                    │
                    ▼
             durable requirements
                    │
             resolver mechanisms
                    │
          ┌─────────┼─────────┐
          ▼         ▼         ▼
        human   credential  external
          │         │         │
          └─────────┼─────────┘
                    ▼
                new facts
                    │
                    ▼
              reevaluation
                    │
                    ▼
              capability
```

This should be treated as a core FortuneCookie abstraction rather than a GitHub-specific feature.

---

# 74. Key implementation decisions

The implementation team should preserve the following decisions unless a concrete blocker is discovered:

1. **`waiting` is a first-class authorization result.**
2. **Unavailable facts are distinct from false facts.**
3. **Human interaction is a resolver mechanism.**
4. **Human responses are typed and may contain parameters.**
5. **Responses supply facts; they do not bypass policy.**
6. **Requests are durable and identified independently of live async handles.**
7. **WASI 0.3 futures provide live completion, not durability.**
8. **WASI 0.3 streams provide live events, not the audit log.**
9. **Polling remains supported for recovery and simpler clients.**
10. **Signals reduce latency but are never required for correctness.**
11. **Reevaluation may generate additional requirements.**
12. **Authorization and external execution remain separate.**
13. **Prepared actions should be immutable and hash-bound.**
14. **Issued capabilities must be scoped to what was actually authorized.**
15. **A queue is a projection of unresolved durable requirements, not an independent source of truth.**

---

# 75. Recommended first implementation target

Do not begin with GitHub.

First implement one synthetic integration test demonstrating the complete primitive:

```text
operation:
    test:dangerous-action

policy:
    requires human.confirmed == true

authorize()
    -> WAITING(request-id)

human challenge:
    "Approve dangerous action?"
    confirmed: confirmation

submit response:
    confirmed = true

request reevaluates

wait(request-id)
    -> ALLOWED(capability)
```

Then kill and restart the FortuneCookie host between:

```text
WAITING
```

and:

```text
submit response
```

and demonstrate that the workflow still completes.

That proves the durable/async separation.

Once that passes, implement the forge/GitHub consumer.

---

# 76. Final target

The final capability should make this possible:

```text
Agent:
    I want to create an upstream PR.

FortuneCookie:
    You do not currently possess sufficient authority.

    Request FC-913 has been created.
    Human input is required.

Agent:
    await FC-913

H:
    [reviews exact diff]
    Approve once.

FortuneCookie:
    Human requirement satisfied.
    Policy reevaluated.
    One-shot capability issued.

Agent:
    execute prepared action using capability.

GitHub executor:
    operation hash matches.
    capability valid.
    execute.

FortuneCookie:
    capability consumed.
    audit complete.
```

At no point does the security architecture depend on the agent choosing to obey an instruction not to perform the action.

The agent simply does not possess the necessary authority until FortuneCookie issues it.

That is the system invariant this design is intended to establish.
