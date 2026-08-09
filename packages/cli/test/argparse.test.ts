// Tests for the tiny hand-rolled arg parser + the dispatch shape.
//
// The parser is small enough that a targeted matrix here is
// meaningful: subcommand + positional order, --flag value / --flag=value
// / bare --flag, and `--` passthrough.
//
// Dispatch is exercised through `dispatch(parseArgs(...))` — mocking
// stdout via console.log spies to check help + unknown-subcommand
// paths without spawning a subprocess.

import { afterEach, describe, expect, it, vi } from "vitest";
import { boolFlag, parseArgs, stringFlag } from "../src/argparse.js";
import { dispatch } from "../src/bin.js";

describe("parseArgs", () => {
  it("parses a bare subcommand", () => {
    const a = parseArgs(["create"]);
    expect(a.subcommand).toBe("create");
    expect(a.positional).toEqual([]);
    expect(a.flags).toEqual({});
    expect(a.passthrough).toEqual([]);
  });

  it("captures positional args in order after the subcommand", () => {
    const a = parseArgs(["create", "my-app", "extra"]);
    expect(a.subcommand).toBe("create");
    expect(a.positional).toEqual(["my-app", "extra"]);
  });

  it("supports --flag value and --flag=value syntaxes", () => {
    const a = parseArgs(["create", "--template", "kanban", "--dry-run"]);
    expect(a.flags["template"]).toBe("kanban");
    expect(a.flags["dry-run"]).toBe(true);

    const b = parseArgs(["create", "--template=chat"]);
    expect(b.flags["template"]).toBe("chat");
  });

  it("treats a bare --flag as boolean true", () => {
    const a = parseArgs(["add", "--list"]);
    expect(a.flags["list"]).toBe(true);
  });

  it("terminates flag parsing at `--` and captures passthrough", () => {
    const a = parseArgs(["dev", "--port", "5555", "--", "--host", "0.0.0.0"]);
    expect(a.flags["port"]).toBe("5555");
    expect(a.passthrough).toEqual(["--host", "0.0.0.0"]);
  });

  it("handles zero-arg input", () => {
    const a = parseArgs([]);
    expect(a.subcommand).toBeUndefined();
  });

  it("stringFlag returns strings only, undefined for bare/absent", () => {
    const flags = { a: "value", b: true } as Record<string, string | boolean>;
    expect(stringFlag(flags, "a")).toBe("value");
    expect(stringFlag(flags, "b")).toBeUndefined();
    expect(stringFlag(flags, "missing")).toBeUndefined();
  });

  it("boolFlag returns true iff set (bare or 'true' string)", () => {
    const flags = { a: true, b: "true", c: "false", d: "x" } as Record<
      string,
      string | boolean
    >;
    expect(boolFlag(flags, "a")).toBe(true);
    expect(boolFlag(flags, "b")).toBe(true);
    expect(boolFlag(flags, "c")).toBe(false);
    expect(boolFlag(flags, "d")).toBe(false);
    expect(boolFlag(flags, "missing")).toBe(false);
  });
});

describe("dispatch", () => {
  let logs: string[];
  let errs: string[];
  const logSpy = vi.spyOn(console, "log").mockImplementation((...args) => {
    logs.push(args.join(" "));
  });
  const errSpy = vi.spyOn(console, "error").mockImplementation((...args) => {
    errs.push(args.join(" "));
  });

  afterEach(() => {
    logSpy.mockClear();
    errSpy.mockClear();
  });

  it("prints help and returns 0 when no subcommand", async () => {
    logs = [];
    errs = [];
    const code = await dispatch(parseArgs([]));
    expect(code).toBe(0);
    expect(logs.join("\n")).toMatch(/Usage:/);
  });

  it("prints help for --help", async () => {
    logs = [];
    errs = [];
    const code = await dispatch(parseArgs(["--help"]));
    expect(code).toBe(0);
    expect(logs.join("\n")).toMatch(/vela create/);
  });

  it("routes `version` to runVersion (prints a version line)", async () => {
    // Redirect stdout via a spy on process.stdout.write since
    // runVersion uses that directly.
    const writes: string[] = [];
    const writeSpy = vi
      .spyOn(process.stdout, "write")
      .mockImplementation((chunk: string | Uint8Array) => {
        writes.push(String(chunk));
        return true;
      });
    const code = await dispatch(parseArgs(["version"]));
    writeSpy.mockRestore();
    expect(code).toBe(0);
    expect(writes.join("")).toMatch(/^vela \d/);
  });

  it("routes `-v` alias to runVersion", async () => {
    const writes: string[] = [];
    const writeSpy = vi
      .spyOn(process.stdout, "write")
      .mockImplementation((chunk: string | Uint8Array) => {
        writes.push(String(chunk));
        return true;
      });
    const code = await dispatch(parseArgs(["-v"]));
    writeSpy.mockRestore();
    expect(code).toBe(0);
    expect(writes.join("")).toMatch(/vela /);
  });

  it("exits non-zero with a helpful message on unknown subcommand", async () => {
    logs = [];
    errs = [];
    const code = await dispatch(parseArgs(["nonesuch"]));
    expect(code).toBe(1);
    expect(errs.join("\n")).toMatch(/unknown subcommand/);
    expect(errs.join("\n")).toMatch(/--help/);
  });
});
