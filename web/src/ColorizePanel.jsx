// Image colorization panel — closes third-batch Item T1.

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { inferImageFormat, drawEncoded, drawRgb } from './_capability-panel-utils.js';

const REF = 'onnx-community/ddcolor-paper-tiny';

export default function ColorizePanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [saturation, setSaturation] = useState(1.0);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const inputCanvasRef = useRef(null);
    const outCanvasRef = useRef(null);
    const fileRef = useRef(null);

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

    async function handleFile(e) {
        const file = e.target.files?.[0];
        if (!file) return;
        fileRef.current = file;
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            await drawEncoded(inputCanvasRef.current, bytes);
        } catch (err) { setError(`image load failed: ${err.message ?? err}`); }
    }

    async function runColorize() {
        if (!model) { setError('load the model first'); return; }
        const file = fileRef.current;
        if (!file) { setError('choose an image first'); return; }
        setStatus('running'); setError(''); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            const image = { data: bytes, format: inferImageFormat(file) };
            const r = await model.colorize(image, { saturation: Number(saturation) });
            setRunMs(performance.now() - t0);
            drawRgb(outCanvasRef.current, r.width, r.height, r.data);
            setStatus('idle');
        } catch (e) { setError(`colorize failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Image colorization (DDColor paper tiny)</h2>
            <p className="label">
                <code>tegmentum:ai/colorize#colorize</code> — grayscale image → predicted AB chroma in Lab space,
                recomposed with the source L channel.  Shipped under third-batch Item T1.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load DDColor')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row inline">
                <input type="file" accept="image/*" onChange={handleFile} />
                <label>Saturation <input type="range" min="0" max="1" step="0.05" value={saturation}
                    onChange={(e) => setSaturation(e.target.value)} /> {saturation}</label>
                <button onClick={runColorize} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Colorizing…' : 'Colorize'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            <div className="row" style={{ display: 'flex', gap: '1rem', flexWrap: 'wrap' }}>
                <div>
                    <div className="label">Input</div>
                    <canvas ref={inputCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc', filter: 'grayscale(1)' }} />
                </div>
                <div>
                    <div className="label">Colorized</div>
                    <canvas ref={outCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc' }} />
                </div>
            </div>
        </div>
    );
}
