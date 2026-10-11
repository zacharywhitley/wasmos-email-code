// Whisper (tiny.en) speech-to-text through the Wit-components path.
// Panel uses OfflineAudioContext to decode an uploaded audio file
// (WAV / MP3 / WebM / FLAC — anything Web Audio understands) into
// mono 16 kHz Float32 samples, then hands them to
// `cognition.load('Xenova/whisper-tiny.en').transcribe(samples, opts)`.

import React, { useEffect, useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { metrics, formatRun } from './runtime/metrics.js';

const REF = 'Xenova/whisper-tiny.en';
const TARGET_SAMPLE_RATE = 16000;

async function decodeToMono16k(file) {
    const buf = await file.arrayBuffer();
    // First decode at the file's native rate (OfflineAudioContext
    // can only resample inside render); use the Web Audio decoder.
    const AC = window.OfflineAudioContext || window.webkitOfflineAudioContext;
    // Native-rate decode via AudioContext, then resample via Offline.
    const probe = new (window.AudioContext || window.webkitAudioContext)();
    let audio;
    try {
        audio = await probe.decodeAudioData(buf.slice(0));
    } finally {
        probe.close?.();
    }
    const nativeRate = audio.sampleRate;
    const nativeDur = audio.duration;
    const outLength = Math.ceil(nativeDur * TARGET_SAMPLE_RATE);
    const offline = new AC(1, outLength, TARGET_SAMPLE_RATE);
    const src = offline.createBufferSource();
    src.buffer = audio;
    src.connect(offline.destination);
    src.start();
    const resampled = await offline.startRendering();
    return {
        samples: resampled.getChannelData(0).slice(), // detach from the AudioBuffer
        durationSec: resampled.duration,
        nativeRate,
    };
}

export default function WhisperRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [audioInfo, setAudioInfo] = useState(null);
    const [text, setText] = useState('');
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const [lastRun, setLastRun] = useState(null);
    const [audioUrl, setAudioUrl] = useState(null);
    const [recording, setRecording] = useState(false);
    const samplesRef = useRef(null);
    const recorderRef = useRef(null);
    const recordedChunksRef = useRef([]);

    useEffect(() => metrics.subscribe(() => setLastRun(metrics.lastRun())), []);
    useEffect(() => () => { if (audioUrl) URL.revokeObjectURL(audioUrl); }, [audioUrl]);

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
            console.error('whisper: load failed', e);
            setError(`load failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function handleFile(e) {
        const file = e.target.files?.[0];
        if (!file) return;
        await ingestAudioFile(file);
    }

    async function ingestAudioFile(file) {
        setText(''); setRunMs(null); setError('');
        setStatus('decoding'); setProgress('decoding audio…');
        try {
            if (audioUrl) URL.revokeObjectURL(audioUrl);
            setAudioUrl(URL.createObjectURL(file));
            const t0 = performance.now();
            const info = await decodeToMono16k(file);
            samplesRef.current = info.samples;
            setAudioInfo({ ...info, decodeMs: performance.now() - t0, sizeBytes: file.size });
            setProgress(`decoded ${info.samples.length.toLocaleString()} samples @ ${TARGET_SAMPLE_RATE} Hz (${info.durationSec.toFixed(1)} s, native rate ${info.nativeRate} Hz)`);
            setStatus('idle');
        } catch (err) {
            console.error('whisper: decode failed', err);
            setError(`audio decode failed: ${err.message ?? err}`);
            setStatus('error');
        }
    }

    async function startRecording() {
        setError('');
        try {
            const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
            const mimeType = MediaRecorder.isTypeSupported('audio/webm;codecs=opus')
                ? 'audio/webm;codecs=opus'
                : (MediaRecorder.isTypeSupported('audio/webm') ? 'audio/webm' : '');
            const rec = new MediaRecorder(stream, mimeType ? { mimeType } : undefined);
            recordedChunksRef.current = [];
            rec.ondataavailable = (ev) => {
                if (ev.data?.size > 0) recordedChunksRef.current.push(ev.data);
            };
            rec.onstop = async () => {
                stream.getTracks().forEach((t) => t.stop());
                const blob = new Blob(recordedChunksRef.current, { type: mimeType || 'audio/webm' });
                const file = new File([blob], `mic-${Date.now()}.webm`, { type: blob.type });
                await ingestAudioFile(file);
            };
            recorderRef.current = rec;
            rec.start();
            setRecording(true);
            setProgress('recording…');
        } catch (e) {
            console.error('whisper: mic failed', e);
            setError(`mic failed: ${e.message ?? e}`);
        }
    }

    function stopRecording() {
        try { recorderRef.current?.stop(); } catch { /* no-op */ }
        recorderRef.current = null;
        setRecording(false);
    }

    async function runTranscribe() {
        if (!model) { setError('load the model first'); return; }
        if (!samplesRef.current) { setError('choose an audio file first'); return; }
        setStatus('running'); setError(''); setText(''); setRunMs(null);
        const t0 = performance.now();
        try {
            const r = await model.transcribe(samplesRef.current, {});
            setText(r.text ?? '');
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) {
            console.error('whisper: run failed', e);
            setError(`transcribe failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Transcribe (Whisper tiny.en · WIT path)</h2>
            <p className="label">
                openai/whisper-tiny.en through <code>transcribe-whisper.wit-composed.wasm</code>.
                Panel decodes the uploaded audio to mono 16 kHz Float32 (<code>OfflineAudioContext</code>)
                and hands it to <code>model.transcribe(samples)</code>.  Quantized encoder+decoder (~40 MB total).
            </p>

            <div className="row">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load model')}
                </button>
                <span className="label">{progress}</span>
            </div>

            <div className="row inline">
                <input type="file" accept="audio/*" onChange={handleFile} disabled={status === 'decoding' || recording} />
                {!recording ? (
                    <button onClick={startRecording} disabled={status === 'decoding'}>
                        🎤 Record
                    </button>
                ) : (
                    <button onClick={stopRecording} style={{ background: '#c42b2b', color: 'white' }}>
                        ■ Stop recording
                    </button>
                )}
            </div>

            {audioUrl && (
                <div className="row">
                    <audio controls src={audioUrl} style={{ width: '100%' }} />
                </div>
            )}

            <div className="row inline">
                <button onClick={runTranscribe} disabled={!model || !audioInfo || status === 'running'}>
                    {status === 'running' ? 'Transcribing…' : 'Transcribe'}
                </button>
                {audioInfo && (
                    <span className="label">
                        {audioInfo.durationSec.toFixed(1)} s @ {TARGET_SAMPLE_RATE} Hz · decoded in {audioInfo.decodeMs.toFixed(0)} ms
                    </span>
                )}
                {runMs != null && (
                    <span className="label">· transcribed in {runMs.toFixed(0)} ms</span>
                )}
            </div>

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            {text && (
                <div className="row">
                    <div className="label">transcription</div>
                    <textarea readOnly value={text} rows={6}
                        style={{ width: '100%', fontFamily: 'system-ui, sans-serif', fontSize: '1em' }} />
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
