// Fill-mask panel — closes second-batch Item N4.

import React, { useState } from 'react';
import { cognition } from './runtime/cognition.js';

const REF = 'Xenova/bert-base-uncased';

const DEFAULT_TEXT = 'The capital of France is [MASK].';

export default function FillMaskPanel() {
    const [text, setText] = useState(DEFAULT_TEXT);
    const [topK, setTopK] = useState(5);
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [completions, setCompletions] = useState([]);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setCompletions([]);
        try {
            const m = await cognition.load({
                ref: REF,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress(m.composedOk ? 'ready' : 'composed artifact pending');
            setStatus('idle');
        } catch (e) { setError(`load failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function runFill() {
        if (!model) { setError('load the model first'); return; }
        if (!text.includes('[MASK]') && !text.includes('<mask>')) {
            setError('text must contain a [MASK] or <mask> marker'); return;
        }
        setStatus('running'); setError(''); setCompletions([]); setRunMs(null);
        const t0 = performance.now();
        try {
            const r = await model.fill(text, Number(topK));
            setCompletions(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) { setError(`fill failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Fill-mask (BERT-base-uncased)</h2>
            <p className="label">
                <code>tegmentum:ai/fill-mask#fill</code> — picks the top-K most likely tokens at the
                first <code>[MASK]</code> (BERT) or <code>&lt;mask&gt;</code> (RoBERTa) position.
                Second-batch Item N4.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load BERT-base-uncased')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>Masked text (include <code>[MASK]</code>)</label>
                <textarea rows={2} value={text} onChange={(e) => setText(e.target.value)} style={{ width: '100%' }} />
            </div>
            <div className="row inline">
                <label>Top-K <input type="number" min="1" max="25" value={topK}
                    onChange={(e) => setTopK(e.target.value)} style={{ width: '4rem' }} /></label>
                <button onClick={runFill} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Filling…' : 'Fill mask'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            {completions.length > 0 && (
                <div className="row">
                    <div className="label">Top-K completions</div>
                    <table style={{ width: '100%', borderCollapse: 'collapse' }}>
                        <thead>
                            <tr style={{ borderBottom: '1px solid #ccc', textAlign: 'left' }}>
                                <th style={{ padding: '0.3rem' }}>#</th>
                                <th style={{ padding: '0.3rem' }}>Token</th>
                                <th style={{ padding: '0.3rem' }}>Score</th>
                                <th style={{ padding: '0.3rem' }}>Sentence</th>
                            </tr>
                        </thead>
                        <tbody>
                            {completions.map((c, i) => (
                                <tr key={i} style={{ borderBottom: '1px solid #eee' }}>
                                    <td style={{ padding: '0.3rem', fontFamily: 'monospace' }}>{i + 1}</td>
                                    <td style={{ padding: '0.3rem', fontFamily: 'monospace' }}>{c.token}</td>
                                    <td style={{ padding: '0.3rem', fontFamily: 'monospace' }}>{(c.score * 100).toFixed(2)}%</td>
                                    <td style={{ padding: '0.3rem' }}>{c.sequence}</td>
                                </tr>
                            ))}
                        </tbody>
                    </table>
                </div>
            )}
        </div>
    );
}
