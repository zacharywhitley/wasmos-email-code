// Text corpus search panel — closes third-batch Item T6.
// Reuses cognition.embed for both doc indexing and query embedding;
// ranks by cosine similarity client-side.

import React, { useState } from 'react';
import { cognition } from './runtime/cognition.js';

const BACKENDS = {
    'intfloat/e5-small-v2':                      { label: 'E5-small-v2 (384-d)' },
    'sentence-transformers/all-MiniLM-L6-v2':   { label: 'All-MiniLM-L6-v2 (384-d)' },
    'nomic-ai/nomic-embed-text-v1.5':           { label: 'Nomic Embed Text v1.5 (768-d)' },
};

const DEFAULT_CORPUS = [
    'The quick brown fox jumps over the lazy dog.',
    'Photosynthesis converts sunlight into chemical energy.',
    'WebAssembly runs code at near-native speed in the browser.',
    'A supernova is a stellar explosion.',
    'Transformers scale efficiently on parallel hardware.',
    'The mitochondria is the powerhouse of the cell.',
    'React is a declarative JavaScript library for building UIs.',
    'HTTP/3 is built on top of QUIC and uses UDP.',
].join('\n');

const DEFAULT_QUERY = 'How do cells produce energy?';

export default function TextSearchPanel() {
    const [refId, setRefId] = useState(Object.keys(BACKENDS)[0]);
    const [query, setQuery] = useState(DEFAULT_QUERY);
    const [corpusText, setCorpusText] = useState(DEFAULT_CORPUS);
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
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
            setProgress('ready');
            setStatus('idle');
        } catch (e) { setError(`load failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function runSearch() {
        if (!model) { setError('load the embedder first'); return; }
        const corpus = corpusText.split('\n').map((s) => s.trim()).filter(Boolean);
        if (corpus.length === 0) { setError('corpus is empty'); return; }
        setStatus('running'); setError(''); setResults([]); setRunMs(null);
        const t0 = performance.now();
        try {
            const r = await cognition.textSearch(model, query, corpus);
            setResults(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) { setError(`search failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Text corpus search (semantic)</h2>
            <p className="label">
                Embeds every corpus line + the query via <code>cognition.embed</code>, ranks by cosine similarity.
                In-page only (no vector DB persistence).  Shipped under third-batch Item T6.
            </p>
            <div className="row inline">
                <label>Embedder{' '}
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
                <label className="label" style={{ display: 'block' }}>Corpus (one doc per line)</label>
                <textarea rows={8} value={corpusText} onChange={(e) => setCorpusText(e.target.value)} style={{ width: '100%' }} />
            </div>
            <div className="row inline">
                <button onClick={runSearch} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Searching…' : 'Search'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            {results.length > 0 && (
                <div className="row">
                    <div className="label">Ranked results</div>
                    <ol>
                        {results.map((r, i) => (
                            <li key={i} style={{ marginBottom: '0.3rem' }}>
                                <span style={{ fontFamily: 'monospace', color: '#555', fontSize: '0.85em' }}>
                                    [{r.score.toFixed(3)}]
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
