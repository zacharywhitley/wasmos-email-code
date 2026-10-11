// Image corpus search panel — closes third-batch Item T7.
// Uses CLIP's text encoder to score each corpus image against a
// text query (via cognition.zeroShotImageClassify / imageSearch).

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { inferImageFormat, drawEncoded } from './_capability-panel-utils.js';

const REF = 'Xenova/clip-vit-base-patch32';

export default function ImageSearchPanel() {
    const [query, setQuery] = useState('a cat');
    const [corpus, setCorpus] = useState([]); // { bytes, format, name, preview }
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
                ref: REF,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress(m.composedOk ? 'ready' : 'composed artifact pending');
            setStatus('idle');
        } catch (e) { setError(`load failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function handleFiles(e) {
        const files = Array.from(e.target.files ?? []);
        if (files.length === 0) return;
        const next = [];
        for (const f of files) {
            const bytes = new Uint8Array(await f.arrayBuffer());
            const preview = URL.createObjectURL(new Blob([bytes]));
            next.push({ bytes, format: inferImageFormat(f), name: f.name, preview });
        }
        setCorpus((prev) => [...prev, ...next]);
    }

    async function runSearch() {
        if (!model) { setError('load CLIP first'); return; }
        if (corpus.length === 0) { setError('add images to the corpus'); return; }
        setStatus('running'); setError(''); setResults([]); setRunMs(null);
        const t0 = performance.now();
        try {
            const imageInputs = corpus.map((c) => ({ data: c.bytes, format: c.format }));
            const r = await cognition.imageSearch(model, query, imageInputs);
            setResults(r.map((e) => ({ ...e, name: corpus[e.index].name, preview: corpus[e.index].preview })));
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) { setError(`search failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Image corpus search (CLIP)</h2>
            <p className="label">
                Scores every corpus image against the text query via CLIP's vision + text encoders.
                In-page corpus; no persistence.  Shipped under third-batch Item T7.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load CLIP ViT-B/32')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>Text query</label>
                <input type="text" value={query} onChange={(e) => setQuery(e.target.value)} style={{ width: '100%' }} />
            </div>
            <div className="row inline">
                <input type="file" accept="image/*" multiple onChange={handleFiles} />
                <span className="label">{corpus.length} image(s) in corpus</span>
                <button onClick={() => { setCorpus([]); setResults([]); }}>Clear corpus</button>
                <button onClick={runSearch} disabled={!model || status === 'running' || corpus.length === 0}>
                    {status === 'running' ? 'Searching…' : 'Search'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            {results.length > 0 && (
                <div className="row">
                    <div className="label">Ranked</div>
                    <div style={{ display: 'flex', flexWrap: 'wrap', gap: '0.5rem' }}>
                        {results.map((r, i) => (
                            <figure key={i} style={{ margin: 0, border: '1px solid #ccc', padding: '0.25rem' }}>
                                <img src={r.preview} alt={r.name} style={{ maxWidth: '140px', display: 'block' }} />
                                <figcaption style={{ fontSize: '0.75em', fontFamily: 'monospace' }}>
                                    #{i + 1} · {(r.score * 100).toFixed(1)}%<br />
                                    {r.name}
                                </figcaption>
                            </figure>
                        ))}
                    </div>
                </div>
            )}
            {corpus.length > 0 && results.length === 0 && (
                <div className="row">
                    <div className="label">Corpus thumbnails</div>
                    <div style={{ display: 'flex', flexWrap: 'wrap', gap: '0.5rem' }}>
                        {corpus.map((c, i) => (
                            <figure key={i} style={{ margin: 0, border: '1px solid #eee', padding: '0.2rem' }}>
                                <img src={c.preview} alt={c.name} style={{ maxWidth: '100px', display: 'block' }} />
                                <figcaption style={{ fontSize: '0.7em', fontFamily: 'monospace' }}>{c.name}</figcaption>
                            </figure>
                        ))}
                    </div>
                </div>
            )}
        </div>
    );
}
