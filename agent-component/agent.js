/**
 * WasmMachine Agent Component v0.3.0
 *
 * A governed agentic wasip2 component. Every tool call passes through
 * a policy engine before execution. All actions are audit-logged.
 *
 * Governance layers:
 *   1. Policy — per-tool allow/deny rules (paths, commands, hosts)
 *   2. Audit — structured transcript of every action and decision
 *   3. Capability manifest — derived from policy, not hand-authored
 */

import * as fsPreopens from "wasi:filesystem/preopens@0.2.0";

// ================================================================
// Policy engine
// ================================================================

/**
 * Policy is loaded from /run/wasm/policy.json or defaults to
 * a restrictive baseline. The policy governs:
 *   - Which paths can be read/written
 *   - Which bash commands are allowed/denied
 *   - Which network hosts can be contacted
 */

const DEFAULT_POLICY = {
  filesystem: {
    allowed_read: ["/workspace"],
    allowed_write: ["/workspace"],
    denied_patterns: [".env", "credentials", "secret", ".ssh", ".aws"],
  },
  bash: {
    enabled: true,
    denied_commands: ["rm -rf /", "curl", "wget", "nc", "ssh", "scp"],
    denied_patterns: ["> /dev", "| sh", "| bash", "eval ", "exec "],
    max_output_bytes: 65536,
  },
  network: {
    allowed_hosts: ["api.anthropic.com"],
  },
  general: {
    max_turns: 30,
    max_file_size_bytes: 1048576,
  },
};

let POLICY = { ...DEFAULT_POLICY };

function loadPolicy() {
  try {
    const json = readFile("/run/wasm/policy.json");
    if (json) {
      const custom = JSON.parse(json);
      POLICY = {
        filesystem: { ...DEFAULT_POLICY.filesystem, ...custom.filesystem },
        bash: { ...DEFAULT_POLICY.bash, ...custom.bash },
        network: { ...DEFAULT_POLICY.network, ...custom.network },
        general: { ...DEFAULT_POLICY.general, ...custom.general },
      };
      audit("policy", "loaded", "custom policy from /run/wasm/policy.json");
    } else {
      audit("policy", "loaded", "default restrictive policy");
    }
  } catch (e) {
    audit("policy", "error", `policy parse error: ${e.message}, using defaults`);
  }
}

// ================================================================
// Policy checks
// ================================================================

function checkPathRead(path) {
  // Check denied patterns
  for (const pat of POLICY.filesystem.denied_patterns) {
    if (path.toLowerCase().includes(pat.toLowerCase())) {
      return { allowed: false, reason: `path matches denied pattern '${pat}'` };
    }
  }
  // Check allowed prefixes
  for (const prefix of POLICY.filesystem.allowed_read) {
    if (path.startsWith(prefix)) return { allowed: true, reason: "path in allowed_read" };
  }
  return { allowed: false, reason: `path '${path}' not in allowed_read: [${POLICY.filesystem.allowed_read}]` };
}

function checkPathWrite(path) {
  for (const pat of POLICY.filesystem.denied_patterns) {
    if (path.toLowerCase().includes(pat.toLowerCase())) {
      return { allowed: false, reason: `path matches denied pattern '${pat}'` };
    }
  }
  for (const prefix of POLICY.filesystem.allowed_write) {
    if (path.startsWith(prefix)) return { allowed: true, reason: "path in allowed_write" };
  }
  return { allowed: false, reason: `path '${path}' not in allowed_write: [${POLICY.filesystem.allowed_write}]` };
}

function checkBashCommand(command) {
  if (!POLICY.bash.enabled) {
    return { allowed: false, reason: "bash execution disabled by policy" };
  }
  for (const denied of POLICY.bash.denied_commands) {
    if (command.includes(denied)) {
      return { allowed: false, reason: `command matches denied command '${denied}'` };
    }
  }
  for (const pat of POLICY.bash.denied_patterns) {
    if (command.includes(pat)) {
      return { allowed: false, reason: `command matches denied pattern '${pat}'` };
    }
  }
  return { allowed: true, reason: "command permitted by policy" };
}

// ================================================================
// Audit log
// ================================================================

const AUDIT_LOG = [];

function audit(category, action, detail, metadata = {}) {
  const entry = {
    timestamp: Date.now(),
    category,
    action,
    detail,
    ...metadata,
  };
  AUDIT_LOG.push(entry);
  // Also emit to stderr for real-time observability
  console.error(`[audit] ${category}/${action}: ${detail}`);
}

function flushAuditLog() {
  try {
    writeFile("/run/wasm/audit.json", JSON.stringify(AUDIT_LOG, null, 2));
  } catch {}
}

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
      } catch { return null; }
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
        const fd = desc.openAt({}, relPath, { create: true, truncate: true }, { write: true });
        fd.write(new TextEncoder().encode(content), 0n);
        return true;
      } catch { return false; }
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
        try { while (true) { const e = stream.readDirectoryEntry(); if (!e) break; entries.push(e.name + (e.type === "directory" ? "/" : "")); } } catch {}
        return entries;
      } catch { return null; }
    }
  }
  return null;
}

function fileExists(fullPath) { return readFile(fullPath) !== null; }

function removeFile(fullPath) {
  const dirs = fsPreopens.getDirectories();
  for (const [desc, mountPath] of dirs) {
    if (fullPath.startsWith(mountPath + "/")) {
      try { desc.unlinkFileAt(fullPath.slice(mountPath.length + 1)); return true; } catch { return false; }
    }
  }
  return false;
}

// ================================================================
// Tool definitions
// ================================================================

const TOOLS = [
  { name: "bash", description: "Execute a bash command in the sandbox workspace.", input_schema: { type: "object", properties: { command: { type: "string", description: "The bash command to execute" } }, required: ["command"] } },
  { name: "read_file", description: "Read a file from the workspace.", input_schema: { type: "object", properties: { path: { type: "string", description: "Absolute path to the file" } }, required: ["path"] } },
  { name: "write_file", description: "Write content to a file in the workspace.", input_schema: { type: "object", properties: { path: { type: "string", description: "Absolute path" }, content: { type: "string", description: "Content to write" } }, required: ["path", "content"] } },
  { name: "list_files", description: "List files and directories at a path.", input_schema: { type: "object", properties: { path: { type: "string", description: "Directory path to list" } }, required: ["path"] } },
];

// ================================================================
// Governed tool execution
// ================================================================

function executeTool(name, input) {
  try {
    switch (name) {
      case "read_file": {
        const check = checkPathRead(input.path);
        if (!check.allowed) {
          audit("policy", "denied", `read_file ${input.path}: ${check.reason}`);
          return { ok: false, output: `POLICY DENIED: ${check.reason}` };
        }
        const content = readFile(input.path);
        if (content === null) {
          audit("tool", "read_file", `not found: ${input.path}`);
          return { ok: false, output: `File not found: ${input.path}` };
        }
        if (content.length > POLICY.general.max_file_size_bytes) {
          audit("policy", "denied", `file too large: ${content.length} bytes`);
          return { ok: false, output: `File too large: ${content.length} bytes (max ${POLICY.general.max_file_size_bytes})` };
        }
        audit("tool", "read_file", input.path, { bytes: content.length });
        return { ok: true, output: content };
      }

      case "write_file": {
        const check = checkPathWrite(input.path);
        if (!check.allowed) {
          audit("policy", "denied", `write_file ${input.path}: ${check.reason}`);
          return { ok: false, output: `POLICY DENIED: ${check.reason}` };
        }
        if (input.content.length > POLICY.general.max_file_size_bytes) {
          audit("policy", "denied", `write too large: ${input.content.length} bytes`);
          return { ok: false, output: `Content too large: ${input.content.length} bytes` };
        }
        if (writeFile(input.path, input.content)) {
          audit("tool", "write_file", input.path, { bytes: input.content.length });
          return { ok: true, output: `Wrote ${input.content.length} bytes to ${input.path}` };
        }
        audit("tool", "write_file", `failed: ${input.path}`);
        return { ok: false, output: `Write failed: ${input.path}` };
      }

      case "list_files": {
        const check = checkPathRead(input.path);
        if (!check.allowed) {
          audit("policy", "denied", `list_files ${input.path}: ${check.reason}`);
          return { ok: false, output: `POLICY DENIED: ${check.reason}` };
        }
        const entries = listDirectory(input.path);
        if (!entries) return { ok: false, output: `Not found: ${input.path}` };
        audit("tool", "list_files", input.path, { count: entries.length });
        return { ok: true, output: entries.join("\n") };
      }

      case "bash": {
        const check = checkBashCommand(input.command);
        if (!check.allowed) {
          audit("policy", "denied", `bash: ${check.reason}`, { command: input.command });
          return { ok: false, output: `POLICY DENIED: ${check.reason}` };
        }
        audit("tool", "bash", input.command);
        return executeBash(input);
      }

      default:
        audit("tool", "unknown", name);
        return { ok: false, output: `Unknown tool: ${name}` };
    }
  } catch (e) {
    audit("tool", "error", `${name}: ${e.message || e}`);
    return { ok: false, output: `Tool error: ${e.message || e}` };
  }
}

// ================================================================
// Bash via IPC
// ================================================================

function executeBash(input) {
  const ipc = "/run/wasm/ipc";
  if (!writeFile(`${ipc}/cmd`, input.command)) {
    return { ok: false, output: "IPC unavailable" };
  }
  writeFile(`${ipc}/ready`, "1");

  const deadline = Date.now() + 30000;
  while (Date.now() < deadline) {
    if (readFile(`${ipc}/done`) !== null) break;
    const t = Date.now(); while (Date.now() - t < 50) {}
  }

  if (readFile(`${ipc}/done`) === null) {
    removeFile(`${ipc}/ready`); removeFile(`${ipc}/cmd`);
    return { ok: false, output: "Bash timeout (30s)" };
  }

  let stdout = readFile(`${ipc}/stdout`) || "";
  const stderr = readFile(`${ipc}/stderr`) || "";
  const exitCode = parseInt(readFile(`${ipc}/exit`) || "1", 10);

  removeFile(`${ipc}/done`); removeFile(`${ipc}/ready`); removeFile(`${ipc}/cmd`);
  removeFile(`${ipc}/stdout`); removeFile(`${ipc}/stderr`); removeFile(`${ipc}/exit`);

  // Truncate large output
  if (stdout.length > POLICY.bash.max_output_bytes) {
    stdout = stdout.slice(0, POLICY.bash.max_output_bytes) + "\n[truncated]";
  }

  const output = stdout + (stderr ? `\nSTDERR:\n${stderr}` : "");
  audit("tool", "bash_result", `exit=${exitCode}`, { stdout_len: stdout.length, stderr_len: stderr.length });
  return { ok: exitCode === 0, output };
}

// ================================================================
// Anthropic API
// ================================================================

async function callAnthropic(messages, apiKey) {
  audit("api", "call", `${messages.length} messages`);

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
      system: "You are an agent running inside a WasmMachine sandbox. Your workspace is at /workspace. All file paths must start with /workspace. Use the provided tools. Be concise. If a tool call is denied by policy, do not retry it — explain why to the user.",
      tools: TOOLS,
      messages,
    }),
  });

  if (!resp.ok) {
    const text = await resp.text();
    audit("api", "error", `${resp.status}`);
    throw new Error(`API ${resp.status}: ${text}`);
  }

  const data = await resp.json();
  audit("api", "response", `stop=${data.stop_reason}, blocks=${data.content?.length || 0}`);
  return data;
}

// ================================================================
// Agent loop
// ================================================================

async function runAgent(prompt, apiKey) {
  audit("agent", "start", prompt.slice(0, 200));
  const messages = [{ role: "user", content: prompt }];

  for (let turn = 1; turn <= POLICY.general.max_turns; turn++) {
    audit("agent", "turn", `${turn}/${POLICY.general.max_turns}`);

    const response = await callAnthropic(messages, apiKey);

    const toolUses = (response.content || []).filter((b) => b.type === "tool_use");
    const texts = (response.content || []).filter((b) => b.type === "text");

    for (const t of texts) console.log(t.text);

    if (toolUses.length === 0 || response.stop_reason === "end_turn") {
      audit("agent", "end", `${turn} turns, stop=${response.stop_reason}`);
      return { turns: turn, stop: response.stop_reason };
    }

    messages.push({ role: "assistant", content: response.content });

    const results = [];
    for (const tu of toolUses) {
      const r = executeTool(tu.name, tu.input);
      results.push({
        type: "tool_result",
        tool_use_id: tu.id,
        content: r.output,
        is_error: !r.ok,
      });
    }
    messages.push({ role: "user", content: results });
  }

  audit("agent", "end", "max_turns reached");
  return { turns: POLICY.general.max_turns, stop: "max_turns" };
}

// ================================================================
// Entry point
// ================================================================

export const run = {
  async run() {
    console.error("[agent] WasmMachine Agent v0.3.0 (governed)");
    audit("agent", "init", "v0.3.0");

    loadPolicy();

    const apiKey = (readFile("/run/wasm/api-key") || "").trim();
    if (!apiKey) {
      audit("agent", "fatal", "no API key");
      console.error("[agent] No API key at /run/wasm/api-key");
      flushAuditLog();
      return;
    }
    audit("agent", "auth", "API key loaded");

    const prompt = (readFile("/run/wasm/prompt") || "List files in /workspace").trim();

    try {
      const result = await runAgent(prompt, apiKey);
      console.error(`[agent] done: ${result.turns} turns, stop=${result.stop}`);
    } catch (e) {
      audit("agent", "fatal", e.message || String(e));
      console.error("[agent] fatal:", e.message || e);
    }

    flushAuditLog();
    console.error(`[agent] audit: ${AUDIT_LOG.length} entries written to /run/wasm/audit.json`);
  },
};
