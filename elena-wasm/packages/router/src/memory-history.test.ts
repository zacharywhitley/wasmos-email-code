import { describe, expect, it } from "vitest";
import { createMemoryHistory } from "./memory-history.js";

describe("createMemoryHistory", () => {
  it("starts at '/' by default", () => {
    const h = createMemoryHistory();
    expect(h.location()).toBe("/");
  });

  it("honors the initial URL", () => {
    const h = createMemoryHistory({ initial: "/foo" });
    expect(h.location()).toBe("/foo");
  });

  it("push advances the stack + notifies listeners", () => {
    const h = createMemoryHistory();
    const seen: string[] = [];
    h.listen((u) => seen.push(u));

    h.push("/a");
    h.push("/b");

    expect(seen).toEqual(["/a", "/b"]);
    expect(h.location()).toBe("/b");
  });

  it("replace swaps the top of the stack + notifies", () => {
    const h = createMemoryHistory();
    const seen: string[] = [];
    h.listen((u) => seen.push(u));

    h.push("/a");
    h.replace("/a2");

    expect(seen).toEqual(["/a", "/a2"]);
    expect(h.location()).toBe("/a2");
  });

  it("back / forward step the cursor + notify", () => {
    const h = createMemoryHistory();
    const seen: string[] = [];
    h.listen((u) => seen.push(u));

    h.push("/a");
    h.push("/b");
    seen.length = 0;
    h.back();
    expect(h.location()).toBe("/a");
    expect(seen).toEqual(["/a"]);

    h.forward();
    expect(h.location()).toBe("/b");
    expect(seen).toEqual(["/a", "/b"]);
  });

  it("back at the start of the stack is a no-op", () => {
    const h = createMemoryHistory();
    const seen: string[] = [];
    h.listen((u) => seen.push(u));
    h.back();
    expect(seen).toEqual([]);
    expect(h.location()).toBe("/");
  });

  it("forward past the end of the stack is a no-op", () => {
    const h = createMemoryHistory();
    const seen: string[] = [];
    h.listen((u) => seen.push(u));
    h.push("/a");
    seen.length = 0;
    h.forward();
    expect(seen).toEqual([]);
    expect(h.location()).toBe("/a");
  });

  it("push after back truncates the forward stack", () => {
    const h = createMemoryHistory();
    h.push("/a");
    h.push("/b");
    h.back(); // cursor at /a
    h.push("/c"); // truncates /b
    h.forward();
    // Forward is now a no-op — /b was truncated.
    expect(h.location()).toBe("/c");
  });

  it("unsubscribe stops notifications", () => {
    const h = createMemoryHistory();
    const seen: string[] = [];
    const unsub = h.listen((u) => seen.push(u));
    h.push("/a");
    unsub();
    h.push("/b");
    expect(seen).toEqual(["/a"]);
  });
});
