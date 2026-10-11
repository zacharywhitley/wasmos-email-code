// Text-generation panel.  Now a backend picker: each option is a
// different `tegmentum:cognition-llm-engine/llm-engine` satisfier
// composed against the SAME `text-generation-llm-adapter` consumer —
// so the panel keeps one UI shape while swapping between:
//
//   * SmolLM (scripted/mock shell wrapping the SmolLM naming)
//   * via-mock (echo-tokenize-user-turn — proves the ABI shape)
//   * via-scripted (deterministic fixed response — proves slot
//                   substitutability)
//
// Real weight-driven backends (via-llama-cpp, via-ggml-webgpu,
// via-openai-remote) ship from the same adapter and compose into the
// same WIT shape; adding them is a REF_REGISTRY entry + a
// backend-compose step away.  See
// docs/model-lifecycle-plan-2026-10-03.md §Phase 3 for the LLM-engine
// SPI boundary.

import React, { useEffect, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { metrics, formatRun } from './runtime/metrics.js';

const BACKENDS = {
    'HuggingFaceTB/SmolLM2-135M-Instruct': {
        label: 'SmolLM2-135M (mock shell, WIT shape demo)',
        hint: 'Original scripted/mock LLM runtime bundled behind the SmolLM naming.  No real weights.',
    },
    'cognition://generate/via-mock': {
        label: 'via-mock (echo tokenize)',
        hint: 'Mock satisfier for the LLM-engine SPI.  Space-tokenizes the last user turn and emits it back as token events.  Proves the ABI without weights.',
    },
    'cognition://generate/via-scripted': {
        label: 'via-scripted (deterministic response)',
        hint: 'Scripted satisfier.  Emits a fixed response ("The answer is 42." by default, or SCRIPTED_LLM_RESPONSE env) tokenized word-by-word.  Proves slot substitutability.',
    },
    'Xenova/t5-small': {
        label: 'T5-small (real inference · ~114 MB quantized)',
        hint: 'Google T5-small through three ORT sessions (encoder + decoder-first + decoder-with-past KV cache).  Fetches 3 quantized ONNX files from Xenova/t5-small on first load; cached in OPFS by content hash via xet-model-fetch.',
    },
    'cognition://generate/via-openai-remote': {
        label: 'via-openai-remote (real OpenAI-compatible API)',
        hint: 'POSTs to an OpenAI-compatible /v1/chat/completions endpoint via wasi:http → wasmos:browser/fetch.  Reads OPENAI_API_BASE / OPENAI_API_KEY / OPENAI_MODEL via wasi:cli/environment.  Panel-set env vars flow through cognition.load({ref, env}).',
        needsEnv: true,
    },
    'TheBloke/TinyLlama-1.1B-Chat-v1.0-GGUF': {
        label: 'TinyLlama 1.1B (local WebGPU · ~637 MB GGUF)',
        hint: 'Real local LLM inference via ggml-webgpu-consumer (Phase C libllama) over the browser-side ggml-webgpu backend.  Fetches a Q4_K_M GGUF from TheBloke/TinyLlama-1.1B-Chat-v1.0-GGUF on first load; cached in OPFS by content hash.  First shader compile is slow (~15 s warm-up); steady decode ~2–8 tok/s on consumer GPUs.',
    },
};

const DEFAULT_PROMPT = 'Explain quantization to a curious teenager in three sentences.';

// Prompt presets.  'none' passes the user text verbatim.  Translation
// and summarization presets wrap the text in a T5-style instruction
// prefix (closes new-capabilities Items S5 + S6 — zero new infrastructure,
// the T5 lane already composes an encoder-decoder path).  Non-T5
// backends still honor the prefix (instruction-following LLMs read it
// as plain context).
const PRESETS = {
    'none':           { label: 'None (raw prompt)',       prefix: '' },
    'translate-fr':   { label: 'Translate · EN→FR',       prefix: 'translate English to French: ' },
    'translate-de':   { label: 'Translate · EN→DE',       prefix: 'translate English to German: ' },
    'translate-es':   { label: 'Translate · EN→ES',       prefix: 'translate English to Spanish: ' },
    'translate-ro':   { label: 'Translate · EN→RO',       prefix: 'translate English to Romanian: ' },
    'summarize':      { label: 'Summarize',               prefix: 'summarize: ' },
};

export default function SmolLmRuntimePanel() {
    const [refId, setRefId] = useState(Object.keys(BACKENDS)[0]);
    const [presetId, setPresetId] = useState('none');
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [prompt, setPrompt] = useState(DEFAULT_PROMPT);
    const [maxTokens, setMaxTokens] = useState(80);
    const [temperature, setTemperature] = useState(0.7);
    const [output, setOutput] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const [lastRun, setLastRun] = useState(null);
    // openai-remote config (empty for every other backend)
    const [apiBase, setApiBase] = useState('https://api.openai.com');
    const [apiKey, setApiKey] = useState('');
    const [modelName, setModelName] = useState('gpt-3.5-turbo');

    useEffect(() => metrics.subscribe(() => setLastRun(metrics.lastRun())), []);

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setOutput(null);
        try {
            const env = BACKENDS[refId].needsEnv ? {
                OPENAI_API_BASE: apiBase,
                OPENAI_API_KEY: apiKey,
                OPENAI_MODEL: modelName,
            } : {};
            const m = await cognition.load({
                ref: refId,
                env,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress(`ready (${BACKENDS[refId].label})`);
            setStatus('idle');
        } catch (e) {
            console.error('generate: load failed', e);
            setError(`load failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function runGenerate() {
        if (!model) { setError('load the model first'); return; }
        setStatus('running'); setError(''); setOutput(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const wrapped = PRESETS[presetId].prefix + prompt;
            const r = await model.generate(wrapped, {
                maxTokens: Number(maxTokens),
                temperature: Number(temperature),
                topP: 0.95,
                stopSequences: [],
            });
            setOutput(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) {
            console.error('generate: run failed', e);
            setError(`generate failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Generate (text-generation · backend picker)</h2>
            <p className="label">
                Three different satisfiers of <code>tegmentum:cognition-llm-engine/llm-engine</code> composed
                against the <strong>same</strong> <code>text-generation-llm-adapter</code> consumer.  Each
                option is a separate <code>cognition.load(ref)</code>; the facade handles the different
                composed artifacts transparently.
            </p>

            <div className="row inline">
                <label>Backend{' '}
                    <select value={refId} onChange={(e) => { setRefId(e.target.value); setModel(null); setOutput(null); }}>
                        {Object.entries(BACKENDS).map(([id, b]) => (
                            <option key={id} value={id}>{b.label}</option>
                        ))}
                    </select>
                </label>
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load model')}
                </button>
                <span className="label">{progress}</span>
            </div>

            <div className="row label" style={{ fontSize: '0.85em' }}>
                {BACKENDS[refId].hint}
            </div>

            {BACKENDS[refId].needsEnv && (
                <div className="row inline" style={{ gap: '0.5rem' }}>
                    <label>API base <input type="text" value={apiBase} onChange={(e) => setApiBase(e.target.value)} style={{ width: '16rem' }} /></label>
                    <label>API key <input type="password" value={apiKey} onChange={(e) => setApiKey(e.target.value)} placeholder="sk-…" style={{ width: '12rem' }} /></label>
                    <label>Model <input type="text" value={modelName} onChange={(e) => setModelName(e.target.value)} style={{ width: '10rem' }} /></label>
                </div>
            )}

            <div className="row inline">
                <label>Preset{' '}
                    <select value={presetId} onChange={(e) => setPresetId(e.target.value)}>
                        {Object.entries(PRESETS).map(([id, p]) => (
                            <option key={id} value={id}>{p.label}</option>
                        ))}
                    </select>
                </label>
                {PRESETS[presetId].prefix && (
                    <span className="label" style={{ fontFamily: 'monospace', fontSize: '0.85em' }}>
                        prepends <code>{PRESETS[presetId].prefix}</code>
                    </span>
                )}
            </div>

            <div className="row">
                <label className="label" style={{ display: 'block' }}>Prompt</label>
                <textarea rows={3} value={prompt} onChange={(e) => setPrompt(e.target.value)} style={{ width: '100%' }} />
            </div>

            <div className="row inline">
                <label>Max tokens <input type="number" min="1" max="2048" step="1" value={maxTokens}
                    onChange={(e) => setMaxTokens(e.target.value)} style={{ width: '5rem' }} /></label>
                <label>Temperature <input type="number" min="0" max="2" step="0.1" value={temperature}
                    onChange={(e) => setTemperature(e.target.value)} style={{ width: '5rem' }} /></label>
                <button onClick={runGenerate} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Generating…' : 'Generate'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            {output && (
                <div className="row">
                    <div className="label">output ({output.events.length} event(s), stop={output.stopReason ?? '—'})</div>
                    <textarea readOnly value={output.text} rows={6}
                        style={{ width: '100%', fontFamily: 'system-ui, sans-serif', fontSize: '1em' }} />
                </div>
            )}

            {lastRun && lastRun.ref === refId && (
                <details className="row">
                    <summary className="label">time-to-first-inference breakdown</summary>
                    <pre style={{ background: '#f6f6f6', color: '#222', padding: '0.5rem', fontSize: '0.85em', overflow: 'auto' }}>{formatRun(lastRun)}</pre>
                </details>
            )}
        </div>
    );
}
