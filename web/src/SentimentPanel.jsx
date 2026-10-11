// Sentiment analysis panel — closes second-batch Item N2.

import React, { useState } from 'react';
import { cognition } from './runtime/cognition.js';

const BACKENDS = {
    'Xenova/distilbert-base-uncased-finetuned-sst-2-english': { label: 'DistilBERT SST-2 (POS/NEG, 65 MB)' },
    'Xenova/twitter-roberta-base-sentiment-latest':           { label: 'Twitter RoBERTa (POS/NEU/NEG, 125 MB)' },
};

const DEFAULT_TEXT = 'The movie was absolutely fantastic, I loved every minute of it!';

const COLORS = {
    POSITIVE: '#2ecc71',
    POS:      '#2ecc71',
    LABEL_2:  '#2ecc71',
    NEGATIVE: '#e74c3c',
    NEG:      '#e74c3c',
    LABEL_0:  '#e74c3c',
    NEUTRAL:  '#95a5a6',
    NEU:      '#95a5a6',
    LABEL_1:  '#95a5a6',
};

export default function SentimentPanel() {
    const [refId, setRefId] = useState(Object.keys(BACKENDS)[0]);
    const [text, setText] = useState(DEFAULT_TEXT);
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [scores, setScores] = useState([]);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setScores([]);
        try {
            const m = await cognition.load({
                ref: refId,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress(m.composedOk ? 'ready' : 'composed artifact pending');
            setStatus('idle');
        } catch (e) { setError(`load failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function runAnalyze() {
        if (!model) { setError('load the model first'); return; }
        setStatus('running'); setError(''); setScores([]); setRunMs(null);
        const t0 = performance.now();
        try {
            const r = await model.analyze(text);
            setScores(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) { setError(`analyze failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Sentiment analysis</h2>
            <p className="label">
                <code>tegmentum:ai/sentiment#analyze</code> — single-pass BERT-family classifier,
                label strings pulled from the model's <code>config.json</code> id2label map.  Second-batch Item N2.
            </p>
            <div className="row inline">
                <label>Backend{' '}
                    <select value={refId} onChange={(e) => { setRefId(e.target.value); setModel(null); }}>
                        {Object.entries(BACKENDS).map(([id, b]) => <option key={id} value={id}>{b.label}</option>)}
                    </select>
                </label>
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>Text</label>
                <textarea rows={3} value={text} onChange={(e) => setText(e.target.value)} style={{ width: '100%' }} />
            </div>
            <div className="row inline">
                <button onClick={runAnalyze} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Analyzing…' : 'Analyze'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            {scores.length > 0 && (
                <div className="row">
                    <div className="label">Distribution</div>
                    {scores.map((s, i) => {
                        const color = COLORS[s.label.toUpperCase()] ?? COLORS[s.label] ?? '#2962ff';
                        return (
                            <div key={i} style={{ display: 'flex', alignItems: 'center', gap: '0.5rem', marginBottom: '4px' }}>
                                <span style={{ width: '8rem', fontFamily: 'monospace' }}>{s.label}</span>
                                <div style={{ flex: 1, background: '#f0f0f0', height: '18px' }}>
                                    <div style={{ width: `${s.score * 100}%`, background: color, height: '100%' }} />
                                </div>
                                <span style={{ fontFamily: 'monospace', width: '5rem', textAlign: 'right' }}>
                                    {(s.score * 100).toFixed(2)}%
                                </span>
                            </div>
                        );
                    })}
                </div>
            )}
        </div>
    );
}
