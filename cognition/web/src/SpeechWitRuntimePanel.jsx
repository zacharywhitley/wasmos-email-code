// Speech (Inflect TTS) through the Wit-components path with real
// OPFS voice-data staging — see Phase 2.b of
// docs/model-lifecycle-plan-2026-10-03.md.
//
// Flow:
//   1. One-shot stage ~117 espeak-ng-data files + 3 inflect-nano
//      files into navigator.storage.getDirectory() under
//      /cognition-speech-wit/{espeak-ng-data,models/inflect-nano}.
//      Persists across page loads; a localStorage flag guards against
//      re-staging on warm reloads.
//   2. Open the two top-level OPFS directory handles.
//   3. Call cognition.speech({preopens: [...]}).synth(text) — the
//      guest reads voice data via wasi:filesystem, routed through
//      wasi_browser_fs → wasmos:browser/opfs → the JS seam → real
//      navigator.storage APIs.
//   4. Convert returned f32 samples to WAV for playback.

import React, { useEffect, useRef, useState } from 'react';
import { getSpeechWitService } from './runtime/speech-wit.js';
import espeakDataManifest from './runtime/espeak-data-manifest.json';
import { pcmToWav } from './wav.js';

const OPFS_ROOT_NAME = 'cognition-speech-wit';
const STAGED_FLAG = 'cognition-speech-wit-staged-v1';
const ESPEAK_BASE_URL = '/espeak-ng-data';
const INFLECT_BASE_URL = '/models/inflect-nano';
const INFLECT_FILES = ['encoder.onnx', 'decoder.onnx', 'config.json'];

const DEFAULT_TEXT = 'A small voice can still have something meaningful to say.';
const SAMPLE_RATE = 22050; // Inflect/Piper default

async function _getOrCreateDir(parent, name, create = true) {
    return parent.getDirectoryHandle(name, { create });
}

async function _getOrCreateDirPath(root, pathSegments, create = true) {
    let dir = root;
    for (const seg of pathSegments) {
        if (!seg) continue;
        dir = await dir.getDirectoryHandle(seg, { create });
    }
    return dir;
}

async function _writeOpfsFile(parentDir, filename, bytes) {
    const fileHandle = await parentDir.getFileHandle(filename, { create: true });
    const writable = await fileHandle.createWritable();
    await writable.write(bytes);
    await writable.close();
}

async function _stageFile(root, relPath, baseUrl, onProgress) {
    const parts = relPath.split('/').filter(Boolean);
    const filename = parts.pop();
    const parent = parts.length > 0 ? await _getOrCreateDirPath(root, parts) : root;
    const url = `${baseUrl}/${relPath}`;
    onProgress?.(relPath);
    const resp = await fetch(url);
    if (!resp.ok) throw new Error(`fetch ${url}: ${resp.status}`);
    const bytes = new Uint8Array(await resp.arrayBuffer());
    await _writeOpfsFile(parent, filename, bytes);
}

async function stageSpeechOpfs({ onProgress, forceRestage = false } = {}) {
    const storage = await navigator.storage.getDirectory();
    const rootDir = await _getOrCreateDir(storage, OPFS_ROOT_NAME);
    const espeakDir = await _getOrCreateDir(rootDir, 'espeak-ng-data');
    const modelsDir = await _getOrCreateDir(rootDir, 'models');
    const inflectDir = await _getOrCreateDir(modelsDir, 'inflect-nano');

    const alreadyStaged = !forceRestage && localStorage.getItem(STAGED_FLAG) === '1';
    if (!alreadyStaged) {
        const totalFiles = espeakDataManifest.files.length + INFLECT_FILES.length;
        let i = 0;
        for (const rel of espeakDataManifest.files) {
            i++;
            onProgress?.({ phase: 'espeak', file: rel, i, total: totalFiles });
            await _stageFile(espeakDir, rel, ESPEAK_BASE_URL);
        }
        for (const rel of INFLECT_FILES) {
            i++;
            onProgress?.({ phase: 'inflect', file: rel, i, total: totalFiles });
            await _stageFile(inflectDir, rel, INFLECT_BASE_URL);
        }
        localStorage.setItem(STAGED_FLAG, '1');
    }

    return { espeakDir, inflectDir };
}

async function clearStaging() {
    const storage = await navigator.storage.getDirectory();
    try { await storage.removeEntry(OPFS_ROOT_NAME, { recursive: true }); } catch { /* missing is fine */ }
    localStorage.removeItem(STAGED_FLAG);
}

function samplesToWavBlob(samplesF32, sampleRate) {
    const int16 = new Int16Array(samplesF32.length);
    for (let i = 0; i < samplesF32.length; i++) {
        const s = Math.max(-1, Math.min(1, samplesF32[i]));
        int16[i] = s < 0 ? s * 0x8000 : s * 0x7fff;
    }
    const wav = pcmToWav(int16, sampleRate);
    return new Blob([wav], { type: 'audio/wav' });
}

export default function SpeechWitRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [stageProgress, setStageProgress] = useState({ i: 0, total: 0, file: '' });
    const [staged, setStaged] = useState(localStorage.getItem(STAGED_FLAG) === '1');
    const [text, setText] = useState(DEFAULT_TEXT);
    const [audioUrl, setAudioUrl] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const preopensRef = useRef(null);
    const audioRef = useRef(null);

    useEffect(() => () => {
        if (audioUrl) URL.revokeObjectURL(audioUrl);
    }, [audioUrl]);

    async function stageIfNeeded(forceRestage = false) {
        setStatus('staging'); setError(''); setProgress('');
        try {
            const dirs = await stageSpeechOpfs({
                onProgress: (p) => {
                    setStageProgress(p);
                    setProgress(`${p.phase} · ${p.i}/${p.total} · ${p.file}`);
                },
                forceRestage,
            });
            preopensRef.current = [
                { label: '/espeak-ng-data', dirHandle: dirs.espeakDir, writable: true },
                { label: '/models/inflect-nano', dirHandle: dirs.inflectDir, writable: false },
            ];
            setStaged(true);
            setStatus('idle');
            setProgress('staged — ready to synth');
            setStageProgress({ i: 0, total: 0, file: '' });
        } catch (e) {
            console.error('speech-wit: stage failed', e);
            setError(`stage failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function handleReset() {
        setStatus('resetting'); setError('');
        try {
            await clearStaging();
            preopensRef.current = null;
            setStaged(false);
            setProgress('cleared — click Stage to re-fetch');
            setStatus('idle');
        } catch (e) {
            setError(`reset failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function handleSynth() {
        if (!preopensRef.current) {
            // Open the already-staged OPFS dirs on first synth after
            // page load — localStorage says they exist but we haven't
            // opened the handles yet in this session.
            try {
                const dirs = await stageSpeechOpfs({ forceRestage: false });
                preopensRef.current = [
                    { label: '/espeak-ng-data', dirHandle: dirs.espeakDir, writable: true },
                    { label: '/models/inflect-nano', dirHandle: dirs.inflectDir, writable: false },
                ];
            } catch (e) {
                setError(`open OPFS failed: ${e.message ?? e}`);
                return;
            }
        }
        setStatus('synthesizing'); setError(''); setAudioUrl(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const svc = await getSpeechWitService();
            await svc.configure({ preopens: preopensRef.current });
            const audio = await svc.synth(text);
            const ms = performance.now() - t0;
            const samples = audio.samples instanceof Float32Array
                ? audio.samples
                : Float32Array.from(audio.samples);
            const sampleRate = Number(audio.sampleRate ?? SAMPLE_RATE);
            const wavBlob = samplesToWavBlob(samples, sampleRate);
            const url = URL.createObjectURL(wavBlob);
            setAudioUrl(url);
            setRunMs(ms);
            setStatus('idle');
            setProgress(`synthesized ${samples.length} samples @ ${sampleRate} Hz · ${ms.toFixed(0)} ms`);
        } catch (e) {
            console.error('speech-wit: synth failed', e);
            setError(`synth failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Speech (Inflect TTS, WIT path)</h2>
            <p className="label">
                End-to-end Inflect TTS through <code>speech.wit-composed.wasm</code>. Voice data
                (<code>espeak-ng-data</code>, ~1.3 MB, 113 files) and the inflect-nano model
                (<code>encoder.onnx</code> + <code>decoder.onnx</code> + <code>config.json</code>) are
                staged into real OPFS once (persists across page loads) and exposed to the guest as
                writable WASI preopens via <code>wasmos:browser/opfs</code>. The composed
                <code>wasi_browser_fs</code> translates <code>wasi:filesystem</code> → the JS seam → OPFS.
            </p>

            <div className="row inline">
                <button onClick={() => stageIfNeeded(false)} disabled={status === 'staging'}>
                    {staged ? 'Re-open OPFS dirs' : 'Stage voice data to OPFS'}
                </button>
                <button onClick={() => stageIfNeeded(true)} disabled={status === 'staging'}>
                    Force re-stage
                </button>
                <button onClick={handleReset} disabled={status === 'staging'}>
                    Clear OPFS
                </button>
                <span className="label">
                    staged: {staged ? 'yes' : 'no'}
                    {stageProgress.total > 0 && ` · ${stageProgress.i}/${stageProgress.total}`}
                </span>
            </div>

            <div className="row">
                <label className="label" style={{ display: 'block' }}>Text</label>
                <textarea rows={3} value={text} onChange={(e) => setText(e.target.value)} style={{ width: '100%' }} />
            </div>

            <div className="row inline">
                <button onClick={handleSynth} disabled={!staged || status === 'synthesizing'}>
                    {status === 'synthesizing' ? 'Synthesizing…' : 'Synth'}
                </button>
                {runMs != null && <span className="label">{progress}</span>}
            </div>

            {progress && !runMs && <div className="row label">{progress}</div>}
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            {audioUrl && (
                <div className="row">
                    <audio ref={audioRef} controls src={audioUrl} style={{ width: '100%' }} />
                </div>
            )}
        </div>
    );
}
