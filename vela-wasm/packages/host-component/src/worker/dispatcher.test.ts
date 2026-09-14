import { describe, expect, it } from "vitest";
import { runWorkerDispatcher, type WorkerSelfLike } from "./dispatcher.js";
import type { WorkerResponse } from "./envelope.js";

// Dispatcher tests use a fake `WorkerSelfLike` — no real Worker,
// no MessageChannel — so the dispatcher's behaviour is exercised
// as pure event-driven state. The `loadModule` seam lets each test
// hand a hand-authored ES-module-shape stand-in in place of a
// dynamic-import round-trip; the log world's descriptor is
// registered at module load in `../adapter.ts` so we can reuse it.

interface SelfMock {
  self: WorkerSelfLike;
  outbound: unknown[];
  deliver: (data: unknown) => void;
  listenerCount: () => number;
}

function makeSelfMock(): SelfMock {
  const listeners = new Set<(event: MessageEvent) => void>();
  const outbound: unknown[] = [];
  const self: WorkerSelfLike = {
    postMessage(data) {
      outbound.push(data);
    },
    addEventListener(_type, handler) {
      listeners.add(handler);
    },
    removeEventListener(_type, handler) {
      listeners.delete(handler);
    },
  };
  const deliver = (data: unknown): void => {
    // Fresh Set snapshot so a listener that removes itself during
    // dispatch (the bootstrap wrapper does exactly this) doesn't
    // mutate a Set that's being iterated.
    for (const listener of [...listeners]) {
      listener({ data } as MessageEvent);
    }
  };
  return { self, outbound, deliver, listenerCount: () => listeners.size };
}

// Wait for the microtask queue to drain — dispatcher replies land
// via `Promise.resolve().then(...)` chains, so `flushMicrotasks()`
// after a `deliver()` guarantees the reply is on the outbound
// buffer before the assertion runs.
async function flushMicrotasks(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
}

const LOG_WORLD = "wasmos:log/log-implementer@0.1.0";

function makeLogModule(): {
  entries: Array<{ level: string; message: string }>;
  module: object;
} {
  const entries: Array<{ level: string; message: string }> = [];
  const module = {
    write(level: string, message: string): number {
      entries.push({ level, message });
      return entries.length;
    },
  };
  return { entries, module };
}

describe("runWorkerDispatcher — happy path", () => {
  it("dispatches an invoke request and replies with ok", async () => {
    const mock = makeSelfMock();
    const { entries, module } = makeLogModule();
    await runWorkerDispatcher({
      entrypoint: "test:ok",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
    });

    mock.deliver({
      id: "req-1",
      kind: "invoke",
      method: "write",
      args: ["info", "hello"],
    });
    await flushMicrotasks();

    expect(entries).toEqual([{ level: "info", message: "hello" }]);
    expect(mock.outbound).toHaveLength(1);
    const reply = mock.outbound[0] as WorkerResponse;
    expect(reply.id).toBe("req-1");
    expect(reply.kind).toBe("ok");
    if (reply.kind === "ok") {
      expect(reply.value).toBe(1);
    }
  });
});

describe("runWorkerDispatcher — error path", () => {
  it("replies with error when the adapter throws (bad enum)", async () => {
    const mock = makeSelfMock();
    const { module } = makeLogModule();
    await runWorkerDispatcher({
      entrypoint: "test:bad-enum",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
    });

    mock.deliver({
      id: "req-2",
      kind: "invoke",
      method: "write",
      args: ["notALevel", "hello"],
    });
    await flushMicrotasks();

    const reply = mock.outbound[0] as WorkerResponse;
    expect(reply.id).toBe("req-2");
    expect(reply.kind).toBe("error");
    if (reply.kind === "error") {
      expect(reply.name).toBe("AdapterError");
      expect(reply.message).toMatch(/level must be one of/);
    }
  });

  it("replies with error when the module method throws", async () => {
    const mock = makeSelfMock();
    const module = {
      write(_level: string, _message: string): void {
        throw new TypeError("simulated failure");
      },
    };
    await runWorkerDispatcher({
      entrypoint: "test:throw",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
    });

    mock.deliver({
      id: "req-3",
      kind: "invoke",
      method: "write",
      args: ["info", "hello"],
    });
    await flushMicrotasks();

    const reply = mock.outbound[0] as WorkerResponse;
    expect(reply.kind).toBe("error");
    if (reply.kind === "error") {
      expect(reply.name).toBe("TypeError");
      expect(reply.message).toBe("simulated failure");
    }
  });

  it("replies with error for an unknown method", async () => {
    const mock = makeSelfMock();
    const { module } = makeLogModule();
    await runWorkerDispatcher({
      entrypoint: "test:no-such",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
    });

    mock.deliver({
      id: "req-4",
      kind: "invoke",
      method: "nope",
      args: [],
    });
    await flushMicrotasks();

    const reply = mock.outbound[0] as WorkerResponse;
    expect(reply.kind).toBe("error");
    if (reply.kind === "error") {
      expect(reply.message).toMatch(/no such method: nope/);
    }
  });
});

describe("runWorkerDispatcher — frame filtering", () => {
  it("ignores malformed frames without replying", async () => {
    const mock = makeSelfMock();
    const { module } = makeLogModule();
    await runWorkerDispatcher({
      entrypoint: "test:drop",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
    });

    // Wrong kind — the bootstrap `ready` echoing back, for example.
    mock.deliver({ kind: "ready" });
    // Right kind, missing method.
    mock.deliver({ id: "req-5", kind: "invoke", args: [] });
    // Primitive.
    mock.deliver("not an object");

    await flushMicrotasks();
    expect(mock.outbound).toHaveLength(0);
  });
});

describe("runWorkerDispatcher — concurrent dispatch", () => {
  it("correlates out-of-order async replies by id", async () => {
    const mock = makeSelfMock();
    // Custom module whose `write` returns a promise resolved in
    // controlled order — earlier requests resolve LATER, so replies
    // arrive out-of-request-order.
    const gates: Array<() => void> = [];
    const module = {
      write(_level: string, message: string): Promise<string> {
        return new Promise<string>((resolve) => {
          gates.push(() => resolve(`echo:${message}`));
        });
      },
    };
    await runWorkerDispatcher({
      entrypoint: "test:concurrent",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
    });

    mock.deliver({
      id: "req-a",
      kind: "invoke",
      method: "write",
      args: ["info", "first"],
    });
    mock.deliver({
      id: "req-b",
      kind: "invoke",
      method: "write",
      args: ["info", "second"],
    });
    await flushMicrotasks();

    // Neither has resolved — gates haven't fired.
    expect(mock.outbound).toHaveLength(0);
    // Resolve second first — out of order.
    gates[1]!();
    await flushMicrotasks();
    expect(mock.outbound).toHaveLength(1);
    const first = mock.outbound[0] as WorkerResponse;
    expect(first.id).toBe("req-b");
    if (first.kind === "ok") {
      expect(first.value).toBe("echo:second");
    }
    gates[0]!();
    await flushMicrotasks();
    expect(mock.outbound).toHaveLength(2);
    const second = mock.outbound[1] as WorkerResponse;
    expect(second.id).toBe("req-a");
    if (second.kind === "ok") {
      expect(second.value).toBe("echo:first");
    }
  });
});

describe("runWorkerDispatcher — lifecycle", () => {
  it("dispose() detaches the listener so further frames are dropped", async () => {
    const mock = makeSelfMock();
    const { module } = makeLogModule();
    const handle = await runWorkerDispatcher({
      entrypoint: "test:dispose",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
    });
    expect(mock.listenerCount()).toBe(1);
    handle.dispose();
    expect(mock.listenerCount()).toBe(0);
    mock.deliver({
      id: "req-late",
      kind: "invoke",
      method: "write",
      args: ["info", "after dispose"],
    });
    await flushMicrotasks();
    expect(mock.outbound).toHaveLength(0);
  });

  it("dispose() is idempotent", async () => {
    const mock = makeSelfMock();
    const { module } = makeLogModule();
    const handle = await runWorkerDispatcher({
      entrypoint: "test:dispose-twice",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
    });
    handle.dispose();
    handle.dispose();
    expect(mock.listenerCount()).toBe(0);
  });
});

describe("runWorkerDispatcher — bootstrap failure", () => {
  it("rejects if the module fails to load", async () => {
    const mock = makeSelfMock();
    await expect(
      runWorkerDispatcher({
        entrypoint: "test:load-fail",
        world: LOG_WORLD,
        self: mock.self,
        loadModule: async () => {
          throw new Error("module import failed");
        },
      }),
    ).rejects.toThrow(/module import failed/);
    expect(mock.listenerCount()).toBe(0);
  });

  it("rejects if the world descriptor is missing", async () => {
    const mock = makeSelfMock();
    const { module } = makeLogModule();
    await expect(
      runWorkerDispatcher({
        entrypoint: "test:no-world",
        world: "wasmos:unknown/world@0.1.0",
        self: mock.self,
        loadModule: async () => module,
      }),
    ).rejects.toThrow(/no world descriptor registered/);
  });
});

// D-019 cross-worker capability granting — the dispatcher exposes
// granted capabilities to the extension via a `createExtension(ctx)`
// factory and via `self.__wasmos_capabilities`. Every capability
// method invocation posts a `WorkerReverseRequest` and awaits the
// correlated `WorkerReverseResponse` — the dispatcher never blocks
// the request loop while a reverse-invoke is in flight.
describe("runWorkerDispatcher — capability injection", () => {
  it("passes a capability context to createExtension", async () => {
    const mock = makeSelfMock();
    let capturedContext: unknown;
    const module = {
      createExtension(context: unknown) {
        capturedContext = context;
        return {
          write(_level: string, _message: string): void {},
        };
      },
    };
    await runWorkerDispatcher({
      entrypoint: "test:caps-ctx",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
      capabilities: [
        {
          interface: "wasmos:log/audit-sink@0.1.0",
          methods: ["sink"],
        },
      ],
    });
    expect(capturedContext).toBeDefined();
    const ctx = capturedContext as {
      capabilities: Record<
        string,
        Record<string, (...args: unknown[]) => Promise<unknown>>
      >;
    };
    expect(typeof ctx.capabilities["wasmos:log/audit-sink@0.1.0"]!.sink).toBe(
      "function",
    );
  });

  it("stamps the context onto self.__wasmos_capabilities for factoryless modules", async () => {
    const mock = makeSelfMock();
    const { module } = makeLogModule();
    await runWorkerDispatcher({
      entrypoint: "test:caps-global",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
      capabilities: [
        {
          interface: "wasmos:log/audit-sink@0.1.0",
          methods: ["sink"],
        },
      ],
    });
    const host = mock.self as unknown as {
      __wasmos_capabilities?: {
        capabilities: Record<
          string,
          Record<string, (...args: unknown[]) => Promise<unknown>>
        >;
      };
    };
    expect(host.__wasmos_capabilities).toBeDefined();
    expect(
      typeof host.__wasmos_capabilities!.capabilities[
        "wasmos:log/audit-sink@0.1.0"
      ]!.sink,
    ).toBe("function");
  });

  it("posts a reverse-invoke frame when the extension calls a capability", async () => {
    const mock = makeSelfMock();
    let captured: unknown;
    const module = {
      createExtension(context: {
        capabilities: Record<
          string,
          Record<string, (...args: unknown[]) => Promise<unknown>>
        >;
      }) {
        captured = context;
        return {
          write(level: string, message: string): Promise<unknown> {
            return context.capabilities["wasmos:log/audit-sink@0.1.0"]!.sink(
              `[${level}] ${message}`,
            );
          },
        };
      },
    };
    let n = 0;
    await runWorkerDispatcher({
      entrypoint: "test:reverse-post",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
      capabilities: [
        {
          interface: "wasmos:log/audit-sink@0.1.0",
          methods: ["sink"],
        },
      ],
      reverseIdGenerator: () => {
        n += 1;
        return `rev-${n}`;
      },
    });
    // Confirm the factory ran (the extension only calls sink via
    // its captured context — we don't need `captured` for the
    // assertion, but touching it keeps the closure honest under
    // dead-code elimination).
    void captured;
    // Trigger a write from the parent side.
    mock.deliver({
      id: "req-audit",
      kind: "invoke",
      method: "write",
      args: ["info", "audit me"],
    });
    await flushMicrotasks();
    // The dispatcher should have posted a reverse-invoke frame to
    // sink. Locate it — the write reply comes back separately once
    // the reverse-invoke settles, so it hasn't been posted yet.
    const reverse = mock.outbound.find(
      (f) =>
        typeof f === "object" &&
        f !== null &&
        (f as Record<string, unknown>)["kind"] === "invoke-parent",
    );
    expect(reverse).toBeDefined();
    expect(reverse as Record<string, unknown>).toMatchObject({
      id: "rev-1",
      kind: "invoke-parent",
      interface: "wasmos:log/audit-sink@0.1.0",
      method: "sink",
      args: ["[info] audit me"],
    });
    // Reply to the reverse-invoke so the write's promise settles
    // and the request's ok reply lands on outbound.
    mock.deliver({ id: "rev-1", kind: "ok-parent", value: undefined });
    await flushMicrotasks();
    const okReply = mock.outbound.find(
      (f) =>
        typeof f === "object" &&
        f !== null &&
        (f as Record<string, unknown>)["kind"] === "ok" &&
        (f as Record<string, unknown>)["id"] === "req-audit",
    );
    expect(okReply).toBeDefined();
  });

  it("rejects the reverse-invoke promise when the parent replies error-parent", async () => {
    const mock = makeSelfMock();
    let rejection: unknown = null;
    const module = {
      createExtension(context: {
        capabilities: Record<
          string,
          Record<string, (...args: unknown[]) => Promise<unknown>>
        >;
      }) {
        return {
          async write(level: string, message: string): Promise<void> {
            try {
              await context.capabilities["wasmos:log/audit-sink@0.1.0"]!.sink(
                `[${level}] ${message}`,
              );
            } catch (err) {
              rejection = err;
              throw err;
            }
          },
        };
      },
    };
    let n = 0;
    await runWorkerDispatcher({
      entrypoint: "test:reverse-error",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
      capabilities: [
        { interface: "wasmos:log/audit-sink@0.1.0", methods: ["sink"] },
      ],
      reverseIdGenerator: () => {
        n += 1;
        return `rev-e-${n}`;
      },
    });
    mock.deliver({
      id: "req-1",
      kind: "invoke",
      method: "write",
      args: ["info", "boom"],
    });
    await flushMicrotasks();
    mock.deliver({
      id: "rev-e-1",
      kind: "error-parent",
      message: "audit sink refused",
      name: "AdapterError",
    });
    await flushMicrotasks();
    expect(rejection).toBeInstanceOf(Error);
    expect((rejection as Error).message).toMatch(
      /capability wasmos:log\/audit-sink@0.1.0\.sink failed: audit sink refused/,
    );
    expect((rejection as Error).name).toBe("AdapterError");
    // The parent-invokes-worker reply flows the same failure back
    // (write rejected) — surfacing as a `kind: "error"` frame.
    const errReply = mock.outbound.find(
      (f) =>
        typeof f === "object" &&
        f !== null &&
        (f as Record<string, unknown>)["kind"] === "error" &&
        (f as Record<string, unknown>)["id"] === "req-1",
    );
    expect(errReply).toBeDefined();
  });

  it("times out a reverse-invoke the parent never replies to", async () => {
    const mock = makeSelfMock();
    let rejection: unknown = null;
    const module = {
      createExtension(context: {
        capabilities: Record<
          string,
          Record<string, (...args: unknown[]) => Promise<unknown>>
        >;
      }) {
        return {
          async write(level: string, message: string): Promise<void> {
            try {
              await context.capabilities["wasmos:log/audit-sink@0.1.0"]!.sink(
                `[${level}] ${message}`,
              );
            } catch (err) {
              rejection = err;
            }
          },
        };
      },
    };
    await runWorkerDispatcher({
      entrypoint: "test:reverse-timeout",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
      capabilities: [
        { interface: "wasmos:log/audit-sink@0.1.0", methods: ["sink"] },
      ],
      // Very short timeout so vitest's default 5s budget covers it
      // several times over.
      reverseInvokeTimeoutMs: 5,
    });
    mock.deliver({
      id: "req-t",
      kind: "invoke",
      method: "write",
      args: ["info", "hangs"],
    });
    // Wait for the timeout to fire — a plain microtask flush is
    // not enough because setTimeout uses the macrotask queue.
    await new Promise<void>((r) => setTimeout(r, 25));
    expect(rejection).toBeInstanceOf(Error);
    expect((rejection as Error).message).toMatch(
      /parent did not reply within 5ms/,
    );
  });

  it("correlates concurrent reverse-invokes by id", async () => {
    const mock = makeSelfMock();
    const results: Array<{ tag: string; value: unknown }> = [];
    const module = {
      createExtension(context: {
        capabilities: Record<
          string,
          Record<string, (...args: unknown[]) => Promise<unknown>>
        >;
      }) {
        return {
          async write(_level: string, message: string): Promise<void> {
            // Fire two reverse-invokes in parallel — they'll
            // receive the parent's replies out of order.
            const [a, b] = await Promise.all([
              context.capabilities["wasmos:log/audit-sink@0.1.0"]!.sink(
                `${message}:a`,
              ),
              context.capabilities["wasmos:log/audit-sink@0.1.0"]!.sink(
                `${message}:b`,
              ),
            ]);
            results.push({ tag: "a", value: a });
            results.push({ tag: "b", value: b });
          },
        };
      },
    };
    let n = 0;
    await runWorkerDispatcher({
      entrypoint: "test:reverse-concurrent",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
      capabilities: [
        { interface: "wasmos:log/audit-sink@0.1.0", methods: ["sink"] },
      ],
      reverseIdGenerator: () => {
        n += 1;
        return `rc-${n}`;
      },
    });
    mock.deliver({
      id: "req-c",
      kind: "invoke",
      method: "write",
      args: ["info", "cx"],
    });
    await flushMicrotasks();
    // Two reverse-invokes should be in flight.
    const reverses = mock.outbound.filter(
      (f) =>
        typeof f === "object" &&
        f !== null &&
        (f as Record<string, unknown>)["kind"] === "invoke-parent",
    );
    expect(reverses).toHaveLength(2);
    // Reply out of order — b first, then a.
    mock.deliver({ id: "rc-2", kind: "ok-parent", value: "B-back" });
    mock.deliver({ id: "rc-1", kind: "ok-parent", value: "A-back" });
    await flushMicrotasks();
    // The extension's write awaits Promise.all — order is fixed,
    // regardless of the reply arrival order.
    expect(results).toEqual([
      { tag: "a", value: "A-back" },
      { tag: "b", value: "B-back" },
    ]);
  });

  it("dispose() rejects in-flight reverse-invokes and clears the global", async () => {
    const mock = makeSelfMock();
    let rejection: unknown = null;
    const module = {
      createExtension(context: {
        capabilities: Record<
          string,
          Record<string, (...args: unknown[]) => Promise<unknown>>
        >;
      }) {
        return {
          async write(_level: string, _message: string): Promise<void> {
            try {
              await context.capabilities["wasmos:log/audit-sink@0.1.0"]!.sink(
                "hangs",
              );
            } catch (err) {
              rejection = err;
            }
          },
        };
      },
    };
    const handle = await runWorkerDispatcher({
      entrypoint: "test:reverse-dispose",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
      capabilities: [
        { interface: "wasmos:log/audit-sink@0.1.0", methods: ["sink"] },
      ],
    });
    mock.deliver({
      id: "req-d",
      kind: "invoke",
      method: "write",
      args: ["info", "x"],
    });
    await flushMicrotasks();
    handle.dispose();
    await flushMicrotasks();
    expect(rejection).toBeInstanceOf(Error);
    expect((rejection as Error).message).toMatch(
      /dispatcher disposed while request/,
    );
    // The context should have been removed from the global so a
    // subsequent dispatcher does not inherit the old surface.
    const host = mock.self as unknown as {
      __wasmos_capabilities?: unknown;
    };
    expect(host.__wasmos_capabilities).toBeUndefined();
  });

  it("silently drops reverse-invoke replies for unknown ids", async () => {
    const mock = makeSelfMock();
    const { module } = makeLogModule();
    await runWorkerDispatcher({
      entrypoint: "test:reverse-unknown",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
      capabilities: [
        { interface: "wasmos:log/audit-sink@0.1.0", methods: ["sink"] },
      ],
    });
    // A stale or spoofed reply — no pending entry to resolve.
    // Should NOT throw and should NOT affect the outbound queue.
    mock.deliver({
      id: "ghost-id",
      kind: "ok-parent",
      value: "ignored",
    });
    await flushMicrotasks();
    expect(mock.outbound).toHaveLength(0);
  });

  it("omits capability surface when no descriptors are granted", async () => {
    const mock = makeSelfMock();
    let capturedContext: {
      capabilities: Record<string, Record<string, unknown>>;
    } | null = null;
    const module = {
      createExtension(context: {
        capabilities: Record<string, Record<string, unknown>>;
      }) {
        capturedContext = context;
        return { write(_l: string, _m: string): void {} };
      },
    };
    await runWorkerDispatcher({
      entrypoint: "test:no-caps",
      world: LOG_WORLD,
      self: mock.self,
      loadModule: async () => module,
      // capabilities intentionally omitted — Phase-2 backwards
      // compatibility. The context still exists (factory receives
      // an argument) but its capabilities map is empty.
    });
    expect(capturedContext).not.toBeNull();
    expect(
      Object.keys(capturedContext!.capabilities),
    ).toHaveLength(0);
  });
});
