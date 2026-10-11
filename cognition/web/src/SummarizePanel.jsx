// Summarize panel — closes new-capabilities Item S6 as a top-level
// surface.  Thin wrapper around the T5 lane.

import React, { useState } from 'react';
import { cognition } from './runtime/cognition.js';

const DEFAULT_TEXT = `Transformer models have revolutionized natural language processing by using self-attention mechanisms instead of recurrence. They scale efficiently on parallel hardware and have led to breakthroughs in translation, question answering, and text generation. Modern architectures like T5 cast every task as text-to-text, which simplifies training and inference across diverse workloads.`;

export default function SummarizePanel() {
    const [text, setText] = useState(DEFAULT_TEXT);
    const [maxTokens, setMaxTokens] = useState(80);
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [output, setOutput] = useState('');
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setOutput('');
        try {
            const m = await cognition.load({
                ref: 'Xenova/t5-small',
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress('ready');
            setStatus('idle');
        } catch (e) {
            setError(`load failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function runSummarize() {
        if (!model) { setError('load the model first'); return; }
        setStatus('running'); setError(''); setOutput('');
        const t0 = performance.now();
        try {
            const r = await cognition.summarize(model, text, { maxTokens: Number(maxTokens) });
            setOutput(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) {
            setError(`summarize failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Summarize (T5 instruction preset)</h2>
            <p className="label">
                Routes through <code>cognition.summarize(model, text, {'{maxTokens}'})</code> which
                prepends <code>summarize: </code> and invokes the T5 encoder-decoder lane.
                Shipped as closed Item S6 of <code>docs/new-capabilities-plan-2026-10-04.md</code>.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load T5-small')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row inline">
                <label>Max tokens{' '}
                    <input type="number" min="20" max="200" value={maxTokens}
                        onChange={(e) => setMaxTokens(e.target.value)} style={{ width: '5rem' }} />
                </label>
                <button onClick={runSummarize} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Summarizing…' : 'Summarize'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>Source text</label>
                <textarea rows={6} value={text} onChange={(e) => setText(e.target.value)} style={{ width: '100%' }} />
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            {output && (
                <div className="row">
                    <label className="label" style={{ display: 'block' }}>Summary</label>
                    <textarea readOnly value={output} rows={3} style={{ width: '100%', fontFamily: 'system-ui, sans-serif' }} />
                </div>
            )}
        </div>
    );
}
