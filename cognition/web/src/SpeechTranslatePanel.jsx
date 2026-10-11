// Speech translation panel — closes third-batch Item T8.
// Whisper transcribe → T5 translate.  Mic recording or audio file.

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';

const WHISPER_REF = 'openai/whisper-tiny.en';
const T5_REF = 'Xenova/t5-small';

const LANG_PAIRS = [
    { to: 'French',   label: 'EN → French' },
    { to: 'German',   label: 'EN → German' },
    { to: 'Spanish',  label: 'EN → Spanish' },
    { to: 'Romanian', label: 'EN → Romanian' },
];

export default function SpeechTranslatePanel() {
    const [toLang, setToLang] = useState('French');
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [whisper, setWhisper] = useState(null);
    const [t5, setT5] = useState(null);
    const [result, setResult] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const [sourceLabel, setSourceLabel] = useState('(no audio loaded)');
    const audioRef = useRef(null); // Uint8Array

    async function loadModels() {
        setError(''); setStatus('loading');
        try {
            setProgress('loading Whisper…');
            const w = await cognition.load({
                ref: WHISPER_REF,
                onProgress: (p) => setProgress(`whisper · ${p.phase}${p.path ? ' · ' + p.path.split('/').pop() : ''}`),
            });
            setWhisper(w);
            setProgress('loading T5…');
            const t = await cognition.load({
                ref: T5_REF,
                onProgress: (p) => setProgress(`t5 · ${p.phase}${p.path ? ' · ' + p.path.split('/').pop() : ''}`),
            });
            setT5(t);
            setProgress('ready');
            setStatus('idle');
        } catch (e) { setError(`load failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function handleFile(e) {
        const file = e.target.files?.[0];
        if (!file) return;
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            audioRef.current = bytes;
            setSourceLabel(`${file.name} (${(bytes.length / 1024).toFixed(0)} KB)`);
            setResult(null); setError('');
        } catch (err) { setError(`audio load failed: ${err.message ?? err}`); }
    }

    async function recordMic() {
        setError('');
        try {
            const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
            const rec = new MediaRecorder(stream, { mimeType: 'audio/webm' });
            const chunks = [];
            rec.ondataavailable = (e) => chunks.push(e.data);
            rec.start();
            setSourceLabel('recording… (5 s)');
            await new Promise((res) => setTimeout(res, 5000));
            rec.stop();
            await new Promise((res) => { rec.onstop = res; });
            stream.getTracks().forEach((t) => t.stop());
            const blob = new Blob(chunks, { type: 'audio/webm' });
            const bytes = new Uint8Array(await blob.arrayBuffer());
            audioRef.current = bytes;
            setSourceLabel(`mic recording (${(bytes.length / 1024).toFixed(0)} KB)`);
        } catch (err) { setError(`mic failed: ${err.message ?? err}`); }
    }

    async function runPipeline() {
        if (!whisper || !t5) { setError('load the models first'); return; }
        if (!audioRef.current) { setError('load an audio file or record first'); return; }
        setStatus('running'); setError(''); setResult(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const r = await cognition.speechTranslate(whisper, t5, audioRef.current, { to: toLang });
            setResult(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) { setError(`pipeline failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Speech translation (Whisper → T5)</h2>
            <p className="label">
                Composed pipeline: <code>cognition.transcribe(audio)</code> → <code>cognition.translate(model, text, {'{to}'})</code>.
                Zero new WIT; third-batch Item T8.
            </p>
            <div className="row inline">
                <button onClick={loadModels} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : ((whisper && t5) ? 'Reload' : 'Load Whisper + T5')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row inline">
                <input type="file" accept="audio/*" onChange={handleFile} />
                <button onClick={recordMic}>Record mic (5 s)</button>
                <span className="label">{sourceLabel}</span>
            </div>
            <div className="row inline">
                <label>Target language{' '}
                    <select value={toLang} onChange={(e) => setToLang(e.target.value)}>
                        {LANG_PAIRS.map((p) => <option key={p.to} value={p.to}>{p.label}</option>)}
                    </select>
                </label>
                <button onClick={runPipeline} disabled={!(whisper && t5) || status === 'running'}>
                    {status === 'running' ? 'Processing…' : 'Transcribe + translate'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            {result && (
                <>
                    <div className="row">
                        <label className="label" style={{ display: 'block' }}>Transcript (EN)</label>
                        <blockquote style={{ margin: 0, padding: '0.5rem', background: '#f6f6f6', borderLeft: '3px solid #90caf9' }}>
                            {result.transcript}
                        </blockquote>
                    </div>
                    <div className="row">
                        <label className="label" style={{ display: 'block' }}>Translation ({toLang})</label>
                        <blockquote style={{ margin: 0, padding: '0.5rem', background: '#f0f4ff', borderLeft: '3px solid #2962ff' }}>
                            {result.translation}
                        </blockquote>
                    </div>
                </>
            )}
        </div>
    );
}
