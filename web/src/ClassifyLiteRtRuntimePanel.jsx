// Classify LiteRT panel — MobileNet V2 TFLite through the WIT path.
// Composed guest imports host:litert-runtime; the browser-side
// makeLiteRtImpls (backed by @litertjs/core) satisfies it.  Model
// + labels auto-fetched from imacdonald/mobilenet_v2_1.0_224-tflite.

import React, { useEffect, useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { metrics, formatRun } from './runtime/metrics.js';

const REF = 'imacdonald/mobilenet_v2_1.0_224-tflite';

function inferImageFormat(file) {
    const n = (file.name || '').toLowerCase();
    if (n.endsWith('.jpg') || n.endsWith('.jpeg')) return 'jpeg';
    if (n.endsWith('.webp')) return 'webp';
    return 'png';
}

async function drawEncoded(canvas, bytes) {
    const url = URL.createObjectURL(new Blob([bytes]));
    try {
        const img = await new Promise((res, rej) => {
            const el = new Image();
            el.onload = () => res(el); el.onerror = rej; el.src = url;
        });
        canvas.width = img.naturalWidth;
        canvas.height = img.naturalHeight;
        canvas.getContext('2d').drawImage(img, 0, 0);
    } finally {
        URL.revokeObjectURL(url);
    }
}

export default function ClassifyLiteRtRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [result, setResult] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const [lastRun, setLastRun] = useState(null);
    const canvasRef = useRef(null);
    const imageFileRef = useRef(null);

    useEffect(() => metrics.subscribe(() => setLastRun(metrics.lastRun())), []);

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null);
        try {
            const m = await cognition.load({
                ref: REF,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress('ready');
            setStatus('idle');
        } catch (e) {
            console.error('classify-litert: load failed', e);
            setError(`load failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function handleFile(e) {
        const f = e.target.files?.[0]; if (!f) return;
        imageFileRef.current = f;
        setResult(null); setRunMs(null); setError('');
        try {
            await drawEncoded(canvasRef.current, new Uint8Array(await f.arrayBuffer()));
        } catch (err) {
            setError(`image load failed: ${err.message ?? err}`);
        }
    }

    async function runClassify() {
        if (!model) { setError('load the model first'); return; }
        const f = imageFileRef.current;
        if (!f) { setError('choose an image first'); return; }
        setStatus('running'); setError(''); setResult(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await f.arrayBuffer());
            const r = await model.classify(bytes, inferImageFormat(f));
            setResult(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) {
            console.error('classify-litert: run failed', e);
            setError(`classify failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Classify LiteRT (MobileNet V2 · WIT path)</h2>
            <p className="label">
                MobileNet V2 TFLite through <code>classify-litert.wit-composed.wasm</code>.  Composed guest imports
                <code> host:litert-runtime</code>, satisfied browser-side by <code>makeLiteRtImpls()</code> over
                <code> @litertjs/core</code>.  Model + labels auto-fetched from <code>{REF}</code>.
            </p>

            <div className="row">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load model')}
                </button>
                <span className="label">{progress}</span>
            </div>

            <div className="row">
                <input type="file" accept="image/png,image/jpeg,image/webp" onChange={handleFile} />
            </div>

            <div className="row inline">
                <button onClick={runClassify} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Classifying…' : 'Classify'}
                </button>
                {runMs != null && result && (
                    <span className="label">
                        argmax {result.argmax} · value {result.argmaxValue?.toFixed?.(3) ?? '—'} · {runMs.toFixed(0)} ms
                    </span>
                )}
            </div>

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            <div className="row">
                <canvas ref={canvasRef} style={{ maxWidth: '100%', border: '1px solid #ccc' }} />
            </div>

            {result && (
                <div className="row">
                    <div className="label">
                        label: <strong>{result.label ?? `(unlabeled class ${result.argmax})`}</strong>
                    </div>
                </div>
            )}

            {lastRun && lastRun.ref === REF && (
                <details className="row">
                    <summary className="label">time-to-first-inference breakdown</summary>
                    <pre style={{ background: '#f6f6f6', color: '#222', padding: '0.5rem', fontSize: '0.85em', overflow: 'auto' }}>{formatRun(lastRun)}</pre>
                </details>
            )}
        </div>
    );
}
