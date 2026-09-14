// D-019 Phase-1 JS→WIT shape adapter.
//
// A JS host component is a plain ES module. Before the runtime
// treats it as satisfying a WIT world, `createHostAdapter` checks
// that (a) every function the world declares exists on the module,
// (b) the arities line up, (c) the values that cross the wire on
// the log world's typed surface (the `level` enum + the `string`
// message) round-trip through the same validation a Wasm caller
// would go through — a bad `level` value fails the same way a
// canonical-ABI enum-out-of-range would trap.
//
// Phase-1 ships one world descriptor — `wasmos:log/log-implementer@0.1.0`.
// Other worlds validate by presence + arity only until they're
// added to `WORLD_DESCRIPTORS`; the extension mechanism is
// `registerWorldDescriptor` so a downstream package can teach the
// adapter about additional worlds without editing this file.

/**
 * Structured failure for `createHostAdapter` — mirrors the shape a
 * Wasm implementation would surface for a canonical-ABI trap. The
 * exact same class is thrown from an adapter method call whose
 * value validation fails at runtime (e.g. an out-of-range enum
 * tag), so callers can catch `AdapterError` uniformly whether the
 * failure was structural (missing method) or per-call
 * (bad argument).
 */
export class AdapterError extends Error {
  public override readonly name = "AdapterError";
  public readonly world: string;
  public readonly detail: string;

  public constructor(world: string, detail: string) {
    super(`AdapterError(${world}): ${detail}`);
    this.world = world;
    this.detail = detail;
  }
}

/**
 * A single function slot in a world descriptor. Names match the
 * generated `WasmosLogLog` / `WasmosAuthIdentity` /... shape in
 * `@wasmos/protocol/*.impl.d.mts` — camelCase JS-facing method
 * name, positional-arg validators.
 *
 * `validate` returns the coerced value or throws an
 * `AdapterError` — Phase-1 only validates the concrete Log types
 * (`level` enum + `string` message); the other worlds' arg
 * validators are identity (return the value as-is) until a Phase-2
 * or later landing tightens them.
 */
export interface FunctionSlot {
  readonly name: string;
  readonly arity: number;
  readonly validators: ReadonlyArray<(value: unknown, world: string) => unknown>;
}

/**
 * A world descriptor — the metadata `createHostAdapter` uses to
 * check a module's shape and wrap its methods. `interfaceId` is
 * the fully-qualified WIT interface (`wasmos:log/log@0.1.0`); the
 * world (`wasmos:log/log-implementer@0.1.0`) EXPORTS the interface.
 *
 * Phase-1 hardcodes the log-implementer descriptor. A future
 * landing that generates descriptors from WIT metadata can replace
 * `WORLD_DESCRIPTORS` with generator output without changing the
 * adapter's shape.
 */
export interface WorldDescriptor {
  readonly world: string;
  readonly interfaceId: string;
  readonly functions: readonly FunctionSlot[];
}

const IDENTITY_VALIDATOR = (value: unknown) => value;

/**
 * Validator for the log world's `level` enum. Accepts the four
 * spelled-out cases; anything else throws — mirrors the
 * canonical-ABI enum-out-of-range trap a Wasm implementation would
 * surface (see `packages/protocol/src/generated/log.impl.mjs` —
 * `_lower_Level` throws `TypeError` on an unknown case).
 */
const LEVEL_VALIDATOR = (value: unknown, world: string): unknown => {
  if (
    value !== "debug" &&
    value !== "info" &&
    value !== "warning" &&
    value !== "error"
  ) {
    throw new AdapterError(
      world,
      `wasmos:log/log.write: level must be one of "debug" | "info" | "warning" | "error", got ${JSON.stringify(value)}`,
    );
  }
  return value;
};

/**
 * Validator for the log world's `message` string. WIT strings are
 * required — `null` / `undefined` / non-string values are a
 * canonical-ABI trap on the Wasm side (`_writeString` would fail
 * to encode). We surface the same failure here rather than let a
 * `String(null) === "null"` implicit coercion mask the bug.
 */
const STRING_VALIDATOR = (value: unknown, world: string): unknown => {
  if (typeof value !== "string") {
    throw new AdapterError(
      world,
      `wasmos:log/log.write: message must be a string, got ${typeof value}`,
    );
  }
  return value;
};

const LOG_IMPLEMENTER_DESCRIPTOR: WorldDescriptor = {
  world: "wasmos:log/log-implementer@0.1.0",
  interfaceId: "wasmos:log/log@0.1.0",
  functions: [
    {
      name: "write",
      arity: 2,
      validators: [LEVEL_VALIDATOR, STRING_VALIDATOR],
    },
  ],
};

/**
 * D-019 cross-worker capability-granting worked-example descriptor
 * (shipped 2026-08-07). The world EXPORTS the same `log` interface
 * as `log-implementer` — arity + validators identical — but also
 * IMPORTS `audit-sink`, exercised via the worker dispatcher's
 * granted-capability context. The descriptor's shape only reflects
 * what the EXTENSION exports (the parent invokes via `write`); the
 * `audit-sink` side lives on the grants map the loader forwards to
 * the worker as a `WorkerCapabilityDescriptor`.
 */
const LOG_WITH_AUDIT_DESCRIPTOR: WorldDescriptor = {
  world: "wasmos:log/log-with-audit@0.1.0",
  interfaceId: "wasmos:log/log@0.1.0",
  functions: [
    {
      name: "write",
      arity: 2,
      validators: [LEVEL_VALIDATOR, STRING_VALIDATOR],
    },
  ],
};

/**
 * D-019 cross-worker capability-granting worked-example descriptor
 * for the AUDIT SINK the parent grants the worker (shipped
 * 2026-08-07). Registered so a caller building a parent-side
 * `HostAdapter` via `createHostAdapter(sinkModule, "wasmos:log/
 * audit-sink@0.1.0")` gets the same arity + string-validation
 * discipline the log world enjoys. The `sink` method is a
 * fire-and-forget string writer per the WIT interface's
 * fire-and-forget contract.
 */
const AUDIT_SINK_DESCRIPTOR: WorldDescriptor = {
  world: "wasmos:log/audit-sink@0.1.0",
  interfaceId: "wasmos:log/audit-sink@0.1.0",
  functions: [
    {
      name: "sink",
      arity: 1,
      validators: [STRING_VALIDATOR],
    },
  ],
};

const WORLD_DESCRIPTORS = new Map<string, WorldDescriptor>([
  [LOG_IMPLEMENTER_DESCRIPTOR.world, LOG_IMPLEMENTER_DESCRIPTOR],
  [LOG_WITH_AUDIT_DESCRIPTOR.world, LOG_WITH_AUDIT_DESCRIPTOR],
  [AUDIT_SINK_DESCRIPTOR.world, AUDIT_SINK_DESCRIPTOR],
]);

/**
 * Register an additional world descriptor. Downstream packages
 * (a Phase-2 marketplace loader, a hand-written provider adapter)
 * call this once at module init to make their world validatable.
 * A duplicate registration for the same world throws to catch
 * conflicting definitions early.
 */
export function registerWorldDescriptor(descriptor: WorldDescriptor): void {
  if (WORLD_DESCRIPTORS.has(descriptor.world)) {
    throw new AdapterError(
      descriptor.world,
      "registerWorldDescriptor: world already registered",
    );
  }
  WORLD_DESCRIPTORS.set(descriptor.world, descriptor);
}

/**
 * Look up the descriptor for a world. Returns `undefined` if the
 * world is not registered — the adapter falls back to
 * presence-only validation when the descriptor is absent, so a
 * caller can experiment with a new world without waiting for the
 * Phase-2 descriptor generator.
 */
export function getWorldDescriptor(world: string): WorldDescriptor | undefined {
  return WORLD_DESCRIPTORS.get(world);
}

/**
 * The wrapped surface `createHostAdapter` returns. `world` is the
 * fully-qualified WIT world the module was validated against;
 * `invoke` calls a method on the module with pre-validated args
 * (throws `AdapterError` on shape mismatch). The wrapped `methods`
 * are the direct wrapped function references for callers that
 * prefer a JS-native invocation over `invoke(name, args)`.
 */
export interface HostAdapter {
  readonly world: string;
  readonly interfaceId: string;
  readonly methods: Readonly<Record<string, (...args: unknown[]) => unknown>>;
  invoke(name: string, args: readonly unknown[]): unknown;
}

/**
 * Resolve the callable at `name` on `module`. The extension author
 * may expose the callable as a top-level export (`export function
 * write(...)`), as a property on a `default` export
 * (`export default { write() {...} }`), or as a property on a
 * named `implementer` export. `createHostAdapter` walks the three
 * locations in that order so the extension author can pick
 * whichever style fits their module's shape.
 */
function findMethod(module: object, name: string): unknown {
  const direct = (module as Record<string, unknown>)[name];
  if (typeof direct === "function") return direct;
  const dflt = (module as Record<string, unknown>)["default"];
  if (typeof dflt === "object" && dflt !== null) {
    const onDefault = (dflt as Record<string, unknown>)[name];
    if (typeof onDefault === "function") return onDefault;
  }
  const impl = (module as Record<string, unknown>)["implementer"];
  if (typeof impl === "object" && impl !== null) {
    const onImpl = (impl as Record<string, unknown>)[name];
    if (typeof onImpl === "function") return onImpl;
  }
  return undefined;
}

/**
 * Validate that `module` satisfies `world`'s implementer surface
 * and return a `HostAdapter` wrapping its methods with value
 * validation.
 *
 * Validation applied:
 * 1. For each function the world's descriptor declares, look up a
 *    callable on the module (top-level, on `default`, or on
 *    `implementer` — see `findMethod`).
 * 2. Check the callable's `.length` matches the descriptor's
 *    arity — surfaces "wrong arity" as a structural error before
 *    the first call, so a missing param is caught at load time
 *    rather than turning into `undefined` at runtime.
 * 3. Wrap each callable so every call runs the descriptor's per-arg
 *    validators before dispatching (Phase-1: the log world's
 *    `level` enum + `string` message; other worlds: identity).
 *
 * Unregistered worlds fall back to presence-only validation via
 * `getWorldDescriptor` returning `undefined` — the adapter returns
 * a stub `HostAdapter` whose `methods` map is empty and whose
 * `invoke` throws (no methods to dispatch). A caller experimenting
 * with a new world should register its descriptor first.
 */
export function createHostAdapter(module: object, world: string): HostAdapter {
  if (typeof module !== "object" || module === null) {
    throw new AdapterError(world, "module must be an object");
  }
  const descriptor = getWorldDescriptor(world);
  if (descriptor === undefined) {
    throw new AdapterError(
      world,
      `no world descriptor registered — call registerWorldDescriptor first`,
    );
  }

  const wrapped: Record<string, (...args: unknown[]) => unknown> = {};
  for (const slot of descriptor.functions) {
    const method = findMethod(module, slot.name);
    if (typeof method !== "function") {
      throw new AdapterError(
        world,
        `missing method: ${slot.name} (expected function, got ${typeof method})`,
      );
    }
    // A method authored as `function (level, message) {}` reports
    // `length === 2`; `function (...args) {}` reports `length === 0`.
    // We accept either — a spread signature is a legitimate way to
    // write a delegator — but reject a fixed signature that's the
    // WRONG size. Zero-length spread is the "unknown arity" escape
    // hatch and stays permitted.
    if (method.length !== 0 && method.length !== slot.arity) {
      throw new AdapterError(
        world,
        `method ${slot.name} has arity ${method.length}, expected ${slot.arity}`,
      );
    }
    const bound = method.bind(module);
    const validators = slot.validators;
    wrapped[slot.name] = (...args: unknown[]) => {
      if (args.length !== slot.arity) {
        throw new AdapterError(
          world,
          `${slot.name}: expected ${slot.arity} args, got ${args.length}`,
        );
      }
      for (let i = 0; i < validators.length; i++) {
        const validate = validators[i]!;
        validate(args[i], world);
      }
      return bound(...args);
    };
  }

  const frozenMethods = Object.freeze(wrapped);

  return Object.freeze({
    world,
    interfaceId: descriptor.interfaceId,
    methods: frozenMethods,
    invoke(name: string, args: readonly unknown[]): unknown {
      const method = frozenMethods[name];
      if (method === undefined) {
        throw new AdapterError(
          world,
          `invoke: no such method: ${name}`,
        );
      }
      return method(...args);
    },
  });
}
