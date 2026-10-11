// DecisionRuntimePanel — user picks one of three canned
// decision scenarios (choose / score / judge), hits Run,
// and gets a probability distribution back from the
// composed decision-guest component.
//
// Semantics:
//
//   state × question × candidate-space → distribution
//
// Backed by `openDecision()` from `./decision/index.js`,
// which wraps the wit-js-bindgen output for
// `tegmentum:cognition-decision@0.1.0#decision`.  This
// panel is the browser-side exercise of the Phase 5+6 JS
// bindings that shipped in commit be4dcb71.
//
// Default backend: the in-guest MockDecisionModel::uniform
// baked into `crates/cognition-decision-guest` compiled
// against the `default` (mock) feature.  A build that
// composes with `--features real-backend` and a running
// llama-runtime host would produce different numbers; the
// UI surface stays the same because the WIT surface stays
// the same.  See `docs/spec/cognition-decision.md` §32.
//
// # Loading the wasm
//
// The composed decision-guest is a Component-Model wasm and
// can't be `WebAssembly.compileStreaming`'d directly (that
// only accepts core modules).  The build script pairs every
// `.wasm` with a `.mjs` sibling — a `wit-js-bindgen` `role:
// transpile` output that bundles the component's 3 core
// modules + 17 core instances behind a single JS
// `instantiate(imports)` entry.  The panel imports the
// `.mjs` sibling and hands its `instantiate` to
// `openDecision`, bypassing the compile-a-core-module path.

import React, { useEffect, useMemo, useState } from 'react';
import { DecisionError, openDecision } from './decision/index.js';
import { createShimDecisionClient } from './decision/shim-client.js';
import { getLlamaWebgpuService } from './adopt/llama-webgpu.js';
import { fetchModelViaXet } from './runtime/xet-model-fetch.js';

// Known lanes the build script emits at `/decision/decision-
// guest-<lane>.{wasm,mjs}` — panel loads the `.mjs` sibling
// only (see the "Loading the wasm" note above).  The panel
// probes each `.mjs` at load time and shows a picker when
// more than one is present.
//
// Lanes:
//   mock         — MockDecisionModel::uniform (default lane).
//   native-head  — Phase-3 reference NativeHeadStrategy wrapping
//                  open_jev::MockNativeHead::uniform.  Same WIT
//                  world; different capabilities.calibration
//                  (ModelNative vs None).
//
// The legacy `/decision/decision-guest.mjs` alias is a
// last-resort fallback used when no per-lane artifact was
// staged.
const LANES = [
  { id: 'mock', label: 'Mock (uniform)', url: '/decision/decision-guest-mock.mjs' },
  { id: 'native-head', label: 'Native-head (Phase 3)', url: '/decision/decision-guest-native-head.mjs' },
  // Real-backend lane — uses the ggml-webgpu shim's
  // `run-candidate-logprob` verb + a JS-side softmax to
  // produce a real, non-uniform distribution.  Bypasses the
  // decision-guest .mjs entirely; the composed shim wasm and
  // the model bytes are both fetched at boot time.
  {
    id: 'ggml-webgpu-real',
    label: 'Real (llama.cpp WebGPU, Qwen2.5-0.5B)',
    kind: 'shim',
    // Probe target — presence gates the lane from appearing.
    url: '/runtime/ggml-webgpu.runtime.wasm',
    model: {
      id: 'qwen2.5-0.5b-q8_0',
      label: 'Qwen2.5-0.5B Instruct Q8_0',
      hfRepo: 'Qwen/Qwen2.5-0.5B-Instruct-GGUF',
      hfFile: 'qwen2.5-0.5b-instruct-q8_0.gguf',
    },
  },
];
const LEGACY_URL = '/decision/decision-guest.mjs';

// wasi:cli/* stub imports the transpiled `.mjs` needs at boot.
// The decision guest never actually calls any of these under
// the mock or native-head lanes — the wit-js-bindgen transpile
// wires them because the underlying component declares the
// wasi:cli world, but the code path from `evaluate` /
// `choose` / `score` / `judge` / `describe` never reaches
// stdout / exit / terminal-* at runtime.  Provide the shape
// the transpile expects (functions that don't trap on call)
// so instantiate succeeds; if a future backend actually
// invokes one of these we'd hear about it in the trap.
function buildDecisionImports() {
  const nullStream = { checkWrite: () => 0n, write: () => {}, blockingFlush: () => {}, subscribe: () => ({ block: () => {} }) };
  return {
    'wasi:cli/environment@0.2.6': { 'get-environment': () => [] },
    'wasi:cli/exit@0.2.6':        { exit: () => {} },
    'wasi:cli/stdin@0.2.6':       { 'get-stdin':  () => nullStream },
    'wasi:cli/stdout@0.2.6':      { 'get-stdout': () => nullStream },
    'wasi:cli/stderr@0.2.6':      { 'get-stderr': () => nullStream },
    'wasi:cli/terminal-stdin@0.2.6':  { 'get-terminal-stdin':  () => null },
    'wasi:cli/terminal-stdout@0.2.6': { 'get-terminal-stdout': () => null },
    'wasi:cli/terminal-stderr@0.2.6': { 'get-terminal-stderr': () => null },
  };
}

// Three canned demo scenarios that exercise the three
// projection operations without needing the user to hand-
// author a question.  Each is a self-contained example so
// the whole surface can be walked in three clicks.
const SCENARIOS = [
  {
    key: 'choose:ticket',
    label: 'Route a support ticket',
    op: 'choose',
    state: {
      tag: 'text',
      val:
        'Customer wants to change the credit card on their subscription ' +
        'but the update form on the billing page keeps failing with a ' +
        'generic "please try later" message.',
    },
    question: {
      instructions: 'Which department should handle this ticket?',
      candidates: [
        { id: 'billing', description: 'Refunds, invoices, subscription changes.' },
        { id: 'technical', description: 'Bugs, broken features, integration help.' },
        { id: 'sales', description: 'New purchases, upgrades, product questions.' },
      ],
    },
  },
  {
    key: 'score:urgency',
    label: 'Score urgency 0..4',
    op: 'score',
    state: {
      tag: 'text',
      val:
        'The production API has been returning 500s for the last ' +
        '15 minutes and every customer request is failing.',
    },
    instructions: 'How urgent is this incident?',
    rungs: [
      { id: 'r0', description: 'Not urgent — can wait a day' },
      { id: 'r1', description: 'Low — this week' },
      { id: 'r2', description: 'Medium — today' },
      { id: 'r3', description: 'High — within the hour' },
      { id: 'r4', description: 'Critical — page oncall now' },
    ],
  },
  {
    key: 'judge:refund',
    label: 'Judge: is this refund-eligible?',
    op: 'judge',
    state: {
      tag: 'text',
      val:
        'Customer purchased 3 months ago, has used the product ' +
        'once, and asks for a full refund citing "changed my mind".',
    },
    proposition: 'This request qualifies for a full refund under our 30-day return policy.',
  },
];

function fmtProb(p) {
  return `${(p * 100).toFixed(1)}%`;
}

function DistributionTable({ dist }) {
  if (!dist || dist.length === 0) return null;
  const total = dist.reduce((s, e) => s + e.probability, 0);
  return (
    <table style={{ borderCollapse: 'collapse', marginTop: 8, fontSize: 13 }}>
      <thead>
        <tr>
          <th style={{ textAlign: 'left', padding: '4px 12px 4px 0' }}>id</th>
          <th style={{ textAlign: 'right', padding: '4px 12px 4px 0' }}>P</th>
          <th style={{ textAlign: 'left', padding: '4px 0' }}>bar</th>
        </tr>
      </thead>
      <tbody>
        {dist.map((e) => (
          <tr key={e.id}>
            <td style={{ fontFamily: 'monospace', padding: '2px 12px 2px 0' }}>{e.id}</td>
            <td style={{ textAlign: 'right', padding: '2px 12px 2px 0' }}>{fmtProb(e.probability)}</td>
            <td>
              <span
                style={{
                  display: 'inline-block',
                  background: '#4a90e2',
                  height: 10,
                  width: Math.max(2, Math.round((e.probability / total) * 200)),
                }}
              />
            </td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

async function runScenario(client, scenario) {
  switch (scenario.op) {
    case 'choose': {
      const out = await client.choose(scenario.state, scenario.question);
      return {
        summary: `winner = "${out.winner}"`,
        distribution: out.distribution,
        confidence: out.confidence,
      };
    }
    case 'score': {
      const out = await client.score(scenario.state, scenario.instructions, scenario.rungs);
      return {
        summary: `expected value = ${out.expectedValue.toFixed(3)}`,
        distribution: out.distribution,
        confidence: out.confidence,
      };
    }
    case 'judge': {
      const out = await client.judge(scenario.state, scenario.proposition);
      return {
        summary: `P(true) = ${fmtProb(out.pTrue)}`,
        distribution: out.distribution,
        confidence: out.confidence,
      };
    }
    default:
      throw new Error(`unknown op ${scenario.op}`);
  }
}

export default function DecisionRuntimePanel() {
  const [status, setStatus] = useState({ phase: 'idle', message: 'ready to load' });
  const [client, setClient] = useState(null);
  const [capabilities, setCapabilities] = useState(null);
  const [scenarioKey, setScenarioKey] = useState(SCENARIOS[0].key);
  const [result, setResult] = useState(null);
  const [error, setError] = useState(null);
  const [availableLanes, setAvailableLanes] = useState([]);
  const [laneId, setLaneId] = useState(null);

  const scenario = useMemo(
    () => SCENARIOS.find((s) => s.key === scenarioKey) ?? SCENARIOS[0],
    [scenarioKey],
  );

  // Probe every known lane at mount so the picker only shows
  // lanes that have actually been built + staged.  A HEAD
  // request would be lighter but avoids caching cross-origin;
  // GET with ok-check is the same pattern the rest of the
  // panel uses.
  useEffect(() => {
    let cancelled = false;
    (async () => {
      const probed = [];
      for (const lane of LANES) {
        try {
          const res = await fetch(lane.url, { method: 'HEAD' });
          if (res.ok) probed.push(lane);
        } catch {
          // Network error → treat as absent.
        }
      }
      if (cancelled) return;
      if (probed.length === 0) {
        // Fall back to the legacy path (whichever lane the
        // build script last staged).
        try {
          const res = await fetch(LEGACY_URL, { method: 'HEAD' });
          if (res.ok) {
            probed.push({ id: 'legacy', label: 'Latest build', url: LEGACY_URL });
          }
        } catch {
          // Nothing available — the ready-state check below
          // surfaces the missing-artifact message.
        }
      }
      if (cancelled) return;
      setAvailableLanes(probed);
      // Prefer mock as the browser default — native-head's Phase
      // 3 implementation reaches for a native llama-runtime for
      // its real signal and returns empty capabilities under a
      // pure-browser boot.  Mock gives a stable uniform
      // distribution the demo can actually show off.
      const preferred = probed.find((l) => l.id === 'mock') ?? probed[0];
      setLaneId(preferred ? preferred.id : null);
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  // Load the transpiled `.mjs` once we know which lane to open.
  // Re-runs when `laneId` changes (user swapped the picker).
  useEffect(() => {
    if (!laneId) return undefined;
    const lane = availableLanes.find((l) => l.id === laneId);
    if (!lane) return undefined;
    let cancelled = false;
    (async () => {
      try {
        // Reset per-lane derived state on re-open.
        setClient(null);
        setCapabilities(null);
        setResult(null);
        setError(null);

        // Real-backend lane — boot the ggml-webgpu shim + xet-fetched
        // model, wrap in the shim-backed DecisionClient.  No .mjs
        // fetch/blob-URL dance; the composed shim wasm is served at
        // `/runtime/ggml-webgpu.runtime.wasm` and gets loaded inside
        // getLlamaWebgpuService.
        if (lane.kind === 'shim') {
          setStatus({ phase: 'fetching-model', message: `xet: ${lane.model.hfRepo}` });
          const namespace = `cognition-${lane.model.id}`;
          const modelRef = {
            namespace: lane.model.hfRepo.split('/')[0],
            name: lane.model.hfRepo.split('/')[1],
            revision: 'main',
          };
          const artifacts = [{ runtime: 'gguf', path: lane.model.hfFile }];

          // fetchModelViaXet short-circuits to OPFS cache when the
          // model was previously loaded; a fresh session with the
          // same namespace hits the same cache the Llama panel
          // populated.  Return shape: `{ bytesByRuntime, ... }`
          // keyed by artifact.runtime — we asked for 'gguf'.
          const fetched = await fetchModelViaXet({
            namespace,
            modelRef,
            repo: lane.model.hfRepo,
            artifacts,
            onProgress: (evt) => setStatus({
              phase: 'fetching-model',
              message: `${evt.phase} ${evt.path ?? ''}`.trim(),
            }),
          });
          const ggufBytes = fetched.bytesByRuntime?.gguf;
          if (!ggufBytes) {
            throw new Error(
              `xet fetch returned no bytes for runtime='gguf' (got keys: ${Object.keys(fetched.bytesByRuntime || {}).join(', ')})`,
            );
          }
          if (cancelled) return;

          setStatus({ phase: 'booting-shim', message: 'boot ggml-webgpu shim' });
          const service = await getLlamaWebgpuService({
            modelId: lane.model.id,
            ggufBytes,
            onProgress: (evt) => setStatus({ phase: 'booting-shim', message: evt.stage ?? '...' }),
          });
          if (cancelled) return;

          const c = createShimDecisionClient(service, { modelLabel: lane.model.label });
          setClient(c);
          const caps = c.describe();
          // eslint-disable-next-line no-console
          console.info(`[decision:${lane.id}] describe() →`, caps);
          setCapabilities(caps);
          setStatus({ phase: 'ready', message: `ready (${lane.label})` });
          return;
        }

        setStatus({ phase: 'fetching', message: `import ${lane.url}` });
        // Vite intercepts `import(<absolute path>)` at runtime and
        // adds a `?import` query so it can transform the module —
        // for our large generated wit-js-bindgen output that
        // transform 500s (`GET .../<lane>.mjs?import → 500`).
        // Bypass Vite entirely by fetching the raw source and
        // importing from a same-origin blob URL — no query string,
        // no Vite plugin pipeline.
        const rawRes = await fetch(lane.url);
        if (!rawRes.ok) {
          throw new Error(
            `GET ${lane.url} returned ${rawRes.status} — regenerate with `
            + `scripts/build-decision-guest-for-web.sh --lane ${lane.id}`,
          );
        }
        const src = await rawRes.text();
        const blobUrl = URL.createObjectURL(
          new Blob([src], { type: 'text/javascript' }),
        );
        let mod;
        try {
          mod = await import(/* @vite-ignore */ blobUrl);
        } finally {
          URL.revokeObjectURL(blobUrl);
        }
        if (typeof mod.instantiate !== 'function') {
          throw new Error(
            `${lane.url} does not export instantiate() — regenerate with `
            + `scripts/build-decision-guest-for-web.sh --lane ${lane.id}`,
          );
        }
        setStatus({ phase: 'instantiating', message: 'openDecision(transpiled)' });
        // Transpiled `.mjs`'s instantiate signature is (imports)
        // — no module arg — so wrap it to match openDecision's
        // expected `(module, imports)` shape by ignoring module.
        const c = await openDecision(null, {
          instantiate: (_module, imports) => mod.instantiate(imports),
          imports: buildDecisionImports(),
        });
        if (cancelled) return;
        setClient(c);
        const caps = c.describe();
        // eslint-disable-next-line no-console
        console.info(`[decision:${lane.id}] describe() →`, caps);
        setCapabilities(caps);
        setStatus({ phase: 'ready', message: `ready (${lane.label})` });
      } catch (e) {
        if (cancelled) return;
        setStatus({ phase: 'error', message: String(e.message || e) });
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [laneId, availableLanes]);

  async function onRun() {
    if (!client) return;
    setError(null);
    setResult(null);
    try {
      const t0 = performance.now();
      const out = await runScenario(client, scenario);
      const ms = performance.now() - t0;
      setResult({ ...out, ms });
    } catch (e) {
      // DecisionError comes through with a `kind` field; a
      // generic Error just has message.  Both render cleanly.
      const detail =
        e instanceof DecisionError ? `${e.kind}: ${e.message}` : String(e.message || e);
      setError(detail);
    }
  }

  return (
    <section style={{ padding: 16, maxWidth: 640, fontFamily: 'system-ui, sans-serif' }}>
      <h2 style={{ margin: '0 0 4px 0' }}>Cognition Decision</h2>
      <p style={{ margin: '0 0 12px 0', color: '#555', fontSize: 13 }}>
        <code>state × question × candidate-space → distribution</code>.
        The composed <code>tegmentum:cognition-decision/decision@0.1.0</code>{' '}
        component behind this panel comes in feature-flagged lanes:
        the default <em>mock</em> lane (uniform distribution) and a Phase-3
        <em> native-head</em> lane wrapping <code>open_jev::MockNativeHead</code>.
        A build with <code>--features real-backend</code> swaps in
        candidate-logits over the host llama runtime — same WIT surface, needs
        the native <code>decision-composed-host</code> runner instead of the
        browser.
      </p>

      {availableLanes.length > 1 && (
        <div style={{ marginBottom: 12 }}>
          <label style={{ fontSize: 13, marginRight: 8 }}>Lane:</label>
          <select
            value={laneId ?? ''}
            onChange={(e) => setLaneId(e.target.value)}
            style={{ padding: '2px 4px', fontSize: 13 }}
          >
            {availableLanes.map((l) => (
              <option key={l.id} value={l.id}>
                {l.label}
              </option>
            ))}
          </select>
        </div>
      )}

      <div style={{ marginBottom: 12 }}>
        <label style={{ fontSize: 13, marginRight: 8 }}>Scenario:</label>
        <select
          value={scenarioKey}
          onChange={(e) => setScenarioKey(e.target.value)}
          disabled={status.phase !== 'ready'}
          style={{ padding: '2px 4px', fontSize: 13 }}
        >
          {SCENARIOS.map((s) => (
            <option key={s.key} value={s.key}>
              {s.label}
            </option>
          ))}
        </select>
        <button
          onClick={onRun}
          disabled={status.phase !== 'ready'}
          style={{ marginLeft: 12, padding: '2px 12px', fontSize: 13 }}
        >
          Run
        </button>
      </div>

      <details style={{ marginBottom: 12, fontSize: 12, color: '#666' }}>
        <summary>Input snapshot</summary>
        <pre style={{ background: '#f6f6f6', color: '#222', padding: 8, overflow: 'auto' }}>
          {JSON.stringify(scenario, null, 2)}
        </pre>
      </details>

      <div style={{ fontSize: 12, color: '#555', marginBottom: 4 }}>
        <strong>Status:</strong> {status.phase} — {status.message}
      </div>

      {capabilities && (
        <div style={{ fontSize: 12, color: '#555', marginBottom: 12 }}>
          <strong>Backend:</strong> <code>{capabilities.name}</code>{' '}
          (calibration={capabilities.calibration.tag},
          confidence={String(capabilities.confidenceMethod ?? 'none')},
          max_candidates={capabilities.maxCandidates})
        </div>
      )}

      {result && (
        <div style={{ marginTop: 12 }}>
          <div style={{ fontSize: 14, fontWeight: 500 }}>{result.summary}</div>
          <div style={{ fontSize: 12, color: '#666' }}>
            confidence={result.confidence != null ? result.confidence.toFixed(4) : 'none'} —
            {' '}{result.ms.toFixed(1)} ms
          </div>
          <DistributionTable dist={result.distribution} />
        </div>
      )}

      {error && (
        <div style={{ marginTop: 12, color: '#b00020', fontSize: 13 }}>
          <strong>Error:</strong> {error}
        </div>
      )}
    </section>
  );
}
