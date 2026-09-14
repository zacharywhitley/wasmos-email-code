# WasmMachine VS Code Integration

## Overview

Rather than building a VS Code integration specifically for Vela, we will build a generic WasmMachine development backend that any application framework (including Vela) can leverage.

This follows the same architectural philosophy as WasmOS itself: build foundational infrastructure once and allow higher-level systems to compose on top of it.

The resulting architecture looks like:

```
+--------------------------------------------------+
|                  VS Code                         |
+--------------------------------------------------+
                    │
                    │
      WasmMachine VS Code Extension
                    │
                    │
      WasmMachine Development Protocol (WMDP)
                    │
                    │
+--------------------------------------------------+
|                WasmMachine                       |
|--------------------------------------------------|
| Shell │ Filesystem │ Services │ Debug │ Deploy   |
+--------------------------------------------------+
                    │
                    │
+--------------------------------------------------+
|                    WasmOS                        |
|--------------------------------------------------|
| Runtime │ Scheduler │ Storage │ Security │ IPC   |
+--------------------------------------------------+
```

The important architectural decision is:

> VS Code connects to a WasmMachine, not directly to WasmOS.

WasmOS is the operating system. WasmMachine is the computer.

---

## Design Goals

The backend should make a WasmMachine feel like a first-class remote development target.

A developer should be able to:

* Browse files
* Edit code
* Run terminals
* Debug applications
* Inspect services
* Monitor logs
* Deploy components
* Manage capabilities
* Work locally or remotely with no workflow changes

The experience should be analogous to:

* VS Code Remote SSH
* Dev Containers
* WSL

except that the target is a WasmMachine rather than Linux.

---

## Design Philosophy

A WasmMachine is the primary abstraction presented to developers.

Developers think in terms of machines:

> "Connect to my development machine."

not

> "Connect to the Wasm runtime."

Similarly:

* Linux exposes SSH
* Kubernetes exposes an API Server
* Docker exposes a daemon

WasmMachine should expose a development interface.

---

## WasmMachine Development Protocol (WMDP)

The VS Code extension communicates using a dedicated protocol.

Example endpoints:

```
machine://localhost
machine://customer-portal-dev
machine://production-api
machine://edge-us-east
```

The protocol should be transport-independent.

Possible transports include:

* WebSocket
* HTTP/3
* QUIC
* Unix Domain Sockets
* Named Pipes

The protocol should be capable of operating over secure overlays such as WireGuard without modification.

---

## Core Services

### 1. Filesystem

Expose the WasmMachine filesystem using the VS Code FileSystemProvider interface.

Operations:

```
open()
read()
write()
rename()
delete()
watch()
stat()
list()
```

Typical layout:

```
/
home/
apps/
components/
services/
data/
logs/
tmp/
system/
```

The filesystem represents the actual machine state rather than a local checkout.

---

### 2. Integrated Terminal

The VS Code terminal connects to the WasmMachine shell.

Example:

```
developer@machine:~$
```

Supported commands might include:

```
ls
cd
cat
ps
logs
deploy
inspect
capabilities
services
events
snapshot
rollback
```

The shell should expose WasmMachine concepts rather than Linux implementation details.

---

### 3. Process and Component Management

Instead of traditional processes, the runtime exposes components and services.

Examples:

```
Machine
 Applications
   customer-api
   frontend
 Services
   scheduler
   database
   secrets
 Runtime
   actors
   timers
   networking
```

Each component should expose:

* Status
* Health
* Resource usage
* Logs
* Metrics
* Capabilities
* Running instances

---

### 4. Debugging

Implement a Debug Adapter Protocol (DAP) backend.

Capabilities include:

* Attach to running component
* Breakpoints
* Step Into
* Step Over
* Variable inspection
* Stack inspection
* Memory inspection

This should work regardless of language.

Examples:

* Rust
* C/C++
* Zig
* TinyGo
* AssemblyScript
* Vela-generated components

Since debugging occurs at the WebAssembly runtime layer, language-specific frontends can build upon a common debugger.

---

### 5. Logging

Provide structured logging rather than simple stdout streams.

Each component should expose:

* Application logs
* Runtime logs
* Security events
* Capability requests
* Lifecycle events

The VS Code extension should provide filtering by:

* Component
* Severity
* Time
* Instance
* Node

---

### 6. Metrics

Expose runtime metrics.

Examples:

* CPU
* Memory
* Network
* Message throughput
* Actor count
* Queue depth
* Scheduler activity

These should appear directly inside the IDE.

---

### 7. Service Explorer

Provide a dedicated WasmMachine panel.

Example:

```
WasmMachine
Filesystem
Applications
    frontend
    api
Services
    database
    scheduler
    secrets
Runtime
    actors
    messaging
    timers
Deployments
Capabilities
Logs
Metrics
```

This becomes the primary navigation interface.

---

### 8. Capability Management

Since WasmOS is capability-based, capabilities should be inspectable.

Example:

```
api
Capabilities
✓ Database Read
✓ Database Write
✓ HTTP Client
✓ Scheduler
✗ TPM
✗ File Import
```

Developers should be able to inspect why capabilities were granted or denied.

---

### 9. Deployment

Deployment should be integrated into the development workflow.

Traditional workflow:

```
Edit
↓
Build
↓
Bundle
↓
Upload
↓
Deploy
```

WasmMachine workflow:

```
Edit
↓
Save
↓
Incremental rebuild
↓
Component update
↓
Running application updated
```

Where possible, updates should occur without restarting unrelated components.

---

### 10. Snapshots

Because WasmMachine has a well-defined execution environment, snapshots become a first-class capability.

Examples:

```
Snapshot Machine
Restore Machine
Clone Machine
Compare Snapshot
Rollback
```

This integrates naturally with Continuity and live migration.

---

### 11. Remote Development

The backend should make local and remote development identical.

Examples:

```
machine://localhost
machine://laptop
machine://cloud
machine://browser
machine://edge-node
```

The VS Code experience should remain unchanged regardless of where the machine executes.

---

### 12. Relationship to Vela

Vela should not implement its own development backend.

Instead:

```
          Applications
               │
        +------+------+
        │             │
      Vela      Other Frameworks
        │             │
        +------+------+
               │
         WasmMachine
               │
            WasmOS
```

Vela becomes an application framework built on WasmMachine.

The VS Code integration remains reusable across all applications and frameworks.

---

## Future Extensions

The generic backend enables future tooling without framework-specific work.

Potential additions include:

* Live component migration visualization
* Actor graph inspection
* Distributed tracing
* Zenoh topology explorer
* Continuity state migration viewer
* WireGuard mesh management
* Scheduler visualization
* Package registry browser
* Component dependency graph
* Resource allocation dashboard
* CRDT state inspection
* Raft cluster management
* Secure log explorer
* TPM and PKCS#11 management

---

## Summary

The VS Code integration should target WasmMachine, not Vela or WasmOS.

This preserves a clean separation of responsibilities:

* WasmOS provides the operating system primitives.
* WasmMachine presents a developer-facing machine abstraction.
* The WasmMachine Development Protocol (WMDP) exposes machine services to development tools.
* The VS Code extension is simply one client of that protocol.
* Vela builds on top of WasmMachine without requiring any IDE-specific infrastructure.

This architecture establishes WasmMachine as the canonical development target. Whether the machine is running locally, in a browser, at the edge, or in the cloud, developers interact with it using the same tools and workflows. This aligns with the broader WasmMachine vision that a machine is identified by a name or URL, and development becomes a matter of connecting to that machine rather than deploying artifacts to it.
