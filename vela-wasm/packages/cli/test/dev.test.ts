// Tests for `vela dev`.
//
// The command is a thin wrapper around a spawned Vite. Tests use the
// `runner` injection point to avoid spawning subprocesses — verifies
// argv shape, flag passthrough, and the "no vite.config" failure
// path.

import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { describe, expect, it, vi } from "vitest";
import { dev } from "../src/index.js";

function tmpWithConfig(config: string = "// config"): string {
  const dir = mkdtempSync(join(tmpdir(), "vela-dev-test-"));
  writeFileSync(join(dir, "vite.config.mjs"), config, "utf8");
  return dir;
}

describe("dev()", () => {
  it("forwards --port + --strictPort to the runner", async () => {
    const dir = tmpWithConfig();
    try {
      const seen: string[][] = [];
      const runner = vi.fn(async (argv: string[]) => {
        seen.push(argv);
        return 0;
      });
      const code = await dev({ projectPath: dir, port: 5555, runner });
      expect(code).toBe(0);
      expect(runner).toHaveBeenCalledOnce();
      expect(seen[0]).toEqual(["--port", "5555", "--strictPort"]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("forwards --host when set + passes through additional args", async () => {
    const dir = tmpWithConfig();
    try {
      const runner = vi.fn(async () => 0);
      await dev({
        projectPath: dir,
        host: "0.0.0.0",
        port: 5010,
        passthrough: ["--cors"],
        runner,
      });
      const argv = runner.mock.calls[0]![0] as string[];
      expect(argv).toContain("--host");
      expect(argv).toContain("0.0.0.0");
      expect(argv).toContain("--cors");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("returns 1 with a helpful error when no vite config is present", async () => {
    const dir = mkdtempSync(join(tmpdir(), "vela-dev-test-"));
    const errs: string[] = [];
    const spy = vi
      .spyOn(console, "error")
      .mockImplementation((...args) => {
        errs.push(args.join(" "));
      });
    try {
      const code = await dev({ projectPath: dir });
      expect(code).toBe(1);
      expect(errs.join("\n")).toMatch(/no vite\.config/);
    } finally {
      spy.mockRestore();
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("accepts vite.config.ts or vite.config.js in addition to .mjs", async () => {
    const dir = mkdtempSync(join(tmpdir(), "vela-dev-test-"));
    try {
      writeFileSync(join(dir, "vite.config.ts"), "// ts config", "utf8");
      const runner = vi.fn(async () => 0);
      const code = await dev({ projectPath: dir, runner });
      expect(code).toBe(0);
      expect(runner).toHaveBeenCalledOnce();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("propagates the runner's exit code", async () => {
    const dir = tmpWithConfig();
    try {
      const runner = vi.fn(async () => 2);
      const code = await dev({ projectPath: dir, runner });
      expect(code).toBe(2);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
