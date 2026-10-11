// Browser demo for sentence-transformers/all-MiniLM-L6-v2 — pilot
// panel for the ref-based cognition.load() facade (Phase 1 of
// docs/model-lifecycle-plan-2026-10-03.md).
//
// Compare to EmbedE5RuntimePanel (~450 lines of fetch + warmup +
// configure plumbing): this panel delegates every lifecycle stage to
// `cognition.load(ref)` and renders the time-to-first-inference
// breakdown from the metrics surface.

import React, { useEffect, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { metrics as metricsApi, formatRun } from './runtime/metrics.js';

const REF = 'sentence-transformers/all-MiniLM-L6-v2';
const TASKS = ['document', 'query', 'classification', 'clustering'];
const DEFAULT_TEXT = 'The quick brown fox jumps over the lazy dog.';

function fmtVec(v, take = 8) {
    if (!v || v.length === 0) return '(empty)';
    const head = Array.from(v.slice(0, take)).map((x) => x.toFixed(4)).join(', ');
    return `[${head}${v.length > take ? `, …+${v.length - take}` : ''}]`;
}

export default function EmbedMinilmRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [model, setModel] = useState(null);
    const [progress, setProgress] = useState('');
    const [text, setText] = useState(DEFAULT_TEXT);
    const [task, setTask] = useState('document');
    const [result, setResult] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const [lastRun, setLastRun] = useState(null);

    useEffect(() => metricsApi.subscribe(() => {
        setLastRun(metricsApi.lastRun());
    }), []);

    async function loadModel() {
        setError(''); setStatus('loading');
        try {
            const m = await cognition.load({
                ref: REF,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress('ready');
            setStatus('idle');
        } catch (e) {
            console.error('embed-minilm: load failed', e);
            setError(`load failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function runEmbed() {
        if (!model) { setError('load the model first'); return; }
        setStatus('running'); setError(''); setResult(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const { vector, dim } = await model.embed(text, task);
            setResult({ vector, dim });
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) {
            console.error('embed-minilm: run failed', e);
            setError(`embed failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Embed MiniLM (all-MiniLM-L6-v2 · ref-based pilot)</h2>
            <p className="label">
                Pilot panel for the ref-based <code>cognition.load(ref)</code> facade.
                The whole lifecycle — <code>REMOTE → CACHED → MATERIALIZED → DEVICE_RESIDENT</code> — runs
                inside the facade; the panel is ~90 lines total. See <code>docs/model-lifecycle-plan-2026-10-03.md</code>.
            </p>

            <div className="row">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load model')}
                </button>
                <span className="label">{progress}</span>
            </div>

            <div className="row">
                <label className="label" style={{ display: 'block' }}>Text</label>
                <textarea rows={3} value={text} onChange={(e) => setText(e.target.value)} style={{ width: '100%' }} />
            </div>

            <div className="row inline">
                <label>Task{' '}
                    <select value={task} onChange={(e) => setTask(e.target.value)}>
                        {TASKS.map((t) => <option key={t} value={t}>{t}</option>)}
                    </select>
                </label>
                <button onClick={runEmbed} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Embedding…' : 'Embed'}
                </button>
                {runMs != null && <span className="label">dim={result?.dim ?? 0} · {runMs.toFixed(0)} ms wall</span>}
            </div>

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            {result && (
                <div className="row">
                    <div className="label">first 8 values</div>
                    <pre style={{ background: '#f6f6f6', color: '#222', padding: '0.5rem', overflow: 'auto' }}>{fmtVec(result.vector)}</pre>
                </div>
            )}

            {lastRun && lastRun.ref === REF && (
                <details open className="row">
                    <summary className="label">time-to-first-inference breakdown</summary>
                    <pre style={{ background: '#f6f6f6', color: '#222', padding: '0.5rem', fontSize: '0.85em', overflow: 'auto' }}>{formatRun(lastRun)}</pre>
                </details>
            )}
        </div>
    );
}
