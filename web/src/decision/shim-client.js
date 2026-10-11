// Shim-backed DecisionClient — bypasses the wit-composed
// decision-guest-llama wasm and drives the ggml-webgpu shim's
// `run-candidate-logprob` verb directly.  Mirrors the semantic
// core's `CandidateLogitsStrategy` (§8) in JS: render the
// prompt, score each candidate, softmax to a distribution,
// project into the caller-facing shape.
//
// Same DecisionClient surface as `./index.js`'s composed-guest
// client — the DecisionRuntimePanel switches between the two
// based on the selected lane.

/**
 * @typedef {{
 *   candidateLogprob: (prompt: string, candidate: string) => Promise<number>,
 * }} ShimLlamaService
 */

/**
 * Default prompt renderer — mirrors
 * `cognition_decision::strategies::candidate_logits::render_prompt`
 * so browser scoring matches CLI scoring for identical inputs.
 *
 * @param {{tag: string, val: any}} state
 * @param {{instructions: string, candidates: Array<{id: string, description?: string}>}} question
 */
function renderPrompt(state, question) {
  let buf = '';
  if (state) {
    const tag = state.tag;
    const v = state.val;
    if (tag === 'text' && v) {
      buf += `Context:\n${v}\n\n`;
    } else if (tag === 'texts' && Array.isArray(v) && v.length > 0) {
      buf += 'Context:\n';
      for (const t of v) buf += `- ${t}\n`;
      buf += '\n';
    } else if (tag === 'json' && v) {
      buf += `Context (JSON):\n${v}\n\n`;
    } else if (tag === 'bytes') {
      buf += 'Context: <binary>\n\n';
    }
  }
  buf += `Question: ${question.instructions}\n`;
  buf += 'Options:\n';
  for (let i = 0; i < question.candidates.length; i += 1) {
    const c = question.candidates[i];
    const desc = (c.description && c.description.length > 0) ? c.description : c.id;
    buf += `  ${i + 1}. ${desc}\n`;
  }
  buf += 'Answer: ';
  return buf;
}

// Stable softmax over an array of logprobs (or logits — same
// algorithm).  Returns a probability vector summing to 1.
function softmax(logs) {
  let max = -Infinity;
  for (const lp of logs) if (lp > max) max = lp;
  if (!Number.isFinite(max)) {
    throw new Error('softmax: all inputs are non-finite');
  }
  const exps = logs.map((lp) => Math.exp(lp - max));
  const sum = exps.reduce((a, b) => a + b, 0);
  if (!Number.isFinite(sum) || sum <= 0) {
    throw new Error(`softmax: sum non-finite/zero (${sum})`);
  }
  return exps.map((e) => e / sum);
}

// Confidence scalar — 1 - normalized-entropy.  Yields 1 for
// delta distributions, 0 for uniform. Matches
// `open_jev::top_margin_confidence` shape.
function entropyConfidence(probs) {
  if (probs.length < 2) return 1;
  const n = probs.length;
  const maxEntropy = Math.log(n);
  let h = 0;
  for (const p of probs) {
    if (p > 0) h -= p * Math.log(p);
  }
  return 1 - h / maxEntropy;
}

async function scoreCandidatesToDistribution(service, prompt, candidates) {
  const logprobs = [];
  for (const c of candidates) {
    const lp = await service.candidateLogprob(prompt, c.id);
    if (!Number.isFinite(lp)) {
      throw new Error(`candidate '${c.id}' logprob non-finite (${lp})`);
    }
    logprobs.push(lp);
  }
  const probs = softmax(logprobs);
  const distribution = candidates.map((c, i) => ({ id: c.id, probability: probs[i] }));
  return { distribution, probs };
}

/**
 * Build a DecisionClient-shaped object backed by a shim
 * `candidateLogprob` primitive.  Compatible with the
 * DecisionRuntimePanel's `runScenario` helper.
 *
 * @param {ShimLlamaService} service
 * @param {{modelLabel?: string}} [meta]
 */
export function createShimDecisionClient(service, meta = {}) {
  const modelLabel = meta.modelLabel ?? 'llama.cpp (ggml-webgpu)';

  return {
    describe() {
      return {
        id: 'cognition:real/ggml-webgpu',
        name: `Real (${modelLabel})`,
        version: '0.1.0',
        calibration: 'none',
        confidence: 'entropy',
        maxCandidates: 32,
        supportsJudgeNative: false,
      };
    },

    async evaluate(state, question) {
      const prompt = renderPrompt(state, question);
      const { distribution } = await scoreCandidatesToDistribution(
        service, prompt, question.candidates,
      );
      return distribution;
    },

    async choose(state, question) {
      const prompt = renderPrompt(state, question);
      const { distribution, probs } = await scoreCandidatesToDistribution(
        service, prompt, question.candidates,
      );
      let winnerIdx = 0;
      for (let i = 1; i < probs.length; i += 1) {
        if (probs[i] > probs[winnerIdx]) winnerIdx = i;
      }
      return {
        winner: question.candidates[winnerIdx].id,
        distribution,
        confidence: entropyConfidence(probs),
      };
    },

    async score(state, instructions, rungs) {
      // Project score → choose over rungs-as-candidates, then
      // compute expected value = Σ i * p_i (rung index is the
      // scale value).  Mirrors CandidateLogitsStrategy's score
      // path in the Rust core.
      const candidates = rungs.map((r) => ({
        id: r.id,
        description: r.description,
      }));
      const prompt = renderPrompt(state, { instructions, candidates });
      const { distribution, probs } = await scoreCandidatesToDistribution(
        service, prompt, candidates,
      );
      let expectedValue = 0;
      for (let i = 0; i < probs.length; i += 1) expectedValue += i * probs[i];
      return {
        expectedValue,
        distribution,
        confidence: entropyConfidence(probs),
      };
    },

    async judge(state, proposition) {
      // Project judge → choose over {false, true}, then read
      // p_true from the distribution.
      const candidates = [
        { id: 'false', description: 'The proposition is false.' },
        { id: 'true', description: 'The proposition is true.' },
      ];
      const prompt = renderPrompt(state, { instructions: proposition, candidates });
      const { distribution, probs } = await scoreCandidatesToDistribution(
        service, prompt, candidates,
      );
      return {
        pTrue: probs[1],
        distribution,
        confidence: entropyConfidence(probs),
      };
    },
  };
}
