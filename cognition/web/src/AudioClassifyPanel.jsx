// Audio classification panel — closes second-batch Item N5.
// Mic recording or audio file upload → PCM → YAMNet classify.

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';

const REF = 'cognition://audio-classify/yamnet';

export default function AudioClassifyPanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [scores, setScores] = useState([]);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const [sourceLabel, setSourceLabel] = useState('(no audio loaded)');
    const pcmRef = useRef(null); // { pcm: Float32Array, sr: number }

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setScores([]);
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
        try {
            const buf = await file.arrayBuffer();
            const ctx = new (window.AudioContext || window.webkitAudioContext)();
            const audio = await ctx.decodeAudioData(buf);
            // Mix down to mono.
            const n = audio.length;
            const mono = new Float32Array(n);
            for (let ch = 0; ch < audio.numberOfChannels; ch++) {
                const data = audio.getChannelData(ch);
                for (let i = 0; i < n; i++) mono[i] += data[i];
            }
            if (audio.numberOfChannels > 0) {
                for (let i = 0; i < n; i++) mono[i] /= audio.numberOfChannels;
            }
            pcmRef.current = { pcm: mono, sr: audio.sampleRate };
            setSourceLabel(`${file.name} · ${(n / audio.sampleRate).toFixed(2)}s @ ${audio.sampleRate} Hz`);
            setError('');
        } catch (err) { setError(`audio decode failed: ${err.message ?? err}`); }
    }

    async function recordMic() {
        setError('');
        try {
            const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
            const ctx = new (window.AudioContext || window.webkitAudioContext)();
            const source = ctx.createMediaStreamSource(stream);
            const processor = ctx.createScriptProcessor(4096, 1, 1);
            const chunks = [];
            processor.onaudioprocess = (e) => chunks.push(e.inputBuffer.getChannelData(0).slice());
            source.connect(processor);
            processor.connect(ctx.destination);
            setSourceLabel('recording… (3 s)');
            await new Promise((res) => setTimeout(res, 3000));
            processor.disconnect(); source.disconnect(); stream.getTracks().forEach((t) => t.stop());
            let total = 0;
            for (const c of chunks) total += c.length;
            const pcm = new Float32Array(total);
            let off = 0;
            for (const c of chunks) { pcm.set(c, off); off += c.length; }
            pcmRef.current = { pcm, sr: ctx.sampleRate };
            setSourceLabel(`mic · ${(total / ctx.sampleRate).toFixed(2)}s @ ${ctx.sampleRate} Hz`);
        } catch (err) { setError(`mic failed: ${err.message ?? err}`); }
    }

    async function runClassify() {
        if (!model) { setError('load the model first'); return; }
        if (!pcmRef.current) { setError('load an audio file or record first'); return; }
        setStatus('running'); setError(''); setScores([]); setRunMs(null);
        const t0 = performance.now();
        try {
            const { pcm, sr } = pcmRef.current;
            const r = await model.classify(Array.from(pcm), sr, { topK: 10 });
            setScores(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) { setError(`classify failed: ${e.message ?? e}`); setStatus('error'); }
    }

    const maxScore = scores.reduce((m, s) => Math.max(m, s.score), 0);

    return (
        <div className="panel">
            <h2>Audio classification (YAMNet · 521 AudioSet classes)</h2>
            <p className="label">
                <code>tegmentum:ai/audio-classify#classify</code> — YAMNet TFLite via LiteRT lane.
                Takes 16 kHz mono PCM (resampled in-component if needed) and emits per-class scores.
                Second-batch Item N5.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load YAMNet')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row inline">
                <input type="file" accept="audio/*" onChange={handleFile} />
                <button onClick={recordMic}>Record mic (3 s)</button>
                <span className="label">{sourceLabel}</span>
            </div>
            <div className="row inline">
                <button onClick={runClassify} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Classifying…' : 'Classify audio'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            {scores.length > 0 && (
                <div className="row">
                    <div className="label">Top-10 classes</div>
                    {scores.map((s, i) => (
                        <div key={i} style={{ display: 'flex', alignItems: 'center', gap: '0.5rem', marginBottom: '2px' }}>
                            <span style={{ width: '12rem', fontFamily: 'monospace', fontSize: '0.85em' }}>{s.label}</span>
                            <div style={{ flex: 1, background: '#f0f0f0', height: '12px' }}>
                                <div style={{ width: `${(s.score / Math.max(0.001, maxScore)) * 100}%`, background: '#00897b', height: '100%' }} />
                            </div>
                            <span style={{ fontFamily: 'monospace', fontSize: '0.85em', width: '5rem', textAlign: 'right' }}>
                                {(s.score * 100).toFixed(2)}%
                            </span>
                        </div>
                    ))}
                </div>
            )}
        </div>
    );
}
