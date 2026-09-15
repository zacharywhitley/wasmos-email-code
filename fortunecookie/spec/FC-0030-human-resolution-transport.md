# FC-0030 — Human Resolution Transport

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** FC-0004, FC-0009, FC-0011, FC-0029
- **Enables:** Transport-agnostic delivery of human authorization challenges + authenticated response paths, without embedding transport concerns into FortuneCookie's authorization core.

## Change Log

- **0.1** (2026-09-14) — Initial. Separates *notification delivery* from *authorization response*, introduces `human-contact` (deliver-side) and `human-response` (respond-side) as distinct WIT surfaces, and defines the principal → contact-endpoint indirection so policy references identities rather than transports.

## Metadata

- **Target:** FortuneCookie / WasmOS
- **Primary implementation language:** Rust
- **Component interface:** WIT / WebAssembly Component Model
- **Async baseline:** WASI 0.3
- **Audience:** FortuneCookie and WasmOS implementers, transport-adapter authors

---

# 1. Summary

FC-0029 §35 introduces `HumanResolver` as one implementation of the resolver protocol, but it deliberately does **not** specify how a challenge reaches a human or how the human's response reaches FortuneCookie. That gap is what FC-0030 fills.

The core insight is that **delivery and response are two independent channels**. Getting a notification in front of a human ("your attention is requested") is best-effort, and can travel over any convenient transport — WasmOS push, WebPush, CLI, email, Slack. Actually authorizing an action is separate: it flows over an authenticated response channel where the human proves who they are, FortuneCookie validates the response against the challenge, and durable state updates.

Keeping the two channels distinct means:

- FortuneCookie never has to know about email, Slack, or any specific transport.
- The notification isn't the authority — a magic URL in a Slack message cannot constitute approval.
- Notification delivery success does not imply authorization success. The request stays `Waiting` until an authenticated response arrives.
- The durable queue (FC-0029 §45) is authoritative; contact mechanisms merely attract the human's attention.

## 1.1. What FC-0030 adds on top of FC-0029

| Concern | FC-0029 | FC-0030 |
| ------- | ------- | ------- |
| The `Waiting` outcome + durable request | ✅ | — |
| `HumanResolver` as a resolver-protocol implementation | ✅ | — |
| Challenge schema (typed fields, provenance) | ✅ | — |
| **How the challenge reaches a human** | — | ✅ |
| **How the human's response reaches FortuneCookie** | — | ✅ |
| **How policy references an identity without pinning a transport** | — | ✅ |

FC-0030 is additive; a FortuneCookie deployment can implement FC-0029 with a synchronous in-process human UI (no transport layer) and add FC-0030 later without touching authorization semantics.

---

# 2. Design principles

## 2.1. Delivery is not authorization

A notification exists to draw a human's attention. It never carries the authority to approve. Concretely, a Slack message shaped like:

```text
https://fc/approve?id=123&token=SECRET
```

where clicking the URL constitutes approval is **explicitly out of scope**. The correct shape is:

```text
Authorization requested

Agent: Claude Code
Action: Create external pull request
Target: bytecodealliance/wasm-tools

Request: FC-913

[Review]
```

`[Review]` opens an authenticated FortuneCookie-capable client. The client authenticates the human, fetches the typed challenge from FortuneCookie, and — only after the human interacts with the trusted UI — submits an authenticated response.

## 2.2. Identity is not location

Policy should reference identities:

```text
require response from principal:zach
require response from role:release-manager
```

It should not reference contact addresses:

```text
send email to zach@example.com   ❌
send Slack DM to @zach            ❌
```

The mapping from identity to contact endpoint(s) is a separate concern owned by the **principal resolver** and its **contact resolver** counterpart. This preserves FC-0029's property that policy is about *who* must satisfy a requirement, not *how* they are reached.

## 2.3. Persistence is authoritative; contact is best-effort

Continuity + FortuneCookie's durable authorization request (FC-0029 §45) is the source of truth. Contact mechanisms are opportunistic — they may drop packets, arrive late, or fail entirely without changing correctness. When Zach's phone is offline:

```text
deliver(HC-522) → delivery-failed
```

the request remains `Waiting`. When Zach opens the FortuneCookie UI the next day:

```text
list-human-work(principal:zach)
```

returns:

```text
FC-913  External GitHub PR  Waiting 8h 14m  Expires in 15h 46m
```

FC-0030 therefore does **not** need guaranteed message delivery. This is a real simplification.

## 2.4. `human` is one resolver class among many

At the deepest layer FortuneCookie does not need to know what a "human" is. It needs an authenticated principal who is authorized to satisfy a specific requirement. `human` is a resolver class that imposes particular provenance requirements (interactive UI, human-readable rendering, per-challenge session binding). The same architecture generalises to requirements satisfiable by another service, another agent, an HSM, a role-quorum, or a multi-signature.

This keeps FC-0029's `Resolver` trait unchanged; FC-0030 defines the human-specific implementation.

---

# 3. Architecture

## 3.1. End-to-end flow

```text
                FortuneCookie
                     │
        requires human response
                     │
                     ▼
              Human Resolver           ── satisfies FC-0029 Resolver trait
                     │
      "who may answer this challenge?"
                     │
                     ▼
             Principal Resolver
                     │
              eligible humans
                     │
                     ▼
              Contact Resolver
                     │
           "how do I reach them?"
                     │
                     ▼
             Contact Endpoint         ── transport-specific adapter
                     │
                deliver challenge
                     │
                     ▼
                   Human
                     │
              authenticated
                response
                     │
                     ▼
        Human Response Endpoint      ── validates + persists
                     │
                     ▼
        FortuneCookie reevaluation   ── per FC-0029 §21
```

## 3.2. Two signaling planes

The transport splits cleanly into two directions with different guarantees:

**Machine → human:**
- Best-effort contact notification.
- Durable human work queue as the fallback.

**Human → machine:**
- Authenticated FortuneCookie response.
- Durable request state change (§ FC-0029 §46 state machine).
- Future/stream wakeup (§ FC-0029 §21 live-view surface).

The asymmetry is intentional: outgoing notifications tolerate loss, incoming responses do not.

---

# 4. WIT interfaces

**Status: LANDED 2026-09-14.** All three packages
(`fortunecookie:human-contact@0.1.0`,
`fortunecookie:human-response@0.1.0`,
`fortunecookie:contact-registry@0.1.0`) are materialised under
`fortunecookie/wit/{human-contact,human-response,contact-registry}/`.
Each parses standalone via `wasm-tools component wit`; cross-package
`use` references pin the `@0.1.0` version. The `wit-deps-link`
Makefile target materialises the symlinks each package needs under
its `deps/` directory. Wasmtime host-trait plumbing for these
interfaces is deferred alongside the FC-0029 authorization-request
surface — see FC-0029 implementation plan §4 for the current status.

## 4.1. `fortunecookie:human-contact` — delivery-side

```wit
package fortunecookie:human-contact@0.1.0;

interface human-contact {
    use fortunecookie:human/human.{challenge};

    resource endpoint {
        /// Deliver a challenge notification to a contact endpoint.
        /// Success means the challenge was successfully handed to
        /// a transport mechanism, NOT that the human has responded.
        deliver: async func(challenge: challenge)
            -> result<delivery-receipt, delivery-error>;
    }

    record delivery-receipt {
        /// Transport-assigned identifier for this delivery attempt.
        /// Used to correlate delivery-side observability with the
        /// authorization request. Opaque to FortuneCookie.
        delivery-id: string,
        /// Wall-clock timestamp the transport reports as the moment
        /// the notification was accepted. May be earlier than the
        /// moment the human actually sees it.
        delivered-at: u64,
    }

    variant delivery-error {
        /// Endpoint could not be reached (network, offline device,
        /// transport-service outage). Retryable.
        unreachable(string),
        /// Endpoint rejected the delivery for policy reasons
        /// (rate-limited, user-blocked, quiet-hours). Not retryable
        /// against the same endpoint without operator intervention.
        rejected(string),
        /// Endpoint refused the request payload (malformed challenge,
        /// unsupported challenge-field type). Bug in the caller.
        malformed(string),
    }
}
```

## 4.2. `fortunecookie:human-response` — response-side

```wit
package fortunecookie:human-response@0.1.0;

interface human-response {
    use fortunecookie:human/human.{challenge, challenge-id, response};

    /// Fetch the typed challenge for a request the caller is
    /// authorized to answer. Callers authenticate through the
    /// hosting environment (WasmOS session, browser attestation,
    /// CLI keypair) before invoking this. FortuneCookie verifies
    /// the caller principal against the request's eligible-
    /// responders set before returning.
    get-challenge: async func(id: challenge-id)
        -> result<challenge, response-error>;

    /// Submit an authenticated response. FortuneCookie performs the
    /// FC-0029 §26 authenticate → authorize → validate → persist →
    /// facts → satisfy → reevaluate sequence. The returned
    /// response-result carries the reevaluation outcome (Allow /
    /// Deny / Waiting on other requirements) so a UI can update
    /// without a second round-trip.
    respond: async func(response: response)
        -> result<response-result, response-error>;
}
```

Both interfaces are opaque to their transport. WasmOS exposes them locally through a Vela WIT binding; remote clients (browser, phone) reach the same interfaces through WasmOS's transport layer. The underlying transport can evolve without changing FortuneCookie semantics.

## 4.3. `fortunecookie:contact-registry` — the identity → endpoint map

```wit
package fortunecookie:contact-registry@0.1.0;

interface contact-registry {
    use fortunecookie:types/types.{principal};

    /// A single endpoint capable of receiving challenge deliveries.
    /// `transport` is an opaque scheme identifier ("wasmos", "webpush",
    /// "email", "slack", ...); `address` is the transport's own
    /// addressing (e.g. a WasmOS session id, a WebPush subscription).
    /// FortuneCookie never parses `address`.
    record contact-endpoint {
        transport: string,
        address: list<u8>,
        /// Optional caller-facing label. UI hint only.
        label: option<string>,
    }

    /// Enumerate a principal's endpoints in preference order. The
    /// resolver picks whichever policy dictates — primary,
    /// broadcast-all, first-that-accepts, or challenge-class-
    /// specific overrides.
    list-endpoints: async func(principal: principal)
        -> result<list<contact-endpoint>, registry-error>;

    /// Expand a role or group reference into the concrete set of
    /// principals eligible to satisfy a role-based challenge. Called
    /// before endpoint enumeration when the challenge requires
    /// `role:release-manager` rather than `principal:zach`.
    resolve-eligible: async func(reference: principal-reference)
        -> result<list<principal>, registry-error>;
}
```

---

# 5. Bootstrap: FortuneCookie authorizes access to its own response endpoint

The response endpoint is itself a capability. Callers of `human-response.respond(...)` need permission to answer a specific request. FortuneCookie can (and should) issue that permission using its own authorization machinery, hash-bound to the specific request:

```text
capability = fortunecookie.respond(HC-522)   ── one-shot, scoped to HC-522
```

not:

```text
capability = fortunecookie.respond(*)         ❌ blanket authority
```

This preserves FC-0029's principle that capabilities bind to `operation_hash + policy_version` (FC-0029 §30, §32, §33). A stolen response-endpoint capability grants the ability to respond to *one* challenge, not the ability to answer arbitrary future ones.

The bootstrap sequence when a human opens the UI:

```text
1. human-client authenticates the human against WasmOS/browser
2. human-client presents the authenticated principal to FortuneCookie
3. FortuneCookie checks the request's eligible-responders set
4. FortuneCookie issues a challenge-specific capability for `respond(HC-522)`
5. human-client fetches the typed challenge (get-challenge)
6. human interacts with the trusted UI
7. human-client submits the response (respond)
8. FortuneCookie runs its authenticate → validate → persist chain
```

Steps 3-4 are themselves an authorization decision. FortuneCookie is fully general with respect to its own admission semantics.

---

# 6. Contact resolution

## 6.1. Registry shape

A principal's contact registry entry is a rank-ordered list of endpoints plus optional per-endpoint metadata:

```text
principal: zach

endpoints:
    - transport: wasmos     address: <session-id>       label: "MBP"
    - transport: webpush    address: <subscription>     label: "Phone"
    - transport: cli        address: <ed25519-pubkey>   label: "workstation"
    - transport: email      address: <mailbox>          label: "primary"
```

The registry itself is a service, not a static file — real deployments will back it with WasmOS's identity store or an external directory. The registry's storage shape and lifecycle are out of scope for FC-0030; only the WIT surface in §4.3 is normative.

## 6.2. Delivery strategy

The `HumanResolver` (FC-0029) invokes `list-endpoints`, then dispatches to a **delivery strategy** which chooses among:

- **Primary-only** — deliver to the first endpoint; escalate on `unreachable`.
- **Broadcast-all** — deliver to every endpoint concurrently; first response wins.
- **Challenge-class-scoped** — high-severity challenges (destructive actions, financial thresholds) may require multi-endpoint confirmation.

The strategy is policy-driven, not a fixed FortuneCookie behaviour. Deployments configure it per challenge class or per request. Default is primary-only with automatic escalation to the next endpoint after a configurable timeout (challenge expiry / N).

## 6.3. Role and quorum expansion

When a request requires `role:release-manager`, the resolver calls `resolve-eligible` first, then enumerates endpoints for each returned principal. Delivery strategy then applies across the set — a role-quorum requirement (e.g., "two of any three release-managers must approve") composes cleanly on top of the same primitives without changes to the transport layer.

---

# 7. Interaction with FC-0029

FC-0030 fits into FC-0029's Phase graph as follows:

| Phase | FC-0029 lands | FC-0030 lands |
| ----- | ------------- | ------------- |
| 0 (MVP) | `Wait` outcome, `RequestId`, `DeterministicResolver`, memory store, restart test | — (nothing needed to prove FC-0029 shape) |
| 1 | WIT boundary for authorization requests | — |
| 2 | WASI 0.3 async `wait()` / `subscribe()` | `human-response` surface (get-challenge / respond) |
| 3 | `HumanResolver` proper | `human-contact` surface (delivery), `contact-registry`, delivery strategy |
| 4 | Continuity-backed store | — (contact registry may share Continuity, or not) |
| 5 | Hash-bound capability issuance | Bootstrap: FortuneCookie authorizes access to its own response endpoint (§5) |

Notably: **Phase 3's `HumanResolver` in FC-0029 gains a required dependency on FC-0030's `human-response` interface but is not blocked by `human-contact` or the registry.** A deployment can ship Phase 3 with a hard-coded delivery adapter and a hard-coded eligible-responders set, then peel those out into the FC-0030 WIT surfaces incrementally.

## 7.1. New crates (additive to the FC-0029 implementation plan)

| Crate                              | Purpose                                                                                                         | Status |
| ---------------------------------- | --------------------------------------------------------------------------------------------------------------- | ------ |
| `fc-human-contact`                 | `human-contact` WIT bindings + `ContactEndpoint` trait for adapters.                                             | Phase 3 ✓ MVP |
| `fc-human-response`                | `human-response` WIT bindings + host-side implementation delegating to `fc-authz-manager` (FC-0029 §75).         | Phase 3 ✓ MVP |
| `fc-contact-registry`              | `contact-registry` WIT bindings + reference `MemoryContactRegistry` for tests.                                   | Phase 3 ✓ MVP |
| `fc-contact-adapter-wasmos`        | WasmOS-session delivery adapter. POSTs to a WasmOS runtime session-push endpoint via `reqwest`.                  | Phase 3 ✓ MVP (sink + `WasmosTransport::Api`) |
| `fc-contact-adapter-webpush`       | WebPush RFC 8030 delivery adapter (application-server side; the browser subscription is out of scope).           | Phase 3 ✓ MVP (sink + `WebPushTransport::Http`) |
| `fc-contact-adapter-cli`           | CLI notification adapter (writes to a control socket + emits a desktop notification).                            | Phase 3 ✓ MVP (sink + `CliTransport::Local`) |
| `fc-contact-adapter-email`         | SMTP delivery adapter. Rendering + template selection is a separate module.                                      | Phase 3 ✓ MVP (sink + `EmailTransport::Smtp`) |
| `fc-contact-adapter-slack`         | Slack (Web API) delivery adapter. Same rendering separation.                                                     | Phase 3 ✓ MVP (sink + Slack `chat.postMessage`) |
| `fc-delivery-strategy`             | Primary / broadcast-all / quorum strategies. Policy-driven selection.                                            | Phase 3 ✓ MVP |

**MVP status legend.** "✓ MVP" means the crate compiles + tests pass in-tree with the Rust core of FC-0030's contract wired end-to-end (see the `fc-resolver-human` acceptance test). Every adapter ships an in-memory `Sink` variant that exercises the sanitized §8.1 payload path, and — as of this pass — every network adapter also ships a real transport:

- **WebPush** — `WebPushTransport::Http` builds an RFC 8291 message via the `web-push` crate (VAPID JWT + ECDH P-256 + AES-128-GCM), then POSTs through the workspace `reqwest` client on rustls. The bundled isahc/hyper clients that ship with `web-push` are disabled via `default-features = false` so no OpenSSL / curl leak into the build graph. The encrypted body carries only the sanitized `WebPushDelivery` projection; the plaintext prompt cannot appear in the wire body by construction.
- **Email** — `EmailTransport::Smtp` delegates to `lettre::AsyncSmtpTransport` on rustls (`tokio1-rustls-tls` + `webpki-roots` + `ring`); supports both submission (587 STARTTLS) and implicit-TLS (465). Rendered subject + body follow §8.1 (no challenge body, no capability material).
- **Slack** — `SlackTransport::Api { client, base_url, token }` POSTs the sanitized Block-Kit payload to Slack `chat.postMessage` via `reqwest` (rustls-tls-native-roots + json). Adapter unit tests use `wiremock` to assert the wire body carries only `channel` + `blocks` — the challenge prompt, bearer token, and capability material stay out of it.
- **WasmOS** — `WasmosTransport::Api` POSTs the sanitized delivery to a WasmOS runtime session-push endpoint via `reqwest`. Configurable URL + bearer token; ships with the WasmOS distribution.
- **CLI** — `CliTransport::Local { socket_path, notify_command }` writes the sanitized `CliDelivery` projection as a single JSON line to a caller-supplied Unix domain socket (an operator-run `fc --listen` daemon), then fires an optional external desktop-notification command (`notify-send`, `terminal-notifier`, a wrapper script). The control-socket write is the primary channel; a missing socket surfaces as `DeliveryError::Unreachable`. The notification command is best-effort — a non-zero exit is logged but does NOT fail the delivery; only if BOTH channels fail is the whole delivery reported as `Unreachable`. argv carries only the action-class label and a fixed static message (argv is world-readable via `ps` on most Unix hosts, so the challenge prompt and any capability material stay out of it). Non-Unix hosts fall through a graceful `Unreachable` branch; the sink variant still works for tests and demos.

Each network real transport has at least one `wiremock`-based test verifying the wire shape and one negative-path test verifying the vendor error envelope is mapped to `DeliveryError::Rejected`. The CLI real transport is exercised by three Unix-only tests: a live-socket write with sanitisation assertions, a missing-socket → Unreachable path, and a failing-notify-command → delivery-still-Ok path.

The response side is a single interface with one implementation; delivery is the plural side. This mirrors the design principle that **one authenticated response channel** faces **many notification transports**.

---

# 8. Security considerations

## 8.1. Notification payload

The notification MUST NOT carry:

- Bearer tokens, response capabilities, or any secret used later as authority.
- The full challenge body when the challenge contains sensitive material. Include only the minimum needed to draw attention (agent name, action class, request id, expiry).
- Deep-linked URLs that constitute authorization when opened.

The notification MAY carry:

- Request id, action class, requester identity, expiry — the same fields an unauthenticated observer could see from the audit log (FC-0029 §58).
- A link that opens the authenticated FortuneCookie client, provided the link itself grants nothing without authentication.

## 8.2. Response channel authentication

The response channel MUST authenticate the responder before accepting a submission. Authentication is transport-appropriate: WasmOS-session tokens, browser WebAuthn attestation, CLI keypair signature. The `human-response.respond` implementation MUST reject unauthenticated calls and MUST verify the authenticated principal against the request's eligible-responders set (FC-0029 §12 provenance).

## 8.3. Notification-transport compromise

Assume any single notification transport is compromised. The attacker gains:

- The notification content — bounded by §8.1 to a request id, action class, and expiry.
- The ability to send fake notifications — a denial-of-attention attack, not an authorization attack.

The attacker does NOT gain:

- The ability to answer challenges — that requires authenticating on the response channel.
- The ability to observe the durable authorization state — the queue is behind the response channel's authentication.

This is the payoff for keeping delivery and response separate.

## 8.4. Endpoint enumeration

`list-endpoints` returns identifiers a compromised principal-resolver could use to spam a human. Rate-limiting and per-transport quiet-hours belong at the delivery adapter, not FortuneCookie. Registry writes MUST themselves be an authorization decision — a stolen registry-write capability lets an attacker redirect challenge notifications, which is a lateral-movement primitive worth denying at the source.

## 8.5. Response replay

Every response carries the challenge id + a per-response nonce; FortuneCookie's persistence layer (FC-0029 §26) enforces single-shot semantics keyed on the challenge id. A replayed response is idempotent (already-satisfied) rather than accepted-again.

---

# 9. Open questions

- **Registry ownership.** Does the contact registry live in Continuity (shared with authorization state), in WasmOS's identity store, or in a first-party service? The interface (§4.3) is neutral but the deployment story affects failure modes.
- **Endpoint discovery.** How does a new principal register their first endpoint? Bootstrap requires an out-of-band channel; the shape of that bootstrap is not specified here.
- **Cross-endpoint deduplication.** If a broadcast strategy delivers to three of a principal's endpoints and two accept, does the second acceptance cancel the first's notification? Belongs to the delivery strategy, not the transport primitive.
- **Rendering.** Challenge-to-notification rendering (turning a typed challenge into "Agent: Claude Code, Action: Create external PR, ...") is a distinct concern. FC-0030 assumes the delivery adapter has a rendering module; a future FC-* may specify the rendering contract.

---

# 10. Referenced work

- FC-0004 §Standard WIT Interfaces — the pattern for adding a new package alongside existing ones.
- FC-0009 §Capability Grant Model — the shape of the challenge-specific capability §5 issues.
- FC-0011 §Standard Capability Vocabulary — where the new response capability would eventually be registered.
- FC-0029 §35 (`HumanResolver`), §21 (WASI 0.3 async view), §26 (authenticate → validate → persist), §45 (durable store), §46 (state machine), §58 (audit events).
