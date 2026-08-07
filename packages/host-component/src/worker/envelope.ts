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
 * The initial ready handshake message. Emitted by the worker's
 * bootstrap module on load, before the dispatcher is wired. The
 * parent waits for this before sending `WorkerBootstrap`.
 */
export interface WorkerHandshake {
  readonly kind: typeof HANDSHAKE_KIND;
}

/**
 * Parent->worker boot instruction. `entrypoint` is a URL the
 * dispatcher's `import()` can resolve — a `file://` / `http(s)://`
 * / `data:` URL, or (in a browser worker) a same-origin path. The
 * dispatcher validates the imported module against `world`.
 */
export interface WorkerBootstrap {
  readonly kind: typeof BOOTSTRAP_KIND;
  readonly entrypoint: string;
  readonly world: string;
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
 * True when `value` is a well-formed `WorkerBootstrap`. Called by
 * the worker's bootstrap listener before invoking
 * `runWorkerDispatcher`. A frame with the right `kind` but a
 * missing / non-string `entrypoint` or `world` is rejected — the
 * dispatcher never boots against a partial instruction.
 */
export function isWorkerBootstrap(value: unknown): value is WorkerBootstrap {
  return (
    isRecord(value) &&
    value["kind"] === BOOTSTRAP_KIND &&
    typeof value["entrypoint"] === "string" &&
    typeof value["world"] === "string"
  );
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
