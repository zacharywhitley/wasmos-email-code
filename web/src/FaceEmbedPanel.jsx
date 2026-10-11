// Face embedding + in-page similarity search panel — closes third-batch T4.

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { inferImageFormat, drawEncoded } from './_capability-panel-utils.js';

const REF = 'Xenova/facenet-pytorch-vggface2';

function cosine(a, b) {
    if (!a || !b || a.length !== b.length) return 0;
    let dot = 0;
    for (let i = 0; i < a.length; i++) dot += a[i] * b[i];
    return dot;
}

export default function FaceEmbedPanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [gallery, setGallery] = useState([]); // { name, embedding, preview }
    const [queryResult, setQueryResult] = useState(null);
    const [error, setError] = useState('');
    const queryCanvasRef = useRef(null);
    const nameRef = useRef(null);
    const galleryFileRef = useRef(null);
    const queryFileRef = useRef(null);

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null);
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

    async function addToGallery() {
        if (!model) { setError('load the model first'); return; }
        const file = galleryFileRef.current?.files?.[0];
        if (!file) { setError('choose an image first'); return; }
        const name = (nameRef.current?.value || file.name).trim() || file.name;
        setError(''); setStatus('indexing');
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            const image = { data: bytes, format: inferImageFormat(file) };
            const embeddings = await model.embed(image);
            if (!embeddings || embeddings.length === 0) {
                throw new Error('no face embeddings returned');
            }
            const preview = URL.createObjectURL(new Blob([bytes]));
            setGallery((prev) => [...prev, {
                name,
                embedding: embeddings[0].values,
                preview,
            }]);
            setStatus('idle');
            if (nameRef.current) nameRef.current.value = '';
            if (galleryFileRef.current) galleryFileRef.current.value = '';
        } catch (e) { setError(`index failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function handleQueryFile(e) {
        const file = e.target.files?.[0];
        if (!file) return;
        queryFileRef.current = file;
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            await drawEncoded(queryCanvasRef.current, bytes);
            setQueryResult(null);
        } catch (err) { setError(`image load failed: ${err.message ?? err}`); }
    }

    async function runQuery() {
        if (!model) { setError('load the model first'); return; }
        if (!queryFileRef.current) { setError('choose a query image'); return; }
        if (gallery.length === 0) { setError('add images to the gallery first'); return; }
        setStatus('running'); setError(''); setQueryResult(null);
        try {
            const bytes = new Uint8Array(await queryFileRef.current.arrayBuffer());
            const image = { data: bytes, format: inferImageFormat(queryFileRef.current) };
            const embeddings = await model.embed(image);
            if (!embeddings || embeddings.length === 0) {
                throw new Error('no face embeddings returned for the query image');
            }
            const q = embeddings[0].values;
            const ranked = gallery
                .map((g) => ({ ...g, score: cosine(q, g.embedding) }))
                .sort((a, b) => b.score - a.score);
            setQueryResult(ranked);
            setStatus('idle');
        } catch (e) { setError(`query failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Face identity (FaceNet-VGGFace2 + in-page similarity)</h2>
            <p className="label">
                <code>tegmentum:ai/face-embed#embed</code> emits an L2-normalized identity vector per face.
                Panel keeps a gallery in-memory and ranks query images by cosine similarity.  Shipped under third-batch T4.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load FaceNet')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row">
                <div className="label">Add face to gallery</div>
                <div className="row inline">
                    <input type="text" ref={nameRef} placeholder="person name" style={{ width: '12rem' }} />
                    <input type="file" ref={galleryFileRef} accept="image/*" />
                    <button onClick={addToGallery} disabled={!model || status === 'indexing'}>
                        {status === 'indexing' ? 'Indexing…' : 'Add to gallery'}
                    </button>
                    <span className="label">{gallery.length} face(s) indexed</span>
                    <button onClick={() => { setGallery([]); setQueryResult(null); }}>Clear gallery</button>
                </div>
            </div>
            {gallery.length > 0 && (
                <div className="row">
                    <div className="label">Gallery</div>
                    <div style={{ display: 'flex', flexWrap: 'wrap', gap: '0.5rem' }}>
                        {gallery.map((g, i) => (
                            <figure key={i} style={{ margin: 0, border: '1px solid #eee', padding: '0.2rem', textAlign: 'center' }}>
                                <img src={g.preview} alt={g.name} style={{ maxWidth: '100px', display: 'block' }} />
                                <figcaption style={{ fontSize: '0.75em' }}>{g.name}</figcaption>
                            </figure>
                        ))}
                    </div>
                </div>
            )}
            <div className="row">
                <div className="label">Query against gallery</div>
                <div className="row inline">
                    <input type="file" accept="image/*" onChange={handleQueryFile} />
                    <button onClick={runQuery} disabled={!model || status === 'running' || gallery.length === 0}>
                        {status === 'running' ? 'Matching…' : 'Match'}
                    </button>
                </div>
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            <div className="row" style={{ display: 'flex', gap: '1rem', flexWrap: 'wrap' }}>
                <div>
                    <canvas ref={queryCanvasRef} style={{ maxWidth: '240px', border: '1px solid #ccc' }} />
                </div>
                {queryResult && (
                    <div style={{ flex: 1 }}>
                        <div className="label">Top matches</div>
                        <ol>
                            {queryResult.map((r, i) => (
                                <li key={i} style={{ marginBottom: '0.3rem' }}>
                                    <span style={{ fontFamily: 'monospace', color: '#555' }}>
                                        [{(r.score * 100).toFixed(1)}%]
                                    </span>{' '}
                                    <strong>{r.name}</strong>
                                </li>
                            ))}
                        </ol>
                    </div>
                )}
            </div>
        </div>
    );
}
