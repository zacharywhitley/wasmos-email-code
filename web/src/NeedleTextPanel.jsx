// Needle text completion panel — closes the Cactus Compute follow-up.
// Routes through Cactus's shipped `cactus:needle/engine@3.0.0` WIT
// (4.25 MB `needle.component.wasm`, Apache-2.0, vendored from HF
// `Cactus-Compute/needle3/wasm-component/`).

import React, { useState } from 'react';
import { cognition } from './runtime/cognition.js';

const REF = 'Cactus-Compute/needle3';

const DEFAULT_PROMPT = 'List three facts about the planet Mars.';

export default function NeedleTextPanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [prompt, setPrompt] = useState(DEFAULT_PROMPT);
    const [maxTokens, setMaxTokens] = useState(128);
    const [output, setOutput] = useState('');
    const [embedding, setEmbedding] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setOutput(''); setEmbedding(null);
        try {
            const m = await cognition.load({
                ref: REF,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress(m.composedOk ? 'ready' : 'composed artifact pending (needle-text compose)');
            setStatus('idle');
        } catch (e) { setError(`load failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function runGenerate() {
        if (!model) { setError('load the model first'); return; }
        setStatus('running'); setError(''); setOutput(''); setRunMs(null);
        const t0 = performance.now();
        try {
            const r = await model.generate(prompt, { maxTokens: Number(maxTokens) });
            const text = typeof r === 'string' ? r : (r?.text ?? JSON.stringify(r));
            setOutput(text);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) { setError(`generate failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function runEmbed() {
        if (!model) { setError('load the model first'); return; }
        setStatus('running'); setError(''); setEmbedding(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const e = await model.embed(prompt);
            setEmbedding({ length: e.length, preview: Array.from(e.slice(0, 8)) });
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) { setError(`embed failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Needle 3 (Cactus · text completion + embed)</h2>
            <p className="label">
                Routes through Cactus's shipped <code>cactus:needle/engine@3.0.0</code> WIT
                (4.25 MB wasm-component, Apache-2.0).  Text verbs only (<code>complete</code> + <code>embed</code>);
                Whistle audio transcribe uses a separate REF and is still blocked on Cactus
                extending their WIT with audio verbs.  See
                <code> docs/whistle-integration-plan-2026-10-09.md</code>.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load Needle 3 (35 MB .cact)')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>Prompt</label>
                <textarea rows={3} value={prompt} onChange={(e) => setPrompt(e.target.value)} style={{ width: '100%' }} />
            </div>
            <div className="row inline">
                <label>Max tokens <input type="number" min="8" max="2048" value={maxTokens}
                    onChange={(e) => setMaxTokens(e.target.value)} style={{ width: '5rem' }} /></label>
                <button onClick={runGenerate} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Generating…' : 'Complete'}
                </button>
                <button onClick={runEmbed} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Embedding…' : 'Embed'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            {output && (
                <div className="row">
                    <label className="label" style={{ display: 'block' }}>Completion</label>
                    <blockquote style={{ margin: 0, padding: '0.5rem', background: '#f6f6f6', borderLeft: '3px solid #2962ff' }}>
                        {output}
                    </blockquote>
                </div>
            )}
            {embedding && (
                <div className="row">
                    <label className="label" style={{ display: 'block' }}>Embedding ({embedding.length}-d)</label>
                    <pre style={{ background: '#f6f6f6', padding: '0.5rem', fontSize: '0.8em', overflow: 'auto' }}>
                        [{embedding.preview.map((v) => v.toFixed(4)).join(', ')}, …]
                    </pre>
                </div>
            )}
        </div>
    );
}
