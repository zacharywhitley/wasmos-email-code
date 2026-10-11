// Whistle (Cactus Compute) ASR panel.  New Needle `.cact` runtime
// lane — not ORT / LiteRT / ExecuTorch / TVM / OpenVINO.  Blog:
// https://cactuscompute.com/blog/whistle.  HF: Cactus-Compute/whistle.
//
// Surfaces every Whistle-native output: transcript, detected language,
// per-word timings + confidences, time-to-first-token, decode rate,
// speech-embedding verb.  See
// docs/whistle-integration-plan-2026-10-09.md.

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';

const REF = 'Cactus-Compute/whistle';

const LANGUAGES = [
    { value: 'auto', label: 'Auto-detect' },
    { value: 'en',   label: 'English' },
    { value: 'de',   label: 'German' },
    { value: 'fr',   label: 'French' },
    { value: 'es',   label: 'Spanish' },
    { value: 'it',   label: 'Italian' },
    { value: 'nl',   label: 'Dutch' },
    { value: 'pl',   label: 'Polish' },
];

export default function WhistleRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [language, setLanguage] = useState('auto');
    const [keywordsText, setKeywordsText] = useState('');
    const [wordTimestamps, setWordTimestamps] = useState(true);
    const [audioDepth, setAudioDepth] = useState(0);
    const [result, setResult] = useState(null);
    const [embedding, setEmbedding] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const [sourceLabel, setSourceLabel] = useState('(no audio loaded)');
    const audioRef = useRef(null); // { pcm: Float32Array, sr: number }

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setResult(null); setEmbedding(null);
        try {
            const m = await cognition.load({
                ref: REF,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress(m.composedOk ? 'ready' : 'composed artifact pending (needle runtime)');
            setStatus('idle');
        } catch (e) { setError(`load failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function loadPcmFromFile(file) {
        const buf = await file.arrayBuffer();
        const ctx = new (window.AudioContext || window.webkitAudioContext)();
        const audio = await ctx.decodeAudioData(buf);
        const n = audio.length;
        const mono = new Float32Array(n);
        for (let ch = 0; ch < audio.numberOfChannels; ch++) {
            const data = audio.getChannelData(ch);
            for (let i = 0; i < n; i++) mono[i] += data[i];
        }
        if (audio.numberOfChannels > 0) {
            for (let i = 0; i < n; i++) mono[i] /= audio.numberOfChannels;
        }
        // Resample to 16kHz if needed.
        if (audio.sampleRate !== 16000) {
            const ratio = audio.sampleRate / 16000;
            const outN = Math.floor(n / ratio);
            const resampled = new Float32Array(outN);
            for (let i = 0; i < outN; i++) {
                const x = i * ratio;
                const x0 = Math.floor(x);
                const x1 = Math.min(n - 1, x0 + 1);
                const t = x - x0;
                resampled[i] = mono[x0] * (1 - t) + mono[x1] * t;
            }
            return { pcm: resampled, sr: 16000 };
        }
        return { pcm: mono, sr: 16000 };
    }

    async function handleFile(e) {
        const file = e.target.files?.[0];
        if (!file) return;
        try {
            audioRef.current = await loadPcmFromFile(file);
            setSourceLabel(`${file.name} · ${(audioRef.current.pcm.length / 16000).toFixed(2)}s @ 16 kHz`);
            setResult(null); setEmbedding(null); setError('');
        } catch (err) { setError(`audio load failed: ${err.message ?? err}`); }
    }

    async function recordMic() {
        setError('');
        try {
            const stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, sampleRate: 16000 } });
            const ctx = new (window.AudioContext || window.webkitAudioContext)({ sampleRate: 16000 });
            const source = ctx.createMediaStreamSource(stream);
            const processor = ctx.createScriptProcessor(4096, 1, 1);
            const chunks = [];
            processor.onaudioprocess = (e) => chunks.push(e.inputBuffer.getChannelData(0).slice());
            source.connect(processor);
            processor.connect(ctx.destination);
            setSourceLabel('recording… (5 s)');
            await new Promise((res) => setTimeout(res, 5000));
            processor.disconnect(); source.disconnect(); stream.getTracks().forEach((t) => t.stop());
            let total = 0;
            for (const c of chunks) total += c.length;
            const pcm = new Float32Array(total);
            let off = 0;
            for (const c of chunks) { pcm.set(c, off); off += c.length; }
            audioRef.current = { pcm, sr: ctx.sampleRate };
            setSourceLabel(`mic · ${(total / ctx.sampleRate).toFixed(2)}s @ ${ctx.sampleRate} Hz`);
        } catch (err) { setError(`mic failed: ${err.message ?? err}`); }
    }

    async function runTranscribe() {
        if (!model) { setError('load the model first'); return; }
        if (!audioRef.current) { setError('load audio or record first'); return; }
        setStatus('running'); setError(''); setResult(null); setEmbedding(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const audio = {
                samples: Array.from(audioRef.current.pcm),
                sampleRate: audioRef.current.sr,
                channels: 1,
            };
            const keywords = keywordsText.split(',').map((s) => s.trim()).filter(Boolean);
            const r = await model.transcribe(audio, {
                language: language === 'auto' ? undefined : language,
                keywords: keywords.length ? keywords : undefined,
                wordTimestamps,
                audioDepth: Number(audioDepth) || 0,
            });
            setResult(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) { setError(`transcribe failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function runEmbed() {
        if (!model) { setError('load the model first'); return; }
        if (!audioRef.current) { setError('load audio or record first'); return; }
        setStatus('running'); setError(''); setEmbedding(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const audio = {
                samples: Array.from(audioRef.current.pcm),
                sampleRate: audioRef.current.sr,
                channels: 1,
            };
            const e = await model.embedSpeech(audio);
            setEmbedding({ length: e.length, preview: Array.from(e.slice(0, 8)) });
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) { setError(`embed failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Whistle (Cactus Compute · 16.9 MB CPU)</h2>
            <p className="label">
                16.9 MB `.cact` bundle through Cactus's Needle engine — ~9× smaller + ~7× lower first-token
                latency than Whisper base.  Rich output: word timestamps, detected language, decode-rate
                telemetry, speech embedding.  New host primitive <code>host:needle-runtime</code>; browser-side
                composed artifact pending the native satisfier.  See
                <code> docs/whistle-integration-plan-2026-10-09.md</code>.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load Whistle')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row inline">
                <input type="file" accept="audio/*" onChange={handleFile} />
                <button onClick={recordMic}>Record mic (5 s)</button>
                <span className="label">{sourceLabel}</span>
            </div>
            <div className="row inline">
                <label>Language{' '}
                    <select value={language} onChange={(e) => setLanguage(e.target.value)}>
                        {LANGUAGES.map((l) => <option key={l.value} value={l.value}>{l.label}</option>)}
                    </select>
                </label>
                <label>Audio depth <input type="number" min="0" max="8" value={audioDepth}
                    onChange={(e) => setAudioDepth(e.target.value)} style={{ width: '4rem' }} />
                    <span className="label" style={{ fontSize: '0.75em' }}> (0 = full 8-layer)</span>
                </label>
                <label><input type="checkbox" checked={wordTimestamps} onChange={(e) => setWordTimestamps(e.target.checked)} /> Word timestamps</label>
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>Keyword biasing (comma-separated)</label>
                <input type="text" value={keywordsText} onChange={(e) => setKeywordsText(e.target.value)}
                    placeholder="brand names, acronyms, domain vocab…" style={{ width: '100%' }} />
            </div>
            <div className="row inline">
                <button onClick={runTranscribe} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Transcribing…' : 'Transcribe'}
                </button>
                <button onClick={runEmbed} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Embedding…' : 'Embed speech'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            {result && (
                <>
                    <div className="row inline" style={{ gap: '1rem' }}>
                        <span className="label">Language: <strong>{result.detectedLanguage || '(none)'}</strong></span>
                        <span className="label">TTFT: {result.timeToFirstTokenMs ?? '?'} ms</span>
                        <span className="label">Decode: {result.decoderTokensPerSecond?.toFixed?.(1) ?? '?'} tok/s</span>
                    </div>
                    <div className="row">
                        <label className="label" style={{ display: 'block' }}>Transcript</label>
                        <blockquote style={{ margin: 0, padding: '0.5rem', background: '#f6f6f6', borderLeft: '3px solid #2962ff' }}>
                            {result.text || '(empty)'}
                        </blockquote>
                    </div>
                    {Array.isArray(result.words) && result.words.length > 0 && (
                        <div className="row">
                            <label className="label" style={{ display: 'block' }}>Word timeline</label>
                            <div style={{ display: 'flex', flexWrap: 'wrap', gap: '0.25rem', lineHeight: '1.8' }}>
                                {result.words.map((w, i) => (
                                    <span key={i} title={`${w.startMs}–${w.endMs} ms · ${(w.probability * 100).toFixed(1)}%`}
                                        style={{
                                            background: `rgba(41, 98, 255, ${Math.max(0.1, w.probability).toFixed(2)})`,
                                            color: w.probability > 0.6 ? '#fff' : '#000',
                                            padding: '2px 6px',
                                            borderRadius: '3px',
                                            fontFamily: 'system-ui, sans-serif',
                                        }}>
                                        {w.text}
                                    </span>
                                ))}
                            </div>
                        </div>
                    )}
                </>
            )}

            {embedding && (
                <div className="row">
                    <label className="label" style={{ display: 'block' }}>Speech embedding ({embedding.length}-d)</label>
                    <pre style={{ background: '#f6f6f6', padding: '0.5rem', fontSize: '0.8em', overflow: 'auto' }}>
                        [{embedding.preview.map((v) => v.toFixed(4)).join(', ')}, …]
                    </pre>
                </div>
            )}
        </div>
    );
}
