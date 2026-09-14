// D-019 Phase-2 worker-harness wire envelope.
//
// Every message crossing the parent<->worker `postMessage` boundary
// is one of the shapes declared here. The types are the ONLY
// contract between the parent-side proxy and the worker-side
// dispatcher — no shared state, no ambient module reference, no
// leaked closure across the wire. This IS the isolation boundary
// (D-019 §"The sandbox framing"): a request goes in as JSON-shaped
// bytes, a response comes out the same way.
//
// The type guards (`isWorkerRequest`, `isWorkerResponse`, ...) are
// exported so the dispatcher and proxy validate incoming messages
// before dispatching — a malformed frame from a compromised worker
// (or a mis-behaving in-page script that happens to `postMessage`
// on the same port) is rejected at the boundary rather than being
// implicitly trusted.

/**
 * Kind tag for the parent<-worker "I'm alive, tell me what to run"
 * handshake. The worker's bootstrap module emits this exactly once
 * on load, before the dispatcher has been wired. The parent uses
 * receipt of `ready` as the cue to send the sibling `WorkerBootstrap`
 * message.
 */
export const HANDSHAKE_KIND = "ready" as const;

/**
 * Kind tag for the parent->worker "here is what to load" boot
 * message. Carries the fully-qualified WIT world + the entrypoint
 * URL the dispatcher will `import()` inside the worker. Sent once,
 * in response to the `ready` handshake.
 */
export const BOOTSTRAP_KIND = "bootstrap" as const;

/**
 * Kind tag for the parent->worker RPC frame. Every WIT method call
 * lands as an `invoke` request; the worker replies with a
 * correlated `WorkerResponse` carrying the same `id`.
 */
export const INVOKE_KIND = "invoke" as const;

/**
 * Kind tag for the worker->parent success reply. `value` carries
 * the method's return value (possibly `undefined` for void-returning
 * methods).
 */
export const OK_KIND = "ok" as const;

/**
 * Kind tag for the worker->parent error reply. Carries the flat
 * `message` + `name` an ordinary JS `Error` exposes; the parent
 * rehydrates them into a `WorkerAdapterError` at the proxy layer so
 * the caller sees a typed exception rather than a plain object.
 */
export const ERROR_KIND = "error" as const;

/**
 * Kind tag for the worker->parent REVERSE-invoke frame — a call
 * from the worker back into a capability the parent granted at
 * bootstrap time (D-019 cross-worker capability granting, shipped
 * 2026-08-07). The extension inside the worker invokes a method on
 * an injected capability proxy; the dispatcher posts an
 * `invoke-parent` frame to the parent; the parent's proxy routes it
 * to the granted `HostAdapter` and posts back a correlated
 * `ok-parent` / `error-parent` frame.
 *
 * The `-parent` suffix on each reverse-kind tag makes the frame's
 * DIRECTION legible on the wire: `invoke` / `ok` / `error` are the
 * parent-invokes-worker triplet; `invoke-parent` / `ok-parent` /
 * `error-parent` are the worker-invokes-parent triplet. A single
 * message-listener on either side can discriminate on `kind`
 * without needing a second field to disambiguate direction.
 */
export const INVOKE_PARENT_KIND = "invoke-parent" as const;

/**
 * Kind tag for the parent->worker reverse-invoke success reply.
 * `value` carries the granted capability method's return value
 * (possibly `undefined`).
 */
export const OK_PARENT_KIND = "ok-parent" as const;

/**
 * Kind tag for the parent->worker reverse-invoke error reply.
 * Same flat `message` + `name` shape as `ERROR_KIND` — a
 * capability adapter that throws surfaces on the worker side as a
 * `WorkerAdapterError` the caller can catch, whether the failure
 * was a bad argument (`AdapterError` on the parent side) or a
 * capability implementation exception.
 */
export const ERROR_PARENT_KIND = "error-parent" as const;

/**
 * The initial ready handshake message. Emitted by the worker's
 * bootstrap module on load, before the dispatcher is wired. The
 * parent waits for this before sending `WorkerBootstrap`.
 */
export interface WorkerHandshake {
  readonly kind: typeof HANDSHAKE_KIND;
}

/**
 * A single capability descriptor carried across the boundary at
 * bootstrap time (D-019 cross-worker capability granting, shipped
 * 2026-08-07). Each descriptor names one interface the parent is
 * granting the worker access to, plus the method names on that
 * interface the worker may invoke via reverse-invoke frames.
 *
 * The method IMPLEMENTATIONS stay on the parent — a capability is
 * pure metadata across the wire. The dispatcher constructs a proxy
 * object per descriptor whose methods forward through
 * `WorkerReverseRequest` frames; the parent's proxy routes each
 * reverse-invoke to the actual `HostAdapter` the caller registered
 * via `loadHostComponent(..., { grants })`.
 *
 * Deliberately narrow — an interface identifier + a method-name
 * list is the minimum the worker needs to expose a plausible proxy
 * surface. Argument / return-value validation lives on the parent
 * side (the granted adapter's validators run when the reverse
 * invoke reaches it); the worker-side proxy is a pure forwarder.
 */
export interface WorkerCapabilityDescriptor {
  readonly interface: string;
  readonly methods: readonly string[];
}

/**
 * Parent->worker boot instruction. `entrypoint` is a URL the
 * dispatcher's `import()` can resolve — a `file://` / `http(s)://`
 * / `data:` URL, or (in a browser worker) a same-origin path. The
 * dispatcher validates the imported module against `world`.
 *
 * `capabilities` (D-019 cross-worker capability granting) lists the
 * interfaces the parent is granting; the dispatcher exposes each
 * as a proxy object the extension can invoke to call BACK to the
 * parent. Absent / empty when no capabilities are granted — the
 * worker still runs, just without any reverse-invoke surface.
 */
export interface WorkerBootstrap {
  readonly kind: typeof BOOTSTRAP_KIND;
  readonly entrypoint: string;
  readonly world: string;
  readonly capabilities?: readonly WorkerCapabilityDescriptor[];
}

/**
 * Parent->worker RPC request. `id` is a caller-generated
 * correlation identifier the parent uses to match a `WorkerResponse`
 * back to the pending promise. `method` is the WIT function name
 * (`write` for the log world); `args` is the positional argument
 * tuple, encoded as structured-cloneable values.
 */
export interface WorkerRequest {
  readonly id: string;
  readonly kind: typeof INVOKE_KIND;
  readonly method: string;
  readonly args: readonly unknown[];
}

/**
 * Worker->parent RPC reply. Either an `ok` variant carrying the
 * return value or an `error` variant carrying the failure's flat
 * fields (`message` + `name`) — a JS `Error` instance does not
 * survive structured clone with its stack intact, so we surface the
 * shape the parent can reconstruct into a typed error.
 */
export type WorkerResponse =
  | {
      readonly id: string;
      readonly kind: typeof OK_KIND;
      readonly value: unknown;
    }
  | {
      readonly id: string;
      readonly kind: typeof ERROR_KIND;
      readonly message: string;
      readonly name: string;
    };

/**
 * Worker->parent reverse-invoke request. `id` is a worker-generated
 * correlation identifier the dispatcher's reverse-invoke table uses
 * to match the correlated `WorkerReverseResponse` back to the
 * pending capability-call promise. `interface` names which granted
 * capability the call targets (`"wasmos:log/audit-sink@0.1.0"`);
 * `method` names the function on that interface (`"sink"`); `args`
 * is the positional argument tuple, encoded as
 * structured-cloneable values.
 *
 * The frame's kind (`invoke-parent`) distinguishes it from a
 * spontaneous invoke a rogue-shaped test might send — the parent's
 * proxy routes on the kind tag before touching the pending table.
 */
export interface WorkerReverseRequest {
  readonly id: string;
  readonly kind: typeof INVOKE_PARENT_KIND;
  readonly interface: string;
  readonly method: string;
  readonly args: readonly unknown[];
}

/**
 * Parent->worker reverse-invoke reply. Mirrors `WorkerResponse`'s
 * shape one-for-one except for the kind discriminant — a separate
 * pair of kinds keeps the two dispatch tables (parent-side pending
 * invokes vs. worker-side pending reverse invokes) from ever
 * competing for the same id space, even if the two id generators
 * happen to collide on a value.
 */
export type WorkerReverseResponse =
  | {
      readonly id: string;
      readonly kind: typeof OK_PARENT_KIND;
      readonly value: unknown;
    }
  | {
      readonly id: string;
      readonly kind: typeof ERROR_PARENT_KIND;
      readonly message: string;
      readonly name: string;
    };

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * True when `value` is a well-formed `WorkerHandshake`. Called by
 * the parent's ready-listener before treating an inbound message as
 * the handshake — a malformed frame at handshake time is a
 * bootstrap-order violation, not just a bad RPC.
 */
export function isWorkerHandshake(value: unknown): value is WorkerHandshake {
  return isRecord(value) && value["kind"] === HANDSHAKE_KIND;
}

/**
 * True when `value` is a well-formed `WorkerCapabilityDescriptor`.
 * Guard on the descriptor shape used by `isWorkerBootstrap` when
 * validating the optional `capabilities` array — a bootstrap frame
 * with a malformed descriptor is rejected as a whole rather than
 * silently forwarding a partial capability set to the dispatcher.
 */
function isWorkerCapabilityDescriptor(
  value: unknown,
): value is WorkerCapabilityDescriptor {
  if (!isRecord(value)) return false;
  if (typeof value["interface"] !== "string") return false;
  const methods = value["methods"];
  if (!Array.isArray(methods)) return false;
  for (const method of methods) {
    if (typeof method !== "string") return false;
  }
  return true;
}

/**
 * True when `value` is a well-formed `WorkerBootstrap`. Called by
 * the worker's bootstrap listener before invoking
 * `runWorkerDispatcher`. A frame with the right `kind` but a
 * missing / non-string `entrypoint` or `world` is rejected — the
 * dispatcher never boots against a partial instruction.
 *
 * `capabilities` is optional: absent OR a non-empty array of
 * well-formed descriptors. A present-but-malformed capabilities
 * field rejects the whole frame — a partial capability set would
 * leave the extension able to invoke some but not all of the
 * granted methods, which is worse than refusing to boot.
 */
export function isWorkerBootstrap(value: unknown): value is WorkerBootstrap {
  if (
    !isRecord(value) ||
    value["kind"] !== BOOTSTRAP_KIND ||
    typeof value["entrypoint"] !== "string" ||
    typeof value["world"] !== "string"
  ) {
    return false;
  }
  const caps = value["capabilities"];
  if (caps === undefined) return true;
  if (!Array.isArray(caps)) return false;
  for (const cap of caps) {
    if (!isWorkerCapabilityDescriptor(cap)) return false;
  }
  return true;
}

/**
 * True when `value` is a well-formed `WorkerRequest`. The dispatcher
 * calls this before treating an inbound frame as an RPC — a frame
 * with an unexpected shape is dropped silently (the sibling `kind`
 * discriminator lets the parent send other message types on the
 * same channel without the dispatcher mis-dispatching them).
 */
export function isWorkerRequest(value: unknown): value is WorkerRequest {
  return (
    isRecord(value) &&
    value["kind"] === INVOKE_KIND &&
    typeof value["id"] === "string" &&
    typeof value["method"] === "string" &&
    Array.isArray(value["args"])
  );
}

/**
 * True when `value` is a well-formed `WorkerResponse`. The proxy
 * calls this before treating an inbound frame as a reply — the same
 * silent-drop discipline as `isWorkerRequest` applies (a
 * handshake-echo frame or an unrelated message on the same channel
 * does not corrupt the pending-request table).
 */
export function isWorkerResponse(value: unknown): value is WorkerResponse {
  if (!isRecord(value)) return false;
  if (typeof value["id"] !== "string") return false;
  if (value["kind"] === OK_KIND) return true;
  if (value["kind"] === ERROR_KIND) {
    return (
      typeof value["message"] === "string" && typeof value["name"] === "string"
    );
  }
  return false;
}

/**
 * True when `value` is a well-formed `WorkerReverseRequest`. Called
 * by the parent's proxy before routing an inbound frame to a
 * granted capability adapter — a malformed reverse-invoke frame is
 * dropped silently (mirrors `isWorkerRequest`'s discipline). The
 * silent-drop matters because the same message channel carries
 * `WorkerResponse` frames for the parent-invokes-worker direction;
 * mis-dispatching those onto the reverse-invoke router would
 * corrupt the granted-capability dispatch.
 */
export function isWorkerReverseRequest(
  value: unknown,
): value is WorkerReverseRequest {
  return (
    isRecord(value) &&
    value["kind"] === INVOKE_PARENT_KIND &&
    typeof value["id"] === "string" &&
    typeof value["interface"] === "string" &&
    typeof value["method"] === "string" &&
    Array.isArray(value["args"])
  );
}

/**
 * True when `value` is a well-formed `WorkerReverseResponse`.
 * Called by the worker's dispatcher before treating an inbound
 * frame as a reverse-invoke reply — same silent-drop discipline as
 * `isWorkerResponse`. A frame with kind `ok-parent` but a missing
 * `id`, or `error-parent` with missing `message`/`name`, is
 * rejected; the correlation table keeps its pending entry alive
 * rather than resolving to garbage.
 */
export function isWorkerReverseResponse(
  value: unknown,
): value is WorkerReverseResponse {
  if (!isRecord(value)) return false;
  if (typeof value["id"] !== "string") return false;
  if (value["kind"] === OK_PARENT_KIND) return true;
  if (value["kind"] === ERROR_PARENT_KIND) {
    return (
      typeof value["message"] === "string" && typeof value["name"] === "string"
    );
  }
  return false;
}
