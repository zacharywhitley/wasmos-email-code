import { describe, expect, it, vi } from "vitest";
import { createHandleTable } from "../handle-table.js";

describe("createHandleTable", () => {
  it("assigns strictly positive handles starting at 1", () => {
    const t = createHandleTable<string>();
    expect(t.insert("a")).toBe(1);
    expect(t.insert("b")).toBe(2);
    expect(t.insert("c")).toBe(3);
    expect(t.size).toBe(3);
  });

  it("reuses handles from the free list on subsequent inserts (LIFO)", () => {
    const t = createHandleTable<string>();
    const h1 = t.insert("a");
    const h2 = t.insert("b");
    const h3 = t.insert("c");
    t.remove(h2);
    t.remove(h1);
    // Emitter's inlined table pops the free list LIFO; mirror that.
    const h4 = t.insert("d");
    const h5 = t.insert("e");
    expect(h4).toBe(h1);
    expect(h5).toBe(h2);
    expect(t.get(h3)).toBe("c");
    expect(t.get(h4)).toBe("d");
    expect(t.get(h5)).toBe("e");
  });

  it("get throws on unknown handles", () => {
    const t = createHandleTable<string>();
    expect(() => t.get(1)).toThrowError(/not found/);
    expect(() => t.get(0)).toThrowError(/not found/); // sentinel
    expect(() => t.get(-3)).toThrowError(/not found/);
    expect(() => t.get(999)).toThrowError(/not found/);
  });

  it("tryGet returns undefined for empty / unknown handles", () => {
    const t = createHandleTable<string>();
    const h = t.insert("x");
    expect(t.tryGet(h)).toBe("x");
    expect(t.tryGet(0)).toBeUndefined();
    expect(t.tryGet(999)).toBeUndefined();
    t.remove(h);
    expect(t.tryGet(h)).toBeUndefined();
  });

  it("has returns false for sentinel, empty, and out-of-range handles", () => {
    const t = createHandleTable<string>();
    const h = t.insert("a");
    expect(t.has(h)).toBe(true);
    expect(t.has(0)).toBe(false);
    expect(t.has(-1)).toBe(false);
    expect(t.has(999)).toBe(false);
    t.remove(h);
    expect(t.has(h)).toBe(false);
  });

  it("remove returns the evicted value and re-remove yields null (double-drop safe)", () => {
    const t = createHandleTable<string>();
    const h = t.insert("x");
    expect(t.remove(h)).toBe("x");
    expect(t.remove(h)).toBeNull();
  });

  it("insert refuses null / undefined values so slot semantics stay clean", () => {
    const t = createHandleTable<unknown>();
    expect(() => t.insert(null)).toThrow(TypeError);
    expect(() => t.insert(undefined)).toThrow(TypeError);
  });

  it("size tracks live entries across insert / remove churn", () => {
    const t = createHandleTable<number>();
    expect(t.size).toBe(0);
    const h1 = t.insert(10);
    const h2 = t.insert(20);
    expect(t.size).toBe(2);
    t.remove(h1);
    expect(t.size).toBe(1);
    t.insert(30);
    expect(t.size).toBe(2);
    t.remove(h2);
    t.clear();
    expect(t.size).toBe(0);
  });

  it("entries yields only live [handle, value] pairs in ascending handle order", () => {
    const t = createHandleTable<string>();
    const h1 = t.insert("a");
    const h2 = t.insert("b");
    const h3 = t.insert("c");
    t.remove(h2);
    const collected = Array.from(t.entries());
    expect(collected).toEqual([
      [h1, "a"],
      [h3, "c"],
    ]);
  });

  it("clear evicts every live entry and fires onEvict once per live handle", () => {
    const onEvict = vi.fn();
    const t = createHandleTable<string>({ onEvict });
    const h1 = t.insert("a");
    const h2 = t.insert("b");
    t.remove(h1); // fires onEvict for h1
    t.clear(); // fires onEvict for h2 only (h1 was already evicted)
    expect(onEvict).toHaveBeenCalledTimes(2);
    expect(onEvict).toHaveBeenNthCalledWith(1, h1, "a");
    expect(onEvict).toHaveBeenNthCalledWith(2, h2, "b");
    expect(t.size).toBe(0);
    // Post-clear, handles restart at 1 (no free-list carryover).
    expect(t.insert("fresh")).toBe(1);
  });

  it("onEvict is not called for a no-op double-drop", () => {
    const onEvict = vi.fn();
    const t = createHandleTable<string>({ onEvict });
    const h = t.insert("x");
    t.remove(h);
    t.remove(h); // no-op
    expect(onEvict).toHaveBeenCalledTimes(1);
  });
});
