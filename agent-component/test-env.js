// ComponentizeJS async pattern: return a promise from run()
export const run = {
  async run() {
    console.log("=== WasmMachine Agent Test ===");
    
    // Test 1: HTTP fetch
    try {
      const resp = await fetch("https://api.anthropic.com/v1/messages", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "x-api-key": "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",
          "anthropic-version": "2023-06-01",
        },
        body: JSON.stringify({
          model: "claude-sonnet-4-20250514",
          max_tokens: 100,
          messages: [{ role: "user", content: "What is 2+2? Answer with just the number." }],
        }),
      });
      
      console.log("API status:", resp.status);
      const data = await resp.json();
      
      if (data.content) {
        for (const block of data.content) {
          if (block.type === "text") {
            console.log("Claude says:", block.text);
          }
        }
      } else if (data.error) {
        console.log("API error:", data.error.message);
      }
    } catch (e) {
      console.error("Fetch error:", e.message || e);
    }
  }
};
