# Native build capability — hook point implementation design

**Scope:** honest-limits plan E1 + E2 (implementation path per
option, per ADR-0036). The ADR-0036 options are:

| Option | Transport | New WIT? | Authority model |
|---|---|---|---|
| **A** — WDP wire call | WDP method | no | WDP peer caps |
| **B** — StarlingMonkey host import | component import | yes (`wasmos:exec/*`) | component world declaration |
| **C** — Mohabi host-callback | existing `host-callbacks` | no | callback id dispatch |

**Status:** Design-complete for all three. **No code shipped** —
the pick is a user decision (plan E1 is explicitly flagged "user
call, not Claude"). When the user picks, follow the matching
section below; the mechanics are concrete enough that a follow-up
session can execute without re-deriving design.

**My recommendation**, with caveats:

- **For the StarlingMonkey agent today**: Option A (WDP wire call)
  is the smallest shippable surface.  No new WIT. No new linker
  path. Reuses the WDP peer-caps authority that already gates every
  other wire method. Works with ANY agent runtime that can talk
  WDP, so a future Mohabi migration doesn't invalidate it.

- **If the project commits to Mohabi**: Option B becomes more
  attractive because `wasmos:exec/cargo` declared in the agent's
  world is a tighter capability-declaration gate than a wire
  method. But Option C's `host-callbacks` is already a working seam
  for Mohabi (we proved that in D-105); so if Mohabi IS the runtime,
  C ships faster.

- **Option B** is the right long-term shape (world-declared
  capability matches ADR-0021's authority intent) but needs the
  biggest investment: new WIT world revision, new componentize-js
  binding, StarlingMonkey rebuild. Not a one-session piece.

Pick based on where the agent is today, not where it might go.
Option A is the minimum-regret shippable now and compatible with
every later migration.

---

## Option A — WDP wire call (recommended for current state)

### What ships

- New WDP wire method `native-exec.cargo` (and
  `native-exec.clang`, `-go`, `-node` using the same shape).
- Server-side handler in `~/git/vscode-wasm/crates/wdp-server/`
  that constructs an `Invocation` + runs it through a `Broker`.
- Client-side helper on the WDP client library.
- No wasmos changes — the broker + capability crates stay
  unchanged.

### Request / response shape

```jsonc
// Request (host -> server)
{
  "method": "native-exec.cargo",
  "params": {
    "argv": ["cargo", "build", "--release"],
    "cwd": "/workspace",
    "env": {"RUSTUP_TOOLCHAIN": "stable"},
    "stdin_mode": "null",
    "timeout_ms": 3600000,
    "workspace_id": "proj-123"
  }
}

// Server -> host events (streamed as WDP notifications)
{"event": "started", "pid": 12345}
{"event": "stdout", "bytes_b64": "..."}
{"event": "stderr", "bytes_b64": "..."}
{"event": "exited", "code": 0}
// or:
{"event": "failed", "reason": "..."}
```

### Server-side handler sketch

```rust
// in wdp-server/src/handlers/native_exec.rs
use std::sync::Arc;
use wasmos_exec_broker::{Broker, Invocation, StdinMode, ExecutionEvent};
use wasmos_capability_cargo::{CargoCapability, CargoError};

pub struct NativeExecHandler {
    broker: Arc<Broker>,
}

impl NativeExecHandler {
    pub async fn cargo(
        &self,
        argv: Vec<String>,
        cwd: PathBuf,
        env: HashMap<String, String>,
        timeout_ms: Option<u64>,
        send: impl Fn(serde_json::Value),
    ) -> Result<i32, String> {
        let capability = CargoCapability::new(Arc::clone(&self.broker));
        let invocation = Invocation {
            argv, cwd, env,
            stdin: StdinMode::Null,
            timeout: timeout_ms.map(Duration::from_millis),
            workspace: None, // Phase A1: no workspace yet
        };
        let mut run = capability.invoke(invocation).await.map_err(|e| e.to_string())?;
        let mut exit_code = None;
        while let Some(evt) = run.execution.events.recv().await {
            match evt {
                ExecutionEvent::Started => send(json!({"event":"started"})),
                ExecutionEvent::Stdout(b) => send(json!({"event":"stdout","bytes_b64":BASE64.encode(&b)})),
                ExecutionEvent::Stderr(b) => send(json!({"event":"stderr","bytes_b64":BASE64.encode(&b)})),
                ExecutionEvent::Exited { code } => { exit_code = code; break; }
                ExecutionEvent::Failed(r) => return Err(r),
            }
        }
        run.release().await.map_err(|e| e.to_string())?;
        Ok(exit_code.unwrap_or(130))
    }
}
```

### Peer-caps gate

Add a capability name `native-exec.cargo` (and siblings) to the
server's capability policy. Peer caps already present on the WDP
transport gate who can invoke it. See
`crates/wdp-server/src/cli.rs:CapPolicy` for the surface.

### Agent-side shim

Claude Code's Bash tool shells out to a system `cargo`. In the
StarlingMonkey componentized agent, replace the `cargo` /
`clang` / `go` / `npm` shims with WDP-method invocations.
Shortest path: `agent.component.wasm` picks up a new
`claude-code-tools-wdp` npm module that wraps the WDP wire
calls.

### Estimated size

~400 lines in `wdp-server`, ~100 lines on the client. Testable
with the existing probe-pattern tests.

---

## Option B — StarlingMonkey host import

### What ships

- New WIT world `wasmos:exec/exec@0.1.0` defining:
  ```wit
  interface exec {
      record invocation {
          argv: list<string>,
          cwd: string,
          env: list<tuple<string, string>>,
          timeout-ms: option<u64>,
      }
      enum event-kind { started, stdout, stderr, exited, failed }
      record event {
          kind: event-kind,
          payload: list<u8>,
          exit-code: option<s32>,
      }
      resource execution {
          wait: func() -> event;
          cancel: func();
      }
      cargo: func(inv: invocation) -> result<execution, string>;
      // and clang / go / node...
  }
  ```
- `wdp-runtime-wasmos` linker satisfier that implements the
  `exec` interface against a `Broker`.
- `componentize-js` binding that lets the StarlingMonkey agent
  do `const run = await exec.cargo({argv: [...], ...})` in JS.
- A new componentized agent build using the extended world.

### Authority model

The agent's world declares `import wasmos:exec/exec`. A linker
that doesn't satisfy the import refuses to instantiate the
component (that's ADR-0021's capability-authority stance). A
deployment that doesn't want the agent reaching cargo can
build with the old world.

### Estimated size

~800 lines spread across WIT + linker + componentize-js
glue + a new agent build. Multi-session.

---

## Option C — Mohabi host-callback

### What ships

- Reserve `host-callbacks` id `exec.cargo` on the Mohabi side.
- Install a new native satisfier in `wasmos-host-engine-core`
  (D-105 crate) that routes the callback through a `Broker`.
- JS workload-side helper exposing `globalThis.exec.cargo(...)`
  as a function that uses the Mohabi host-callback mechanism
  to invoke the native path.
- No new WIT.

### Protocol

Each `exec.cargo` host-callback invocation:
- Request: JSON string `{"argv":[...],"cwd":"...",...}`.
- Response: JSON string `{"exit":0}` after the Broker has
  streamed events through a sidecar callback for Stdout/Stderr.

Note: current `host-callbacks` is primitive-only, so we need
TWO new callback ids:
  - `exec.cargo.start` -> returns an execution handle id (u32)
  - `exec.cargo.event-poll` -> blocks until the next event
    and returns it as a JSON string

### Blocker

Claude Code is NOT currently a Mohabi guest. This option only
applies after the agent migration lands. If/when that happens,
C is a one-session piece because the plumbing is tiny.

### Estimated size

~200 lines + a new native satisfier. Only applicable after
Claude Code moves to Mohabi.

---

## What determines the pick

Three questions, in order:

1. **What's the agent runtime for the next 6 months?** Current
   build is StarlingMonkey. Mohabi exists but is a research
   track. Default stance: pick for StarlingMonkey today, let
   Mohabi follow with Option C if the migration happens.
2. **How strict is the authority gate?** Option B's world-
   declared capability is strictest. Option A's peer-caps gate
   is already how every other operation is authorized today —
   consistency matters.
3. **What's the shipping budget?** A is 1-2 sessions. B is 4-6
   sessions. C is 1 session (after Mohabi migration).

A matches all three defaults for the current state. Pick A
unless a specific reason prefers B or C.

---

## Deferred until a pick lands

- Agent-side shim: whatever module in Claude Code's agent
  component invokes the chosen hook. Shape depends on the pick.
- End-to-end integration test: Claude Code running against a
  real `wdp-server` with the chosen hook wired, running
  `cargo test` on a hello project. Phase A1 CLI stand-in
  (`wasmos-cargo`) is sufficient coverage until the agent-side
  shim lands.
