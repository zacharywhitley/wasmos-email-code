// Voice Activity Detection panel — real-time speech/silence
// classification through the Wit path.  Backed by webrtc-vad
// (libfvad) with WebRTC's standard aggressiveness levels.
//
// Mic input via navigator.mediaDevices.getUserMedia + AudioWorklet
// (fallback to ScriptProcessorNode on older browsers).  Each
// 10/20/30 ms frame is handed to detector.analyze(samples); the
// returned decision drives a running speech/silence trace.

import React, { useEffect, useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';

const TARGET_SAMPLE_RATE = 16000;
// WebRTC VAD accepts 10, 20, or 30 ms frames; use 20 ms = 320 samples @ 16 kHz.
const FRAME_SAMPLES = 320;

const DECISION_COLOR = {
    'quiet':              '#88a',
    'speech-started':     '#2a7',
    'speech-continuing':  '#2a7',
    'speech-ended':       '#faa',
};

export default function VadRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [detector, setDetector] = useState(null);
    const [aggressiveness, setAggressiveness] = useState(2);
    const [trace, setTrace] = useState([]); // last N decisions
    const [error, setError] = useState('');
    const [currentDecision, setCurrentDecision] = useState('—');
    const mediaStreamRef = useRef(null);
    const audioCtxRef = useRef(null);
    const nodeRef = useRef(null);
    const bufferRef = useRef(new Float32Array(0));

    useEffect(() => () => stopMic().catch(() => {}), []);

    async function initDetector() {
        setError(''); setStatus('loading');
        try {
            // Clean up any previous detector first (changing aggressiveness).
            if (detector) {
                try { detector.dispose(); } catch { /* no-op */ }
                setDetector(null);
            }
            const vad = await cognition.vad();
            const det = await vad.open({
                sampleRateHz: TARGET_SAMPLE_RATE,
                aggressiveness: Number(aggressiveness),
            });
            setDetector(det);
            setStatus('ready');
        } catch (e) {
            console.error('vad: init failed', e);
            setError(`init failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function startMic() {
        if (!detector) await initDetector();
        setError('');
        try {
            const stream = await navigator.mediaDevices.getUserMedia({
                audio: {
                    sampleRate: TARGET_SAMPLE_RATE,
                    channelCount: 1,
                    echoCancellation: true,
                    noiseSuppression: true,
                },
            });
            mediaStreamRef.current = stream;
            const AudioCtx = window.AudioContext || window.webkitAudioContext;
            const ctx = new AudioCtx({ sampleRate: TARGET_SAMPLE_RATE });
            audioCtxRef.current = ctx;
            const src = ctx.createMediaStreamSource(stream);
            // ScriptProcessorNode is deprecated but universally supported;
            // AudioWorklet would need a separate .js file served.  For a
            // demo this is sufficient and much simpler.
            const node = ctx.createScriptProcessor(4096, 1, 1);
            nodeRef.current = node;
            node.onaudioprocess = (ev) => {
                const input = ev.inputBuffer.getChannelData(0);
                // Append to the frame buffer; drain whole FRAME_SAMPLES chunks.
                const prev = bufferRef.current;
                const combined = new Float32Array(prev.length + input.length);
                combined.set(prev, 0);
                combined.set(input, prev.length);
                let off = 0;
                while (combined.length - off >= FRAME_SAMPLES) {
                    const frame = combined.subarray(off, off + FRAME_SAMPLES).slice();
                    off += FRAME_SAMPLES;
                    detector.analyze(Array.from(frame))
                        .then((decision) => {
                            setCurrentDecision(decision);
                            setTrace((prev) => {
                                const next = prev.length >= 160 ? prev.slice(1) : prev.slice();
                                next.push(decision);
                                return next;
                            });
                        })
                        .catch((err) => console.warn('vad analyze', err));
                }
                bufferRef.current = combined.subarray(off).slice();
            };
            src.connect(node);
            node.connect(ctx.destination); // required for ScriptProcessor to fire
            setStatus('listening');
        } catch (e) {
            console.error('vad: mic failed', e);
            setError(`mic failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function stopMic() {
        try { nodeRef.current?.disconnect(); } catch { /* no-op */ }
        try { audioCtxRef.current?.close(); } catch { /* no-op */ }
        try {
            mediaStreamRef.current?.getTracks().forEach((t) => t.stop());
        } catch { /* no-op */ }
        nodeRef.current = null;
        audioCtxRef.current = null;
        mediaStreamRef.current = null;
        bufferRef.current = new Float32Array(0);
        setStatus(detector ? 'ready' : 'idle');
    }

    return (
        <div className="panel">
            <h2>VAD (webrtc-vad · 20 ms @ 16 kHz)</h2>
            <p className="label">
                Real-time speech-vs-silence classification backed by libfvad (Chromium WebRTC VAD) through the
                <code> tegmentum:ai/voice-activity</code> WIT.  Mic frames arrive via
                <code> MediaStreamSource</code> → <code>ScriptProcessorNode</code> at 16 kHz, chunked to 20 ms
                windows (320 samples), each handed to <code>detector.analyze(frame)</code>.
            </p>

            <div className="row inline">
                <label>Aggressiveness{' '}
                    <select value={aggressiveness} onChange={(e) => setAggressiveness(e.target.value)}>
                        <option value={0}>0 (least aggressive)</option>
                        <option value={1}>1</option>
                        <option value={2}>2 (default)</option>
                        <option value={3}>3 (most aggressive)</option>
                    </select>
                </label>
                <button onClick={initDetector} disabled={status === 'listening'}>
                    {detector ? 'Reset detector' : 'Init detector'}
                </button>
                <button onClick={startMic} disabled={status === 'listening'}>
                    Start mic
                </button>
                <button onClick={stopMic} disabled={status !== 'listening'}>
                    Stop
                </button>
                <span className="label">status: {status}</span>
            </div>

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            <div className="row">
                <div className="label">current frame</div>
                <div style={{
                    padding: '0.3em 0.8em',
                    display: 'inline-block',
                    background: DECISION_COLOR[currentDecision] ?? '#999',
                    color: 'white',
                    fontFamily: 'system-ui, sans-serif',
                    borderRadius: '0.3em',
                }}>{currentDecision}</div>
            </div>

            <div className="row">
                <div className="label">recent frames (left = older · each cell = 20 ms)</div>
                <div style={{
                    display: 'flex', gap: '1px', height: '28px', background: '#eee',
                    border: '1px solid #ccc', overflow: 'hidden',
                }}>
                    {trace.map((d, i) => (
                        <div key={i} style={{
                            flex: 1,
                            background: DECISION_COLOR[d] ?? '#aaa',
                        }} title={d} />
                    ))}
                </div>
            </div>
        </div>
    );
}
