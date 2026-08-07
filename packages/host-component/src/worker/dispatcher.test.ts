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
