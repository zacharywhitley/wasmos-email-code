# Vela / WasmOS Design Proposal

## Rethinking the Client/Server Model with Per-Client Application Capsules

### Overview

Traditional web architecture is built around a single server (or server farm) that serves many clients. Over time, frontend applications have become increasingly stateful while backend applications have attempted to become increasingly stateless. The result has been a large amount of synchronization machinery:

* HTTP sessions
* JWTs
* Redis session stores
* Browser state management
* Client-side caches
* Server-side caches
* REST APIs
* GraphQL layers
* Event buses
* Synchronization protocols

Much of this complexity exists simply because the execution context of a user is destroyed after every request and must be reconstructed.

The Vela/WasmOS architecture allows us to fundamentally rethink this model.

Instead of one server serving many clients, we propose:

> One logical application server (capsule) per state domain.

For most applications, the primary state domain is an individual user session.

---

## Core Principle

Every connected client receives a lightweight application capsule.

```
Browser
    │
HTTP / WebSocket / WebTransport
    │
┌─────────────────────────┐
│ Client Application      │
│ Capsule                 │
├─────────────────────────┤
│ Routes                  │
│ UI State                │
│ Working State           │
│ Subscriptions           │
│ Capability Grants       │
└─────────────────────────┘
          │
          ▼
Shared WasmOS Services
```

This capsule is not a heavyweight VM or process.

It is simply an isolated WebAssembly component instance with its own execution context.

---

## Durable State vs Working State

One of the primary design goals is to clearly separate durable state from working state.

### The Database Owns Facts

The database is the single source of truth.

It owns:

* business data
* documents
* configuration
* accounts
* transactions
* durable events

The database should be considered authoritative.

---

### The Capsule Owns Activity

The application capsule owns:

* active UI state
* subscriptions
* temporary calculations
* in-flight transactions
* cached query results
* navigation state
* workflow progress
* live collaborative cursors
* local projections

These are all transient.

They improve responsiveness but are not authoritative.

```
Database
    │
    ├── durable truth
    ├── historical record
    └── transactions
Application Capsule
    ├── working memory
    ├── cached projections
    ├── subscriptions
    ├── UI/session state
    └── behavior
```

This creates a very clean architectural boundary.

The database owns facts.
The application capsule owns activity.

---

## Why This Matters

Traditional request processing looks like:

```
HTTP Request
↓
Authenticate
↓
Load Session
↓
Read Database
↓
Perform Work
↓
Write Database
↓
Destroy Execution Context
```

Every request repeats this process.

Instead, Vela keeps the execution context alive.

```
Client
↓
Dedicated Capsule
↓
Database
```

The execution context persists naturally between requests.

---

## Shared Infrastructure

Although each client has a dedicated application capsule, infrastructure remains shared.

```
Capsule A
Capsule B
Capsule C
       │
       ▼
Shared Database
Shared Object Storage
Shared Identity
Shared AI Services
Shared Messaging
Shared Scheduler
Shared Search
```

Only application execution is isolated.

Infrastructure remains centralized.

---

## Capsule Lifecycle

Capsules should be inexpensive to create and destroy.

```
Create
↓
Active
↓
Idle
↓
Checkpoint (optional)
↓
Suspend
↓
Restore
↓
Destroy
```

Most capsules should never require full checkpointing.

Instead they can simply be recreated from:

* authenticated identity
* capability grants
* durable database state
* application version

Checkpointing becomes an optimization rather than a correctness requirement.

---

## HTTP as an Adapter

Applications should not own physical TCP listeners.

Instead, WasmOS exposes a shared network ingress.

```
Internet
↓
Shared Listener
↓
Router
↓
Application Capsule
```

Each capsule receives logical HTTP requests rather than physical sockets.

Benefits include:

* shared TLS
* shared HTTP parsing
* shared connection pools
* lower memory usage
* simplified networking

To the application it appears to own an HTTP server.

Internally the runtime multiplexes requests efficiently.

---

## Reactive Data Model

Rather than reconstructing state after every request, each capsule maintains a live projection of the data it cares about.

```
Database
↓
Subscriptions
↓
Capsule Projection
↓
UI
```

Database updates automatically refresh the capsule.

This naturally supports:

* live dashboards
* collaborative editing
* notifications
* reactive interfaces
* streaming applications

without explicit polling or synchronization layers.

---

## Security Model

Each capsule receives a minimal capability set.

```
Capsule
Can Read:
user/123
workspace/5
Can Publish:
notifications/123
Cannot Access:
other users
```

Authorization becomes structural rather than procedural.

Instead of every query remembering:

```
WHERE tenant_id = ?
```

the runtime simply never grants capabilities outside the user's security domain.

This aligns naturally with:

* Citadel
* FortuneCookie
* capability-based security
* WebAssembly component isolation

---

## Continuity Integration

Continuity makes capsules migratable.

```
Edge Server
↓
Browser
↓
Another Edge
↓
Cloud Node
```

Execution location becomes an implementation detail.

The application identity remains constant.

Possible flow:

1. User connects.
2. Capsule starts at the edge.
3. Initial page is rendered.
4. Safe components migrate into the browser.
5. Sensitive components remain server-side.
6. User disconnects.
7. Capsule suspends.
8. User reconnects elsewhere.
9. Capsule resumes near the new location.

Client and server become placement decisions rather than architectural boundaries.

---

## Scaling Model

Traditional systems ask:

> How many requests per second can this server process?

WasmOS instead asks:

> How many application capsules can this node efficiently host?

Important metrics become:

* memory per capsule
* cold-start latency
* suspend latency
* restore latency
* checkpoint size
* active vs idle ratio
* migration cost

Because compiled modules are shared, thousands — or potentially hundreds of thousands — of logical servers can coexist while sharing the same executable code.

---

## Failure Isolation

Each capsule fails independently.

```
Capsule Crash
↓
Restart Capsule
↓
Reload Durable State
↓
Continue
```

One user's failure cannot corrupt another user's execution context.

This model is compatible with actor supervision (e.g., Girder), allowing fine-grained restart policies and fault isolation.

---

## Programming Model

From the developer's perspective:

```javascript
export default defineApp({
    session: async (ctx) => ({
        workspace: await ctx.openWorkspace(),
        cart: [],
        filters: {}
    }),
    route("/projects", async (req, session) => {
        return session.workspace.projects();
    })
});
```

The developer writes code as though every user has a private application server.

Vela compiles this into:

* application capsule
* routing
* capability declarations
* serialization metadata
* suspension hooks
* placement metadata

No explicit session management is required.

---

## Relationship to the Database

The database becomes more than storage.

It becomes the durable memory of the application.

The application capsule becomes an active computational view over that durable state.

```
Database
     │
     ▼
Application Capsule
     │
     ▼
User Interface
```

This eliminates much of the accidental complexity found in modern web applications.

---

## Architectural Summary

Traditional web architecture:

```
Many Clients
↓
Shared Stateless Server
↓
Database
```

Proposed WasmOS architecture:

```
Client A ── Capsule A ──┐
                        │
Client B ── Capsule B ──┼── Shared Database
                        │
Client C ── Capsule C ──┘
```

Each capsule contains:

* behavior
* working state
* subscriptions
* cached projections
* capability grants

The database contains:

* durable state
* transactions
* historical record
* authoritative truth

---

## Design Principle

The key architectural principle is:

> A WasmOS application is not one server serving many clients. It is a collection of lightweight, isolated application capsules attached to users, sessions, or other state domains, all backed by shared platform services and a durable database.

Or, more succinctly:

> The database owns facts. The application capsule owns activity.

This separation provides a simpler mental model, clearer ownership of state, improved isolation, and a natural foundation for Continuity, reactive applications, capability-based security, and transparent execution across browser, edge, and cloud.
