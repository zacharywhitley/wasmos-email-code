/**
 * WasmMachine Agent Component v0.5.0
 *
 * Typed capability model: every tool maps to a CapabilityKind
 * which maps to a ResourceClass. Policy, audit, and proof all
 * reference capabilities, not ad hoc tool names.
 *
 * Capability taxonomy:
 *   filesystem.read  → ResourceClass::Filesystem
 *   filesystem.write → ResourceClass::Filesystem
 *   filesystem.list  → ResourceClass::Filesystem
 *   command.exec     → ResourceClass::Compute
 *   network.fetch    → ResourceClass::Network
 */

import * as fsPreopens from "wasi:filesystem/preopens@0.2.0";

// ================================================================
// Capability taxonomy
// ================================================================

const CAPABILITY_KINDS = {
  "filesystem.read":  { resource_class: "Filesystem", effect: "read" },
  "filesystem.write": { resource_class: "Filesystem", effect: "write" },
  "filesystem.list":  { resource_class: "Filesystem", effect: "read" },
  "command.exec":     { resource_class: "Compute",    effect: "execute" },
  "network.fetch":    { resource_class: "Network",    effect: "network" },
};

// Tool name → capability kind
const TOOL_CAPABILITY_MAP = {
  read_file:  "filesystem.read",
  write_file: "filesystem.write",
  list_files: "filesystem.list",
  bash:       "command.exec",
};

function capabilityOf(toolName) {
  return TOOL_CAPABILITY_MAP[toolName] || "unknown";
}

function resourceClassOf(toolName) {
  const cap = TOOL_CAPABILITY_MAP[toolName];
  return cap ? CAPABILITY_KINDS[cap]?.resource_class : "Unknown";
}

// ================================================================
// Policy engine
// ================================================================

const DEFAULT_POLICY = {
  filesystem: {
    allowed_read: ["/workspace"],
    allowed_write: ["/workspace"],
    denied_patterns: [".env", "credentials", "secret", ".ssh", ".aws"],
  },
  command: {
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
        command: { ...DEFAULT_POLICY.command, ...(custom.command || custom.bash) },
        network: { ...DEFAULT_POLICY.network, ...custom.network },
        general: { ...DEFAULT_POLICY.general, ...custom.general },
      };
      audit("policy", "loaded", "custom policy");
    } else {
      audit("policy", "loaded", "default policy");
    }
  } catch (e) {
    audit("policy", "error", `parse error: ${e.message}, using defaults`);
  }
}

// ================================================================
// Capability-level policy checks
// ================================================================

function checkCapability(kind, params) {
  switch (kind) {
    case "filesystem.read":
    case "filesystem.list":
      return checkPathRead(params.path);
    case "filesystem.write":
      return checkPathWrite(params.path, params.size);
    case "command.exec":
      return checkCommand(params.command);
    case "network.fetch":
      return checkNetworkHost(params.host);
    default:
      return { allowed: false, reason: `unknown capability: ${kind}` };
  }
}

function checkPathRead(path) {
  for (const pat of POLICY.filesystem.denied_patterns) {
    if (path.toLowerCase().includes(pat.toLowerCase()))
      return { allowed: false, reason: `path matches denied pattern '${pat}'` };
  }
  for (const prefix of POLICY.filesystem.allowed_read) {
    if (path.startsWith(prefix)) return { allowed: true, reason: "path in allowed_read" };
  }
  return { allowed: false, reason: `path not in allowed_read: [${POLICY.filesystem.allowed_read}]` };
}

function checkPathWrite(path, size) {
  for (const pat of POLICY.filesystem.denied_patterns) {
    if (path.toLowerCase().includes(pat.toLowerCase()))
      return { allowed: false, reason: `path matches denied pattern '${pat}'` };
  }
  if (size && size > POLICY.general.max_file_size_bytes)
    return { allowed: false, reason: `content too large: ${size} bytes` };
  for (const prefix of POLICY.filesystem.allowed_write) {
    if (path.startsWith(prefix)) return { allowed: true, reason: "path in allowed_write" };
  }
  return { allowed: false, reason: `path not in allowed_write: [${POLICY.filesystem.allowed_write}]` };
}

function checkCommand(command) {
  if (!POLICY.command.enabled)
    return { allowed: false, reason: "command execution disabled by policy" };
  for (const denied of POLICY.command.denied_commands) {
    if (command.includes(denied))
      return { allowed: false, reason: `command matches denied command '${denied}'` };
  }
  for (const pat of POLICY.command.denied_patterns) {
    if (command.includes(pat))
      return { allowed: false, reason: `command matches denied pattern '${pat}'` };
  }
  return { allowed: true, reason: "command permitted" };
}

function checkNetworkHost(host) {
  if (POLICY.network.allowed_hosts.includes(host))
    return { allowed: true, reason: "host in allowed_hosts" };
  return { allowed: false, reason: `host '${host}' not in allowed_hosts` };
}

// ================================================================
// Audit log
// ================================================================

const AUDIT_LOG = [];

function audit(category, action, detail, metadata = {}) {
  AUDIT_LOG.push({ timestamp: Date.now(), category, action, detail, ...metadata });
  console.error(`[audit] ${category}/${action}: ${detail}`);
}

function flushAuditLog() {
  try { writeFile("/run/wasm/audit.json", JSON.stringify(AUDIT_LOG, null, 2)); } catch {}
}

// ================================================================
// Content digest
// ================================================================

function digest(content) {
  let h = 0x811c9dc5;
  for (let i = 0; i < content.length; i++) {
    h ^= content.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return (h >>> 0).toString(16).padStart(8, "0");
}

// ================================================================
// Capability manifest
// ================================================================

function generateCapabilityManifest() {
  const manifest = {
    schema_version: "2.0",
    generated_at: Date.now(),
    capabilities: Object.entries(CAPABILITY_KINDS).map(([kind, meta]) => ({
      kind,
      resource_class: meta.resource_class,
      effect: meta.effect,
      enabled: kind.startsWith("command.") ? POLICY.command.enabled : true,
    })),
    filesystem: {
      read_roots: POLICY.filesystem.allowed_read,
      write_roots: POLICY.filesystem.allowed_write,
      denied_patterns: POLICY.filesystem.denied_patterns,
    },
    network: { allowed_hosts: POLICY.network.allowed_hosts },
    command: {
      enabled: POLICY.command.enabled,
      denied_commands: POLICY.command.denied_commands,
      denied_patterns: POLICY.command.denied_patterns,
      max_output_bytes: POLICY.command.max_output_bytes,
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
  audit("manifest", "generated", "capabilities.json", { digest: digest(JSON.stringify(manifest)) });
  return manifest;
}

// ================================================================
// Proof tracker
// ================================================================

const PROOF = {
  schema_version: "2.0",
  component_version: "0.5.0",
  policy_digest: null,
  prompt_digest: null,
  prompt_text: null,
  started_at: null,
  completed_at: null,
  turns: 0,
  stop_reason: null,
  tool_calls: [],
  denials: [],
  files_created: [],
  files_modified: [],
  commands_executed: [],
  api_calls: 0,
  error: null,
};

function recordToolCall(turn, toolName, input, decision, output) {
  PROOF.tool_calls.push({
    turn,
    tool: toolName,
    capability: capabilityOf(toolName),
    resource_class: resourceClassOf(toolName),
    input_digest: digest(JSON.stringify(input)),
    decision: decision ? "allowed" : "denied",
    output_digest: digest(output || ""),
  });
}

function recordDenial(turn, toolName, reason) {
  PROOF.denials.push({
    turn,
    tool: toolName,
    capability: capabilityOf(toolName),
    resource_class: resourceClassOf(toolName),
    reason,
  });
}

function snapshotWorkspace() {
  const entries = listDirectory("/workspace");
  return entries ? entries.sort() : [];
}

function computeFilesystemDiff(before, after) {
  return {
    created: after.filter((f) => !before.includes(f)),
    removed: before.filter((f) => !after.includes(f)),
  };
}

function flushProof() {
  PROOF.completed_at = Date.now();
  try { writeFile("/run/wasm/proof.json", JSON.stringify(PROOF, null, 2)); } catch {}
}

// ================================================================
// WASI Filesystem
// ================================================================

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
        if (relPath !== ".") target = desc.openAt({}, relPath, { directory: true }, { read: true });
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
// Tool definitions (presented to Claude)
// ================================================================

const TOOLS = [
  { name: "bash", description: "Execute a command in the sandbox workspace. [capability: command.exec]", input_schema: { type: "object", properties: { command: { type: "string", description: "The command to execute" } }, required: ["command"] } },
  { name: "read_file", description: "Read a file from the workspace. [capability: filesystem.read]", input_schema: { type: "object", properties: { path: { type: "string", description: "Absolute path" } }, required: ["path"] } },
  { name: "write_file", description: "Write content to a file. [capability: filesystem.write]", input_schema: { type: "object", properties: { path: { type: "string", description: "Absolute path" }, content: { type: "string", description: "Content to write" } }, required: ["path", "content"] } },
  { name: "list_files", description: "List files at a path. [capability: filesystem.list]", input_schema: { type: "object", properties: { path: { type: "string", description: "Directory path" } }, required: ["path"] } },
];

// ================================================================
// Governed tool execution
// ================================================================

let currentTurn = 0;

function executeTool(name, input) {
  const capKind = capabilityOf(name);
  const resClass = resourceClassOf(name);

  // Build capability check params
  let checkParams = {};
  switch (capKind) {
    case "filesystem.read":
    case "filesystem.list":
      checkParams = { path: input.path };
      break;
    case "filesystem.write":
      checkParams = { path: input.path, size: input.content?.length };
      break;
    case "command.exec":
      checkParams = { command: input.command };
      break;
    default:
      checkParams = {};
  }

  // Policy check at capability level
  const check = checkCapability(capKind, checkParams);
  if (!check.allowed) {
    audit("policy", "denied", `${capKind}: ${check.reason}`, { tool: name, resource_class: resClass });
    recordDenial(currentTurn, name, check.reason);
    return { ok: false, output: `POLICY DENIED [${capKind}]: ${check.reason}` };
  }

  try {
    let result;
    switch (name) {
      case "read_file": {
        const content = readFile(input.path);
        if (content === null) { result = { ok: false, output: `File not found: ${input.path}` }; break; }
        audit("tool", capKind, input.path, { bytes: content.length, resource_class: resClass });
        result = { ok: true, output: content };
        break;
      }
      case "write_file": {
        const existed = fileExists(input.path);
        if (writeFile(input.path, input.content)) {
          audit("tool", capKind, input.path, { bytes: input.content.length, resource_class: resClass });
          if (existed) PROOF.files_modified.push(input.path);
          else PROOF.files_created.push(input.path);
          result = { ok: true, output: `Wrote ${input.content.length} bytes to ${input.path}` };
        } else {
          result = { ok: false, output: `Write failed: ${input.path}` };
        }
        break;
      }
      case "list_files": {
        const entries = listDirectory(input.path);
        if (!entries) { result = { ok: false, output: `Not found: ${input.path}` }; break; }
        audit("tool", capKind, input.path, { count: entries.length, resource_class: resClass });
        result = { ok: true, output: entries.join("\n") };
        break;
      }
      case "bash": {
        audit("tool", capKind, input.command, { resource_class: resClass });
        result = executeBash(input);
        break;
      }
      default:
        result = { ok: false, output: `Unknown tool: ${name}` };
    }
    return result;
  } catch (e) {
    audit("tool", "error", `${capKind}: ${e.message || e}`);
    return { ok: false, output: `Error: ${e.message || e}` };
  }
}

// ================================================================
// Bash via IPC
// ================================================================

function executeBash(input) {
  const ipc = "/run/wasm/ipc";
  if (!writeFile(`${ipc}/cmd`, input.command)) return { ok: false, output: "IPC unavailable" };
  writeFile(`${ipc}/ready`, "1");

  const deadline = Date.now() + 30000;
  while (Date.now() < deadline) {
    if (readFile(`${ipc}/done`) !== null) break;
    const t = Date.now(); while (Date.now() - t < 50) {}
  }

  if (readFile(`${ipc}/done`) === null) {
    removeFile(`${ipc}/ready`); removeFile(`${ipc}/cmd`);
    return { ok: false, output: "Command timeout (30s)" };
  }

  let stdout = readFile(`${ipc}/stdout`) || "";
  const stderr = readFile(`${ipc}/stderr`) || "";
  const exitCode = parseInt(readFile(`${ipc}/exit`) || "1", 10);

  removeFile(`${ipc}/done`); removeFile(`${ipc}/ready`); removeFile(`${ipc}/cmd`);
  removeFile(`${ipc}/stdout`); removeFile(`${ipc}/stderr`); removeFile(`${ipc}/exit`);

  if (stdout.length > POLICY.command.max_output_bytes)
    stdout = stdout.slice(0, POLICY.command.max_output_bytes) + "\n[truncated]";

  const output = stdout + (stderr ? `\nSTDERR:\n${stderr}` : "");
  audit("tool", "command.result", `exit=${exitCode}`, { stdout_len: stdout.length });
  PROOF.commands_executed.push({ command: input.command, exit_code: exitCode });
  return { ok: exitCode === 0, output };
}

// ================================================================
// Anthropic API
// ================================================================

async function callAnthropic(messages, apiKey) {
  audit("api", "call", `${messages.length} messages`, { capability: "network.fetch", resource_class: "Network" });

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
      system: "You are an agent running inside a WasmMachine sandbox. Your workspace is at /workspace. All file paths must start with /workspace. Use the provided tools. Be concise. If a tool call is denied by policy, do not retry it.",
      tools: TOOLS,
      messages,
    }),
  });

  if (!resp.ok) {
    const text = await resp.text();
    audit("api", "error", `${resp.status}`, { capability: "network.fetch" });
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
    currentTurn = turn;
    audit("agent", "turn", `${turn}/${POLICY.general.max_turns}`);

    const response = await callAnthropic(messages, apiKey);
    PROOF.api_calls++;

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
      recordToolCall(turn, tu.name, tu.input, r.ok || !r.output?.startsWith("POLICY"), r.output);
      results.push({ type: "tool_result", tool_use_id: tu.id, content: r.output, is_error: !r.ok });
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
    console.error("[agent] WasmMachine Agent v0.5.0 (typed capabilities)");
    audit("agent", "init", "v0.5.0");
    PROOF.started_at = Date.now();

    loadPolicy();
    generateCapabilityManifest();
    PROOF.policy_digest = digest(JSON.stringify(POLICY));

    const apiKey = (readFile("/run/wasm/api-key") || "").trim();
    if (!apiKey) {
      PROOF.error = "no API key";
      flushProof(); flushAuditLog();
      return;
    }
    audit("agent", "auth", "API key loaded");

    const prompt = (readFile("/run/wasm/prompt") || "List files in /workspace").trim();
    PROOF.prompt_text = prompt;
    PROOF.prompt_digest = digest(prompt);

    const wsBefore = snapshotWorkspace();

    try {
      const result = await runAgent(prompt, apiKey);
      PROOF.turns = result.turns;
      PROOF.stop_reason = result.stop;
    } catch (e) {
      audit("agent", "fatal", e.message || String(e));
      PROOF.error = e.message || String(e);
    }

    const wsAfter = snapshotWorkspace();
    const diff = computeFilesystemDiff(wsBefore, wsAfter);
    PROOF.files_created = [...new Set([...PROOF.files_created, ...diff.created])];

    flushProof();
    flushAuditLog();
    console.error(`[agent] proof: ${PROOF.tool_calls.length} calls, ${PROOF.denials.length} denials`);
  },
};
