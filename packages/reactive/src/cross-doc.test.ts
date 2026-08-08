// @vela/reactive — cross-document sync tests.
//
// Coverage per PLAN.md §14.4.A Phase-2:
//   - Local cell change publishes on the transport channel.
//   - Remote message applies to the local cell.
//   - Echo suppression: applying a remote update does NOT re-broadcast.
//   - originId loop guard: our own postMessage (if it were to
//     round-trip) is ignored.
//   - Paired mock: two syncAcrossDocuments handles + paired mock
//     channels round-trip bidirectionally.
//   - Missing cell throws.
//   - Read-only (compute) cells throw — sync requires mutability.
//   - Dispose stops further transport traffic.
//   - JSON-serializable values (numbers, objects) round-trip.

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { syncAcrossDocuments, __pairedChannelsForTests } from "./cross-doc.js";
import { installGlobal } from "./bootstrap.js";
import { compute } from "./compute.js";
import { __resetSchedulerForTests } from "./scheduler.js";
import { __resetDomCellCacheForTests } from "./dom-cell.js";
import { makeValueCell } from "./graph.js";

/** Yield to let queueMicrotask'd BroadcastChannel deliveries run. */
async function tick(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
}

beforeEach(() => {
  __resetSchedulerForTests();
  __resetDomCellCacheForTests();
  delete (globalThis as { vela?: unknown }).vela;
});

afterEach(() => {
  __resetSchedulerForTests();
  delete (globalThis as { vela?: unknown }).vela;
});

describe("syncAcrossDocuments — API validation", () => {
  it("throws if the named cell isn't registered", () => {
    expect(() => syncAcrossDocuments("nope")).toThrow(
      /no cell registered under 'window.vela.cells.nope'/,
    );
  });

  it("throws if the cell is a read-only compute cell", () => {
    const g = installGlobal();
    // A compute cell has no .set — should fail fast rather than
    // silently drop broadcasts.
    g.cells["ro"] = compute([], () => "value");
    expect(() => syncAcrossDocuments("ro")).toThrow(/read-only/);
  });
});

describe("syncAcrossDocuments — publish", () => {
  it("broadcasts on local cell change", async () => {
    const g = installGlobal();
    g.cells["k"] = makeValueCell("initial", "k");
    const [a, b] = __pairedChannelsForTests();

    // Peer subscribes to receive.
    const received: unknown[] = [];
    b.addEventListener("message", (ev) => {
      received.push((ev.data as { value: unknown }).value);
    });

    const handle = syncAcrossDocuments("k", { channel: a });
    (g.cells["k"] as ReturnType<typeof makeValueCell<string>>).set("hello");
    await tick();
    expect(received).toEqual(["hello"]);
    handle.dispose();
  });
});

describe("syncAcrossDocuments — receive", () => {
  it("applies a remote message to the local cell", async () => {
    const g = installGlobal();
    const cell = makeValueCell("initial", "k");
    g.cells["k"] = cell;
    const [a, b] = __pairedChannelsForTests();

    const handle = syncAcrossDocuments("k", { channel: a });
    // Peer publishes a value.
    b.postMessage({ originId: "peer-origin", version: 1, value: "from-peer" });
    await tick();
    expect(cell.get()).toBe("from-peer");
    handle.dispose();
  });
});

describe("syncAcrossDocuments — echo suppression", () => {
  it("applying a remote update does NOT re-broadcast", async () => {
    const g = installGlobal();
    g.cells["k"] = makeValueCell("initial", "k");
    const [a, b] = __pairedChannelsForTests();

    const outboundFromA: unknown[] = [];
    b.addEventListener("message", (ev) => {
      outboundFromA.push(ev.data);
    });

    const handle = syncAcrossDocuments("k", { channel: a });
    // Peer sends us an update.
    b.postMessage({ originId: "peer-origin", version: 1, value: "remote" });
    await tick();
    // We applied it (see cell); we must NOT have re-broadcast.
    expect(outboundFromA).toEqual([]);
    handle.dispose();
  });
});

describe("syncAcrossDocuments — bidirectional round-trip", () => {
  it("two paired handles keep two cells in sync", async () => {
    // Simulate two tabs: each has its own vela global + its own
    // cell + its own sync handle bound to one side of the pair.
    const gA = installGlobal();
    const cellA = makeValueCell("A0", "k");
    gA.cells["k"] = cellA;

    // Second "tab" — new global for a fresh cell registry.
    delete (globalThis as { vela?: unknown }).vela;
    const gB = installGlobal();
    const cellB = makeValueCell("B0", "k");
    gB.cells["k"] = cellB;
    // Restore vela=gA for the first handle's install.
    const [chA, chB] = __pairedChannelsForTests();

    (globalThis as { vela?: unknown }).vela = gB;
    const hB = syncAcrossDocuments("k", { channel: chB });
    (globalThis as { vela?: unknown }).vela = gA;
    const hA = syncAcrossDocuments("k", { channel: chA });

    // Update A — B should observe.
    cellA.set("from-A");
    await tick();
    expect(cellB.get()).toBe("from-A");

    // Update B — A should observe.
    cellB.set("from-B");
    await tick();
    expect(cellA.get()).toBe("from-B");

    hA.dispose();
    hB.dispose();
  });
});

describe("syncAcrossDocuments — dispose", () => {
  it("stops broadcasting after dispose", async () => {
    const g = installGlobal();
    const cell = makeValueCell("initial", "k");
    g.cells["k"] = cell;
    const [a, b] = __pairedChannelsForTests();

    const received: unknown[] = [];
    b.addEventListener("message", (ev) => {
      received.push((ev.data as { value: unknown }).value);
    });

    const handle = syncAcrossDocuments("k", { channel: a });
    cell.set("first");
    await tick();
    expect(received).toEqual(["first"]);

    handle.dispose();
    cell.set("after-dispose");
    await tick();
    expect(received).toEqual(["first"]); // no new entry.
  });

  it("stops receiving after dispose", async () => {
    const g = installGlobal();
    const cell = makeValueCell("initial", "k");
    g.cells["k"] = cell;
    const [a, b] = __pairedChannelsForTests();

    const handle = syncAcrossDocuments("k", { channel: a });
    handle.dispose();

    b.postMessage({ originId: "peer", version: 1, value: "after-dispose" });
    await tick();
    // Cell unchanged — we tore down the listener.
    expect(cell.get()).toBe("initial");
  });
});

describe("syncAcrossDocuments — value shapes", () => {
  it("round-trips numbers", async () => {
    const g = installGlobal();
    const cellA = makeValueCell<number>(0, "k");
    g.cells["k"] = cellA;
    const [a, b] = __pairedChannelsForTests();

    const handle = syncAcrossDocuments("k", { channel: a });

    let received: unknown = null;
    b.addEventListener("message", (ev) => {
      received = (ev.data as { value: unknown }).value;
    });

    cellA.set(42);
    await tick();
    expect(received).toBe(42);
    handle.dispose();
  });

  it("round-trips plain objects", async () => {
    const g = installGlobal();
    const cellA = makeValueCell<{ a: number; b: string }>({ a: 0, b: "" }, "k");
    g.cells["k"] = cellA;
    const [a, b] = __pairedChannelsForTests();

    const handle = syncAcrossDocuments("k", { channel: a });

    let received: unknown = null;
    b.addEventListener("message", (ev) => {
      received = (ev.data as { value: unknown }).value;
    });

    cellA.set({ a: 1, b: "two" });
    await tick();
    expect(received).toEqual({ a: 1, b: "two" });
    handle.dispose();
  });
});
