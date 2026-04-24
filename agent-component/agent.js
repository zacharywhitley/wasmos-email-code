/**
 * WasmMachine Agent Component v0.4.0
 *
 * A governed agentic wasip2 component with full provenance.
 *
 * Governance layers:
 *   1. Policy — per-tool allow/deny rules (paths, commands, hosts)
 *   2. Audit — structured transcript of every action and decision
 *   3. Capability manifest — derived from policy at startup
 *   4. Proof artifact — replayable record of exactly what happened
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
// Content digest (simple hash for provenance)
// ================================================================

function digest(content) {
  // Simple FNV-1a hash — not cryptographic, but deterministic and
  // sufficient for content-identity in proof artifacts.
  // A real deployment would use BLAKE3 via WASI.
  let h = 0x811c9dc5;
  for (let i = 0; i < content.length; i++) {
    h ^= content.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return (h >>> 0).toString(16).padStart(8, "0");
}

// ================================================================
// Capability manifest (derived from policy)
// ================================================================

function generateCapabilityManifest() {
  const manifest = {
    schema_version: "1.0",
    generated_at: Date.now(),
    filesystem: {
      read_roots: POLICY.filesystem.allowed_read,
      write_roots: POLICY.filesystem.allowed_write,
      denied_patterns: POLICY.filesystem.denied_patterns,
    },
    network: {
      allowed_hosts: POLICY.network.allowed_hosts,
    },
    bash: {
      enabled: POLICY.bash.enabled,
      denied_commands: POLICY.bash.denied_commands,
      denied_patterns: POLICY.bash.denied_patterns,
      max_output_bytes: POLICY.bash.max_output_bytes,
    },
    limits: {
      max_turns: POLICY.general.max_turns,
      max_file_size_bytes: POLICY.general.max_file_size_bytes,
    },
    audit: {
      destination: "/run/wasm/audit.json",
      proof_destination: "/run/wasm/proof.json",
    },
  };

  writeFile("/run/wasm/capabilities.json", JSON.stringify(manifest, null, 2));
  audit("manifest", "generated", "/run/wasm/capabilities.json", {
    digest: digest(JSON.stringify(manifest)),
  });
  return manifest;
}

// ================================================================
// Proof artifact tracker
// ================================================================

const PROOF = {
  component_version: "0.4.0",
  component_digest: null,
  policy_digest: null,
  prompt_digest: null,
  prompt_text: null,
  started_at: null,
  completed_at: null,
  turns: 0,
  stop_reason: null,
  tool_calls: [],          // { turn, name, input_digest, decision, output_digest }
  denials: [],             // { turn, tool, reason }
  files_created: [],       // paths
  files_modified: [],      // paths
  commands_executed: [],    // { command, exit_code }
  api_calls: 0,
  response_digest: null,
  error: null,
};

function recordToolCall(turn, name, input, decision, output) {
  PROOF.tool_calls.push({
    turn,
    name,
    input_digest: digest(JSON.stringify(input)),
    decision: decision.allowed !== false ? "allowed" : "denied",
    output_digest: digest(output || ""),
  });
}

function recordDenial(turn, tool, reason) {
  PROOF.denials.push({ turn, tool, reason });
}

function recordFileCreated(path) {
  if (!PROOF.files_created.includes(path)) {
    PROOF.files_created.push(path);
  }
}

function recordFileModified(path) {
  if (!PROOF.files_modified.includes(path) && !PROOF.files_created.includes(path)) {
    PROOF.files_modified.push(path);
  }
}

function recordCommand(command, exitCode) {
  PROOF.commands_executed.push({ command, exit_code: exitCode });
}

function snapshotWorkspace() {
  // Capture file listing for diff comparison
  const entries = listDirectory("/workspace");
  return entries ? entries.sort() : [];
}

function computeFilesystemDiff(before, after) {
  const created = after.filter((f) => !before.includes(f));
  const removed = before.filter((f) => !after.includes(f));
  return { created, removed };
}

function flushProof() {
  PROOF.completed_at = Date.now();
  try {
    writeFile("/run/wasm/proof.json", JSON.stringify(PROOF, null, 2));
    audit("proof", "written", "/run/wasm/proof.json", {
      tool_calls: PROOF.tool_calls.length,
      denials: PROOF.denials.length,
    });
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

let currentTurn = 0;

function executeTool(name, input) {
  try {
    switch (name) {
      case "read_file": {
        const check = checkPathRead(input.path);
        if (!check.allowed) {
          audit("policy", "denied", `read_file ${input.path}: ${check.reason}`);
          recordDenial(currentTurn, "read_file", check.reason);
          return { ok: false, output: `POLICY DENIED: ${check.reason}` };
        }
        const content = readFile(input.path);
        if (content === null) {
          audit("tool", "read_file", `not found: ${input.path}`);
          return { ok: false, output: `File not found: ${input.path}` };
        }
        if (content.length > POLICY.general.max_file_size_bytes) {
          audit("policy", "denied", `file too large: ${content.length} bytes`);
          recordDenial(currentTurn, "read_file", "file too large");
          return { ok: false, output: `File too large: ${content.length} bytes (max ${POLICY.general.max_file_size_bytes})` };
        }
        audit("tool", "read_file", input.path, { bytes: content.length });
        return { ok: true, output: content };
      }

      case "write_file": {
        const check = checkPathWrite(input.path);
        if (!check.allowed) {
          audit("policy", "denied", `write_file ${input.path}: ${check.reason}`);
          recordDenial(currentTurn, "write_file", check.reason);
          return { ok: false, output: `POLICY DENIED: ${check.reason}` };
        }
        if (input.content.length > POLICY.general.max_file_size_bytes) {
          audit("policy", "denied", `write too large: ${input.content.length} bytes`);
          recordDenial(currentTurn, "write_file", "content too large");
          return { ok: false, output: `Content too large: ${input.content.length} bytes` };
        }
        const existed = fileExists(input.path);
        if (writeFile(input.path, input.content)) {
          audit("tool", "write_file", input.path, { bytes: input.content.length });
          if (existed) { recordFileModified(input.path); }
          else { recordFileCreated(input.path); }
          return { ok: true, output: `Wrote ${input.content.length} bytes to ${input.path}` };
        }
        audit("tool", "write_file", `failed: ${input.path}`);
        return { ok: false, output: `Write failed: ${input.path}` };
      }

      case "list_files": {
        const check = checkPathRead(input.path);
        if (!check.allowed) {
          audit("policy", "denied", `list_files ${input.path}: ${check.reason}`);
          recordDenial(currentTurn, "list_files", check.reason);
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
          recordDenial(currentTurn, "bash", check.reason);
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
  recordCommand(input.command, exitCode);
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
      currentTurn = turn;
      const r = executeTool(tu.name, tu.input);
      recordToolCall(turn, tu.name, tu.input,
        { allowed: r.ok || !r.output?.startsWith("POLICY") },
        r.output);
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
    console.error("[agent] WasmMachine Agent v0.4.0 (governed + provenance)");
    audit("agent", "init", "v0.4.0");
    PROOF.started_at = Date.now();

    // Load and apply policy
    loadPolicy();

    // Generate capability manifest from policy
    const capManifest = generateCapabilityManifest();
    PROOF.policy_digest = digest(JSON.stringify(POLICY));

    // Load API key
    const apiKey = (readFile("/run/wasm/api-key") || "").trim();
    if (!apiKey) {
      audit("agent", "fatal", "no API key");
      PROOF.error = "no API key";
      flushProof();
      flushAuditLog();
      return;
    }
    audit("agent", "auth", "API key loaded");

    // Load prompt
    const prompt = (readFile("/run/wasm/prompt") || "List files in /workspace").trim();
    PROOF.prompt_text = prompt;
    PROOF.prompt_digest = digest(prompt);

    // Snapshot workspace before execution
    const wsBefore = snapshotWorkspace();

    // Run agent loop
    try {
      const result = await runAgent(prompt, apiKey);
      PROOF.turns = result.turns;
      PROOF.stop_reason = result.stop;
      console.error(`[agent] done: ${result.turns} turns, stop=${result.stop}`);
    } catch (e) {
      audit("agent", "fatal", e.message || String(e));
      PROOF.error = e.message || String(e);
      console.error("[agent] fatal:", e.message || e);
    }

    // Snapshot workspace after execution and compute diff
    const wsAfter = snapshotWorkspace();
    const fsDiff = computeFilesystemDiff(wsBefore, wsAfter);
    PROOF.files_created = [...new Set([...PROOF.files_created, ...fsDiff.created])];

    // Finalize and write proof artifact
    PROOF.api_calls = AUDIT_LOG.filter((e) => e.category === "api" && e.action === "call").length;
    flushProof();
    flushAuditLog();

    console.error(`[agent] audit: ${AUDIT_LOG.length} entries → /run/wasm/audit.json`);
    console.error(`[agent] proof: ${PROOF.tool_calls.length} tool calls, ${PROOF.denials.length} denials → /run/wasm/proof.json`);
  },
};
