// Grammar correction panel — closes third-batch Item T5.
// Reuses the T5 lane with a "grammar: " instruction prefix.

import React, { useState } from 'react';
import { cognition } from './runtime/cognition.js';

const DEFAULT_TEXT = 'He go to the store yesterday, and buyed two apple.';

export default function GrammarPanel() {
    const [text, setText] = useState(DEFAULT_TEXT);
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
            setError(`load failed: ${e.message ?? e}`); setStatus('error');
        }
    }

    async function runGrammar() {
        if (!model) { setError('load the model first'); return; }
        setStatus('running'); setError(''); setOutput('');
        const t0 = performance.now();
        try {
            const r = await cognition.correctGrammar(model, text);
            setOutput(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) {
            setError(`grammar correction failed: ${e.message ?? e}`); setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Grammar correction (T5 preset)</h2>
            <p className="label">
                Prepends <code>grammar: </code> and runs the T5 encoder-decoder lane.  Trained
                on C4-200M; good on common typos / agreement errors.  For production-grade
                GEC, swap in <code>grammarly/coedit-large</code> later.  Shipped under third-batch Item T5.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load T5-small')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>Text (with errors)</label>
                <textarea rows={3} value={text} onChange={(e) => setText(e.target.value)} style={{ width: '100%' }} />
            </div>
            <div className="row inline">
                <button onClick={runGrammar} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Correcting…' : 'Correct grammar'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            {output && (
                <div className="row">
                    <label className="label" style={{ display: 'block' }}>Corrected</label>
                    <textarea readOnly value={output} rows={3} style={{ width: '100%', fontFamily: 'system-ui, sans-serif' }} />
                </div>
            )}
        </div>
    );
}
