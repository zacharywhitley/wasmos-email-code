// Reranker panel — closes new-capabilities Item S4.

import React, { useState } from 'react';
import { cognition } from './runtime/cognition.js';

const BACKENDS = {
    'BAAI/bge-reranker-base':         { label: 'bge-reranker-base (280 MB)' },
    'Xenova/ms-marco-MiniLM-L-6-v2': { label: 'ms-marco MiniLM-L-6-v2 (90 MB)' },
};

const DEFAULT_QUERY = 'How does photosynthesis work?';
const DEFAULT_DOCS = [
    'Photosynthesis converts sunlight into chemical energy stored in glucose, releasing oxygen as a byproduct.',
    'The Krebs cycle is a sequence of chemical reactions in the mitochondria that produces energy via NADH and FADH2.',
    'Chlorophyll in plant chloroplasts absorbs blue and red light; green light is reflected, giving plants their colour.',
    'A supernova is a stellar explosion that briefly outshines an entire galaxy.',
    'Plants use carbon dioxide and water to produce sugars and oxygen through a process called photosynthesis.',
    'Mitochondria are often described as the powerhouses of the cell.',
].join('\n');

export default function RerankRuntimePanel() {
    const [refId, setRefId] = useState(Object.keys(BACKENDS)[0]);
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [query, setQuery] = useState(DEFAULT_QUERY);
    const [docsText, setDocsText] = useState(DEFAULT_DOCS);
    const [results, setResults] = useState([]);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setResults([]);
        try {
            const m = await cognition.load({
                ref: refId,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress(m.composedOk ? 'ready' : 'composed artifact pending — invocation will error');
            setStatus('idle');
        } catch (e) {
            setError(`load failed: ${e.message ?? e}`); setStatus('error');
        }
    }

    async function runRerank() {
        if (!model) { setError('load the model first'); return; }
        const docs = docsText.split('\n').map((s) => s.trim()).filter(Boolean);
        if (docs.length === 0) { setError('enter at least one doc'); return; }
        setStatus('running'); setError(''); setResults([]); setRunMs(null);
        const t0 = performance.now();
        try {
            const r = await model.rerank(query, docs, {});
            setResults(r.map((e) => ({ ...e, text: docs[e.index] })));
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) {
            setError(`rerank failed: ${e.message ?? e}`); setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Reranker (cross-encoder)</h2>
            <p className="label">
                <code>tegmentum:ai/rerank#rerank</code> — tokenizes <code>query [SEP] doc</code> for each
                candidate, batches, reads the [CLS] logit per pair.  Shipped under new-capabilities Item S4.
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
                <label className="label" style={{ display: 'block' }}>Query</label>
                <input type="text" value={query} onChange={(e) => setQuery(e.target.value)} style={{ width: '100%' }} />
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>Candidate documents (one per line)</label>
                <textarea rows={6} value={docsText} onChange={(e) => setDocsText(e.target.value)} style={{ width: '100%' }} />
            </div>
            <div className="row inline">
                <button onClick={runRerank} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Scoring…' : 'Rerank'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            {results.length > 0 && (
                <div className="row">
                    <div className="label">Sorted by relevance</div>
                    <ol>
                        {results.map((r, i) => (
                            <li key={i} style={{ marginBottom: '0.4rem' }}>
                                <span style={{ fontFamily: 'monospace', fontSize: '0.85em', color: '#555' }}>
                                    [#{r.index} · {r.score.toFixed(3)}]
                                </span>{' '}
                                {r.text}
                            </li>
                        ))}
                    </ol>
                </div>
            )}
        </div>
    );
}
