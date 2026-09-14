import { describe, expect, it, vi } from "vitest";
import { subscribeWithCallbacks, toError } from "./runtime.js";
import type { DatasetError, SubscriptionUpdate } from "./types.js";
import type { Subscription } from "./runtime.js";
import type { Cell, Dataset as VizDataset, Delta, Row } from "@wasmos/protocol/viz";

const S = (val: string): Cell => ({ tag: "string-cell", val });
const N = (val: number): Cell => ({ tag: "number-cell", val });
function row(...cells: Cell[]): Row {
  return { cells };
}

function ds(rows: Row[]): VizDataset {
  return {
    columns: [
      { name: "category", type: { tag: "string-type" } },
      { name: "value", type: { tag: "number-type" } },
    ],
    rows,
  };
}

/**
 * Build a scripted subscription whose `next()` resolves to each
 * update in `queue` in order, then `null` (drained). `close()` is a
 * spy so tests can assert the wrapper closes the underlying handle
 * exactly once.
 */
function scriptedSubscription(
  queue: SubscriptionUpdate[],
): { sub: Subscription; closeSpy: ReturnType<typeof vi.fn> } {
  let i = 0;
  const closeSpy = vi.fn();
  const sub: Subscription = {
    async next() {
      if (i >= queue.length) return null;
      return queue[i++]!;
    },
    close: closeSpy,
  };
  return { sub, closeSpy };
}

describe("subscribeWithCallbacks", () => {
  it("fires onInitial exactly once, then onDelta per delta update", async () => {
    const initial = ds([row(S("a"), N(1))]);
    const delta: Delta = { positive: [row(S("b"), N(2))], negative: [] };
    const { sub } = scriptedSubscription([
      { tag: "initial", val: initial },
      { tag: "delta-update", val: delta },
    ]);

    const onInitial = vi.fn();
    const onDelta = vi.fn();
    subscribeWithCallbacks(sub, { onInitial, onDelta });

    // Yield until the wrapper's async loop drains the scripted queue.
    await new Promise((r) => setTimeout(r, 0));
    await new Promise((r) => setTimeout(r, 0));

    expect(onInitial).toHaveBeenCalledTimes(1);
    expect(onInitial).toHaveBeenCalledWith(initial);
    expect(onDelta).toHaveBeenCalledTimes(1);
    expect(onDelta).toHaveBeenCalledWith(delta);
  });

  it("closes the underlying subscription when the queue drains", async () => {
    const { sub, closeSpy } = scriptedSubscription([
      { tag: "initial", val: ds([]) },
    ]);
    subscribeWithCallbacks(sub, {
      onInitial: () => {},
      onDelta: () => {},
    });
    await new Promise((r) => setTimeout(r, 0));
    await new Promise((r) => setTimeout(r, 0));
    expect(closeSpy).toHaveBeenCalledTimes(1);
  });

  it("caller-initiated close is idempotent + short-circuits the underlying close", async () => {
    // Build a subscription whose next() blocks forever so the loop
    // sits at the await point until we close.
    let resolvePending: ((u: SubscriptionUpdate | null) => void) | null = null;
    const closeSpy = vi.fn();
    const sub: Subscription = {
      next() {
        return new Promise<SubscriptionUpdate | null>((resolve) => {
          resolvePending = resolve;
        });
      },
      close() {
        closeSpy();
        // Simulate the provider draining the pull loop as the
        // real mock does — resolve the pending promise with null.
        resolvePending?.(null);
      },
    };
    const wrapper = subscribeWithCallbacks(sub, {
      onInitial: () => {},
      onDelta: () => {},
    });
    await new Promise((r) => setTimeout(r, 0));
    wrapper.close();
    wrapper.close();
    expect(closeSpy).toHaveBeenCalledTimes(1);
  });

  it("onError fires + closes when the underlying next() throws", async () => {
    const boom = new Error("provider disconnected");
    const closeSpy = vi.fn();
    const sub: Subscription = {
      async next() {
        throw boom;
      },
      close: closeSpy,
    };
    const onError = vi.fn();
    subscribeWithCallbacks(sub, {
      onInitial: () => {},
      onDelta: () => {},
      onError,
    });
    await new Promise((r) => setTimeout(r, 0));
    await new Promise((r) => setTimeout(r, 0));
    expect(onError).toHaveBeenCalledTimes(1);
    expect(onError).toHaveBeenCalledWith(boom);
    expect(closeSpy).toHaveBeenCalledTimes(1);
  });
});

describe("toError", () => {
  it("lifts each DatasetError variant to a distinctly-named Error", () => {
    const parse: DatasetError = { tag: "parse-error", val: "line 1" };
    const exec: DatasetError = { tag: "execution-error", val: "no such column" };
    const unsup: DatasetError = { tag: "unsupported", val: "CTE" };
    expect(toError(parse).name).toBe("DatasetParseError");
    expect(toError(exec).name).toBe("DatasetExecutionError");
    expect(toError(unsup).name).toBe("DatasetUnsupportedError");
    expect(toError(parse).message).toBe("line 1");
  });
});
