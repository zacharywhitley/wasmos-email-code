// Needle tool-call (Cactus) — text/audio → structured function_calls JSON.
// Cactus's headline feature.  Lane blocked on kernel port at
// ~/git/cactus-wasm/wasip2-port.  See
// docs/cactus-engine-port-plan-2026-10-09.md §W7.d.

import React, { useState } from 'react';
import { cognition } from './runtime/cognition.js';

const REF = 'cognition://needle-tool-call/needle3';

const DEFAULT_TOOLS = JSON.stringify([
    {
        type: 'function',
        function: {
            name: 'set_timer',
            description: 'Set a timer for N minutes.',
            parameters: {
                type: 'object',
                properties: {
                    minutes: { type: 'number', description: 'Duration in minutes' },
                },
                required: ['minutes'],
            },
        },
    },
    {
        type: 'function',
        function: {
            name: 'play_music',
            description: 'Start playing music.',
            parameters: {
                type: 'object',
                properties: {
                    genre: { type: 'string' },
                    artist: { type: 'string' },
                },
            },
        },
    },
    {
        type: 'function',
        function: {
            name: 'turn_lights',
            description: 'Turn room lights on or off.',
            parameters: {
                type: 'object',
                properties: {
                    on: { type: 'boolean' },
                    room: { type: 'string' },
                },
                required: ['on'],
            },
        },
    },
], null, 2);

const DEFAULT_INPUT = 'Set a 10 minute timer please.';

export default function NeedleToolCallPanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [toolsJson, setToolsJson] = useState(DEFAULT_TOOLS);
    const [input, setInput] = useState(DEFAULT_INPUT);
    const [systemPrompt, setSystemPrompt] = useState('You are a voice assistant that routes user intents through the available tools.');
    const [response, setResponse] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setResponse(null);
        try {
            const m = await cognition.load({
                ref: REF,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress(m.composedOk ? 'ready' : 'composed artifact pending — kernel port in progress');
            setStatus('idle');
        } catch (e) { setError(`load failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function runCall() {
        if (!model) { setError('load the model first'); return; }
        setStatus('running'); setError(''); setResponse(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const r = await model.call(input, { toolsJson }, { systemPrompt, maxNewTokens: 256 });
            setResponse(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) { setError(`call failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Needle tool-call (Cactus · structured function_calls)</h2>
            <p className="label">
                <code>tegmentum:ai/tool-call#call</code> — Cactus's headline feature.
                System prompt + tools-json + user text → structured <code>function_calls</code> JSON
                with reasoning + confidence.  Routes through <code>host:cactus-engine</code> —
                awaits the kernel port at <code>~/git/cactus-wasm/wasip2-port</code>.
                See <code>docs/cactus-engine-port-plan-2026-10-09.md</code> §W7.d.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load Needle 3')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>System prompt</label>
                <textarea rows={2} value={systemPrompt} onChange={(e) => setSystemPrompt(e.target.value)} style={{ width: '100%' }} />
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>Tools (JSON schema)</label>
                <textarea rows={8} value={toolsJson} onChange={(e) => setToolsJson(e.target.value)}
                    style={{ width: '100%', fontFamily: 'monospace', fontSize: '0.8em' }} />
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>User input</label>
                <textarea rows={2} value={input} onChange={(e) => setInput(e.target.value)} style={{ width: '100%' }} />
            </div>
            <div className="row inline">
                <button onClick={runCall} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Resolving…' : 'Call tools'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            {response && (
                <div className="row">
                    <div className="label">Response · kind={response.kind} · confidence={(response.confidence ?? 0).toFixed(2)}</div>
                    <pre style={{ background: '#f6f6f6', padding: '0.75rem', fontSize: '0.85em', overflow: 'auto', maxHeight: '400px' }}>
                        {response.text}
                    </pre>
                </div>
            )}
        </div>
    );
}
