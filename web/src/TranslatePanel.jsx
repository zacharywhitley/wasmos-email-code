// Translate panel — closes new-capabilities Item S5 as a top-level
// surface.  Thin wrapper around the T5 lane: `cognition.load({ref})`
// against Xenova/t5-small, then `cognition.translate(model, text, {to})`.
//
// Independent of the Generate panel's Preset dropdown so a user
// scanning the tab bar sees "Translate" as its own capability.

import React, { useState } from 'react';
import { cognition } from './runtime/cognition.js';

const LANG_PAIRS = [
    { to: 'French',     label: 'EN → French' },
    { to: 'German',     label: 'EN → German' },
    { to: 'Spanish',    label: 'EN → Spanish' },
    { to: 'Romanian',   label: 'EN → Romanian' },
];

const DEFAULT_TEXT = 'The quick brown fox jumps over the lazy dog.';

export default function TranslatePanel() {
    const [text, setText] = useState(DEFAULT_TEXT);
    const [toLang, setToLang] = useState('French');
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

    async function runTranslate() {
        if (!model) { setError('load the model first'); return; }
        setStatus('running'); setError(''); setOutput('');
        const t0 = performance.now();
        try {
            const r = await cognition.translate(model, text, { to: toLang });
            setOutput(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) {
            setError(`translate failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Translate (T5 instruction preset)</h2>
            <p className="label">
                Routes through <code>cognition.translate(model, text, {'{to}'})</code> which prepends
                a T5-style <code>translate English to &lt;Lang&gt;: </code> prefix and invokes the T5 encoder-decoder
                lane.  Shipped as closed Item S5 of <code>docs/new-capabilities-plan-2026-10-04.md</code>.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load T5-small')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row inline">
                <label>Target language{' '}
                    <select value={toLang} onChange={(e) => setToLang(e.target.value)}>
                        {LANG_PAIRS.map((p) => <option key={p.to} value={p.to}>{p.label}</option>)}
                    </select>
                </label>
                <button onClick={runTranslate} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Translating…' : 'Translate'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>Source text</label>
                <textarea rows={3} value={text} onChange={(e) => setText(e.target.value)} style={{ width: '100%' }} />
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            {output && (
                <div className="row">
                    <label className="label" style={{ display: 'block' }}>Translation</label>
                    <textarea readOnly value={output} rows={3} style={{ width: '100%', fontFamily: 'system-ui, sans-serif' }} />
                </div>
            )}
        </div>
    );
}
