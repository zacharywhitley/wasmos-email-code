# WasmOS Ecosystem Strategy: Framework-Agnostic Runtime with Vela as the Native Experience

## Overview

One of the core architectural decisions for WasmOS is that it must not depend on Vela or any other application framework. WasmOS is the runtime platform. Vela is simply the framework designed to take maximum advantage of that platform.

Rather than asking developers to abandon React, Vue, Svelte, Angular, or future frameworks, WasmOS should provide capabilities that improve all of them.

This positions WasmOS similarly to WebAssembly itself:

* WebAssembly did not replace JavaScript.
* It became a better execution environment for selected workloads.

Likewise:

* WasmOS does not replace existing UI frameworks.
* It becomes a better execution environment for modern web applications.

---

## Design Principles

### WasmOS is infrastructure.

WasmOS provides:

* Component loading
* Capability security
* Persistence
* Distributed messaging
* Scheduling
* Filesystem abstractions
* Secure storage
* Networking
* Service discovery
* Local and remote execution
* Continuity between browser/server/edge

Applications consume these services regardless of how the UI is constructed.

---

### Vela is the native application framework.

Vela is not required.

Instead, it is the opinionated framework that assumes WasmOS is available and exposes the platform as naturally as possible.

A developer choosing Vela is saying:

> "I want the framework that was designed specifically for WasmOS."

This is analogous to choosing SwiftUI on Apple platforms or ASP.NET on .NET.

---

### Existing frameworks remain first-class citizens.

React, Vue, Svelte, Angular, HTMX, Web Components, and future frameworks whose DOM model doesn't contest the mount subtree should all be able to consume WasmOS capabilities. Frameworks that DO contest it (Datastar, evaluated and dropped — see [D-007](./decisions.md#d-007--framework-adapter-fit-tiers-clean--contested--shim)) get no first-party adapter; the substrate remains available via `@wasmos/sdk` for consumers who want to hand-roll an integration.

The message is intentionally simple:

> If you like your current framework, keep using it.
>
> If you want access to WasmOS services, simply add the WasmOS runtime.

---

## Layered Architecture

```
                  Applications
     React      Vue      Svelte     Vela
        |          |         |         |
        +----------+---------+---------+
                           |
                    WasmOS Runtime
                           |
              Component Model / Services
                           |
             Browser / Server / Edge / Device
```

This keeps application architecture separate from runtime architecture.

---

## Adoption Strategy

The three adoption **layers** below describe how consumers grow into the platform. "Layer" is deliberate: it disambiguates the ecosystem-strategy stages from PLAN.md's six delivery **phases** (spec §20) and from `docs/vela-strategy.md`'s Vela product roadmap phases. Recent commit messages (`ecosystem-strategy Layer 2 …`) already use the Layer nomenclature.

### Layer 1 — Runtime SDK

Provide JavaScript libraries for existing frameworks.

Example:

```javascript
import { wasmos } from "@wasmos/sdk";
await wasmos.init();
const model = await wasmos.load("vision-model");
const result = await model.detect(image);
```

The developer does not need to understand:

* Wasmtime
* Component Model
* WIT
* Capability security
* Scheduling
* Distributed execution

They simply call APIs.

---

### Layer 2 — Framework Integrations

Build lightweight adapters for major ecosystems.

Examples:

#### React

```jsx
<WasmComponent
    module="image-processor"
    props={image}
/>
```

or

```javascript
const fs = useWasmFilesystem();
```

#### Vue

```javascript
const actor = useActor("chat");
```

#### Svelte

```javascript
const db = useDatabase();
```

The goal is to make WasmOS feel like a natural extension of each framework rather than a competing replacement.

#### Not shipped: contested-fit adapters

Not every framework earns a first-party adapter. Frameworks whose declarative binders own the same DOM subtree `@wasmos/dom-patcher` owns land in Tier 2 of [D-007](./decisions.md#d-007--framework-adapter-fit-tiers-clean--contested--shim) and get **no adapter** — every integration path there requires ceding an ergonomic that consumers picked the framework for. The substrate stays available via `@wasmos/sdk` for consumers who want to hand-roll an integration.

Concrete write-off: **Datastar** shipped as a Tier-2 adapter in `eea37b8`, was evaluated against the fit-tier audit, and was removed in `8d4f309` (`feat(datastar)!: remove Datastar adapter — contested-fit is not shipped`). See D-007's Tier 2 clause for the audit and the "closed alternatives" for why "ship with a documented workaround" was rejected.

---

### Layer 3 — Native Vela Experience

Once developers become familiar with WasmOS, offer Vela as the framework that exposes the complete platform.

Advantages include:

* Native capability model
* Durable state
* Component-oriented architecture
* Integrated deployment
* Continuity
* Browser/server symmetry
* Minimal boilerplate

The message becomes:

> If you enjoy WasmOS and are starting a new project, Vela provides the best developer experience.

---

## Browser Programming Model

Today the browser typically looks like this:

```
Browser
    |
JavaScript
    |
Framework
```

With WasmOS:

```
Browser
    |
JavaScript
    |
WasmOS
    |
Application Framework
```

The framework becomes a client of the operating system rather than implementing operating-system-like functionality itself.

---

## Unified Runtime

The same runtime should execute:

* Browser applications
* Server applications
* Edge deployments
* Embedded devices
* Standalone WasmOS instances

This means the same component can execute anywhere.

```
Browser
     \
      \
       WasmOS Runtime
      /
Server
      \
Edge
       \
Embedded
```

Execution location becomes a deployment concern rather than an application concern.

---

## Client/Server Symmetry

One long-term objective is eliminating the artificial distinction between frontend and backend.

Instead:

```
React
      \
       \
        WasmOS
       /
Server Components
```

Both browser and server become WasmOS environments capable of hosting components.

Services migrate as needed.

---

## API Philosophy

The SDK should expose simple, familiar APIs.

Example:

```javascript
const db = await wasmos.database();
const rows = await db.query(
    "select * from customers"
);
```

Not:

```
const engine = ...
const linker = ...
const store = ...
const instance = ...
```

Framework developers should never need to understand runtime internals.

---

## Ecosystem Positioning

Do not market WasmOS as:

> "The replacement for React."

Instead market it as:

> "The runtime that gives every web framework operating-system capabilities."

This dramatically lowers adoption barriers.

---

## Positioning of Vela

Vela should be presented as:

> The native application framework for WasmOS.

Not:

> The only way to build WasmOS applications.

Developers should naturally migrate toward Vela because it offers the best experience, not because other frameworks are unsupported.

---

## Benefits

### Lower adoption barrier

Existing applications can adopt WasmOS incrementally.

---

### Larger ecosystem

Every JavaScript framework becomes a potential WasmOS consumer.

---

### Better developer experience

Developers are free to choose their preferred UI framework while gaining access to WasmOS capabilities.

---

### Long-term migration path

Many developers will naturally migrate to Vela after becoming familiar with the runtime, but migration is optional rather than mandatory.

---

## Guiding Principle

> WasmOS is the platform.
>
> Vela is the first-party framework.
>
> The success of WasmOS should never depend on the success of Vela.

Instead, Vela should succeed because WasmOS provides capabilities that no traditional frontend framework was designed to expose.

One implication of this strategy is that the first public deliverable does not need to be Vela. It could instead be a polished JavaScript SDK (`@wasmos/sdk`) with adapters for React, Vue, and Svelte. That lets developers begin using WasmOS immediately, while Vela can mature as the framework that fully embraces the platform rather than serving as the initial adoption gate.
