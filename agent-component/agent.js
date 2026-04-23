/**
 * WasmMachine Agent Component v0.2.0
 *
 * A wasip2 component running an agentic loop inside the sandbox.
 * All external effects mediated through WASI capabilities.
 *
 * Capabilities used:
 *   - wasi:filesystem  → workspace read/write, config loading
 *   - wasi:http (fetch) → Anthropic API calls
 *   - Shared filesystem IPC → bash command execution
 */

import * as fsPreopens from "wasi:filesystem/preopens@0.2.0";

// ================================================================
// WASI Filesystem helpers
// ================================================================

function getPreopen(mountPath) {
  const dirs = fsPreopens.getDirectories();
  for (const [desc, path] of dirs) {
    if (path === mountPath) return desc;
  }
  return null;
}

function readFile(fullPath) {
  // Parse mount point from path: /workspace/foo → mount=/workspace, rel=foo
  const dirs = fsPreopens.getDirectories();
  for (const [desc, mountPath] of dirs) {
    if (fullPath === mountPath || fullPath.startsWith(mountPath + "/")) {
      const relPath = fullPath === mountPath ? "." : fullPath.slice(mountPath.length + 1);
      if (relPath === "." || relPath === "") return null;
      try {
        const fd = desc.openAt({}, relPath, {}, { read: true });
        const stat = fd.stat();
        const size = Number(stat.size);
        if (size === 0) return "";
        const [data] = fd.read(size + 1, 0n);
        return new TextDecoder().decode(new Uint8Array(data));
      } catch {
        return null;
      }
    }
  }
  return null;
}

function writeFile(fullPath, content) {
  const dirs = fsPreopens.getDirectories();
  for (const [desc, mountPath] of dirs) {
    if (fullPath.startsWith(mountPath + "/")) {
      const relPath = fullPath.slice(mountPath.length + 1);
      try {
        const fd = desc.openAt(
          {}, relPath,
          { create: true, truncate: true },
          { write: true },
        );
        fd.write(new TextEncoder().encode(content), 0n);
        return true;
      } catch {
        return false;
      }
    }
  }
  return false;
}

function listDirectory(fullPath) {
  const dirs = fsPreopens.getDirectories();
  for (const [desc, mountPath] of dirs) {
    if (fullPath === mountPath || fullPath.startsWith(mountPath + "/")) {
      const relPath = fullPath === mountPath ? "." : fullPath.slice(mountPath.length + 1);
      try {
        let target = desc;
        if (relPath !== ".") {
          target = desc.openAt({}, relPath, { directory: true }, { read: true });
        }
        const stream = target.readDirectory();
        const entries = [];
        try {
          while (true) {
            const entry = stream.readDirectoryEntry();
            if (!entry) break;
            entries.push(entry.name + (entry.type === "directory" ? "/" : ""));
          }
        } catch {}
        return entries;
      } catch {
        return null;
      }
    }
  }
  return null;
}

function fileExists(fullPath) {
  return readFile(fullPath) !== null;
}

function removeFile(fullPath) {
  const dirs = fsPreopens.getDirectories();
  for (const [desc, mountPath] of dirs) {
    if (fullPath.startsWith(mountPath + "/")) {
      const relPath = fullPath.slice(mountPath.length + 1);
      try {
        desc.unlinkFileAt(relPath);
        return true;
      } catch {
        return false;
      }
    }
  }
  return false;
}

// ================================================================
// Tool definitions
// ================================================================

const TOOLS = [
  {
    name: "bash",
    description: "Execute a bash command in the sandbox workspace.",
    input_schema: {
      type: "object",
      properties: {
        command: { type: "string", description: "The bash command to execute" },
      },
      required: ["command"],
    },
  },
  {
    name: "read_file",
    description: "Read the contents of a file.",
    input_schema: {
      type: "object",
      properties: {
        path: { type: "string", description: "Absolute path to the file" },
      },
      required: ["path"],
    },
  },
  {
    name: "write_file",
    description: "Write content to a file. Creates it if it doesn't exist.",
    input_schema: {
      type: "object",
      properties: {
        path: { type: "string", description: "Absolute path" },
        content: { type: "string", description: "Content to write" },
      },
      required: ["path", "content"],
    },
  },
  {
    name: "list_files",
    description: "List files and directories at a path.",
    input_schema: {
      type: "object",
      properties: {
        path: { type: "string", description: "Directory path to list" },
      },
      required: ["path"],
    },
  },
];

// ================================================================
// Tool execution
// ================================================================

function executeTool(name, input) {
  try {
    switch (name) {
      case "read_file": {
        const content = readFile(input.path);
        if (content === null) return { ok: false, output: `File not found: ${input.path}` };
        return { ok: true, output: content };
      }
      case "write_file": {
        if (writeFile(input.path, input.content))
          return { ok: true, output: `Wrote ${input.content.length} bytes to ${input.path}` };
        return { ok: false, output: `Write failed: ${input.path}` };
      }
      case "list_files": {
        const entries = listDirectory(input.path);
        if (!entries) return { ok: false, output: `Not found: ${input.path}` };
        return { ok: true, output: entries.join("\n") };
      }
      case "bash":
        return executeBash(input);
      default:
        return { ok: false, output: `Unknown tool: ${name}` };
    }
  } catch (e) {
    return { ok: false, output: `Error: ${e.message || e}` };
  }
}

/**
 * Execute bash via IPC file protocol.
 *
 * 1. Write command to /run/wasm/ipc/cmd
 * 2. Write "1" to /run/wasm/ipc/ready
 * 3. Poll for /run/wasm/ipc/done
 * 4. Read stdout/stderr/exit
 * 5. Clean up
 */
function executeBash(input) {
  const ipc = "/run/wasm/ipc";

  if (!writeFile(`${ipc}/cmd`, input.command)) {
    return { ok: false, output: "IPC unavailable — no bash execution in this environment" };
  }

  writeFile(`${ipc}/ready`, "1");

  // Poll for completion
  const deadline = Date.now() + 30000;
  while (Date.now() < deadline) {
    if (readFile(`${ipc}/done`) !== null) break;
    // Busy-wait ~50ms
    const t = Date.now();
    while (Date.now() - t < 50) {}
  }

  if (readFile(`${ipc}/done`) === null) {
    removeFile(`${ipc}/ready`);
    removeFile(`${ipc}/cmd`);
    return { ok: false, output: "Bash timeout (30s)" };
  }

  const stdout = readFile(`${ipc}/stdout`) || "";
  const stderr = readFile(`${ipc}/stderr`) || "";
  const exitCode = parseInt(readFile(`${ipc}/exit`) || "1", 10);

  // Clean up
  removeFile(`${ipc}/done`);
  removeFile(`${ipc}/ready`);
  removeFile(`${ipc}/cmd`);
  removeFile(`${ipc}/stdout`);
  removeFile(`${ipc}/stderr`);
  removeFile(`${ipc}/exit`);

  const output = stdout + (stderr ? `\nSTDERR:\n${stderr}` : "");
  return { ok: exitCode === 0, output };
}

// ================================================================
// Anthropic API
// ================================================================

async function callAnthropic(messages, apiKey) {
  const resp = await fetch("https://api.anthropic.com/v1/messages", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "x-api-key": apiKey,
      "anthropic-version": "2023-06-01",
    },
    body: JSON.stringify({
      model: "claude-sonnet-4-6",
      max_tokens: 8096,
      system: "You are an agent running inside a WasmMachine sandbox. Your workspace is mounted at /workspace. All file paths should use /workspace as the root. You can read, write, and list files in /workspace. You can execute bash commands which run in the workspace directory. Be concise.",
      tools: TOOLS,
      messages,
    }),
  });

  if (!resp.ok) {
    const text = await resp.text();
    throw new Error(`API ${resp.status}: ${text}`);
  }
  return await resp.json();
}

// ================================================================
// Agent loop
// ================================================================

async function runAgent(prompt, apiKey) {
  const messages = [{ role: "user", content: prompt }];
  const maxTurns = 30;

  for (let turn = 1; turn <= maxTurns; turn++) {
    console.error(`[agent] turn ${turn}`);

    const response = await callAnthropic(messages, apiKey);

    const toolUses = (response.content || []).filter((b) => b.type === "tool_use");
    const texts = (response.content || []).filter((b) => b.type === "text");

    for (const t of texts) console.log(t.text);

    if (toolUses.length === 0 || response.stop_reason === "end_turn") {
      return { turns: turn, stop: response.stop_reason };
    }

    messages.push({ role: "assistant", content: response.content });

    const results = [];
    for (const tu of toolUses) {
      console.error(`[agent] ${tu.name}: ${JSON.stringify(tu.input).slice(0, 120)}`);
      const r = executeTool(tu.name, tu.input);
      console.error(`[agent] → ${r.ok ? "ok" : "err"}: ${r.output.slice(0, 200)}`);
      results.push({
        type: "tool_result",
        tool_use_id: tu.id,
        content: r.output,
        is_error: !r.ok,
      });
    }
    messages.push({ role: "user", content: results });
  }
  return { turns: maxTurns, stop: "max_turns" };
}

// ================================================================
// Entry point
// ================================================================

export const run = {
  async run() {
    console.error("[agent] WasmMachine Agent v0.2.0");

    // Load API key from projected config
    const apiKey = (readFile("/run/wasm/api-key") || "").trim();
    if (!apiKey) {
      console.error("[agent] No API key at /run/wasm/api-key");
      return;
    }
    console.error("[agent] API key loaded");

    // Load prompt
    const prompt = (readFile("/run/wasm/prompt") || "List files in /workspace").trim();
    console.error("[agent] prompt: " + prompt.slice(0, 100));

    try {
      const result = await runAgent(prompt, apiKey);
      console.error(`[agent] done: ${result.turns} turns, stop=${result.stop}`);
    } catch (e) {
      console.error("[agent] fatal:", e.message || e);
    }
  },
};
