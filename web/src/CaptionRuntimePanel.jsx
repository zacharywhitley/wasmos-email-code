// Image captioning panel — closes new-capabilities Item M4.

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { inferImageFormat, drawEncoded } from './_capability-panel-utils.js';

const REF = 'nlpconnect/vit-gpt2-image-captioning';

export default function CaptionRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [caption, setCaption] = useState('');
    const [maxLength, setMaxLength] = useState(32);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const inputCanvasRef = useRef(null);
    const fileRef = useRef(null);

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setCaption('');
        try {
            const m = await cognition.load({
                ref: REF,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress(m.composedOk ? 'ready' : 'composed artifact pending — invocation will error');
            setStatus('idle');
        } catch (e) { setError(`load failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function handleFile(e) {
        const file = e.target.files?.[0];
        if (!file) return;
        fileRef.current = file;
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            await drawEncoded(inputCanvasRef.current, bytes);
        } catch (err) { setError(`image load failed: ${err.message ?? err}`); }
    }

    async function runCaption() {
        if (!model) { setError('load the model first'); return; }
        const file = fileRef.current;
        if (!file) { setError('choose an image first'); return; }
        setStatus('running'); setError(''); setCaption(''); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            const image = { data: bytes, format: inferImageFormat(file) };
            const r = await model.describe(image, { maxLength: Number(maxLength) });
            setCaption(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) { setError(`caption failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Image captioning (ViT-GPT2)</h2>
            <p className="label">
                <code>tegmentum:ai/caption#describe</code> — ViT image encoder + GPT-2 autoregressive
                text decoder with KV cache.  Shape analog of TrOCR.  Shipped under new-capabilities Item M4.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load ViT-GPT2')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row inline">
                <input type="file" accept="image/*" onChange={handleFile} />
                <label>Max length <input type="number" min="8" max="128" value={maxLength}
                    onChange={(e) => setMaxLength(e.target.value)} style={{ width: '5rem' }} /></label>
                <button onClick={runCaption} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Describing…' : 'Describe'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            <div className="row" style={{ display: 'flex', gap: '1rem', flexWrap: 'wrap' }}>
                <div>
                    <div className="label">Input</div>
                    <canvas ref={inputCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc' }} />
                </div>
                {caption && (
                    <div style={{ flex: 1, minWidth: '200px' }}>
                        <div className="label">Caption</div>
                        <blockquote style={{ fontSize: '1.1em', fontFamily: 'system-ui, sans-serif', color: '#333', background: '#f6f6f6', padding: '0.75rem', borderLeft: '3px solid #2962ff', margin: 0 }}>
                            {caption}
                        </blockquote>
                    </div>
                )}
            </div>
        </div>
    );
}
