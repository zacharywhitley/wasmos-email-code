/**
 * WasmMachine Agent Component v0.7.0
 *
 * Capability execution adapters: tool handlers dispatch through
 * typed adapters that produce uniform result envelopes.
 *
 * Adapters:
 *   WasiFilesystemAdapter  → filesystem.read/write/list
 *   IpcCommandAdapter      → command.exec
 *   WasiHttpAdapter        → network.fetch (implicit via fetch())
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
  "repository.sync":  { resource_class: "Filesystem", effect: "sync" },
};

const TOOL_CAPABILITY_MAP = {
  read_file:  "filesystem.read",
  write_file: "filesystem.write",
  list_files: "filesystem.list",
  hash_file:  "filesystem.read",
  stat_file:  "filesystem.read",
  list_tree:  "filesystem.list",
  diff_files: "filesystem.read",
  read_json:  "filesystem.read",
  write_json: "filesystem.write",
  bash:                      "command.exec",
  run_command_with_timeout:  "command.exec",
  capture_output:            "command.exec",
  which_command:             "command.exec",
  http_request:              "network.fetch",
  fetch_json:                "network.fetch",
  download_file:             "network.fetch",  // also requires filesystem.write
  curl_get:                  "network.fetch",
  curl_post:                 "network.fetch",
  curl_download:             "network.fetch",  // also requires filesystem.write
  git_status:                "repository.sync",
  git_diff:                  "repository.sync",
  git_clone:                 "repository.sync", // also requires network.fetch
  git_fetch:                 "repository.sync", // also requires network.fetch
  git_checkout:              "repository.sync",
  git_add:                   "repository.sync",
  git_commit:                "repository.sync",
  git_run:                   "repository.sync",
};

function capabilityOf(t) { return TOOL_CAPABILITY_MAP[t] || "unknown"; }
function resourceClassOf(t) { const c = TOOL_CAPABILITY_MAP[t]; return c ? CAPABILITY_KINDS[c]?.resource_class : "Unknown"; }

// ================================================================
// CapabilityResult — uniform envelope
// ================================================================

/**
 * Every adapter returns a CapabilityResult. This is the single
 * shape that flows into audit, proof, and tool response.
 */
function CapabilityResult(ok, output, adapter, metadata = {}) {
  return { ok, output, adapter, metadata, timestamp: Date.now() };
}

// ================================================================
// WasiFilesystemAdapter
// ================================================================

const WasiFilesystemAdapter = {
  id: "wasi-filesystem",

  read(path) {
    const content = _fsRead(path);
    if (content === null) return CapabilityResult(false, `File not found: ${path}`, this.id);
    return CapabilityResult(true, content, this.id, { bytes: content.length, path });
  },

  write(path, content) {
    const existed = _fsRead(path) !== null;
    if (_fsWrite(path, content)) {
      return CapabilityResult(true, `Wrote ${content.length} bytes to ${path}`, this.id, {
        bytes: content.length, path, created: !existed, modified: existed,
      });
    }
    return CapabilityResult(false, `Write failed: ${path}`, this.id, { path });
  },

  list(path) {
    const entries = _fsList(path);
    if (!entries) return CapabilityResult(false, `Not found: ${path}`, this.id);
    return CapabilityResult(true, entries.join("\n"), this.id, { count: entries.length, path });
  },

  exists(path) { return _fsRead(path) !== null; },
  remove(path) { return _fsRemove(path); },
};

// ================================================================
// CommandServiceAdapter (A4 — structured argv execution)
// ================================================================

const CommandServiceAdapter = {
  id: "command-service",
  ipcDir: "/run/wasm/ipc",
  defaultTimeout: 30,
  maxOutputBytes: 65536,
  allowedCwdRoots: ["/workspace"],

  /**
   * Execute a command via structured request.
   * @param {string[]} argv - command and arguments (no shell expansion)
   * @param {string} cwd - working directory (must be under allowed root)
   * @param {Object} env - environment variables (allowlisted)
   * @param {number} timeout - seconds
   */
  exec(argv, cwd = "/workspace", env = {}, timeout = null) {
    timeout = timeout || this.defaultTimeout;

    // Validate cwd
    const cwdAllowed = this.allowedCwdRoots.some((r) => cwd.startsWith(r));
    if (!cwdAllowed) {
      return CapabilityResult(false, `cwd '${cwd}' not under allowed roots`, this.id, { argv, cwd });
    }

    // Build structured request
    const request = { argv, cwd, env, timeout };
    if (!_fsWrite(`${this.ipcDir}/request.json`, JSON.stringify(request)))
      return CapabilityResult(false, "Command service unavailable", this.id, { argv });

    _fsWrite(`${this.ipcDir}/ready`, "1");

    // Poll for completion
    const deadlineMs = Date.now() + (timeout * 1000) + 2000; // extra 2s buffer
    while (Date.now() < deadlineMs) {
      if (_fsRead(`${this.ipcDir}/done`) !== null) break;
      const t = Date.now(); while (Date.now() - t < 50) {}
    }

    if (_fsRead(`${this.ipcDir}/done`) === null) {
      _fsRemove(`${this.ipcDir}/ready`); _fsRemove(`${this.ipcDir}/request.json`);
      return CapabilityResult(false, `Command timeout (${timeout}s)`, this.id, { argv, cwd, timeout });
    }

    // Read structured response
    const respJson = _fsRead(`${this.ipcDir}/response.json`);
    _fsRemove(`${this.ipcDir}/done`); _fsRemove(`${this.ipcDir}/response.json`);

    if (!respJson) {
      return CapabilityResult(false, "No response from command service", this.id, { argv });
    }

    let resp;
    try { resp = JSON.parse(respJson); } catch {
      return CapabilityResult(false, "Invalid response from command service", this.id, { argv });
    }

    let stdout = resp.stdout || "";
    const stderr = resp.stderr || "";
    const exitCode = resp.exit_code ?? 1;
    const timedOut = resp.timed_out || false;

    if (stdout.length > this.maxOutputBytes)
      stdout = stdout.slice(0, this.maxOutputBytes) + "\n[truncated]";

    const output = stdout + (stderr ? `\nSTDERR:\n${stderr}` : "");
    return CapabilityResult(!timedOut && exitCode === 0, output, this.id, {
      argv, cwd, env_keys: Object.keys(env), timeout,
      exit_code: exitCode, timed_out: timedOut,
      stdout_len: stdout.length, stderr_len: stderr.length,
      mode: resp.mode || "structured",
      component: resp.component || null,
    });
  },

  /**
   * Parse a shell command string into argv.
   * Simple split — does NOT handle quoting. For governed execution,
   * callers should provide argv directly when possible.
   */
  parseCommand(shellString) {
    // Split on whitespace, preserving quoted strings minimally
    const parts = [];
    let current = "";
    let inQuote = false;
    let quoteChar = "";
    for (const ch of shellString) {
      if (inQuote) {
        if (ch === quoteChar) { inQuote = false; } else { current += ch; }
      } else if (ch === '"' || ch === "'") {
        inQuote = true; quoteChar = ch;
      } else if (ch === " " || ch === "\t") {
        if (current) { parts.push(current); current = ""; }
      } else {
        current += ch;
      }
    }
    if (current) parts.push(current);
    return parts;
  },
};

// ================================================================
// WasiHttpAdapter (wraps fetch for audit)
// ================================================================

const WasiHttpAdapter = {
  id: "wasi-http",

  async post(url, headers, body) {
    const resp = await fetch(url, { method: "POST", headers, body: JSON.stringify(body) });
    if (!resp.ok) {
      const text = await resp.text();
      return CapabilityResult(false, `HTTP ${resp.status}: ${text}`, this.id, { url, status: resp.status });
    }
    const data = await resp.json();
    return CapabilityResult(true, data, this.id, { url, status: resp.status });
  },
};

// ================================================================
// Raw WASI filesystem primitives (used by adapters, not directly by tools)
// ================================================================

function _fsRead(fullPath) {
  for (const [desc, mp] of fsPreopens.getDirectories()) {
    if (fullPath === mp || fullPath.startsWith(mp + "/")) {
      const rel = fullPath === mp ? "." : fullPath.slice(mp.length + 1);
      if (rel === "." || rel === "") return null;
      try {
        const fd = desc.openAt({}, rel, {}, { read: true });
        const s = Number(fd.stat().size);
        if (s === 0) return "";
        const [d] = fd.read(s + 1, 0n);
        return new TextDecoder().decode(new Uint8Array(d));
      } catch { return null; }
    }
  }
  return null;
}

function _fsWrite(fullPath, content) {
  for (const [desc, mp] of fsPreopens.getDirectories()) {
    if (fullPath.startsWith(mp + "/")) {
      try {
        const fd = desc.openAt({}, fullPath.slice(mp.length + 1), { create: true, truncate: true }, { write: true });
        fd.write(new TextEncoder().encode(content), 0n);
        return true;
      } catch { return false; }
    }
  }
  return false;
}

function _fsList(fullPath) {
  for (const [desc, mp] of fsPreopens.getDirectories()) {
    if (fullPath === mp || fullPath.startsWith(mp + "/")) {
      const rel = fullPath === mp ? "." : fullPath.slice(mp.length + 1);
      try {
        let t = desc;
        if (rel !== ".") t = desc.openAt({}, rel, { directory: true }, { read: true });
        const s = t.readDirectory(); const entries = [];
        try { while (true) { const e = s.readDirectoryEntry(); if (!e) break; entries.push(e.name + (e.type === "directory" ? "/" : "")); } } catch {}
        return entries;
      } catch { return null; }
    }
  }
  return null;
}

function _fsRemove(fullPath) {
  for (const [desc, mp] of fsPreopens.getDirectories()) {
    if (fullPath.startsWith(mp + "/")) {
      try { desc.unlinkFileAt(fullPath.slice(mp.length + 1)); return true; } catch { return false; }
    }
  }
  return false;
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
  network: { allowed_hosts: ["api.anthropic.com"] },
  git: {
    allowed_subcommands: [
      "init", "status", "diff", "log", "show", "branch", "tag",
      "add", "commit", "checkout", "switch", "restore",
      "clone", "fetch", "pull",
      "stash", "stash list", "stash pop", "stash drop",
      "rev-parse", "cat-file", "ls-files", "ls-tree",
      "blame", "grep", "shortlog", "describe",
      "reflog", "remote", "config",
      "reset", "revert", "cherry-pick",
      "merge", "rebase",
      "clean", "rm", "mv",
    ],
    denied_subcommands: [
      "push",          // no unapproved pushes
      "gc", "fsck",    // maintenance — spawns subprocesses
      "daemon",        // server mode
      "credential",    // credential management
    ],
  },
  general: { max_turns: 30, max_file_size_bytes: 1048576 },
};

let POLICY = { ...DEFAULT_POLICY };

function loadPolicy() {
  try {
    const json = _fsRead("/run/wasm/policy.json");
    if (json) {
      const c = JSON.parse(json);
      POLICY = {
        filesystem: { ...DEFAULT_POLICY.filesystem, ...c.filesystem },
        command: { ...DEFAULT_POLICY.command, ...(c.command || c.bash) },
        network: { ...DEFAULT_POLICY.network, ...c.network },
        git: { ...DEFAULT_POLICY.git, ...c.git },
        general: { ...DEFAULT_POLICY.general, ...c.general },
      };
      audit("policy", "loaded", "custom policy");
    } else { audit("policy", "loaded", "default policy"); }
  } catch { audit("policy", "loaded", "default policy (parse error)"); }
}

function checkCapability(kind, params) {
  switch (kind) {
    case "filesystem.read": case "filesystem.list": return checkPathRead(params.path);
    case "filesystem.write": return checkPathWrite(params.path, params.size);
    case "command.exec": return checkCommand(params.command);
    case "network.fetch": return checkNetworkHost(params.host);
    case "repository.sync": return checkRepoSync(params);
    default: return { allowed: false, reason: `unknown capability: ${kind}` };
  }
}

function checkRepoSync(params) {
  // Repo path must be under allowed filesystem roots
  const repoPath = params.repo || "/workspace";
  const pathCheck = checkPathRead(repoPath);
  if (!pathCheck.allowed) return pathCheck;

  // Clone/fetch require network access — check remote URL
  if (params.remote_url) {
    const host = extractHost(params.remote_url);
    const netCheck = checkNetworkHost(host);
    if (!netCheck.allowed) return { allowed: false, reason: `remote host denied: ${netCheck.reason}` };
  }

  // git_run: validate subcommand against allowlist
  if (params.subcommand) {
    const sub = params.subcommand;
    // Check denied first (explicit deny overrides allow)
    if (POLICY.git.denied_subcommands.includes(sub))
      return { allowed: false, reason: `git subcommand '${sub}' is denied by policy` };
    // Check allowed
    if (!POLICY.git.allowed_subcommands.includes(sub))
      return { allowed: false, reason: `git subcommand '${sub}' not in allowed list` };
  }

  return { allowed: true, reason: "repository sync permitted" };
}

function checkPathRead(p) {
  for (const pat of POLICY.filesystem.denied_patterns) if (p.toLowerCase().includes(pat.toLowerCase())) return { allowed: false, reason: `path matches denied pattern '${pat}'` };
  for (const pfx of POLICY.filesystem.allowed_read) if (p.startsWith(pfx)) return { allowed: true, reason: "allowed" };
  return { allowed: false, reason: `path not in allowed_read` };
}

function checkPathWrite(p, sz) {
  for (const pat of POLICY.filesystem.denied_patterns) if (p.toLowerCase().includes(pat.toLowerCase())) return { allowed: false, reason: `path matches denied pattern '${pat}'` };
  if (sz && sz > POLICY.general.max_file_size_bytes) return { allowed: false, reason: `content too large: ${sz} bytes` };
  for (const pfx of POLICY.filesystem.allowed_write) if (p.startsWith(pfx)) return { allowed: true, reason: "allowed" };
  return { allowed: false, reason: `path not in allowed_write` };
}

function checkCommand(cmd) {
  if (!POLICY.command.enabled) return { allowed: false, reason: "command execution disabled by policy" };
  for (const d of POLICY.command.denied_commands) if (cmd.includes(d)) return { allowed: false, reason: `command matches denied command '${d}'` };
  for (const p of POLICY.command.denied_patterns) if (cmd.includes(p)) return { allowed: false, reason: `command matches denied pattern '${p}'` };
  // Cross-capability guard: scan command for filesystem denied patterns.
  // Prevents exfiltration of protected files via command.exec (e.g., cat .env).
  for (const pat of POLICY.filesystem.denied_patterns) {
    if (cmd.toLowerCase().includes(pat.toLowerCase()))
      return { allowed: false, reason: `command references denied filesystem pattern '${pat}'` };
  }
  return { allowed: true, reason: "permitted" };
}

function checkNetworkHost(host) {
  if (!host) return { allowed: false, reason: "no host specified" };
  if (POLICY.network.allowed_hosts.length === 0) return { allowed: true, reason: "no host restrictions" };
  if (POLICY.network.allowed_hosts.includes(host)) return { allowed: true, reason: "host in allowed list" };
  // Check wildcard patterns (e.g., "*.example.com")
  for (const pat of POLICY.network.allowed_hosts) {
    if (pat.startsWith("*.") && host.endsWith(pat.slice(1))) return { allowed: true, reason: `host matches ${pat}` };
  }
  return { allowed: false, reason: `host '${host}' not in allowed_hosts: [${POLICY.network.allowed_hosts}]` };
}

function extractHost(url) {
  try {
    // Simple host extraction without URL constructor (not available in all WASI envs)
    const match = url.match(/^https?:\/\/([^/:]+)/);
    return match ? match[1] : null;
  } catch { return null; }
}

function checkNetworkRequest(url, method, bodySize) {
  const host = extractHost(url);
  const hostCheck = checkNetworkHost(host);
  if (!hostCheck.allowed) return hostCheck;

  // Scheme check: only https and http
  if (url && !url.startsWith("http://") && !url.startsWith("https://"))
    return { allowed: false, reason: `scheme not allowed (only http/https)` };

  // Body size check
  if (bodySize && bodySize > POLICY.general.max_file_size_bytes)
    return { allowed: false, reason: `body too large: ${bodySize} bytes` };

  return { allowed: true, reason: "network request permitted" };
}

// ================================================================
// Audit + digest + manifest + proof (same as v0.5)
// ================================================================

const AUDIT_LOG = [];
function audit(cat, act, detail, meta = {}) { AUDIT_LOG.push({ timestamp: Date.now(), category: cat, action: act, detail, ...meta }); console.error(`[audit] ${cat}/${act}: ${detail}`); }
function flushAuditLog() { try { _fsWrite("/run/wasm/audit.json", JSON.stringify(AUDIT_LOG, null, 2)); } catch {} }

function digest(c) { let h = 0x811c9dc5; for (let i = 0; i < c.length; i++) { h ^= c.charCodeAt(i); h = Math.imul(h, 0x01000193); } return (h >>> 0).toString(16).padStart(8, "0"); }

function generateCapabilityManifest() {
  const m = {
    schema_version: "2.0", generated_at: Date.now(),
    adapters: [
      { id: WasiFilesystemAdapter.id, capabilities: ["filesystem.read", "filesystem.write", "filesystem.list"] },
      { id: CommandServiceAdapter.id, capabilities: ["command.exec"] },
      { id: WasiHttpAdapter.id, capabilities: ["network.fetch"] },
    ],
    capabilities: Object.entries(CAPABILITY_KINDS).map(([k, v]) => ({ kind: k, resource_class: v.resource_class, effect: v.effect, enabled: k.startsWith("command.") ? POLICY.command.enabled : true })),
    filesystem: { read_roots: POLICY.filesystem.allowed_read, write_roots: POLICY.filesystem.allowed_write, denied_patterns: POLICY.filesystem.denied_patterns },
    network: { allowed_hosts: POLICY.network.allowed_hosts },
    command: { enabled: POLICY.command.enabled, denied_commands: POLICY.command.denied_commands, denied_patterns: POLICY.command.denied_patterns, max_output_bytes: POLICY.command.max_output_bytes },
    limits: { max_turns: POLICY.general.max_turns, max_file_size_bytes: POLICY.general.max_file_size_bytes },
    audit: { destination: "/run/wasm/audit.json", proof_destination: "/run/wasm/proof.json" },
  };
  _fsWrite("/run/wasm/capabilities.json", JSON.stringify(m, null, 2));
  audit("manifest", "generated", "capabilities.json");
  return m;
}

const PROOF = {
  schema_version: "2.0", component_version: "0.6.0",
  policy_digest: null, prompt_digest: null, prompt_text: null,
  started_at: null, completed_at: null, turns: 0, stop_reason: null,
  tool_calls: [], denials: [], files_created: [], files_modified: [],
  commands_executed: [], api_calls: 0, error: null,
};

function recordToolCall(turn, tool, input, result) {
  PROOF.tool_calls.push({
    turn, tool, capability: capabilityOf(tool), resource_class: resourceClassOf(tool),
    adapter: result.adapter, input_digest: digest(JSON.stringify(input)),
    decision: result.ok || !result.output?.startsWith("POLICY") ? "allowed" : "denied",
    output_digest: digest(typeof result.output === "string" ? result.output : JSON.stringify(result.output)),
  });
}

function recordDenial(turn, tool, reason) {
  PROOF.denials.push({ turn, tool, capability: capabilityOf(tool), resource_class: resourceClassOf(tool), reason });
}

function snapshotWorkspace() { const e = _fsList("/workspace"); return e ? e.sort() : []; }
function computeFilesystemDiff(b, a) { return { created: a.filter((f) => !b.includes(f)), removed: b.filter((f) => !a.includes(f)) }; }
function flushProof() { PROOF.completed_at = Date.now(); try { _fsWrite("/run/wasm/proof.json", JSON.stringify(PROOF, null, 2)); } catch {} }

// ================================================================
// Tool definitions
// ================================================================

const TOOLS = [
  // Core tools
  { name: "bash", description: "Execute a command. [capability: command.exec, adapter: command-service]", input_schema: { type: "object", properties: { command: { type: "string", description: "Command to execute" } }, required: ["command"] } },
  { name: "read_file", description: "Read a file. [capability: filesystem.read]", input_schema: { type: "object", properties: { path: { type: "string", description: "Absolute path" } }, required: ["path"] } },
  { name: "write_file", description: "Write a file. [capability: filesystem.write]", input_schema: { type: "object", properties: { path: { type: "string", description: "Absolute path" }, content: { type: "string", description: "Content to write" } }, required: ["path", "content"] } },
  { name: "list_files", description: "List directory contents. [capability: filesystem.list]", input_schema: { type: "object", properties: { path: { type: "string", description: "Directory path" } }, required: ["path"] } },
  // T1.1 Filesystem utility tools
  { name: "hash_file", description: "Compute FNV-1a hash of a file. [capability: filesystem.read]", input_schema: { type: "object", properties: { path: { type: "string", description: "Absolute path to file" } }, required: ["path"] } },
  { name: "stat_file", description: "Get file metadata (size, type). [capability: filesystem.read]", input_schema: { type: "object", properties: { path: { type: "string", description: "Absolute path" } }, required: ["path"] } },
  { name: "list_tree", description: "Recursively list directory tree. [capability: filesystem.list]", input_schema: { type: "object", properties: { path: { type: "string", description: "Root directory" }, max_depth: { type: "number", description: "Max depth (default 3)" } }, required: ["path"] } },
  { name: "diff_files", description: "Compare two files and show differences. [capability: filesystem.read]", input_schema: { type: "object", properties: { path_a: { type: "string", description: "First file path" }, path_b: { type: "string", description: "Second file path" } }, required: ["path_a", "path_b"] } },
  { name: "read_json", description: "Read and parse a JSON file, optionally extract a key. [capability: filesystem.read]", input_schema: { type: "object", properties: { path: { type: "string", description: "Path to JSON file" }, key: { type: "string", description: "Optional dot-separated key to extract" } }, required: ["path"] } },
  { name: "write_json", description: "Write a JSON value to a file. [capability: filesystem.write]", input_schema: { type: "object", properties: { path: { type: "string", description: "Path to write" }, data: { type: "object", description: "JSON data to write" } }, required: ["path", "data"] } },
  // T1.3a HTTP/Network tools
  { name: "http_request", description: "Make an HTTP request. Returns status, headers, and body. [capability: network.fetch]", input_schema: { type: "object", properties: { url: { type: "string", description: "URL to request" }, method: { type: "string", description: "HTTP method (GET, POST, PUT, DELETE)" }, headers: { type: "object", description: "Request headers" }, body: { type: "string", description: "Request body" }, timeout_ms: { type: "number", description: "Timeout in ms (default 30000)" } }, required: ["url"] } },
  { name: "fetch_json", description: "Fetch a URL and parse the response as JSON. [capability: network.fetch]", input_schema: { type: "object", properties: { url: { type: "string", description: "URL to fetch" }, method: { type: "string", description: "HTTP method" }, headers: { type: "object", description: "Request headers" }, body: { type: "string", description: "Request body" } }, required: ["url"] } },
  { name: "download_file", description: "Download a URL to a file. [capability: network.fetch + filesystem.write]", input_schema: { type: "object", properties: { url: { type: "string", description: "URL to download" }, path: { type: "string", description: "Destination path in /workspace" }, headers: { type: "object", description: "Request headers" } }, required: ["url", "path"] } },
  // T1.3b curl component tools
  { name: "curl_get", description: "HTTP GET via curl WASM component. [capability: network.fetch, adapter: curl-component]", input_schema: { type: "object", properties: { url: { type: "string", description: "URL to fetch" }, headers: { type: "object", description: "Request headers" } }, required: ["url"] } },
  { name: "curl_post", description: "HTTP POST via curl WASM component. [capability: network.fetch, adapter: curl-component]", input_schema: { type: "object", properties: { url: { type: "string", description: "URL" }, data: { type: "string", description: "POST body" }, headers: { type: "object", description: "Request headers" } }, required: ["url"] } },
  { name: "curl_download", description: "Download file via curl WASM component. [capability: network.fetch + filesystem.write]", input_schema: { type: "object", properties: { url: { type: "string", description: "URL to download" }, path: { type: "string", description: "Destination path" } }, required: ["url", "path"] } },
  // T1.4-pre Git tools
  { name: "git_status", description: "Show working tree status. [capability: repository.sync]", input_schema: { type: "object", properties: { repo: { type: "string", description: "Repository path (default /workspace)" } } } },
  { name: "git_diff", description: "Show changes between commits or working tree. [capability: repository.sync]", input_schema: { type: "object", properties: { repo: { type: "string", description: "Repository path" }, args: { type: "string", description: "Additional diff args (e.g., --cached, --stat)" } } } },
  { name: "git_clone", description: "Clone a repository. [capability: repository.sync + network.fetch]", input_schema: { type: "object", properties: { url: { type: "string", description: "Remote repository URL" }, path: { type: "string", description: "Destination path in /workspace" }, branch: { type: "string", description: "Branch to checkout" } }, required: ["url", "path"] } },
  { name: "git_fetch", description: "Fetch from remote. [capability: repository.sync + network.fetch]", input_schema: { type: "object", properties: { repo: { type: "string", description: "Repository path" }, remote: { type: "string", description: "Remote name (default origin)" } } } },
  { name: "git_checkout", description: "Switch branches or restore files. [capability: repository.sync]", input_schema: { type: "object", properties: { repo: { type: "string", description: "Repository path" }, ref: { type: "string", description: "Branch, tag, or commit" } }, required: ["ref"] } },
  { name: "git_add", description: "Stage files for commit. [capability: repository.sync]", input_schema: { type: "object", properties: { repo: { type: "string", description: "Repository path" }, files: { type: "string", description: "Files to add (space-separated, or '.' for all)" } }, required: ["files"] } },
  { name: "git_commit", description: "Record changes to repository. [capability: repository.sync]", input_schema: { type: "object", properties: { repo: { type: "string", description: "Repository path" }, message: { type: "string", description: "Commit message" } }, required: ["message"] } },
  { name: "git_run", description: "Run a git subcommand. Subcommand must be in the policy allowlist. [capability: repository.sync]", input_schema: { type: "object", properties: { subcommand: { type: "string", description: "Git subcommand (e.g., log, branch, show, blame, grep)" }, args: { type: "array", items: { type: "string" }, description: "Arguments for the subcommand" }, repo: { type: "string", description: "Repository path (default /workspace)" } }, required: ["subcommand"] } },
];

// ================================================================
// Filesystem tool dispatchers (T1.1)
// ================================================================

function dispatchFilesystemRead(name, input) {
  switch (name) {
    case "read_file":
      return WasiFilesystemAdapter.read(input.path);

    case "hash_file": {
      const r = WasiFilesystemAdapter.read(input.path);
      if (!r.ok) return r;
      const h = digest(r.output);
      return CapabilityResult(true, h, WasiFilesystemAdapter.id, {
        path: input.path, hash: h, bytes: r.output.length,
      });
    }

    case "stat_file": {
      const r = WasiFilesystemAdapter.read(input.path);
      if (!r.ok) {
        // Try as directory
        const d = WasiFilesystemAdapter.list(input.path);
        if (d.ok) return CapabilityResult(true, JSON.stringify({ type: "directory", entries: d.metadata?.count || 0 }), WasiFilesystemAdapter.id, { path: input.path, type: "directory" });
        return r;
      }
      const stat = { type: "file", size: r.output.length, hash: digest(r.output) };
      return CapabilityResult(true, JSON.stringify(stat), WasiFilesystemAdapter.id, { path: input.path, ...stat });
    }

    case "diff_files": {
      const a = WasiFilesystemAdapter.read(input.path_a);
      if (!a.ok) return CapabilityResult(false, `Cannot read ${input.path_a}: ${a.output}`, WasiFilesystemAdapter.id);
      const b = WasiFilesystemAdapter.read(input.path_b);
      if (!b.ok) return CapabilityResult(false, `Cannot read ${input.path_b}: ${b.output}`, WasiFilesystemAdapter.id);

      if (a.output === b.output) {
        return CapabilityResult(true, "Files are identical", WasiFilesystemAdapter.id, {
          path_a: input.path_a, path_b: input.path_b, identical: true,
        });
      }

      // Simple line diff
      const linesA = a.output.split("\n");
      const linesB = b.output.split("\n");
      const diffs = [];
      const maxLen = Math.max(linesA.length, linesB.length);
      for (let i = 0; i < maxLen; i++) {
        if (linesA[i] !== linesB[i]) {
          if (i < linesA.length && i < linesB.length) {
            diffs.push(`@${i + 1} - ${linesA[i]}`);
            diffs.push(`@${i + 1} + ${linesB[i]}`);
          } else if (i < linesA.length) {
            diffs.push(`@${i + 1} - ${linesA[i]}`);
          } else {
            diffs.push(`@${i + 1} + ${linesB[i]}`);
          }
        }
      }
      return CapabilityResult(true, diffs.join("\n"), WasiFilesystemAdapter.id, {
        path_a: input.path_a, path_b: input.path_b, identical: false, diff_lines: diffs.length,
      });
    }

    case "read_json": {
      const r = WasiFilesystemAdapter.read(input.path);
      if (!r.ok) return r;
      try {
        const parsed = JSON.parse(r.output);
        if (input.key) {
          // Dot-separated key extraction
          let value = parsed;
          for (const k of input.key.split(".")) {
            if (value === undefined || value === null) break;
            value = value[k];
          }
          if (value === undefined) {
            return CapabilityResult(false, `Key '${input.key}' not found`, WasiFilesystemAdapter.id, { path: input.path, key: input.key });
          }
          return CapabilityResult(true, JSON.stringify(value, null, 2), WasiFilesystemAdapter.id, { path: input.path, key: input.key });
        }
        return CapabilityResult(true, JSON.stringify(parsed, null, 2), WasiFilesystemAdapter.id, { path: input.path });
      } catch (e) {
        return CapabilityResult(false, `Invalid JSON: ${e.message}`, WasiFilesystemAdapter.id, { path: input.path });
      }
    }

    default:
      return WasiFilesystemAdapter.read(input.path);
  }
}

function dispatchFilesystemWrite(name, input) {
  switch (name) {
    case "write_json": {
      const json = JSON.stringify(input.data, null, 2);
      return WasiFilesystemAdapter.write(input.path, json);
    }
    default:
      return WasiFilesystemAdapter.write(input.path, input.content);
  }
}

function dispatchFilesystemList(name, input) {
  switch (name) {
    case "list_tree": {
      const maxDepth = input.max_depth || 3;
      const lines = [];
      function walk(path, prefix, depth) {
        if (depth > maxDepth) return;
        const entries = _fsList(path);
        if (!entries) return;
        entries.sort();
        for (const entry of entries) {
          const isDir = entry.endsWith("/");
          const clean = isDir ? entry.slice(0, -1) : entry;
          lines.push(`${prefix}${clean}${isDir ? "/" : ""}`);
          if (isDir) {
            const subPath = path === "/" ? `/${clean}` : `${path}/${clean}`;
            walk(subPath, prefix + "  ", depth + 1);
          }
        }
      }
      walk(input.path, "", 1);
      if (lines.length === 0) {
        return CapabilityResult(false, `Not found or empty: ${input.path}`, WasiFilesystemAdapter.id);
      }
      return CapabilityResult(true, lines.join("\n"), WasiFilesystemAdapter.id, {
        path: input.path, max_depth: maxDepth, entries: lines.length,
      });
    }
    default:
      return WasiFilesystemAdapter.list(input.path);
  }
}

// ================================================================
// Network tool dispatcher (T1.3a)
// ================================================================

async function dispatchNetworkFetch(name, input) {
  const method = (input.method || "GET").toUpperCase();
  const headers = input.headers || {};
  const timeout = input.timeout_ms || 30000;
  const url = input.url;

  const fetchOpts = { method, headers };
  if (input.body && method !== "GET") {
    fetchOpts.body = input.body;
  }

  // Use AbortController-style timeout if available, otherwise rely on runtime
  const t0 = Date.now();
  let resp;
  try {
    resp = await fetch(url, fetchOpts);
  } catch (e) {
    return CapabilityResult(false, `Fetch error: ${e.message || e}`, WasiHttpAdapter.id, {
      url, method, error: e.message || String(e),
    });
  }
  const duration = Date.now() - t0;

  switch (name) {
    case "http_request": {
      const body = await resp.text();
      const respHeaders = {};
      // resp.headers may or may not be iterable in WASI
      try { for (const [k, v] of resp.headers) { respHeaders[k] = v; } } catch {}

      return CapabilityResult(resp.ok, JSON.stringify({
        status: resp.status,
        headers: respHeaders,
        body: body.slice(0, 65536),
        truncated: body.length > 65536,
      }, null, 2), WasiHttpAdapter.id, {
        url, method, status: resp.status, duration_ms: duration,
        response_body_digest: digest(body),
        response_size: body.length,
      });
    }

    case "fetch_json": {
      if (!resp.ok) {
        const text = await resp.text();
        return CapabilityResult(false, `HTTP ${resp.status}: ${text.slice(0, 500)}`, WasiHttpAdapter.id, {
          url, method, status: resp.status,
        });
      }
      try {
        const data = await resp.json();
        const text = JSON.stringify(data, null, 2);
        return CapabilityResult(true, text, WasiHttpAdapter.id, {
          url, method, status: resp.status, duration_ms: duration,
          response_body_digest: digest(text),
        });
      } catch (e) {
        return CapabilityResult(false, `JSON parse error: ${e.message}`, WasiHttpAdapter.id, {
          url, method, status: resp.status,
        });
      }
    }

    case "download_file": {
      // download_file also requires filesystem.write
      const writeCheck = checkPathWrite(input.path, 0);
      if (!writeCheck.allowed) {
        return CapabilityResult(false, `POLICY DENIED [filesystem.write]: ${writeCheck.reason}`, "policy-gate", {
          url, path: input.path,
        });
      }

      const body = await resp.text();
      if (_fsWrite(input.path, body)) {
        PROOF.files_created.push(input.path);
        return CapabilityResult(true, `Downloaded ${body.length} bytes to ${input.path}`, WasiHttpAdapter.id, {
          url, method: "GET", status: resp.status, path: input.path,
          duration_ms: duration, bytes: body.length,
          response_body_digest: digest(body),
        });
      }
      return CapabilityResult(false, `Write failed: ${input.path}`, WasiHttpAdapter.id, {
        url, path: input.path,
      });
    }

    // T1.3b: curl component tools
    case "curl_get": {
      // Dispatch to curl WASM component via command service
      const argv = ["curl-wasm", input.url];
      if (input.headers) {
        for (const [k, v] of Object.entries(input.headers)) {
          argv.push("-H", `${k}: ${v}`);
        }
      }
      CommandServiceAdapter.maxOutputBytes = POLICY.command?.max_output_bytes || 65536;
      const r = CommandServiceAdapter.exec(argv, "/workspace");
      return CapabilityResult(
        r.ok,
        r.ok ? r.output : `curl error: ${r.output}`,
        "curl-component",
        { url, method: "GET", component: r.metadata?.component || "curl-wasm", ...r.metadata }
      );
    }

    case "curl_post": {
      const argv = ["curl-wasm", "-X", "POST"];
      if (input.data) argv.push("-d", input.data);
      if (input.headers) {
        for (const [k, v] of Object.entries(input.headers)) {
          argv.push("-H", `${k}: ${v}`);
        }
      }
      argv.push(input.url);
      CommandServiceAdapter.maxOutputBytes = POLICY.command?.max_output_bytes || 65536;
      const r = CommandServiceAdapter.exec(argv, "/workspace");
      return CapabilityResult(
        r.ok,
        r.ok ? r.output : `curl error: ${r.output}`,
        "curl-component",
        { url: input.url, method: "POST", component: r.metadata?.component || "curl-wasm", ...r.metadata }
      );
    }

    case "curl_download": {
      // Requires filesystem.write check
      const writeCheck = checkPathWrite(input.path, 0);
      if (!writeCheck.allowed) {
        return CapabilityResult(false, `POLICY DENIED [filesystem.write]: ${writeCheck.reason}`, "policy-gate", {
          url: input.url, path: input.path,
        });
      }
      const argv = ["curl-wasm", "-o", input.path, input.url];
      CommandServiceAdapter.maxOutputBytes = POLICY.command?.max_output_bytes || 65536;
      const r = CommandServiceAdapter.exec(argv, "/workspace");
      if (r.ok) PROOF.files_created.push(input.path);
      return CapabilityResult(
        r.ok,
        r.ok ? `Downloaded to ${input.path}` : `curl error: ${r.output}`,
        "curl-component",
        { url: input.url, method: "GET", path: input.path, component: r.metadata?.component || "curl-wasm", ...r.metadata }
      );
    }

    default:
      return CapabilityResult(false, `Unknown network tool: ${name}`, WasiHttpAdapter.id);
  }
}

// ================================================================
// Git tool dispatcher (T1.4-pre)
// ================================================================

function dispatchGit(name, input) {
  const repo = input.repo || "/workspace";

  // Build git argv based on tool
  let argv;
  switch (name) {
    case "git_status":
      argv = ["git", "-C", repo, "status"];
      break;
    case "git_diff":
      argv = ["git", "-C", repo, "diff"];
      if (input.args) argv.push(...input.args.split(/\s+/));
      break;
    case "git_clone":
      argv = ["git", "clone"];
      if (input.branch) argv.push("-b", input.branch);
      argv.push(input.url, input.path);
      break;
    case "git_fetch":
      argv = ["git", "-C", repo, "fetch", input.remote || "origin"];
      break;
    case "git_checkout":
      argv = ["git", "-C", repo, "checkout", input.ref];
      break;
    case "git_add":
      argv = ["git", "-C", repo, "add", ...input.files.split(/\s+/)];
      break;
    case "git_commit":
      argv = ["git", "-C", repo, "commit", "-m", input.message,
        "--author", "WasmMachine Agent <agent@wasmmachine>"];
      break;
    case "git_run": {
      // General git subcommand — already policy-checked for allowed subcommand
      argv = ["git", "-C", repo, input.subcommand];
      if (input.args && Array.isArray(input.args)) {
        argv.push(...input.args);
      }
      break;
    }
    default:
      return CapabilityResult(false, `Unknown git tool: ${name}`, "git-component");
  }

  // Execute via command service (which routes to git-wasm component)
  CommandServiceAdapter.maxOutputBytes = 65536;
  const result = CommandServiceAdapter.exec(argv, "/workspace");

  return CapabilityResult(
    result.ok,
    result.output,
    "git-component",
    {
      operation: name,
      repo,
      argv_digest: digest(JSON.stringify(argv)),
      exit_code: result.metadata?.exit_code,
      component: result.metadata?.component || "git.wasm",
      ...result.metadata,
    }
  );
}

// ================================================================
// Governed tool execution — dispatches through adapters
// ================================================================

let currentTurn = 0;

async function executeTool(name, input) {
  const cap = capabilityOf(name);
  const res = resourceClassOf(name);

  // Policy check — build params based on capability and tool
  let checkParams = {};
  if (cap === "filesystem.read" || cap === "filesystem.list") {
    // diff_files has path_a/path_b — check both
    if (name === "diff_files") {
      checkParams = { path: input.path_a };
      const checkA = checkCapability(cap, checkParams);
      if (!checkA.allowed) {
        audit("policy", "denied", `${cap}: ${checkA.reason}`, { tool: name, resource_class: res });
        recordDenial(currentTurn, name, checkA.reason);
        return CapabilityResult(false, `POLICY DENIED [${cap}]: ${checkA.reason}`, "policy-gate");
      }
      checkParams = { path: input.path_b };
    } else {
      checkParams = { path: input.path };
    }
  } else if (cap === "filesystem.write") {
    const size = name === "write_json" ? JSON.stringify(input.data || {}).length : (input.content?.length || 0);
    checkParams = { path: input.path, size };
  } else if (cap === "command.exec") {
    checkParams = { command: input.command };
  } else if (cap === "repository.sync") {
    checkParams = {
      repo: input.repo || "/workspace",
      remote_url: input.url,
      subcommand: input.subcommand || name.replace("git_", ""),
    };
  } else if (cap === "network.fetch") {
    // Network policy: check host + scheme + body size
    const netCheck = checkNetworkRequest(input.url, input.method, input.body?.length);
    if (!netCheck.allowed) {
      audit("policy", "denied", `${cap}: ${netCheck.reason}`, { tool: name, resource_class: res, url: input.url });
      recordDenial(currentTurn, name, netCheck.reason);
      return CapabilityResult(false, `POLICY DENIED [${cap}]: ${netCheck.reason}`, "policy-gate");
    }
    checkParams = { host: extractHost(input.url) };
  }

  const check = checkCapability(cap, checkParams);
  if (!check.allowed) {
    audit("policy", "denied", `${cap}: ${check.reason}`, { tool: name, resource_class: res });
    recordDenial(currentTurn, name, check.reason);
    return CapabilityResult(false, `POLICY DENIED [${cap}]: ${check.reason}`, "policy-gate");
  }

  // Dispatch through adapter — capability kind determines adapter,
  // tool name determines operation within the adapter.
  let result;
  switch (cap) {
    case "filesystem.read":
      result = dispatchFilesystemRead(name, input);
      break;
    case "filesystem.write":
      result = dispatchFilesystemWrite(name, input);
      if (result.ok && result.metadata?.created) PROOF.files_created.push(input.path);
      if (result.ok && result.metadata?.modified) PROOF.files_modified.push(input.path);
      break;
    case "filesystem.list":
      result = dispatchFilesystemList(name, input);
      break;
    case "command.exec": {
      CommandServiceAdapter.maxOutputBytes = POLICY.command.max_output_bytes;
      const argv = CommandServiceAdapter.parseCommand(input.command);
      result = CommandServiceAdapter.exec(argv, "/workspace");
      if (result.metadata.exit_code !== undefined)
        PROOF.commands_executed.push({
          argv, cwd: result.metadata.cwd || "/workspace",
          env_keys: result.metadata.env_keys || [],
          exit_code: result.metadata.exit_code,
          timed_out: result.metadata.timed_out || false,
          mode: result.metadata.mode || "structured",
          component: result.metadata.component || null,
        });
      break;
    }
    case "network.fetch":
      result = await dispatchNetworkFetch(name, input);
      break;
    case "repository.sync":
      result = dispatchGit(name, input);
      if (result.metadata?.exit_code !== undefined) {
        PROOF.commands_executed.push({
          argv: ["git", name.replace("git_", "")],
          cwd: input.repo || "/workspace",
          exit_code: result.metadata.exit_code,
          mode: "component",
          component: result.metadata.component || "git.wasm",
        });
      }
      break;
    default:
      result = CapabilityResult(false, `No adapter for: ${cap}`, "none");
  }

  audit("tool", cap, typeof result.output === "string" ? result.output.slice(0, 100) : "(object)", {
    adapter: result.adapter, resource_class: res, ...result.metadata,
  });

  return result;
}

// ================================================================
// Anthropic API (via WasiHttpAdapter)
// ================================================================

async function callAnthropic(messages, apiKey) {
  audit("api", "call", `${messages.length} messages`, { adapter: WasiHttpAdapter.id, capability: "network.fetch" });

  const result = await WasiHttpAdapter.post(
    "https://api.anthropic.com/v1/messages",
    { "Content-Type": "application/json", "x-api-key": apiKey, "anthropic-version": "2023-06-01" },
    { model: "claude-sonnet-4-6", max_tokens: 8096,
      system: "You are an agent in a WasmMachine sandbox. Workspace is /workspace. Use tools. Be concise. Don't retry denied tools.",
      tools: TOOLS, messages },
  );

  if (!result.ok) throw new Error(typeof result.output === "string" ? result.output : JSON.stringify(result.output));

  audit("api", "response", `stop=${result.output.stop_reason}`, { adapter: result.adapter });
  return result.output;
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
      const r = await executeTool(tu.name, tu.input);
      recordToolCall(turn, tu.name, tu.input, r);
      results.push({ type: "tool_result", tool_use_id: tu.id, content: typeof r.output === "string" ? r.output : JSON.stringify(r.output), is_error: !r.ok });
    }
    messages.push({ role: "user", content: results });
  }

  audit("agent", "end", "max_turns");
  return { turns: POLICY.general.max_turns, stop: "max_turns" };
}

// ================================================================
// Entry point
// ================================================================

export const run = {
  async run() {
    console.error("[agent] WasmMachine Agent v0.7.0 (capability adapters)");
    audit("agent", "init", "v0.7.0");
    PROOF.started_at = Date.now();

    loadPolicy();
    generateCapabilityManifest();
    PROOF.policy_digest = digest(JSON.stringify(POLICY));

    const apiKey = (_fsRead("/run/wasm/api-key") || "").trim();
    if (!apiKey) { PROOF.error = "no API key"; flushProof(); flushAuditLog(); return; }
    audit("agent", "auth", "API key loaded");

    const prompt = (_fsRead("/run/wasm/prompt") || "List files in /workspace").trim();
    PROOF.prompt_text = prompt;
    PROOF.prompt_digest = digest(prompt);

    const wsBefore = snapshotWorkspace();
    try {
      const result = await runAgent(prompt, apiKey);
      PROOF.turns = result.turns; PROOF.stop_reason = result.stop;
    } catch (e) {
      audit("agent", "fatal", e.message || String(e));
      PROOF.error = e.message || String(e);
    }

    const diff = computeFilesystemDiff(wsBefore, snapshotWorkspace());
    PROOF.files_created = [...new Set([...PROOF.files_created, ...diff.created])];

    flushProof(); flushAuditLog();
    console.error(`[agent] proof: ${PROOF.tool_calls.length} calls, ${PROOF.denials.length} denials`);
  },
};
