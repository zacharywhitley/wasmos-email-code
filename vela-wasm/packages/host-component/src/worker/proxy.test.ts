import { describe, expect, it } from "vitest";
import {
  createWorkerProxy,
  WorkerAdapterError,
  type WorkerLike,
} from "./proxy.js";
import {
  ERROR_KIND,
  INVOKE_KIND,
  OK_KIND,
  type WorkerRequest,
} from "./envelope.js";

// Proxy tests use a fake `WorkerLike` — no real Worker, no
// MessageChannel. The mock records outbound frames and lets each
// test hand-craft the reply that arrives, so the proxy's
// correlation table + error mapping + dispose semantics are
// exercised in isolation.

interface WorkerMock {
  worker: WorkerLike;
  outbound: WorkerRequest[];
  deliver: (data: unknown) => void;
  terminateCount: () => number;
  listenerCount: () => number;
}

function makeWorkerMock(): WorkerMock {
  const listeners = new Set<(event: MessageEvent) => void>();
  const outbound: WorkerRequest[] = [];
  let terminated = 0;
  const worker: WorkerLike = {
    postMessage(data) {
      outbound.push(data as WorkerRequest);
    },
    addEventListener(_type, handler) {
      listeners.add(handler);
    },
    removeEventListener(_type, handler) {
      listeners.delete(handler);
    },
    terminate() {
      terminated += 1;
    },
  };
  const deliver = (data: unknown): void => {
    for (const listener of [...listeners]) {
      listener({ data } as MessageEvent);
    }
  };
  return {
    worker,
    outbound,
    deliver,
    terminateCount: () => terminated,
    listenerCount: () => listeners.size,
  };
}

const WORLD = "wasmos:log/log-implementer@0.1.0";

describe("createWorkerProxy — happy path", () => {
  it("posts an invoke request and resolves on ok response", async () => {
    const mock = makeWorkerMock();
    const proxy = createWorkerProxy({ worker: mock.worker, world: WORLD });
    const promise = proxy.invoke("write", ["info", "hello"]);

    expect(mock.outbound).toHaveLength(1);
    const req = mock.outbound[0]!;
    expect(req.kind).toBe(INVOKE_KIND);
    expect(req.method).toBe("write");
    expect(req.args).toEqual(["info", "hello"]);
    expect(typeof req.id).toBe("string");

    mock.deliver({ id: req.id, kind: OK_KIND, value: 42 });
    await expect(promise).resolves.toBe(42);
  });

  it("routes invocation through the methods proxy", async () => {
    const mock = makeWorkerMock();
    const proxy = createWorkerProxy({ worker: mock.worker, world: WORLD });
    const promise = (
      proxy.methods["write"] as (
        ...args: unknown[]
      ) => Promise<unknown>
    )("info", "via methods");

    const req = mock.outbound[0]!;
    expect(req.method).toBe("write");
    expect(req.args).toEqual(["info", "via methods"]);
    mock.deliver({ id: req.id, kind: OK_KIND, value: "ok" });
    await expect(promise).resolves.toBe("ok");
  });

  it("carries the world + interfaceId on the returned adapter", () => {
    const mock = makeWorkerMock();
    const proxy = createWorkerProxy({
      worker: mock.worker,
      world: WORLD,
      interfaceId: "wasmos:log/log@0.1.0",
    });
    expect(proxy.world).toBe(WORLD);
    expect(proxy.interfaceId).toBe("wasmos:log/log@0.1.0");
  });
});

describe("createWorkerProxy — error propagation", () => {
  it("rejects with a WorkerAdapterError when the worker replies with error", async () => {
    const mock = makeWorkerMock();
    const proxy = createWorkerProxy({ worker: mock.worker, world: WORLD });
    const promise = proxy.invoke("write", ["notALevel", "hello"]);
    const req = mock.outbound[0]!;
    mock.deliver({
      id: req.id,
      kind: ERROR_KIND,
      message: "level must be one of ...",
      name: "AdapterError",
    });
    await expect(promise).rejects.toBeInstanceOf(WorkerAdapterError);
    await expect(promise).rejects.toMatchObject({
      world: WORLD,
      originName: "AdapterError",
    });
  });

  it("rejects when postMessage throws", async () => {
    const mock = makeWorkerMock();
    const throwingWorker: WorkerLike = {
      ...mock.worker,
      postMessage() {
        throw new Error("cloning failed");
      },
    };
    const proxy = createWorkerProxy({ worker: throwingWorker, world: WORLD });
    await expect(proxy.invoke("write", ["info", "x"])).rejects.toBeInstanceOf(
      WorkerAdapterError,
    );
  });
});

describe("createWorkerProxy — correlation", () => {
  it("correlates out-of-order responses back to the right promise", async () => {
    const mock = makeWorkerMock();
    let n = 0;
    const proxy = createWorkerProxy({
      worker: mock.worker,
      world: WORLD,
      idGenerator: () => {
        n += 1;
        return `test-${n}`;
      },
    });

    const a = proxy.invoke("write", ["info", "A"]);
    const b = proxy.invoke("write", ["info", "B"]);
    const c = proxy.invoke("write", ["info", "C"]);

    expect(mock.outbound.map((r) => r.id)).toEqual([
      "test-1",
      "test-2",
      "test-3",
    ]);

    // Reply in a scrambled order.
    mock.deliver({ id: "test-2", kind: OK_KIND, value: "B-result" });
    mock.deliver({ id: "test-3", kind: OK_KIND, value: "C-result" });
    mock.deliver({ id: "test-1", kind: OK_KIND, value: "A-result" });

    await expect(a).resolves.toBe("A-result");
    await expect(b).resolves.toBe("B-result");
    await expect(c).resolves.toBe("C-result");
  });

  it("ignores responses with unknown ids", async () => {
    const mock = makeWorkerMock();
    const proxy = createWorkerProxy({ worker: mock.worker, world: WORLD });
    const p = proxy.invoke("write", ["info", "hi"]);
    // Unrelated frame — should be dropped, the pending request stays alive.
    mock.deliver({ id: "not-a-real-id", kind: OK_KIND, value: "junk" });
    // Now reply properly.
    const req = mock.outbound[0]!;
    mock.deliver({ id: req.id, kind: OK_KIND, value: "hi-back" });
    await expect(p).resolves.toBe("hi-back");
  });

  it("silently drops malformed response frames", async () => {
    const mock = makeWorkerMock();
    const proxy = createWorkerProxy({ worker: mock.worker, world: WORLD });
    const p = proxy.invoke("write", ["info", "hi"]);
    mock.deliver({ some: "random noise" });
    mock.deliver(null);
    mock.deliver("string frame");
    const req = mock.outbound[0]!;
    mock.deliver({ id: req.id, kind: OK_KIND, value: "cool" });
    await expect(p).resolves.toBe("cool");
  });
});

describe("createWorkerProxy — reverse-invoke (D-019 capability grants)", () => {
  it("routes an inbound reverse-invoke to the granted adapter and posts ok-parent", async () => {
    const mock = makeWorkerMock();
    const audit: string[] = [];
    const capabilities = new Map([
      [
        "wasmos:log/audit-sink@0.1.0",
        {
          world: "wasmos:log/audit-sink@0.1.0",
          interfaceId: "wasmos:log/audit-sink@0.1.0",
          methods: {},
          invoke(method: string, args: readonly unknown[]): unknown {
            expect(method).toBe("sink");
            audit.push(args[0] as string);
            return undefined;
          },
        },
      ],
    ]);
    createWorkerProxy({
      worker: mock.worker,
      world: WORLD,
      capabilities,
    });
    mock.deliver({
      id: "rev-1",
      kind: "invoke-parent",
      interface: "wasmos:log/audit-sink@0.1.0",
      method: "sink",
      args: ["[info] hi"],
    });
    // Reverse-invoke dispatch flows through Promise.resolve().then
    // — flush a couple of microtasks to let the reply land.
    await Promise.resolve();
    await Promise.resolve();
    expect(audit).toEqual(["[info] hi"]);
    const reply = mock.outbound.find(
      (f) =>
        typeof f === "object" &&
        f !== null &&
        (f as Record<string, unknown>)["kind"] === "ok-parent",
    );
    expect(reply).toBeDefined();
    expect(reply as Record<string, unknown>).toMatchObject({
      id: "rev-1",
      kind: "ok-parent",
      value: undefined,
    });
  });

  it("posts error-parent when the granted adapter throws", async () => {
    const mock = makeWorkerMock();
    const capabilities = new Map([
      [
        "wasmos:log/audit-sink@0.1.0",
        {
          world: "wasmos:log/audit-sink@0.1.0",
          interfaceId: "wasmos:log/audit-sink@0.1.0",
          methods: {},
          invoke(): unknown {
            throw new TypeError("audit sink refused");
          },
        },
      ],
    ]);
    createWorkerProxy({
      worker: mock.worker,
      world: WORLD,
      capabilities,
    });
    mock.deliver({
      id: "rev-2",
      kind: "invoke-parent",
      interface: "wasmos:log/audit-sink@0.1.0",
      method: "sink",
      args: ["bad"],
    });
    await Promise.resolve();
    await Promise.resolve();
    const reply = mock.outbound.find(
      (f) =>
        typeof f === "object" &&
        f !== null &&
        (f as Record<string, unknown>)["kind"] === "error-parent",
    );
    expect(reply).toBeDefined();
    expect(reply as Record<string, unknown>).toMatchObject({
      id: "rev-2",
      kind: "error-parent",
      message: "audit sink refused",
      name: "TypeError",
    });
  });

  it("posts error-parent when the interface was not granted", async () => {
    const mock = makeWorkerMock();
    // No capabilities passed — a worker that invokes ANYTHING
    // gets the targeted error.
    createWorkerProxy({ worker: mock.worker, world: WORLD });
    mock.deliver({
      id: "rev-3",
      kind: "invoke-parent",
      interface: "wasmos:log/audit-sink@0.1.0",
      method: "sink",
      args: [""],
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(mock.outbound).toHaveLength(1);
    expect(mock.outbound[0] as unknown as Record<string, unknown>).toMatchObject(
      {
        id: "rev-3",
        kind: "error-parent",
        name: "WorkerAdapterError",
        message:
          "no capability granted for interface wasmos:log/audit-sink@0.1.0",
      },
    );
  });

  it("does not confuse a reverse-invoke request with a plain-invoke reply", async () => {
    const mock = makeWorkerMock();
    const capabilities = new Map([
      [
        "wasmos:log/audit-sink@0.1.0",
        {
          world: "x",
          interfaceId: "x",
          methods: {},
          invoke(): unknown {
            return "handled";
          },
        },
      ],
    ]);
    const proxy = createWorkerProxy({
      worker: mock.worker,
      world: WORLD,
      capabilities,
    });
    // Kick off a normal invoke — its request lands on outbound.
    const p = proxy.invoke("write", ["info", "hello"]);
    const req = mock.outbound[0]!;
    // A reverse-invoke interleaves before the reply.
    mock.deliver({
      id: "rev-4",
      kind: "invoke-parent",
      interface: "wasmos:log/audit-sink@0.1.0",
      method: "sink",
      args: ["interleaved"],
    });
    await Promise.resolve();
    await Promise.resolve();
    // Reply to the plain invoke.
    mock.deliver({ id: req.id, kind: "ok", value: 42 });
    await expect(p).resolves.toBe(42);
  });
});

describe("createWorkerProxy — dispose", () => {
  it("rejects in-flight requests and detaches on dispose", async () => {
    const mock = makeWorkerMock();
    const proxy = createWorkerProxy({ worker: mock.worker, world: WORLD });
    const p = proxy.invoke("write", ["info", "x"]);
    expect(mock.listenerCount()).toBe(1);
    proxy.dispose();
    await expect(p).rejects.toBeInstanceOf(WorkerAdapterError);
    await expect(p).rejects.toThrow(/worker disposed while request/);
    expect(mock.listenerCount()).toBe(0);
    expect(mock.terminateCount()).toBe(1);
  });

  it("rejects new invokes after dispose", async () => {
    const mock = makeWorkerMock();
    const proxy = createWorkerProxy({ worker: mock.worker, world: WORLD });
    proxy.dispose();
    await expect(proxy.invoke("write", ["info", "x"])).rejects.toBeInstanceOf(
      WorkerAdapterError,
    );
    await expect(proxy.invoke("write", ["info", "x"])).rejects.toThrow(
      /worker proxy has been disposed/,
    );
  });

  it("is idempotent", async () => {
    const mock = makeWorkerMock();
    const proxy = createWorkerProxy({ worker: mock.worker, world: WORLD });
    proxy.dispose();
    proxy.dispose();
    expect(mock.terminateCount()).toBe(1);
  });

  it("survives a terminate() that throws", async () => {
    const mock = makeWorkerMock();
    const angryWorker: WorkerLike = {
      ...mock.worker,
      terminate() {
        throw new Error("terminate refused");
      },
    };
    const proxy = createWorkerProxy({ worker: angryWorker, world: WORLD });
    expect(() => proxy.dispose()).not.toThrow();
  });
});
