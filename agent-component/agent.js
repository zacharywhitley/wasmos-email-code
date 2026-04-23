/**
 * WasmMachine Agent Component
 *
 * A wasip2 component that runs an agentic loop:
 *   1. Calls the Anthropic API (via WASI HTTP / fetch)
 *   2. Processes tool-use responses
 *   3. Executes tools through projected capabilities
 *   4. Returns results to the API
 *
 * This is the agent runtime that runs INSIDE the WasmMachine sandbox.
 * All external effects are mediated through WASI capabilities.
 */

// The agent's tool definitions — what it can do inside the sandbox
const TOOLS = [
  {
    name: "bash",
    description: "Execute a bash command in the sandbox",
    input_schema: {
      type: "object",
      properties: {
        command: { type: "string", description: "The command to execute" }
      },
      required: ["command"]
    }
  },
  {
    name: "read_file",
    description: "Read a file from the workspace",
    input_schema: {
      type: "object",
      properties: {
        path: { type: "string", description: "Path to the file" }
      },
      required: ["path"]
    }
  },
  {
    name: "write_file",
    description: "Write content to a file in the workspace",
    input_schema: {
      type: "object",
      properties: {
        path: { type: "string", description: "Path to the file" },
        content: { type: "string", description: "Content to write" }
      },
      required: ["path", "content"]
    }
  },
  {
    name: "list_files",
    description: "List files in a directory",
    input_schema: {
      type: "object",
      properties: {
        path: { type: "string", description: "Directory path" }
      },
      required: ["path"]
    }
  }
];

/**
 * Execute a tool call. In the full WasmMachine model, bash execution
 * would go through an IPC projection. For the initial prototype,
 * file operations use WASI filesystem directly.
 */
function executeTool(name, input) {
  try {
    switch (name) {
      case "read_file": {
        // WASI filesystem — reads from the projected workspace
        const content = readFileSync(input.path);
        return { success: true, output: content };
      }
      case "write_file": {
        writeFileSync(input.path, input.content);
        return { success: true, output: `Wrote ${input.content.length} bytes to ${input.path}` };
      }
      case "list_files": {
        const entries = listDir(input.path);
        return { success: true, output: entries.join("\n") };
      }
      case "bash": {
        // In the full model, this goes through IPC projection
        // For now, return a placeholder
        return {
          success: false,
          output: "bash execution requires IPC projection (not yet wired)"
        };
      }
      default:
        return { success: false, output: `Unknown tool: ${name}` };
    }
  } catch (e) {
    return { success: false, output: `Error: ${e.message || e}` };
  }
}

/**
 * WASI filesystem helpers.
 * These work when running as a wasip2 component with filesystem access.
 * In the ComponentizeJS environment, we use the standard Web APIs
 * where available, falling back to WASI-specific APIs.
 */
function readFileSync(path) {
  // ComponentizeJS doesn't provide Node.js fs module
  // File I/O will be handled through the WIT interface
  throw new Error("File I/O requires WIT filesystem bindings");
}

function writeFileSync(path, content) {
  throw new Error("File I/O requires WIT filesystem bindings");
}

function listDir(path) {
  throw new Error("Directory listing requires WIT filesystem bindings");
}

/**
 * Call the Anthropic API.
 * Uses fetch() which ComponentizeJS provides via WASI HTTP.
 */
async function callAnthropic(messages, apiKey, model = "claude-sonnet-4-20250514") {
  const response = await fetch("https://api.anthropic.com/v1/messages", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "x-api-key": apiKey,
      "anthropic-version": "2023-06-01",
    },
    body: JSON.stringify({
      model,
      max_tokens: 8096,
      tools: TOOLS,
      messages,
    }),
  });

  if (!response.ok) {
    const text = await response.text();
    throw new Error(`Anthropic API error ${response.status}: ${text}`);
  }

  return await response.json();
}

/**
 * Run the agent loop.
 *
 * 1. Send prompt to Anthropic API
 * 2. If response contains tool_use, execute tools
 * 3. Send tool results back
 * 4. Repeat until no more tool_use
 * 5. Return final text response
 */
async function runAgent(prompt, apiKey, options = {}) {
  const model = options.model || "claude-sonnet-4-20250514";
  const maxTurns = options.maxTurns || 20;

  const messages = [{ role: "user", content: prompt }];
  let turn = 0;

  while (turn < maxTurns) {
    turn++;
    console.log(`[agent] turn ${turn}/${maxTurns}`);

    const response = await callAnthropic(messages, apiKey, model);

    // Check if response contains tool use
    const toolUseBlocks = (response.content || []).filter(
      (block) => block.type === "tool_use"
    );
    const textBlocks = (response.content || []).filter(
      (block) => block.type === "text"
    );

    // Print any text output
    for (const block of textBlocks) {
      console.log(`[agent] ${block.text}`);
    }

    if (toolUseBlocks.length === 0 || response.stop_reason === "end_turn") {
      // No more tool use — we're done
      const finalText = textBlocks.map((b) => b.text).join("\n");
      return {
        text: finalText,
        turns: turn,
        stop_reason: response.stop_reason,
      };
    }

    // Execute tools and collect results
    messages.push({ role: "assistant", content: response.content });

    const toolResults = [];
    for (const toolUse of toolUseBlocks) {
      console.log(`[agent] tool: ${toolUse.name}(${JSON.stringify(toolUse.input)})`);
      const result = executeTool(toolUse.name, toolUse.input);
      console.log(`[agent] result: ${result.success ? "ok" : "error"}`);
      toolResults.push({
        type: "tool_result",
        tool_use_id: toolUse.id,
        content: result.output,
        is_error: !result.success,
      });
    }

    messages.push({ role: "user", content: toolResults });
  }

  return {
    text: "[agent] max turns reached",
    turns: turn,
    stop_reason: "max_turns",
  };
}

// Export for ComponentizeJS / direct use
export { runAgent, executeTool, TOOLS, callAnthropic };

/**
 * WASI CLI command world requires a `run` export.
 * This is the entry point when running as a wasip2 component.
 */
export const run = {
  run() {
    // Get API key and prompt from environment
    // In WASI, environment variables are provided by the host
    const apiKey = typeof process !== "undefined"
      ? process.env?.ANTHROPIC_API_KEY
      : undefined;

    if (!apiKey) {
      console.error("[agent] ANTHROPIC_API_KEY not set");
      return;
    }

    const prompt = (typeof process !== "undefined" && process.argv?.length > 1)
      ? process.argv.slice(1).join(" ")
      : "What files are in the current directory?";

    console.log("[agent] starting with prompt:", prompt);

    runAgent(prompt, apiKey)
      .then((result) => {
        console.log("\n=== Agent Result ===");
        console.log(result.text);
        console.log(`(${result.turns} turns, stop: ${result.stop_reason})`);
      })
      .catch((e) => console.error("[agent] error:", e));
  },
};
