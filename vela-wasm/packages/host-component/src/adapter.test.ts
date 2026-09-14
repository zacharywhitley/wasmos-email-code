import { describe, expect, it, vi } from "vitest";
import { AdapterError, createHostAdapter } from "./adapter.js";

const LOG_WORLD = "wasmos:log/log-implementer@0.1.0";

describe("createHostAdapter — structural validation", () => {
  it("wraps a module with a top-level write(level, message) export", () => {
    const write = vi.fn();
    const adapter = createHostAdapter({ write }, LOG_WORLD);
    expect(adapter.world).toBe(LOG_WORLD);
    expect(adapter.interfaceId).toBe("wasmos:log/log@0.1.0");
    expect(Object.keys(adapter.methods)).toEqual(["write"]);
  });

  it("accepts a write method exposed on a default export", () => {
    const write = vi.fn();
    const adapter = createHostAdapter({ default: { write } }, LOG_WORLD);
    adapter.methods["write"]!("info", "hello");
    expect(write).toHaveBeenCalledWith("info", "hello");
  });

  it("accepts a write method exposed on an `implementer` export", () => {
    const write = vi.fn();
    const adapter = createHostAdapter(
      { implementer: { write } },
      LOG_WORLD,
    );
    adapter.methods["write"]!("warning", "check the wiring");
    expect(write).toHaveBeenCalledWith("warning", "check the wiring");
  });

  it("throws when the module is missing the write method", () => {
    try {
      createHostAdapter({}, LOG_WORLD);
      throw new Error("expected throw");
    } catch (err) {
      expect(err).toBeInstanceOf(AdapterError);
      expect((err as AdapterError).detail).toMatch(/missing method: write/);
    }
  });

  it("throws when write has the wrong fixed arity", () => {
    try {
      createHostAdapter({ write: (_lvl: unknown) => {} }, LOG_WORLD);
      throw new Error("expected throw");
    } catch (err) {
      expect(err).toBeInstanceOf(AdapterError);
      expect((err as AdapterError).detail).toMatch(/arity 1, expected 2/);
    }
  });

  it("accepts a spread-signature write (length === 0) — arity check permits it", () => {
    const write = vi.fn((..._args: unknown[]) => {});
    const adapter = createHostAdapter({ write }, LOG_WORLD);
    adapter.methods["write"]!("info", "x");
    expect(write).toHaveBeenCalledWith("info", "x");
  });

  it("rejects a non-object module", () => {
    expect(() => createHostAdapter(null as unknown as object, LOG_WORLD)).toThrow(
      AdapterError,
    );
  });

  it("rejects an unregistered world", () => {
    try {
      createHostAdapter({}, "wasmos:unknown/x@0.1.0");
      throw new Error("expected throw");
    } catch (err) {
      expect(err).toBeInstanceOf(AdapterError);
      expect((err as AdapterError).detail).toMatch(/no world descriptor/);
    }
  });

  it("returns a frozen adapter (spec-shaped opacity)", () => {
    const adapter = createHostAdapter(
      { write: (_l: unknown, _m: unknown) => {} },
      LOG_WORLD,
    );
    expect(Object.isFrozen(adapter)).toBe(true);
    expect(Object.isFrozen(adapter.methods)).toBe(true);
  });
});

describe("createHostAdapter — value validation for the log world", () => {
  it("round-trips a valid write(level, message) call at every level", () => {
    const write = vi.fn();
    const adapter = createHostAdapter({ write }, LOG_WORLD);
    for (const level of ["debug", "info", "warning", "error"]) {
      adapter.methods["write"]!(level, `msg at ${level}`);
    }
    expect(write).toHaveBeenCalledTimes(4);
    expect(write.mock.calls[0]).toEqual(["debug", "msg at debug"]);
    expect(write.mock.calls[3]).toEqual(["error", "msg at error"]);
  });

  it("throws AdapterError on an unknown level", () => {
    const write = vi.fn();
    const adapter = createHostAdapter({ write }, LOG_WORLD);
    expect(() => adapter.methods["write"]!("critical", "boom")).toThrow(
      AdapterError,
    );
    expect(write).not.toHaveBeenCalled();
  });

  it("throws AdapterError on a non-string message", () => {
    const write = vi.fn();
    const adapter = createHostAdapter({ write }, LOG_WORLD);
    expect(() =>
      adapter.methods["write"]!("info", 42 as unknown as string),
    ).toThrow(AdapterError);
    expect(write).not.toHaveBeenCalled();
  });

  it("throws AdapterError on wrong per-call arity", () => {
    const adapter = createHostAdapter(
      { write: (_l: unknown, _m: unknown) => {} },
      LOG_WORLD,
    );
    expect(() =>
      (adapter.methods["write"] as (...args: unknown[]) => unknown)("info"),
    ).toThrow(AdapterError);
  });
});

describe("createHostAdapter — invoke() dispatch", () => {
  it("dispatches through invoke() by string method name", () => {
    const write = vi.fn();
    const adapter = createHostAdapter({ write }, LOG_WORLD);
    adapter.invoke("write", ["info", "via invoke"]);
    expect(write).toHaveBeenCalledWith("info", "via invoke");
  });

  it("throws AdapterError for an unknown method name", () => {
    const adapter = createHostAdapter(
      { write: (_l: unknown, _m: unknown) => {} },
      LOG_WORLD,
    );
    try {
      adapter.invoke("nonexistent", []);
      throw new Error("expected throw");
    } catch (err) {
      expect(err).toBeInstanceOf(AdapterError);
      expect((err as AdapterError).detail).toMatch(/no such method/);
    }
  });
});
