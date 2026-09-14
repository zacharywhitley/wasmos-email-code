# Elena + WasmOS: Reimagining the Client/Server Model

## Executive Summary

Elena and WasmOS should not be viewed as another full-stack web framework. They represent a new execution model in which the traditional distinction between "client" and "server" largely disappears.

Instead of building separate frontend and backend applications that communicate through REST APIs, developers build a single reactive application composed of distributed components. WasmOS determines where those components execute, while Elena maintains the reactive relationships between them.

The browser, WasmMachine, edge nodes, and server infrastructure all become different views into the same distributed operating environment.

---

## Background

Modern web development has gradually shifted most application logic into the browser.

Originally:

```
Browser
    ↓
Server Application
    ↓
Database
```

Today, many applications look more like:

```
React/Vue/Svelte Application
        ↓
REST / GraphQL APIs
        ↓
Backend Services
        ↓
Database
```

This has effectively created two independent applications:

* Browser application
* Server application

Both maintain state.

Both implement business logic.

Both must remain synchronized.

This architecture introduces continual complexity:

* State synchronization
* Hydration
* Cache invalidation
* API versioning
* Serialization
* Offline synchronization
* Duplicate validation
* Authentication boundaries

Much of modern framework development attempts to reduce these problems rather than eliminate their underlying cause.

---

## Core Principle

Instead of asking:

> How do we synchronize the client and server?

We ask:

> Why are there two applications?

There should be one application.

That application is distributed across multiple execution environments.

Execution location becomes a runtime concern rather than an architectural concern.

---

## Proposed Architecture

```
               Elena Application
        (Reactive Component Graph)
                     │
                 WasmOS Runtime
      ┌──────────────┼──────────────┐
      │              │              │
   Browser      WasmMachine     Remote Nodes
      │              │              │
      └──────────────┴──────────────┘
```

The application is represented as a graph of components.

Each component may execute:

* inside the browser
* on an edge node
* on infrastructure
* within a durable actor
* inside another WasmOS node

Movement between these environments is transparent to the application.

---

## Separation of Responsibilities

### Elena

Responsible for:

* Components
* Signals
* Reactive computation
* Rendering
* Dependency tracking
* Event handling
* Component lifecycle

Elena should not require developers to decide whether code is "frontend" or "backend."

---

### WasmOS

Responsible for:

* Component execution
* Scheduling
* Messaging
* Service discovery
* Storage
* Capability enforcement
* Component loading
* Placement
* Migration
* Resource management

---

## Continuity

Continuity enables execution migration.

Instead of:

```
Server executes
↓
HTML
↓
Browser reconstructs application
```

We have:

```
Server executes
↓
Suspend
↓
Transfer continuation
↓
Browser resumes execution
```

The application continues rather than restarting.

---

## FortuneCookie

Authorization is capability-based rather than location-based.

Instead of trusting code because it executes "on the server," authority is granted explicitly through capabilities.

Examples:

* read database
* modify order
* invoke service
* resume continuation
* migrate component

Execution placement no longer determines authority.

---

## Zenoh / Girder

Provide the distributed execution fabric.

Applications communicate through components and actors rather than manually constructed REST APIs.

---

## Browser and WasmMachine

The browser and WasmMachine should be viewed as different shells over the same runtime.

```
               WasmOS
          /               \
Browser Shell      WasmMachine Shell
```

Both interact with the same:

* filesystem
* actors
* scheduler
* messaging
* services
* reactive state

The difference is presentation, not architecture.

---

## SSH to Applications

One consequence of this architecture is that applications become first-class operating system entities.

Instead of:

```
ssh ubuntu-server
```

Users may connect directly to an application's shell.

Example:

```
ssh issues.example.com
```

Result:

```
IssueTracker>
issues list
actors ps
logs tail
jobs pending
```

This shell interacts directly with the application's live component graph rather than operating through external administration APIs.

The browser and terminal become alternative views into the same running system.

---

## Reactive Placement

Component placement should become declarative.

Developers describe execution constraints.

WasmOS determines optimal placement based upon:

* latency
* privacy
* available resources
* battery state
* locality
* policy
* cost
* connectivity

Placement becomes an optimization problem rather than application logic.

---

## State Model

State should be described semantically.

Examples:

* Local
* Session
* Durable
* Replicated
* Derived
* Secret
* Transferable

The runtime manages synchronization and placement.

Applications should not directly manage cache invalidation or network synchronization.

---

## Rendering

Rendering becomes a distributed operation.

1. Infrastructure performs initial execution.
2. HTML streams immediately.
3. Continuation transfers.
4. Browser resumes execution.
5. Components become interactive.
6. Additional computation migrates as necessary.

This preserves server rendering while eliminating hydration as a reconstruction process.

---

## Application Interfaces

Components communicate through WIT interfaces rather than manually designed REST APIs.

The runtime selects the transport.

Possible implementations include:

* local invocation
* Zenoh
* QUIC
* HTTP
* actor messaging

The application remains transport independent.

---

## Architectural Philosophy

The Elena/WasmOS architecture is based on the following principles.

* There is one application.
* Placement is an optimization.
* Components define behavior.
* Views are projections of the same runtime.
* Capabilities define authority.
* Continuations preserve execution.
* The runtime manages distribution.
* Transport is an implementation detail.

---

## Long-Term Vision

The browser is no longer the application platform.

JavaScript becomes a browser compatibility layer.

WasmOS becomes the application runtime.

Elena becomes the programming model.

Applications are no longer divided into frontend and backend.

They are distributed operating system processes that may expose multiple shells:

* graphical browser UI
* terminal UI (WasmMachine)
* automation interfaces
* component interfaces
* administrative consoles

The browser and WasmMachine become peers — two different ways of interacting with the same distributed application.

This architecture removes the traditional client/server split and replaces it with a unified runtime where execution placement is dynamic, reactive, capability-secured, and largely transparent to the application developer.
