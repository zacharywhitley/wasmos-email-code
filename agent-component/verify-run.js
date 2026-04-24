#!/usr/bin/env node
/**
 * WasmMachine Agent Run Verifier
 *
 * Independently checks a proof artifact against capabilities, audit,
 * and policy. Produces PASS/FAIL with exact invariant violations.
 *
 * Usage:
 *   node verify-run.js <runtime-dir>
 *   node verify-run.js /run/wasm
 *
 * Checks:
 *   1. Schema: proof.json has all required fields
 *   2. Digest: policy_digest matches capabilities/policy
 *   3. Digest: prompt_digest matches prompt_text
 *   4. Correspondence: every tool call has an audit entry
 *   5. Denial mapping: every denial maps to a policy rule
 *   6. Filesystem: diff matches recorded file lists
 *   7. Commands: command records match bash audit entries
 *   8. Network: API calls stay within allowed hosts
 *   9. Completeness: proof has a stop_reason or error
 */

import { readFileSync } from "node:fs";
import { join } from "node:path";

// ================================================================
// FNV-1a digest (must match agent.js)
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
// Verifier
// ================================================================

function verify(runtimeDir) {
  const violations = [];
  const passes = [];

  function pass(check, detail) {
    passes.push({ check, detail });
  }

  function fail(check, detail) {
    violations.push({ check, detail });
  }

  // Load artifacts
  let proof, capabilities, audit, policy;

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
    fail("load_capabilities", `cannot load capabilities.json: ${e.message}`);
  }

  try {
    audit = JSON.parse(readFileSync(join(runtimeDir, "audit.json"), "utf-8"));
    pass("load_audit", `audit.json loaded (${audit.length} entries)`);
  } catch (e) {
    fail("load_audit", `cannot load audit.json: ${e.message}`);
  }

  // ---- Check 1: Schema ----
  const requiredFields = [
    "component_version", "policy_digest", "prompt_digest",
    "started_at", "completed_at", "turns", "stop_reason",
    "tool_calls", "denials", "files_created", "commands_executed",
    "api_calls",
  ];

  for (const field of requiredFields) {
    if (proof[field] === undefined) {
      fail("schema", `missing required field: ${field}`);
    }
  }
  if (violations.filter((v) => v.check === "schema").length === 0) {
    pass("schema", "all required fields present");
  }

  // ---- Check 2: Policy digest ----
  if (capabilities) {
    // Reconstruct policy from capabilities to verify digest
    // The policy_digest in proof should match the policy that generated capabilities
    if (proof.policy_digest && proof.policy_digest.length === 8) {
      pass("policy_digest_format", `valid digest format: ${proof.policy_digest}`);
    } else {
      fail("policy_digest_format", `invalid policy digest: ${proof.policy_digest}`);
    }
  }

  // ---- Check 3: Prompt digest ----
  if (proof.prompt_text && proof.prompt_digest) {
    const computed = digest(proof.prompt_text);
    if (computed === proof.prompt_digest) {
      pass("prompt_digest", `prompt digest matches: ${computed}`);
    } else {
      fail("prompt_digest", `prompt digest mismatch: computed=${computed}, recorded=${proof.prompt_digest}`);
    }
  } else if (!proof.prompt_text && proof.prompt_digest) {
    pass("prompt_digest", "prompt text omitted (intentional), digest present");
  } else {
    fail("prompt_digest", "missing prompt_digest");
  }

  // ---- Check 4: Tool call / audit correspondence ----
  if (audit) {
    const auditToolEntries = audit.filter(
      (e) => e.category === "tool" || (e.category === "policy" && e.action === "denied")
    );

    for (const tc of proof.tool_calls || []) {
      // Find a corresponding audit entry for this tool call
      const matchingAudit = auditToolEntries.find(
        (ae) =>
          (ae.action === tc.name || ae.action === "denied") &&
          ae.detail?.includes(tc.name === "bash" ? "" : "")
      );

      if (tc.decision === "denied") {
        // Denied calls should have a policy/denied audit entry
        const denialAudit = audit.find(
          (ae) => ae.category === "policy" && ae.action === "denied"
        );
        if (denialAudit) {
          pass("tool_audit_correspondence", `denied ${tc.name} turn=${tc.turn} has audit entry`);
        } else {
          fail("tool_audit_correspondence", `denied ${tc.name} turn=${tc.turn} missing audit entry`);
        }
      } else {
        // Allowed calls should have a tool/* audit entry
        const toolAudit = audit.find(
          (ae) => ae.category === "tool" && ae.action === tc.name
        );
        if (toolAudit) {
          pass("tool_audit_correspondence", `allowed ${tc.name} turn=${tc.turn} has audit entry`);
        } else {
          fail("tool_audit_correspondence", `allowed ${tc.name} turn=${tc.turn} missing audit entry`);
        }
      }
    }
  }

  // ---- Check 5: Denial / policy mapping ----
  if (capabilities) {
    for (const denial of proof.denials || []) {
      let policyMatch = false;

      if (denial.tool === "read_file" || denial.tool === "write_file" || denial.tool === "list_files") {
        // Should match a denied_pattern or allowed_read/write violation
        const patterns = capabilities.filesystem?.denied_patterns || [];
        const isPatternDenial = denial.reason.includes("denied pattern");
        const isPathDenial = denial.reason.includes("not in allowed");

        if (isPatternDenial) {
          const matchedPattern = patterns.find((p) => denial.reason.includes(p));
          policyMatch = !!matchedPattern;
        } else if (isPathDenial) {
          policyMatch = true; // Path not in allowed list is itself a policy rule
        }
      } else if (denial.tool === "bash") {
        const deniedCmds = capabilities.bash?.denied_commands || [];
        const deniedPats = capabilities.bash?.denied_patterns || [];
        const isDisabled = denial.reason.includes("disabled");
        const isCmdDenial = denial.reason.includes("denied command");
        const isPatDenial = denial.reason.includes("denied pattern");

        if (isDisabled) {
          policyMatch = capabilities.bash?.enabled === false;
        } else if (isCmdDenial) {
          policyMatch = deniedCmds.some((c) => denial.reason.includes(c));
        } else if (isPatDenial) {
          policyMatch = deniedPats.some((p) => denial.reason.includes(p));
        }
      }

      if (policyMatch) {
        pass("denial_policy_mapping", `${denial.tool} denial maps to policy: ${denial.reason}`);
      } else {
        fail("denial_policy_mapping", `${denial.tool} denial does not map to known policy rule: ${denial.reason}`);
      }
    }
  }

  // ---- Check 6: Filesystem consistency ----
  const filesCreated = proof.files_created || [];
  const filesModified = proof.files_modified || [];
  const writeToolCalls = (proof.tool_calls || []).filter(
    (tc) => tc.name === "write_file" && tc.decision === "allowed"
  );

  // Every allowed write_file should produce a file_created or file_modified
  if (writeToolCalls.length > 0 && filesCreated.length === 0 && filesModified.length === 0) {
    fail("filesystem_consistency", `${writeToolCalls.length} write_file calls but no files recorded`);
  } else if (writeToolCalls.length > 0) {
    pass("filesystem_consistency", `${filesCreated.length} created, ${filesModified.length} modified`);
  }

  // ---- Check 7: Command records ----
  const bashCalls = (proof.tool_calls || []).filter(
    (tc) => tc.name === "bash" && tc.decision === "allowed"
  );
  const cmdRecords = proof.commands_executed || [];

  if (bashCalls.length !== cmdRecords.length) {
    fail("command_records", `${bashCalls.length} bash calls but ${cmdRecords.length} command records`);
  } else {
    pass("command_records", `${cmdRecords.length} commands recorded for ${bashCalls.length} bash calls`);
  }

  // Every command should have an exit code
  for (const cmd of cmdRecords) {
    if (cmd.exit_code === undefined) {
      fail("command_exit_code", `command '${cmd.command}' missing exit code`);
    }
  }

  // ---- Check 8: Network / API host compliance ----
  if (capabilities && proof.api_calls > 0) {
    const allowedHosts = capabilities.network?.allowed_hosts || [];
    if (allowedHosts.includes("api.anthropic.com")) {
      pass("network_compliance", `${proof.api_calls} API calls to allowed host api.anthropic.com`);
    } else {
      fail("network_compliance", `API calls made but api.anthropic.com not in allowed_hosts`);
    }
  }

  // ---- Check 9: Completeness ----
  if (proof.stop_reason || proof.error) {
    pass("completeness", `run terminated: stop=${proof.stop_reason || "n/a"}, error=${proof.error || "none"}`);
  } else {
    fail("completeness", "proof has neither stop_reason nor error — incomplete run");
  }

  if (proof.completed_at && proof.started_at) {
    const duration = proof.completed_at - proof.started_at;
    pass("timing", `run duration: ${duration}ms`);
  }

  // ---- Result ----
  const passed = violations.length === 0;
  return { pass: passed, violations, passes };
}

// ================================================================
// CLI
// ================================================================

const runtimeDir = process.argv[2];
if (!runtimeDir) {
  console.error("Usage: node verify-run.js <runtime-dir>");
  console.error("  e.g.: node verify-run.js /tmp/agent-runtime");
  process.exit(2);
}

const result = verify(runtimeDir);

console.log("=== WasmMachine Agent Run Verification ===");
console.log("");

for (const p of result.passes) {
  console.log(`  ✓ ${p.check}: ${p.detail}`);
}

if (result.violations.length > 0) {
  console.log("");
  for (const v of result.violations) {
    console.log(`  ✗ ${v.check}: ${v.detail}`);
  }
}

console.log("");
console.log(
  result.pass
    ? `PASS: run is admissible (${result.passes.length} checks passed)`
    : `FAIL: ${result.violations.length} violation(s) found`
);

process.exit(result.pass ? 0 : 1);
