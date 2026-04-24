#!/usr/bin/env node
/**
 * WasmMachine Agent Run Verifier v2.0
 *
 * Validates proof artifacts using typed capability model.
 * Every check references capability kind and resource class.
 *
 * Usage:
 *   node verify-run.js <runtime-dir>
 */

import { readFileSync } from "node:fs";
import { join } from "node:path";

// FNV-1a digest (must match agent.js)
function digest(content) {
  let h = 0x811c9dc5;
  for (let i = 0; i < content.length; i++) {
    h ^= content.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return (h >>> 0).toString(16).padStart(8, "0");
}

// Valid capability kinds
const VALID_CAPABILITIES = [
  "filesystem.read", "filesystem.write", "filesystem.list",
  "command.exec", "network.fetch",
];

const CAP_TO_RESOURCE = {
  "filesystem.read": "Filesystem",
  "filesystem.write": "Filesystem",
  "filesystem.list": "Filesystem",
  "command.exec": "Compute",
  "network.fetch": "Network",
};

const CAP_TO_ADAPTER = {
  "filesystem.read": "wasi-filesystem",
  "filesystem.write": "wasi-filesystem",
  "filesystem.list": "wasi-filesystem",
  "command.exec": "command-service",
  "network.fetch": "wasi-http",
};

const VALID_ADAPTERS = ["wasi-filesystem", "command-service", "wasi-http", "policy-gate"];

function verify(runtimeDir) {
  const violations = [];
  const passes = [];
  const pass = (check, detail) => passes.push({ check, detail });
  const fail = (check, detail) => violations.push({ check, detail });

  // Load artifacts
  let proof, capabilities, auditLog;

  try {
    proof = JSON.parse(readFileSync(join(runtimeDir, "proof.json"), "utf-8"));
    pass("load_proof", "proof.json loaded");
  } catch (e) {
    fail("load_proof", `cannot load proof.json: ${e.message}`);
    return { pass: false, violations, passes };
  }

  try {
    capabilities = JSON.parse(readFileSync(join(runtimeDir, "capabilities.json"), "utf-8"));
    pass("load_capabilities", "capabilities.json loaded");
  } catch (e) {
    fail("load_capabilities", `cannot load: ${e.message}`);
  }

  try {
    auditLog = JSON.parse(readFileSync(join(runtimeDir, "audit.json"), "utf-8"));
    pass("load_audit", `audit.json loaded (${auditLog.length} entries)`);
  } catch (e) {
    fail("load_audit", `cannot load: ${e.message}`);
  }

  // ---- 1. Schema ----
  const required = [
    "schema_version", "component_version", "policy_digest", "prompt_digest",
    "started_at", "completed_at", "turns", "stop_reason",
    "tool_calls", "denials", "files_created", "commands_executed", "api_calls",
  ];
  const missing = required.filter((f) => proof[f] === undefined);
  if (missing.length === 0) {
    pass("schema", "all required fields present");
  } else {
    fail("schema", `missing: ${missing.join(", ")}`);
  }

  // ---- 2. Schema version ----
  if (proof.schema_version === "2.0") {
    pass("schema_version", "v2.0 (typed capabilities)");
  } else {
    fail("schema_version", `expected 2.0, got ${proof.schema_version}`);
  }

  // ---- 3. Policy digest ----
  if (proof.policy_digest?.length === 8) {
    pass("policy_digest", proof.policy_digest);
  } else {
    fail("policy_digest", `invalid: ${proof.policy_digest}`);
  }

  // ---- 4. Prompt digest ----
  if (proof.prompt_text && proof.prompt_digest) {
    const computed = digest(proof.prompt_text);
    if (computed === proof.prompt_digest) {
      pass("prompt_digest", `matches: ${computed}`);
    } else {
      fail("prompt_digest", `mismatch: computed=${computed}, recorded=${proof.prompt_digest}`);
    }
  } else {
    fail("prompt_digest", "missing prompt_digest or prompt_text");
  }

  // ---- 5. Tool call capability typing ----
  for (const tc of proof.tool_calls || []) {
    if (!tc.capability) {
      fail("tool_capability_typed", `tool ${tc.tool} turn=${tc.turn} missing capability kind`);
      continue;
    }
    if (!VALID_CAPABILITIES.includes(tc.capability)) {
      fail("tool_capability_typed", `tool ${tc.tool} has invalid capability: ${tc.capability}`);
      continue;
    }
    if (!tc.resource_class) {
      fail("tool_resource_class", `tool ${tc.tool} missing resource_class`);
      continue;
    }
    const expected = CAP_TO_RESOURCE[tc.capability];
    if (tc.resource_class !== expected) {
      fail("tool_resource_class", `${tc.tool}: expected ${expected}, got ${tc.resource_class}`);
    } else {
      pass("tool_capability_typed", `${tc.tool} → ${tc.capability} [${tc.resource_class}] turn=${tc.turn}`);
    }

    // Adapter identity check
    if (tc.adapter) {
      if (!VALID_ADAPTERS.includes(tc.adapter)) {
        fail("tool_adapter", `${tc.tool} has unknown adapter: ${tc.adapter}`);
      } else if (tc.decision === "denied" && tc.adapter === "policy-gate") {
        pass("tool_adapter", `${tc.tool} denied by policy-gate`);
      } else {
        const expectedAdapter = CAP_TO_ADAPTER[tc.capability];
        if (tc.adapter === expectedAdapter) {
          pass("tool_adapter", `${tc.tool} → ${tc.adapter}`);
        } else {
          fail("tool_adapter", `${tc.tool}: expected adapter ${expectedAdapter}, got ${tc.adapter}`);
        }
      }
    }
  }

  // ---- 6. Denial capability typing ----
  for (const d of proof.denials || []) {
    if (!d.capability) {
      fail("denial_capability_typed", `denial for ${d.tool} missing capability kind`);
    } else if (!VALID_CAPABILITIES.includes(d.capability)) {
      fail("denial_capability_typed", `denial has invalid capability: ${d.capability}`);
    } else {
      pass("denial_capability_typed", `${d.tool} → ${d.capability} [${d.resource_class}]: ${d.reason}`);
    }
  }

  // ---- 7. Denial / policy mapping ----
  if (capabilities) {
    for (const d of proof.denials || []) {
      let mapped = false;
      if (d.capability?.startsWith("filesystem.")) {
        const pats = capabilities.filesystem?.denied_patterns || [];
        mapped = d.reason.includes("denied pattern") ? pats.some((p) => d.reason.includes(p))
          : d.reason.includes("not in allowed");
      } else if (d.capability === "command.exec") {
        mapped = d.reason.includes("disabled") ? capabilities.command?.enabled === false
          : d.reason.includes("denied command") ? (capabilities.command?.denied_commands || []).some((c) => d.reason.includes(c))
          : d.reason.includes("denied pattern");
      }
      if (mapped) {
        pass("denial_policy_mapping", `${d.capability}: ${d.reason}`);
      } else {
        fail("denial_policy_mapping", `${d.capability} denial unmapped: ${d.reason}`);
      }
    }
  }

  // ---- 8. Tool / audit correspondence ----
  if (auditLog) {
    for (const tc of proof.tool_calls || []) {
      if (tc.decision === "denied") {
        const found = auditLog.some((e) => e.category === "policy" && e.action === "denied");
        if (found) pass("tool_audit", `denied ${tc.capability} has audit entry`);
        else fail("tool_audit", `denied ${tc.capability} missing audit entry`);
      } else {
        const found = auditLog.some((e) => e.category === "tool" && e.action === tc.capability);
        if (found) pass("tool_audit", `allowed ${tc.capability} has audit entry`);
        else fail("tool_audit", `allowed ${tc.capability} missing audit entry`);
      }
    }
  }

  // ---- 9. Filesystem consistency ----
  const writes = (proof.tool_calls || []).filter((t) => t.capability === "filesystem.write" && t.decision === "allowed");
  if (writes.length > 0) {
    if (proof.files_created.length + proof.files_modified.length > 0) {
      pass("filesystem", `${proof.files_created.length} created, ${proof.files_modified.length} modified`);
    } else {
      fail("filesystem", `${writes.length} writes but no file records`);
    }
  }

  // ---- 10. Command records (structured) ----
  const cmdCalls = (proof.tool_calls || []).filter((t) => t.capability === "command.exec" && t.decision === "allowed");
  const cmdRecords = proof.commands_executed || [];

  if (cmdCalls.length === cmdRecords.length) {
    pass("commands_count", `${cmdCalls.length} commands match`);
  } else {
    fail("commands_count", `${cmdCalls.length} command calls but ${cmdRecords.length} records`);
  }

  // Validate structured format: argv array, not shell string
  for (const cmd of cmdRecords) {
    if (Array.isArray(cmd.argv)) {
      pass("command_structured", `argv=[${cmd.argv.join(", ")}] exit=${cmd.exit_code} mode=${cmd.mode || "?"}`);
    } else if (typeof cmd.command === "string") {
      fail("command_structured", `legacy shell-string record: '${cmd.command}' — must use argv array`);
    } else {
      fail("command_structured", `command record missing both argv and command fields`);
    }

    if (cmd.exit_code === undefined) {
      fail("command_exit_code", `command missing exit_code`);
    }
  }

  // ---- 11. Network compliance ----
  if (capabilities && proof.api_calls > 0) {
    const allowed = capabilities.network?.allowed_hosts || [];
    if (allowed.includes("api.anthropic.com")) {
      pass("network", `${proof.api_calls} API calls to allowed host`);
    } else {
      fail("network", "API calls but api.anthropic.com not in allowed_hosts");
    }
  }

  // ---- 12. Completeness ----
  if (proof.stop_reason || proof.error) {
    pass("completeness", `stop=${proof.stop_reason || "n/a"}, error=${proof.error || "none"}`);
  } else {
    fail("completeness", "neither stop_reason nor error");
  }

  if (proof.completed_at && proof.started_at) {
    pass("timing", `${proof.completed_at - proof.started_at}ms`);
  }

  // ---- 13. Capability manifest declares all used capabilities ----
  if (capabilities?.capabilities) {
    const declared = new Set(capabilities.capabilities.map((c) => c.kind));
    const used = new Set((proof.tool_calls || []).map((t) => t.capability));
    for (const cap of used) {
      if (declared.has(cap)) {
        pass("capability_declared", `${cap} declared in manifest`);
      } else {
        fail("capability_declared", `${cap} used but not declared in manifest`);
      }
    }
  }

  // ---- 14. Adapter identity declared in manifest ----
  if (capabilities?.adapters) {
    const declaredAdapters = new Set(capabilities.adapters.map((a) => a.id));
    const usedAdapters = new Set((proof.tool_calls || []).map((t) => t.adapter).filter((a) => a && a !== "policy-gate"));
    for (const adp of usedAdapters) {
      if (declaredAdapters.has(adp)) {
        pass("adapter_declared", `${adp} declared in manifest`);
      } else {
        fail("adapter_declared", `${adp} used but not declared in manifest`);
      }
    }
  }

  return { pass: violations.length === 0, violations, passes };
}

// CLI
const dir = process.argv[2];
if (!dir) { console.error("Usage: node verify-run.js <runtime-dir>"); process.exit(2); }

const result = verify(dir);
console.log("=== WasmMachine Agent Run Verification (v2.0) ===\n");
for (const p of result.passes) console.log(`  ✓ ${p.check}: ${p.detail}`);
if (result.violations.length > 0) {
  console.log("");
  for (const v of result.violations) console.log(`  ✗ ${v.check}: ${v.detail}`);
}
console.log(`\n${result.pass ? "PASS" : "FAIL"}: ${result.passes.length} passed, ${result.violations.length} violations`);
process.exit(result.pass ? 0 : 1);
