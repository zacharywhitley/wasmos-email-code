/**
 * Build the agent as a wasip2 component using ComponentizeJS.
 *
 * Takes agent.js → embeds in SpiderMonkey → outputs agent.component.wasm
 */
import { componentize } from "@bytecodealliance/componentize-js";
import { writeFileSync } from "node:fs";
import { resolve } from "node:path";

const outPath = resolve("agent.component.wasm");

console.log("=== ComponentizeJS: Building agent component ===");
console.log("  source: agent.js");
console.log("  output:", outPath);

try {
  const result = await componentize({
    sourcePath: resolve("agent.js"),
    witPath: resolve("wit"),
    worldName: "agent",
    enableAot: false,
  });

  writeFileSync(outPath, result.component);
  const sizeMB = (result.component.byteLength / 1048576).toFixed(1);
  console.log(`  size:   ${sizeMB} MB`);
  console.log(`  imports: ${JSON.stringify(result.imports)}`);
  console.log("=== SUCCESS ===");
} catch (e) {
  console.error("Componentization failed:", e.message || e);
  if (e.stack) console.error(e.stack);
  process.exit(1);
}
