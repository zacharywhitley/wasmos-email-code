// S13 #2 walking-skeleton harness. Runs the browser scenarios and exposes a
// named result map on `window.girderResults` for the Playwright gates to read.
// Each scenario loads a girder:actor component in the browser and drives ONE
// turn. Tier C (D4): cooperative, single context, no scheduler/mailbox/
// supervision yet.
//
// Migration note (Slice 1): actor_turn now boots via the wit-js-bindgen
// runtime-guest pattern on @tegmentum/wasmos-browser (portable
// wasmcm_runtime_guest.wasm interpreter + typed emitter facade), replacing
// jco's per-actor transpile through @tegmentum/wasi-polyfill. Slices 2-7 port
// the remaining scenarios; the polyfill dep stays until the last consumer
// migrates.
// eslint-disable-next-line @typescript-eslint/ban-ts-comment
// @ts-ignore — the emitted .mjs's companion .d.ts types `handle` as sync, but
// the .mjs body is `async` and always returns a Promise; the adapter below
// narrows the runtime shape correctly.
import {
  bindRuntimeGuest as bindTurnActor,
  // eslint-disable-next-line @typescript-eslint/ban-ts-comment
  // @ts-ignore — see note above.
} from './gen/turn-actor.runtime-guest.mjs'
// Shared runtime-guest driver, booted lazily on first use in ./boot and
// reused across scenarios so the ~1.7 MB interpreter is fetched + compiled
// once. Slice 2+: also reused by BrowserRuntime (./runtime) and ControlActor
// (./control) via the same singleton.
import { getRuntimeGuest } from './boot'
import { createGirderHost } from './host'
import { BrowserRuntime } from './runtime'
import { WorkerActor } from './tier-w'
import { runAutoInstrumented } from './auto-instrument'
import { runAutoComponent, runAutoComponentFair } from './auto-component'

// Mirrors wit/actor.wit girder:actor/types `message` as jco lowers it.
interface Message {
  source: { name: string; incarnation: { hi: bigint; lo: bigint } }
  destination: string
  correlation?: bigint
  messageType: string
  payload: Uint8Array
  metadata: Array<[string, string]>
  timestamp: bigint
  lane: 'request' | 'reply'
}
interface TurnActor {
  init: (args: Uint8Array) => void
  handle: (msg: Message) => Uint8Array
}

const enc = (s: string) => new TextEncoder().encode(s)
const dec = (b: Uint8Array) => new TextDecoder().decode(b)

// Poll until `cond` holds or `timeoutMs` elapses. Used for async chains that
// `drain` doesn't track (loop-actor supervision: re-instantiation transpiles).
async function waitUntil(cond: () => boolean, timeoutMs = 8000): Promise<boolean> {
  const start = Date.now()
  while (!cond()) {
    if (Date.now() - start > timeoutMs) return false
    await new Promise((r) => setTimeout(r, 25))
  }
  return true
}

async function fetchWasm(url: string): Promise<Uint8Array> {
  return new Uint8Array(await (await fetch(url)).arrayBuffer())
}

// The host plays the native loop: it owns identity/correlation/timestamp
// (§5.2/§5.3/§11.1) and stamps a request the way the runtime would.
function request(to: string, type: string, body: string): Message {
  return {
    source: { name: 'tester', incarnation: { hi: 0n, lo: 1n } },
    destination: to,
    correlation: 42n,
    messageType: type,
    payload: enc(body),
    metadata: [],
    timestamp: 0n,
    lane: 'request',
  }
}

// Increment 1 (D5): echo turn-actor, no host import (imports only the type-only
// girder:actor/types). Proves the substrate runs a girder component + one turn.
//
// Migrated (Slice 1): boots the shared runtime-guest driver, then uses
// driver.parseComponent + driver.instantiateWithImports directly (no host
// providers to register for this scenario — echo declares no imports on
// girder:actor/host, only the type-only girder:actor/types). The typed facade
// from wit-js-bindgen's runtime-guest emitter carries init/handle across the
// byte-frame codec.
async function actorTurn(): Promise<Record<string, unknown>> {
  const PROBE = 'hello girder in the browser'
  const boot = await getRuntimeGuest()
  const componentBytes = await fetchWasm('/echo-actor.wasm')
  const componentHandle = boot.driver.parseComponent(componentBytes)
  // Post wit/actor.wit rescope (exports moved into `interface turn`) the
  // compiled echo-actor has exactly one component-level import:
  //   (import "girder:actor/types@0.1.0" (instance ...))
  // — a types-only interface with zero funcs. Register it with 0 funcs and
  // a defensive router that throws if it were somehow dispatched.
  const typesHandle = boot.driver.registerHostProvider('girder:actor/types@0.1.0', 0)
  boot.driver.registerRouter(typesHandle, () => {
    throw new Error('girder:actor/types has no funcs to dispatch')
  })
  const instanceHandle = await boot.driver.instantiateWithImports(componentHandle, [
    { interfaceName: 'girder:actor/types@0.1.0', providerHandle: typesHandle },
  ])
  // With the interface-export shape the emitter facades init/handle under
  // the interface-versioned key, not at the top level. The runtime-guest's
  // callExport target name reflects the interface too — `bindRuntimeGuest`
  // handles the mapping.
  const api = bindTurnActor(boot.driver, instanceHandle) as {
    'girder:actor/turn@0.1.0': {
      init: (args: Uint8Array) => Promise<{ tag: 'ok' | 'err'; val: unknown }>
      handle: (msg: Message) => Promise<{ tag: 'ok' | 'err'; val: unknown }>
    }
  }
  const turn = api['girder:actor/turn@0.1.0']
  let initResult: { tag: 'ok' | 'err'; val: unknown }
  try {
    initResult = await turn.init(new Uint8Array())
  } catch (err) {
    return { ok: false, error: `init threw: ${err instanceof Error ? err.message : String(err)}` }
  }
  if (initResult.tag !== 'ok') {
    return { ok: false, error: `init returned err: ${JSON.stringify(initResult.val)}` }
  }
  let result: { tag: 'ok' | 'err'; val: unknown }
  try {
    result = await turn.handle(request('echo', 'ping', PROBE))
  } catch (err) {
    return { ok: false, error: `handle threw: ${err instanceof Error ? err.message : String(err)}` }
  }
  if (result.tag !== 'ok') {
    return { ok: false, error: `handle returned err: ${JSON.stringify(result.val)}` }
  }
  // The emitter lowers list<u8> to a JS number[] via the value-frame codec's
  // per-element decode; wrap back into a Uint8Array so `dec` sees bytes.
  const bytes = new Uint8Array(result.val as number[])
  const text = dec(bytes)
  return { ok: text === PROBE, text }
}

// Increment 2 (Slice 2): greet turn-actor that CALLS girder:actor/host
// (self-ref, log, send). Proves the host plugin is wired through the
// wit-js-bindgen runtime-guest driver and host calls round-trip — the
// returned text is derived from the host-provided name.
async function hostImport(): Promise<Record<string, unknown>> {
  const PAYLOAD = 'payload-xyz'
  const host = createGirderHost('greeter')
  const boot = await getRuntimeGuest()
  // greet-actor imports girder:actor/host@0.1.0 with exactly these three funcs
  // in this wire order (cargo-component structural import subtyping); the
  // runtime-guest matches provider funcs to component imports by INDEX.
  const { providerHandle, typesHandle } = host.install(boot.driver, ['send', 'self-ref', 'log'])
  const componentBytes = await fetchWasm('/greet-actor.wasm')
  const componentHandle = boot.driver.parseComponent(componentBytes)
  const instanceHandle = await boot.driver.instantiateWithImports(componentHandle, [
    { interfaceName: 'girder:actor/types@0.1.0', providerHandle: typesHandle },
    { interfaceName: 'girder:actor/host@0.1.0', providerHandle: providerHandle! },
  ])
  const api = bindTurnActor(boot.driver, instanceHandle) as {
    'girder:actor/turn@0.1.0': {
      init: (args: Uint8Array) => Promise<{ tag: 'ok' | 'err'; val: unknown }>
      handle: (msg: Message) => Promise<{ tag: 'ok' | 'err'; val: unknown }>
    }
  }
  const turn = api['girder:actor/turn@0.1.0']
  const initResult = await turn.init(new Uint8Array())
  if (initResult.tag !== 'ok') {
    return { ok: false, error: `init returned err: ${JSON.stringify(initResult.val)}` }
  }
  const handleResult = await turn.handle(request('greeter', 'hi', PAYLOAD))
  if (handleResult.tag !== 'ok') {
    return { ok: false, error: `handle returned err: ${JSON.stringify(handleResult.val)}` }
  }
  const text = dec(new Uint8Array(handleResult.val as number[]))

  const send = host.sends[0]
  return {
    ok:
      text === 'hello from greeter' && // self-ref round-tripped the host name
      host.logs.length === 1 && // log reached the host
      host.logs[0].level === 'info' &&
      host.sends.length === 1 && // send reached the host
      send.to === 'greeter' &&
      dec(send.payload) === PAYLOAD,
    text,
    logs: host.logs,
    sends: host.sends.map((s) => ({ to: s.to, messageType: s.messageType, payload: dec(s.payload) })),
  }
}

// Increment 3 (Tier C): two actors on the BrowserRuntime. `fwd` (forward-actor,
// configured to target `sink`) relays its inbound message to `sink` (echo-actor)
// via host.send. Proves the registry, mailbox routing, and the cooperative
// scheduler interleaving two actors' turns (fwd's turn enqueues into sink's
// mailbox; the scheduler then runs sink's turn).
async function schedulerRelay(): Promise<Record<string, unknown>> {
  const rt = new BrowserRuntime()
  await rt.spawn('fwd', '/forward-actor.wasm', { initArgs: enc('sink') })
  await rt.spawn('sink', '/echo-actor.wasm')
  rt.inject('fwd', 'start', enc('relay-me'))
  await rt.drain()

  const fwd = rt.trace.find((t) => t.actor === 'fwd')
  const sink = rt.trace.find((t) => t.actor === 'sink')
  return {
    ok:
      rt.trace.length === 2 && // exactly two turns ran, then quiescent
      fwd?.payload === 'relay-me' && // fwd handled the injected message
      sink?.messageType === 'forwarded' && // routed via host.send
      sink?.payload === 'relay-me' && // the forwarded payload arrived
      sink?.reply === 'relay-me', // echo's reply
    trace: rt.trace,
  }
}

// Increment 4 (supervision): a faulty actor traps on "trap"; the runtime
// restarts it as a fresh incarnation up to the limit (2), then it goes Down
// (§8.3/§8.5). Proves trap detection (WebAssembly.RuntimeError), bounded
// restart with incarnation cycling, recovery (the restarted incarnation serves
// "hello"), and that a Down actor stops serving ("after" is never handled).
async function supervision(): Promise<Record<string, unknown>> {
  const rt = new BrowserRuntime(2) // restart limit = 2
  await rt.spawn('faulty', '/faulty-actor.wasm')
  rt.inject('faulty', 'm', enc('trap')) // trap -> restart #1
  rt.inject('faulty', 'm', enc('hello')) // restarted incarnation serves (recovery)
  rt.inject('faulty', 'm', enc('trap')) // trap -> restart #2
  rt.inject('faulty', 'm', enc('trap')) // trap -> exceeds limit -> Down
  rt.inject('faulty', 'm', enc('after')) // Down -> never served
  await rt.drain()

  const recovered = rt.trace.some(
    (t) => t.outcome === 'reply' && t.payload === 'hello' && t.reply === 'hello'
  )
  return {
    ok:
      rt.isDown('faulty') && // Down after exceeding the limit
      rt.restartsOf('faulty') === 2 && // exactly the limit's worth of restarts
      recovered && // a restarted incarnation served a healthy message
      !rt.trace.some((t) => t.payload === 'after'), // Down actor stopped serving
    restarts: rt.restartsOf('faulty'),
    down: rt.isDown('faulty'),
    events: rt.events,
    trace: rt.trace,
  }
}

// Increment 5 (S12 control plane in the browser): the wasm control-actor is the
// supervision policy. With its limit=2 (escalate when restarts>2) and the
// runtime's NATIVE limit set high (100), the wasm decision governs — the faulty
// actor restarts 3 times (restarts 0,1,2) then escalates to Down on the 4th
// trap. The browser analogue of S12 c12_wasm_supervisor_restart_decision.
async function controlPolicy(): Promise<Record<string, unknown>> {
  const rt = new BrowserRuntime(100) // native fallback limit high — must not govern
  await rt.setControlActor('/control-actor.wasm', enc('limit=2'))
  await rt.spawn('faulty', '/faulty-actor.wasm')
  for (let i = 0; i < 4; i++) rt.inject('faulty', 'm', enc('trap'))
  await rt.drain()
  return {
    ok: rt.isDown('faulty') && rt.restartsOf('faulty') === 3, // wasm limit 2 governs, not native 100
    restarts: rt.restartsOf('faulty'),
    down: rt.isDown('faulty'),
    events: rt.events,
  }
}

// Increment 6 (request/reply via JSPI, D7): `caller` does a suspending
// host.call('echo','ping',b"ping"); the guest fiber parks (JSPI) while the
// scheduler runs `echo`'s turn, whose reply resolves the call and resumes the
// caller, which returns "OK:ping". Proves call suspend/resume through the
// mailbox + the cooperatively-concurrent scheduler.
async function requestReply(): Promise<Record<string, unknown>> {
  const rt = new BrowserRuntime()
  await rt.spawn('caller', '/caller-actor.wasm', { async: true }) // JSPI: call suspends
  await rt.spawn('echo', '/echo-actor.wasm') // sync callee
  rt.inject('caller', 'start', enc('echo')) // payload = the target name
  await rt.drain()

  const callerTurn = rt.trace.find((t) => t.actor === 'caller')
  const echoTurn = rt.trace.find((t) => t.actor === 'echo')
  return {
    ok:
      callerTurn?.outcome === 'reply' &&
      callerTurn?.reply === 'OK:ping' && // caller resumed with echo's reply
      echoTurn?.messageType === 'ping' && // the correlated request reached echo
      echoTurn?.payload === 'ping' &&
      echoTurn?.reply === 'ping',
    trace: rt.trace,
  }
}

// Increment 7 (§8.4 split): a graceful actor-error is a handled reply, NOT a
// failure — the supervisor must not restart. fallible-actor returns Err on
// "fail" (jco ComponentError, not a RuntimeError trap) then echoes "ok",
// proving the actor stays alive and no supervision fired.
async function actorError(): Promise<Record<string, unknown>> {
  const rt = new BrowserRuntime(2)
  await rt.spawn('fallible', '/fallible-actor.wasm')
  rt.inject('fallible', 'm', enc('fail')) // graceful Err -> actor-error, no restart
  rt.inject('fallible', 'm', enc('ok')) // same incarnation still serves
  await rt.drain()
  return {
    ok:
      !rt.isDown('fallible') && // not Down
      rt.restartsOf('fallible') === 0 && // not restarted
      rt.events.length === 0, // no supervision events at all
    events: rt.events,
    trace: rt.trace,
  }
}

// Increment 8 (recv / loop-actors): a loop-actor drives its own run/recv/reply
// loop. `looper` (loop-echo) runs for life, parked on a suspending host.recv;
// the turn-actor `caller` does host.call('looper','ping'); the runtime wakes
// looper's recv with the correlated request, looper host.reply()s, and the
// caller resumes → "OK:ping". Proves recv/reply/run for the loop-actor world.
async function loopRecvReply(): Promise<Record<string, unknown>> {
  const rt = new BrowserRuntime()
  await rt.spawn('looper', '/loop-echo.wasm', { loop: true }) // run() parks on recv
  await rt.spawn('caller', '/caller-actor.wasm', { async: true })
  rt.inject('caller', 'start', enc('looper'))
  await rt.drain()

  const callerTurn = rt.trace.find((t) => t.actor === 'caller')
  return {
    ok: callerTurn?.outcome === 'reply' && callerTurn?.reply === 'OK:ping',
    trace: rt.trace,
  }
}

// Increment 9 (control plane DRIVES mechanism): one-for-all. The control-actor
// holds the group {a,b,c}; when only `a` traps, its on-child-exit calls
// ctl.restart on the healthy siblings b,c (recorded as actions) and returns the
// decision for a. The runtime carries out the decision (restart a) AND the
// driven sibling restarts (supervisor-killed) — so all three restart from one
// crash. The browser analogue of S12 c12_one_for_all_restarts_siblings (group
// topology lives in the wasm policy; the runtime stays flat one-for-one).
async function controlOneForAll(): Promise<Record<string, unknown>> {
  const rt = new BrowserRuntime()
  await rt.setControlActor('/control-actor.wasm', enc('group=a,b,c;strategy=one-for-all;limit=5'))
  await rt.spawn('a', '/faulty-actor.wasm')
  await rt.spawn('b', '/faulty-actor.wasm')
  await rt.spawn('c', '/faulty-actor.wasm')
  rt.inject('a', 'm', enc('trap')) // crash ONLY a
  await rt.drain()
  return {
    ok:
      rt.restartsOf('a') === 1 &&
      rt.restartsOf('b') === 1 &&
      rt.restartsOf('c') === 1 &&
      !rt.isDown('a') &&
      !rt.isDown('b') &&
      !rt.isDown('c'),
    events: rt.events,
  }
}

// Increment 10 (Tier W, D4a): a worker-isolated actor. A healthy turn round-trips
// through its own Web Worker.
async function tierWTurn(): Promise<Record<string, unknown>> {
  const actor = new WorkerActor('echo-w', '/echo-actor.wasm')
  const r = await actor.handle(request('echo-w', 'ping', 'in-a-worker'), 5000)
  actor.terminate()
  return {
    ok: !r.killed && r.reply !== undefined && dec(r.reply) === 'in-a-worker',
    killed: r.killed,
    text: r.reply ? dec(r.reply) : undefined,
  }
}

// Increment 10 (Tier W, D4a): the runaway kill Tier C cannot do. A spin-actor
// loops forever (no recv/yield) in its own worker; the deadline fires and the
// host terminate()s the worker — DeadlineExceeded (§8.4).
async function tierWTerminate(): Promise<Record<string, unknown>> {
  const actor = new WorkerActor('spinner', '/spin-actor.wasm')
  const r = await actor.handle(request('spinner', 'go', 'spin'), 200)
  return { ok: r.killed === true && actor.isTerminated(), killed: r.killed }
}

// Increment 11 (proactive tick, §2f): the control-actor requests a cadence via
// ctl.set-timer at init; the runtime drives its `tick` on that interval, and the
// policy `ctl.restart`s the configured actor each tick — a never-failing actor
// restarted purely by the timer, no failure involved. Asserts >= 1 restart after
// several intervals (timing-robust).
async function proactiveTick(): Promise<Record<string, unknown>> {
  const rt = new BrowserRuntime()
  await rt.setControlActor('/control-actor.wasm', enc('tick=20;restart-on-tick=victim'))
  await rt.spawn('victim', '/echo-actor.wasm') // never fails; only the timer restarts it
  await new Promise((r) => setTimeout(r, 120)) // ~6 ticks at 20ms
  await rt.stopTimer() // drain any in-flight driveTick before the scenario returns
  return { ok: rt.restartsOf('victim') >= 1, restarts: rt.restartsOf('victim') }
}

// Increment 12 (instantiate from template, §2g): the control plane CREATES an
// actor. A `standby-tpl` template is registered; the control-actor is configured
// to ctl.instantiate('standby-tpl','standby') when `trigger` fails. Crashing
// trigger brings `standby` into being from the template; it then serves a message
// — proving a control-plane-created actor is a real, working actor.
async function instantiateTemplate(): Promise<Record<string, unknown>> {
  const rt = new BrowserRuntime()
  rt.registerTemplate('standby-tpl', '/echo-actor.wasm')
  await rt.setControlActor('/control-actor.wasm', enc('instantiate=trigger,standby-tpl,standby;limit=5'))
  await rt.spawn('trigger', '/faulty-actor.wasm')
  const existedBefore = rt.has('standby')
  rt.inject('trigger', 'm', enc('trap')) // trigger fails -> control instantiates standby
  await rt.drain()
  const createdByControl = rt.has('standby') && !rt.isDown('standby')
  rt.inject('standby', 'm', enc('alive')) // the new actor serves a message
  await rt.drain()
  const standbyTurn = rt.trace.find((t) => t.actor === 'standby')
  return {
    ok: !existedBefore && createdByControl && standbyTurn?.reply === 'alive',
    existedBefore,
    createdByControl,
  }
}

// Increment 13 (loop-actor supervision): a loop-actor trap is now supervised
// like a turn trap — restart (re-run) up to the limit, then Down. loop-echo
// panics on "trap"; with limit 1 it restarts once then escalates. (Loop
// supervision is async — re-instantiation transpiles — so the gate polls rather
// than draining.)
async function loopRestart(): Promise<Record<string, unknown>> {
  const rt = new BrowserRuntime(1) // restart limit 1
  await rt.spawn('echo', '/loop-echo.wasm', { loop: true })
  rt.inject('echo', 'm', enc('trap')) // trap -> restart #1
  rt.inject('echo', 'm', enc('trap')) // trap -> exceeds limit -> Down
  await waitUntil(() => rt.isDown('echo'))
  return {
    ok: rt.isDown('echo') && rt.restartsOf('echo') === 1,
    restarts: rt.restartsOf('echo'),
    down: rt.isDown('echo'),
    events: rt.events,
  }
}

// Increment 14 (Tier-W registry integration): a worker-isolated actor reached
// THROUGH the runtime. A turn `caller` does host.call against a worker echo; the
// runtime routes the correlated request into the worker's mailbox, the scheduler
// dispatches a worker turn (postMessage), and the worker's reply resumes the
// caller → "OK:ping". send/call now reach Tier-W actors via the registry.
async function workerRouted(): Promise<Record<string, unknown>> {
  const rt = new BrowserRuntime()
  await rt.spawn('w-echo', '/echo-actor.wasm', { worker: true })
  await rt.spawn('caller', '/caller-actor.wasm', { async: true })
  rt.inject('caller', 'start', enc('w-echo'))
  await rt.drain()
  const callerTurn = rt.trace.find((t) => t.actor === 'caller')
  return { ok: callerTurn?.outcome === 'reply' && callerTurn?.reply === 'OK:ping', trace: rt.trace }
}

// Increment 14: registry supervision of a Tier-W actor. A worker spinner gets a
// turn via the runtime; it exceeds its deadline, the runtime terminate()s it
// (DeadlineExceeded) and restarts it (a fresh worker) under the restart limit.
async function workerDeadlineRestart(): Promise<Record<string, unknown>> {
  const rt = new BrowserRuntime(2)
  await rt.spawn('spinner', '/spin-actor.wasm', { worker: true, deadlineMs: 200 })
  rt.inject('spinner', 'm', enc('spin')) // spins -> deadline -> terminate -> restart
  await rt.drain()
  return {
    ok: rt.restartsOf('spinner') === 1 && !rt.isDown('spinner'),
    restarts: rt.restartsOf('spinner'),
    events: rt.events,
  }
}

// Increment 15 (worker -> main outbound routing): a Tier-W actor is now a full
// participant. A caller-actor IN A WORKER does a suspending host.call; its host
// plugin bridges the call back to the main runtime (worker -> main), the main
// scheduler runs the `echo` callee, and the reply is posted back into the worker
// to resume it -> "OK:ping". The worker is no longer an isolated leaf.
async function workerOutboundCall(): Promise<Record<string, unknown>> {
  const rt = new BrowserRuntime()
  await rt.spawn('w-caller', '/caller-actor.wasm', { worker: true, async: true })
  await rt.spawn('echo', '/echo-actor.wasm') // main turn-actor callee
  rt.inject('w-caller', 'start', enc('echo'))
  await rt.drain()
  const callerTurn = rt.trace.find((t) => t.actor === 'w-caller')
  return { ok: callerTurn?.outcome === 'reply' && callerTurn?.reply === 'OK:ping', trace: rt.trace }
}

// Increment 16 (Tier A, D4): mid-turn fairness in a SHARED context. Two chunk-
// actors each do a long bounded turn, yielding at `@yield` between chunks; the
// runtime interleaves them — so a single long turn no longer monopolizes the
// context (the thing cooperative Tier C couldn't do for one long turn). Proven by
// the yield log interleaving a,b,a,b.
async function tierAFairness(): Promise<Record<string, unknown>> {
  const rt = new BrowserRuntime()
  await rt.spawn('a', '/chunk-actor.wasm', { async: true })
  await rt.spawn('b', '/chunk-actor.wasm', { async: true })
  rt.inject('a', 'go', enc('4')) // 4 yields each
  rt.inject('b', 'go', enc('4'))
  await rt.drain()
  const aCount = rt.yields.filter((y) => y === 'a').length
  const interleavedEarly = new Set(rt.yields.slice(0, 2)).size === 2 // both run before either finishes
  return { ok: rt.yields.length === 8 && aCount === 4 && interleavedEarly, yields: rt.yields }
}

// Increment 16 (Tier A, D4): mid-turn KILL in a SHARED context (no Web Worker). A
// chunk-actor yields forever; once its turn passes the deadline, the runtime kills
// it AT a yield (by rejecting it) — DeadlineExceeded without terminate(). The
// shared-context counterpart to Tier W's worker kill.
async function tierAKill(): Promise<Record<string, unknown>> {
  const rt = new BrowserRuntime()
  await rt.spawn('spinner', '/chunk-actor.wasm', { async: true, deadlineMs: 100 })
  rt.inject('spinner', 'go', enc('spin')) // yields forever -> killed at a yield past 100ms
  await rt.drain()
  return { ok: rt.isDown('spinner'), down: rt.isDown('spinner'), events: rt.events }
}

// Tier A — AUTOMATIC instrumentation (D4): a vanilla tight infinite loop with NO
// source cooperation (no @yield calls), instrumented at build time by
// `wasm-opt --log-execution`, is made fair + killable by the runtime's JSPI yield
// hook. Proves the BEAM-faithful upgrade: the runtime, not the actor, inserts the
// reduction boundaries.
async function tierAAuto(): Promise<Record<string, unknown>> {
  const r = await runAutoInstrumented('/autoloop.instrumented.wasm', 80)
  return { ok: r.killed && r.yields > 1, killed: r.killed, yields: r.yields }
}

// Tier A — automatic instrumentation of a girder:actor COMPONENT (D4, the
// residual). The build-time-instrumented `spin` component (a CPU-bound infinite
// loop, no cooperation) is killed mid-loop by the runtime's injected
// `log_execution` past the deadline — via jco's `instantiateCore` seam. Proves
// automatic instrumentation works on a real component, not just a core module.
async function tierAAutoComponent(): Promise<Record<string, unknown>> {
  const r = await runAutoComponent(80)
  return { ok: r.killed && r.checks > 1, killed: r.killed, checks: r.checks }
}

// Tier A — component mid-turn FAIRNESS + kill via JSPI (the final residual). The
// `spin-fair` component was selectively instrumented (only `handle` suspends), so
// its loop yields to the event loop each iteration (mid-turn fairness) and is
// killable at a yield past the deadline — for a real component, shared context.
async function tierAComponentFair(): Promise<Record<string, unknown>> {
  const r = await runAutoComponentFair(80)
  return { ok: r.killed && r.yields > 1, killed: r.killed, yields: r.yields }
}

async function main(): Promise<void> {
  const scenarios: Array<[string, () => Promise<Record<string, unknown>>]> = [
    ['actor_turn', actorTurn],
    ['host_import', hostImport],
    ['scheduler_relay', schedulerRelay],
    ['supervision', supervision],
    ['control_policy', controlPolicy],
    ['request_reply', requestReply],
    ['actor_error', actorError],
    ['loop_recv_reply', loopRecvReply],
    ['control_one_for_all', controlOneForAll],
    ['tier_w_turn', tierWTurn],
    ['tier_w_terminate', tierWTerminate],
    ['proactive_tick', proactiveTick],
    ['instantiate_template', instantiateTemplate],
    ['loop_restart', loopRestart],
    ['worker_routed', workerRouted],
    ['worker_deadline_restart', workerDeadlineRestart],
    ['worker_outbound_call', workerOutboundCall],
    ['tier_a_fairness', tierAFairness],
    ['tier_a_kill', tierAKill],
    ['tier_a_auto', tierAAuto],
    ['tier_a_auto_component', tierAAutoComponent],
    ['tier_a_component_fair', tierAComponentFair],
  ]
  const results: Record<string, Record<string, unknown>> = {}
  // Per-scenario watchdog. A hung JSPI await inside one scenario would
  // otherwise wedge the entire harness (Playwright's page.evaluate can't
  // recover if the JS thread never yields). With a race against a
  // setTimeout the harness always advances and every scenario's outcome
  // is recorded. 15 s is comfortably above any legitimate scenario time
  // (the whole suite runs in ~2 s on a fast machine).
  const SCENARIO_TIMEOUT_MS = 15000
  const withTimeout = <T>(name: string, p: Promise<T>): Promise<T> =>
    new Promise<T>((resolve, reject) => {
      const t = setTimeout(
        () => reject(new Error(`scenario '${name}' timed out after ${SCENARIO_TIMEOUT_MS}ms`)),
        SCENARIO_TIMEOUT_MS
      )
      p.then(
        (v) => {
          clearTimeout(t)
          resolve(v)
        },
        (e) => {
          clearTimeout(t)
          reject(e)
        }
      )
    })
  for (const [name, fn] of scenarios) {
    // Wall 28e diag: clear + enable the trace ring right before the
    // target scenario so its ring contents are isolated from prior
    // scenarios' events. On other scenarios diag stays enabled but
    // the ring naturally rolls over — we only READ after loop_recv_reply.
    if (name === 'loop_recv_reply') {
      const ex = (window as unknown as { __girderBootExports?: {
        wasmcm_diag_clear?: () => void
        wasmcm_diag_enable?: () => void
      } }).__girderBootExports
      ex?.wasmcm_diag_clear?.()
      ex?.wasmcm_diag_enable?.()
    }
    try {
      results[name] = await withTimeout(name, fn())
    } catch (err) {
      const error = err instanceof Error ? (err.stack ?? err.message) : String(err)
      results[name] = { ok: false, error }
    }
    // Refresh window.girderResults after each scenario so a Playwright gate
    // watching for its own scenario can proceed the moment that scenario
    // finishes, without waiting on unrelated later scenarios. This matters
    // during the multi-slice wasmos-browser migration when not-yet-ported
    // scenarios still hang / throw against the polyfill. Once every
    // scenario is migrated this becomes a no-op vs. the old "assign at end".
    ;(window as unknown as { girderResults: Record<string, unknown> }).girderResults = {
      ...results,
    }
  }

  const allOk = Object.values(results).every((r) => r.ok === true)
  document.getElementById('status')!.textContent = allOk
    ? `PASS — ${Object.keys(results).length} scenarios`
    : 'FAIL'
  document.getElementById('detail')!.textContent = JSON.stringify(
    results,
    (_k, v) => (typeof v === 'bigint' ? `${v}n` : v),
    2
  )
}

void main()
