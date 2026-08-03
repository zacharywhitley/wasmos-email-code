# Vela Architecture and JavaScript Integration

## Design Proposal for Implementation

### Overview

Vela is the application framework for WasmOS. It occupies the same role that SvelteKit plays for Svelte or Next.js plays for React, but is designed around a fundamentally different execution model.

Instead of separating applications into a browser frontend and a server backend connected by HTTP APIs, Vela treats an application as a collection of components that execute wherever their capabilities and data are available.

The browser and server become different execution environments for the same application rather than different applications.

---

## Goals

The primary goals of Vela are:

* Make WasmOS approachable for web developers.
* Preserve compatibility with existing JavaScript development practices.
* Remove the artificial client/server boundary.
* Allow applications to migrate naturally toward WebAssembly without requiring a rewrite.
* Support multiple implementation languages through the WebAssembly Component Model.

---

## Overall Architecture

```
Application
    │
    ▼
Vela
    ├── Routing
    ├── Rendering
    ├── Reactive State
    ├── Data Loading
    ├── Actions
    ├── Continuity
    ├── Packaging
    ├── Deployment
    └── Tooling
    │
    ▼
WasmOS
    ├── Components
    ├── Capabilities
    ├── Storage
    ├── Actors
    ├── Scheduling
    ├── Networking
    └── Distributed Runtime
```

Unlike traditional web frameworks, Vela does not assume a permanent distinction between browser and server.

Components may execute:

* in the browser
* on an edge node
* on a server
* inside WasmMachine
* inside a CLI
* anywhere WasmOS executes

---

## Browser-First JavaScript

One of the most important architectural decisions is that browser JavaScript should remain browser JavaScript.

Developers should not need to learn Rust or WebAssembly to build Vela applications.

Nor should they need an embedded JavaScript engine.

Instead, Vela exposes WasmOS through a native browser JavaScript API.

```
Browser JavaScript
        │
        ▼
Vela Runtime API
        │
        ▼
Browser-hosted WasmOS
        │
        ▼
Wasm Components
```

This provides an experience that feels completely natural to web developers.

Example:

```javascript
import { db, invoke } from "@vela/runtime";
const users = await db.query(
    "select * from users"
);
await invoke("example:billing/checkout", {
    customerId: 42
});
```

From the developer's perspective these are ordinary asynchronous JavaScript APIs.

Internally they are translated into capability-controlled WIT component calls.

---

## Mohabi

Mohabi has a different purpose.

Mohabi is not the primary way to build Vela applications.

Instead it exists to allow JavaScript itself to become a deployable WasmOS component.

Examples include:

* reusable business logic
* plugins
* sandboxed extensions
* portable libraries
* JavaScript actors
* JavaScript services
* dynamically supplied customer logic

Example:

```javascript
import { component } from "@mohabi/component";
export default component({
    async calculateInvoice(input, host) {
        const tax = await host.sql.query(
            "select rate from tax where region = ?",
            [input.region]
        );
        return {
            total:
                input.subtotal *
                (1 + tax[0].rate)
        };
    }
});
```

Mohabi produces a normal WebAssembly component.

```
JavaScript
      │
      ▼
Mohabi
      │
      ▼
WebAssembly Component
      │
      ▼
WasmOS
```

This is fundamentally different from ordinary browser JavaScript.

---

## Two JavaScript Programming Models

Vela intentionally supports two JavaScript execution models.

### 1. Browser JavaScript (default)

Runs directly inside the browser.

Uses native browser JavaScript.

Uses the Vela Runtime API.

Ideal for nearly all application development.

```
Browser JS
      │
      ▼
@vela/runtime
      │
      ▼
WasmOS
```

---

### 2. Mohabi Components

Runs as a WebAssembly component.

Can execute anywhere WasmOS executes.

Ideal for:

* portable business logic
* plugins
* distributed actors
* reusable services
* server-side execution
* edge execution

```
JavaScript
      │
      ▼
Mohabi
      │
      ▼
WebAssembly Component
      │
      ▼
WasmOS
```

This distinction keeps the common case extremely simple while preserving maximum flexibility.

---

## Runtime Packages

The JavaScript API should be divided into three packages.

### @vela/runtime

Universal WasmOS services.

```javascript
import {
    db,
    files,
    state,
    actors,
    invoke,
    network,
    capabilities
} from "@vela/runtime";
```

Responsibilities include:

* database access
* actors
* files
* capabilities
* networking
* component invocation
* durable state
* messaging

---

### @vela/web

Browser-specific functionality.

```javascript
import {
    route,
    navigate,
    form,
    signal,
    resource,
    component
} from "@vela/web";
```

Responsibilities include:

* routing
* browser navigation
* forms
* reactive resources
* browser integration
* rendering helpers

---

### @vela/dev

Development tooling.

```javascript
import {
    inspect,
    trace,
    watchState
} from "@vela/dev";
```

Responsibilities include:

* debugging
* tracing
* runtime inspection
* capability visualization
* hot reload support

---

## WIT Code Generation

Component interfaces should generate strongly typed JavaScript bindings.

Example WIT world:

```
billing.wit
```

Generated API:

```javascript
import { Billing } from "./generated/billing.js";
const receipt =
    await Billing.checkout({
        customerId,
        items
    });
```

Developers interact with normal JavaScript while maintaining strongly typed component interfaces.

---

## Execution Placement

One of Vela's goals is making execution location mostly invisible.

Normal code should simply invoke components.

```javascript
await invoke(
    "example:search/query",
    input
);
```

The runtime decides where execution occurs.

Possible locations include:

* browser
* edge
* server
* local WasmMachine
* distributed cluster

---

## Explicit Placement

Applications may optionally override placement.

```javascript
await invoke(
    "example:search/query",
    input,
    {
        placement: "browser"
    }
);
```

or

```javascript
await invoke(
    "example:search/query",
    input,
    {
        placement: "edge",
        region: "us-east"
    }
);
```

or

```javascript
export const execution = {
    preferred: "browser",
    fallback: "server",
    movable: true
};
```

Placement should remain optional.

The overwhelming majority of developers should never need to think about where code executes.

---

## Routing

Vela should use filesystem routing similar to modern web frameworks.

```
routes/
    index/
    users/
        [id]/
            page.js
            loader.js
            actions.js
            layout.js
```

Unlike traditional frameworks, loaders and actions are simply WasmOS component entry points.

They may execute anywhere.

---

## Rendering

Rendering should support:

* server-side rendering
* browser rendering
* resumability through Continuity
* progressive rendering
* streaming
* partial updates

Hydration should be treated as a compatibility mechanism rather than the preferred execution model.

The preferred model is:

1. render
2. serialize execution state
3. resume execution inside browser-hosted WasmOS

---

## State

State should expose a single programming model regardless of implementation.

Possible storage backends include:

* browser memory
* browser storage
* durable objects
* databases
* CRDTs
* replicated state
* consensus-backed state

Developers should interact with a unified abstraction rather than individual storage technologies.

---

## Deployment

Vela applications should package for multiple targets without code changes.

Initial targets include:

* Browser
* Static Hosting
* WasmOS Server
* Cloudflare Workers
* Durable Objects
* WasmMachine
* WasmOS Cluster
* Unikernel deployments

Deployment target selection should be a build concern rather than an application concern.

---

## Development Experience

The intended experience should resemble modern JavaScript tooling.

```
npm create vela
cd my-app
npm run dev
```

or eventually:

```
vela create
vela dev
vela build
vela deploy
vela inspect
vela ssh my-app
```

The framework should provide:

* hot reload
* state preservation
* route inspection
* capability tracing
* execution visualization
* distributed debugging
* browser/server execution diagnostics

---

## Adoption Strategy

The migration path should be incremental.

### Stage 1

Developers write ordinary JavaScript.

```
Browser JS
↓
@vela/runtime
↓
WasmOS
```

No WebAssembly knowledge required.

---

### Stage 2

Developers begin consuming existing Wasm components.

```
Browser JS
↓
Rust Component
Java Component
C++ Component
```

---

### Stage 3

Performance-critical portions move into native components.

Application code remains JavaScript.

---

### Stage 4

Developers optionally create JavaScript Wasm components using Mohabi.

```
JavaScript
↓
Mohabi
↓
WebAssembly Component
```

This supports plugins, portable services, distributed actors, and reusable business logic without changing the application architecture.

---

## Guiding Principles

1. Browser JavaScript remains first-class. Developers should not need Mohabi for ordinary application development.
2. Mohabi is an optional component authoring tool. It exists for writing JavaScript as WasmOS components, not for replacing the browser's JavaScript engine.
3. Execution location is an implementation detail. Applications should not be structured around a browser/server split.
4. Components communicate through WIT-defined interfaces. JavaScript bindings should be generated automatically.
5. Continuity replaces hydration wherever possible. Applications should resume execution rather than reconstruct it.
6. Incremental adoption is a core design goal. Existing JavaScript developers should be able to adopt Vela immediately and gradually introduce WebAssembly components only where they provide clear value.

## Summary

Vela should position itself as the universal application framework for WasmOS. Its core promise is to preserve the familiar JavaScript development experience while replacing the traditional client/server architecture with a unified, component-oriented execution model.

For most developers, Vela applications will look and feel like modern JavaScript applications. The difference lies beneath the surface: instead of targeting a browser plus a collection of HTTP APIs, they target WasmOS directly. WebAssembly components — whether written in Rust, Java, C++, or JavaScript via Mohabi — become implementation details that can be introduced incrementally as applications evolve, rather than prerequisites for getting started.

---

## Resolved Design Decisions

### `@vela/runtime` is async-first

Every runtime call that crosses into a WasmOS component (or that could later be relocated to a component) returns a `Promise`. Rationale: WIT calls under JSPI are suspending, and forcing them through a synchronous surface would either block the main thread on every capability check or require an embedded JS engine on the browser side to bridge the sync/async gap. The performance cost of sync-over-async is not acceptable.

Consequence for ergonomics: `await` on most `@vela/runtime` operations, including reads. Framework-level helpers may wrap common patterns (e.g. reactive `$state` derivations that hide the `await` inside the reactive layer), but the underlying API stays async.

Where sync surfaces are unavoidable (Elena signal reads, DOM property accessors), those stay sync and read from an in-memory projection that the async layer maintains — same "database owns facts, capsule owns activity" split the capsules doc describes, applied at the runtime-API scale.
