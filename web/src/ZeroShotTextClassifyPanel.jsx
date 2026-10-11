// Zero-shot text classification panel — closes second-batch Item N1.

import React, { useState } from 'react';
import { cognition } from './runtime/cognition.js';

const BACKENDS = {
    'Xenova/bart-large-mnli':      { label: 'BART-large-MNLI (~400 MB)' },
    'Xenova/distilbart-mnli-12-1': { label: 'DistilBART-MNLI (~150 MB)' },
};

const DEFAULT_TEXT = 'The new feature uses zero-shot inference to classify text without any training data.';
const DEFAULT_LABELS = 'technology, politics, sports, business, entertainment, health';

export default function ZeroShotTextClassifyPanel() {
    const [refId, setRefId] = useState(Object.keys(BACKENDS)[0]);
    const [text, setText] = useState(DEFAULT_TEXT);
    const [labelsCsv, setLabelsCsv] = useState(DEFAULT_LABELS);
    const [multiLabel, setMultiLabel] = useState(false);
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

    async function runClassify() {
        if (!model) { setError('load the model first'); return; }
        const labels = labelsCsv.split(',').map((s) => s.trim()).filter(Boolean);
        if (labels.length === 0) { setError('enter at least one label'); return; }
        setStatus('running'); setError(''); setScores([]); setRunMs(null);
        const t0 = performance.now();
        try {
            const r = await model.classify(text, labels, { multiLabel });
            setScores(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) { setError(`classify failed: ${e.message ?? e}`); setStatus('error'); }
    }

    const maxScore = scores.reduce((m, s) => Math.max(m, s.score), 0);

    return (
        <div className="panel">
            <h2>Zero-shot text classification (BART-MNLI)</h2>
            <p className="label">
                <code>tegmentum:ai/zero-shot-text-classify#classify</code> — treats classification as NLI:
                for each candidate label, run the model on <code>(premise, hypothesis="This text is about {`{label}`}.")</code>
                and read the entailment logit.  Second-batch Item N1.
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
            <div className="row">
                <label className="label" style={{ display: 'block' }}>Candidate labels (comma-separated)</label>
                <input type="text" value={labelsCsv} onChange={(e) => setLabelsCsv(e.target.value)} style={{ width: '100%' }} />
            </div>
            <div className="row inline">
                <label><input type="checkbox" checked={multiLabel} onChange={(e) => setMultiLabel(e.target.checked)} /> Multi-label (sigmoid per label)</label>
                <button onClick={runClassify} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Classifying…' : 'Classify'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            {scores.length > 0 && (
                <div className="row">
                    <div className="label">Scores</div>
                    {scores.map((s, i) => (
                        <div key={i} style={{ display: 'flex', alignItems: 'center', gap: '0.5rem', marginBottom: '2px' }}>
                            <span style={{ width: '9rem', fontFamily: 'monospace', fontSize: '0.85em' }}>{s.label}</span>
                            <div style={{ flex: 1, background: '#f0f0f0', height: '12px' }}>
                                <div style={{ width: `${(s.score / Math.max(0.001, maxScore)) * 100}%`, background: '#8e24aa', height: '100%' }} />
                            </div>
                            <span style={{ fontFamily: 'monospace', fontSize: '0.85em', width: '4rem', textAlign: 'right' }}>
                                {(s.score * 100).toFixed(1)}%
                            </span>
                        </div>
                    ))}
                </div>
            )}
        </div>
    );
}
