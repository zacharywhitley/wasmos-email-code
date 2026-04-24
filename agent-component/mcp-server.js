#!/usr/bin/env node
/**
 * WasmMachine MCP Server — Edge Gateway
 *
 * Exposes WasmMachine agent tools over the Model Context Protocol
 * (JSON-RPC 2.0 over stdio).
 *
 * Architecture:
 *   MCP client → JSON-RPC → this gateway → internal capability lookup
 *     → policy gate → adapter execution → audit/proof → response
 *
 * Security model:
 *   - MCP tool names are discovery/display only
 *   - MCP arguments are untrusted input
 *   - MCP descriptors cannot grant authority
 *   - Every call resolves to internal capability ID
 *   - Unknown tool names fail closed
 *
 * Usage:
 *   node mcp-server.js <workspace-dir> [api-key]
 *   echo '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' | node mcp-server.js /workspace
 */

import { readFileSync, writeFileSync, readdirSync, existsSync, mkdirSync } from "node:fs";
import { execSync } from "node:child_process";
import { join } from "node:path";
import { createInterface } from "node:readline";

// ================================================================
// Internal tool registry (matches agent.js frozen substrate)
// ================================================================

const INTERNAL_TOOLS = {
  // Core tools
  read_file:  { capability: "filesystem.read",  resource_class: "Filesystem", description: "Read a file", params: { path: { type: "string", description: "Absolute path", required: true } } },
  write_file: { capability: "filesystem.write", resource_class: "Filesystem", description: "Write a file", params: { path: { type: "string", description: "Absolute path", required: true }, content: { type: "string", description: "Content", required: true } } },
  list_files: { capability: "filesystem.list",  resource_class: "Filesystem", description: "List directory", params: { path: { type: "string", description: "Directory path", required: true } } },
  // T1.1 filesystem utilities
  hash_file:  { capability: "filesystem.read",  resource_class: "Filesystem", description: "Hash a file (FNV-1a)", params: { path: { type: "string", required: true } } },
  stat_file:  { capability: "filesystem.read",  resource_class: "Filesystem", description: "File metadata", params: { path: { type: "string", required: true } } },
  list_tree:  { capability: "filesystem.list",  resource_class: "Filesystem", description: "Recursive directory tree", params: { path: { type: "string", required: true }, max_depth: { type: "number" } } },
  diff_files: { capability: "filesystem.read",  resource_class: "Filesystem", description: "Compare two files", params: { path_a: { type: "string", required: true }, path_b: { type: "string", required: true } } },
  read_json:  { capability: "filesystem.read",  resource_class: "Filesystem", description: "Read and parse JSON", params: { path: { type: "string", required: true }, key: { type: "string" } } },
  write_json: { capability: "filesystem.write", resource_class: "Filesystem", description: "Write JSON data", params: { path: { type: "string", required: true }, data: { type: "object", required: true } } },
  // T1.2 coreutils (command.exec backed)
  bash:       { capability: "command.exec",     resource_class: "Compute",    description: "Execute a command", params: { command: { type: "string", description: "Command to execute", required: true } } },
};

// ================================================================
// Policy (simplified — matches agent defaults)
// ================================================================

const POLICY = {
  filesystem: {
    allowed_read: ["/workspace"],
    allowed_write: ["/workspace"],
    denied_patterns: [".env", "credentials", "secret", ".ssh", ".aws"],
  },
  command: {
    enabled: true,
    denied_commands: ["rm -rf /", "curl", "wget", "nc", "ssh", "scp"],
    denied_patterns: ["> /dev", "| sh", "| bash", "eval ", "exec "],
  },
};

function checkPolicy(capability, params) {
  if (capability === "filesystem.read" || capability === "filesystem.list") {
    const path = params.path || params.path_a || "";
    for (const pat of POLICY.filesystem.denied_patterns)
      if (path.toLowerCase().includes(pat.toLowerCase()))
        return { allowed: false, reason: `path matches denied pattern '${pat}'` };
    for (const pfx of POLICY.filesystem.allowed_read)
      if (path.startsWith(pfx)) return { allowed: true };
    return { allowed: false, reason: "path not in allowed_read" };
  }
  if (capability === "filesystem.write") {
    const path = params.path || "";
    for (const pat of POLICY.filesystem.denied_patterns)
      if (path.toLowerCase().includes(pat.toLowerCase()))
        return { allowed: false, reason: `denied pattern '${pat}'` };
    for (const pfx of POLICY.filesystem.allowed_write)
      if (path.startsWith(pfx)) return { allowed: true };
    return { allowed: false, reason: "path not in allowed_write" };
  }
  if (capability === "command.exec") {
    const cmd = params.command || "";
    if (!POLICY.command.enabled) return { allowed: false, reason: "commands disabled" };
    for (const d of POLICY.command.denied_commands)
      if (cmd.includes(d)) return { allowed: false, reason: `denied command '${d}'` };
    for (const p of POLICY.command.denied_patterns)
      if (cmd.includes(p)) return { allowed: false, reason: `denied pattern '${p}'` };
    for (const pat of POLICY.filesystem.denied_patterns)
      if (cmd.toLowerCase().includes(pat.toLowerCase()))
        return { allowed: false, reason: `references denied filesystem pattern '${pat}'` };
    return { allowed: true };
  }
  return { allowed: false, reason: "unknown capability" };
}

// ================================================================
// Audit
// ================================================================

const AUDIT = [];
function audit(action, detail) {
  AUDIT.push({ timestamp: Date.now(), action, detail });
}

// ================================================================
// Tool execution (filesystem — direct Node.js for the gateway)
// ================================================================

const WORKSPACE = process.argv[2] || "/workspace";

function executeFilesystemTool(toolName, args) {
  const mapPath = (p) => {
    if (p.startsWith("/workspace")) return join(WORKSPACE, p.slice("/workspace".length));
    return p;
  };

  switch (toolName) {
    case "read_file": {
      try {
        const content = readFileSync(mapPath(args.path), "utf-8");
        return { ok: true, content: [{ type: "text", text: content }] };
      } catch (e) {
        return { ok: false, content: [{ type: "text", text: `Error: ${e.message}` }], isError: true };
      }
    }
    case "write_file": {
      try {
        writeFileSync(mapPath(args.path), args.content);
        return { ok: true, content: [{ type: "text", text: `Wrote ${args.content.length} bytes` }] };
      } catch (e) {
        return { ok: false, content: [{ type: "text", text: `Error: ${e.message}` }], isError: true };
      }
    }
    case "list_files": {
      try {
        const entries = readdirSync(mapPath(args.path));
        return { ok: true, content: [{ type: "text", text: entries.join("\n") }] };
      } catch (e) {
        return { ok: false, content: [{ type: "text", text: `Error: ${e.message}` }], isError: true };
      }
    }
    case "hash_file": {
      try {
        const content = readFileSync(mapPath(args.path), "utf-8");
        let h = 0x811c9dc5;
        for (let i = 0; i < content.length; i++) {
          h ^= content.charCodeAt(i); h = Math.imul(h, 0x01000193);
        }
        const hash = (h >>> 0).toString(16).padStart(8, "0");
        return { ok: true, content: [{ type: "text", text: hash }] };
      } catch (e) {
        return { ok: false, content: [{ type: "text", text: `Error: ${e.message}` }], isError: true };
      }
    }
    case "read_json": {
      try {
        const raw = readFileSync(mapPath(args.path), "utf-8");
        const parsed = JSON.parse(raw);
        if (args.key) {
          let val = parsed;
          for (const k of args.key.split(".")) { val = val?.[k]; }
          return { ok: true, content: [{ type: "text", text: JSON.stringify(val, null, 2) }] };
        }
        return { ok: true, content: [{ type: "text", text: JSON.stringify(parsed, null, 2) }] };
      } catch (e) {
        return { ok: false, content: [{ type: "text", text: `Error: ${e.message}` }], isError: true };
      }
    }
    case "write_json": {
      try {
        writeFileSync(mapPath(args.path), JSON.stringify(args.data, null, 2));
        return { ok: true, content: [{ type: "text", text: "JSON written" }] };
      } catch (e) {
        return { ok: false, content: [{ type: "text", text: `Error: ${e.message}` }], isError: true };
      }
    }
    default:
      return { ok: false, content: [{ type: "text", text: `Unimplemented: ${toolName}` }], isError: true };
  }
}

function executeCommandTool(toolName, args) {
  try {
    const result = execSync(args.command, {
      cwd: WORKSPACE,
      timeout: 30000,
      encoding: "utf-8",
      stdio: ["pipe", "pipe", "pipe"],
    });
    return { ok: true, content: [{ type: "text", text: result }] };
  } catch (e) {
    return { ok: false, content: [{ type: "text", text: e.stderr || e.message }], isError: true };
  }
}

// ================================================================
// MCP Protocol Handlers
// ================================================================

const SERVER_INFO = {
  name: "wasmmachine",
  version: "0.7.0",
};

const SERVER_CAPABILITIES = {
  tools: {},
};

function handleInitialize(params) {
  audit("initialize", `client: ${params?.clientInfo?.name || "unknown"}`);
  return {
    protocolVersion: "2024-11-05",
    capabilities: SERVER_CAPABILITIES,
    serverInfo: SERVER_INFO,
  };
}

function handleToolsList() {
  audit("tools/list", `${Object.keys(INTERNAL_TOOLS).length} tools`);

  const tools = Object.entries(INTERNAL_TOOLS).map(([name, def]) => {
    const properties = {};
    const required = [];
    for (const [pname, pdef] of Object.entries(def.params)) {
      properties[pname] = { type: pdef.type, description: pdef.description || pname };
      if (pdef.required) required.push(pname);
    }

    return {
      name,
      description: `${def.description} [${def.capability}]`,
      inputSchema: {
        type: "object",
        properties,
        required,
      },
    };
  });

  return { tools };
}

function handleToolsCall(params) {
  const { name, arguments: args } = params;

  // Step 1: Resolve internal tool
  const toolDef = INTERNAL_TOOLS[name];
  if (!toolDef) {
    audit("tools/call", `REJECTED: unknown tool '${name}'`);
    return {
      content: [{ type: "text", text: `Unknown tool: ${name}` }],
      isError: true,
    };
  }

  audit("tools/call", `${name} → ${toolDef.capability} [${toolDef.resource_class}]`);

  // Step 2: Policy gate
  const policy = checkPolicy(toolDef.capability, args || {});
  if (!policy.allowed) {
    audit("policy/denied", `${name}: ${policy.reason}`);
    return {
      content: [{ type: "text", text: `POLICY DENIED [${toolDef.capability}]: ${policy.reason}` }],
      isError: true,
    };
  }

  // Step 3: Execute through capability
  let result;
  if (toolDef.capability.startsWith("filesystem.")) {
    result = executeFilesystemTool(name, args || {});
  } else if (toolDef.capability === "command.exec") {
    result = executeCommandTool(name, args || {});
  } else {
    result = { content: [{ type: "text", text: `No adapter for ${toolDef.capability}` }], isError: true };
  }

  audit("tools/result", `${name}: ${result.ok ? "ok" : "error"}`);
  return result;
}

// ================================================================
// JSON-RPC dispatcher
// ================================================================

function dispatch(msg) {
  if (msg.method === "initialize") {
    return { jsonrpc: "2.0", id: msg.id, result: handleInitialize(msg.params) };
  }
  if (msg.method === "notifications/initialized") {
    return null; // notification, no response
  }
  if (msg.method === "tools/list") {
    return { jsonrpc: "2.0", id: msg.id, result: handleToolsList() };
  }
  if (msg.method === "tools/call") {
    return { jsonrpc: "2.0", id: msg.id, result: handleToolsCall(msg.params) };
  }
  // Unknown method
  return {
    jsonrpc: "2.0",
    id: msg.id,
    error: { code: -32601, message: `Method not found: ${msg.method}` },
  };
}

// ================================================================
// Stdio transport
// ================================================================

const rl = createInterface({ input: process.stdin });

rl.on("line", (line) => {
  try {
    const msg = JSON.parse(line);
    const response = dispatch(msg);
    if (response) {
      process.stdout.write(JSON.stringify(response) + "\n");
    }
  } catch (e) {
    process.stdout.write(JSON.stringify({
      jsonrpc: "2.0",
      id: null,
      error: { code: -32700, message: `Parse error: ${e.message}` },
    }) + "\n");
  }
});

rl.on("close", () => {
  process.exit(0);
});

// Signal ready on stderr
process.stderr.write(`[mcp-server] WasmMachine MCP server ready (workspace=${WORKSPACE}, ${Object.keys(INTERNAL_TOOLS).length} tools)\n`);
