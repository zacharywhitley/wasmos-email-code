// Composed pipeline panel (second-batch N6).  Chains two already-
// shipped capabilities to show the composition story:
//
//   caption-then-translate       — image → caption → translated caption
//   ocr-then-translate           — image → OCR → translated text
//   transcribe-then-summarize    — audio → transcript → summary
//   transcribe-then-sentiment    — audio → transcript → sentiment
//   caption-then-sentiment       — image → caption → sentiment of caption
//
// Each recipe runs the two component calls sequentially and renders
// the intermediate + final result.

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { inferImageFormat, drawEncoded } from './_capability-panel-utils.js';

async function fileToMonoPcm16k(file) {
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
        return resampled;
    }
    return mono;
}

const RECIPES = {
    'caption-translate': {
        label: 'Describe image → Translate caption',
        inputKind: 'image',
        steps: [
            { label: 'Caption image',   call: 'caption' },
            { label: 'Translate',       call: 'translate', param: 'Spanish' },
        ],
    },
    'ocr-translate': {
        label: 'OCR image → Translate text',
        inputKind: 'image',
        steps: [
            { label: 'OCR',             call: 'ocr' },
            { label: 'Translate',       call: 'translate', param: 'Spanish' },
        ],
    },
    'caption-sentiment': {
        label: 'Describe image → Sentiment',
        inputKind: 'image',
        steps: [
            { label: 'Caption image',   call: 'caption' },
            { label: 'Analyze sentiment', call: 'sentiment' },
        ],
    },
    'caption-classify': {
        label: 'Describe image → Zero-shot text classify',
        inputKind: 'image',
        steps: [
            { label: 'Caption image',    call: 'caption' },
            { label: 'Classify as',      call: 'zero-shot-text-classify',
              param: 'photography, art, document, scenery, people, animals' },
        ],
    },
    // Whistle (Cactus) voice-tool-call recipes.  Whistle gives us
    // fast CPU-only ASR → feed the transcript into any text-side
    // capability.  See docs/whistle-integration-plan-2026-10-09.md §W9.
    'whistle-intent': {
        label: 'Whistle (voice) → Zero-shot intent classify',
        inputKind: 'audio',
        steps: [
            { label: 'Transcribe (Whistle)', call: 'whistle-transcribe' },
            { label: 'Classify intent',      call: 'zero-shot-text-classify',
              param: 'play music, stop playback, set a timer, ask question, change volume, lights on, lights off, cancel' },
        ],
    },
    'whistle-sentiment': {
        label: 'Whistle (voice) → Sentiment',
        inputKind: 'audio',
        steps: [
            { label: 'Transcribe (Whistle)', call: 'whistle-transcribe' },
            { label: 'Analyze sentiment',    call: 'sentiment' },
        ],
    },
    'whistle-translate': {
        label: 'Whistle (voice) → Translate',
        inputKind: 'audio',
        steps: [
            { label: 'Transcribe (Whistle)', call: 'whistle-transcribe' },
            { label: 'Translate',            call: 'translate', param: 'Spanish' },
        ],
    },
    'whistle-summarize': {
        label: 'Whistle (voice) → Summarize',
        inputKind: 'audio',
        steps: [
            { label: 'Transcribe (Whistle)', call: 'whistle-transcribe' },
            { label: 'Summarize',            call: 'summarize' },
        ],
    },
};

export default function ComposedPipelinePanel() {
    const [recipeId, setRecipeId] = useState('caption-translate');
    const [status, setStatus] = useState('idle');
    const [steps, setSteps] = useState([]);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const [audioLabel, setAudioLabel] = useState('(no audio loaded)');
    const inputCanvasRef = useRef(null);
    const fileRef = useRef(null);
    const audioRef = useRef(null); // Float32Array at 16kHz

    const recipe = RECIPES[recipeId];

    async function handleFile(e) {
        const file = e.target.files?.[0];
        if (!file) return;
        fileRef.current = file;
        try {
            if (recipe.inputKind === 'audio') {
                const pcm = await fileToMonoPcm16k(file);
                audioRef.current = pcm;
                setAudioLabel(`${file.name} · ${(pcm.length / 16000).toFixed(2)}s @ 16 kHz`);
            } else {
                const bytes = new Uint8Array(await file.arrayBuffer());
                await drawEncoded(inputCanvasRef.current, bytes);
            }
        } catch (err) { setError(`input load failed: ${err.message ?? err}`); }
    }

    async function recordMic() {
        setError('');
        try {
            const stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, sampleRate: 16000 } });
            const ctx = new (window.AudioContext || window.webkitAudioContext)({ sampleRate: 16000 });
            const source = ctx.createMediaStreamSource(stream);
            const processor = ctx.createScriptProcessor(4096, 1, 1);
            const chunks = [];
            processor.onaudioprocess = (ev) => chunks.push(ev.inputBuffer.getChannelData(0).slice());
            source.connect(processor);
            processor.connect(ctx.destination);
            setAudioLabel('recording… (5 s)');
            await new Promise((res) => setTimeout(res, 5000));
            processor.disconnect(); source.disconnect(); stream.getTracks().forEach((t) => t.stop());
            let total = 0;
            for (const c of chunks) total += c.length;
            const pcm = new Float32Array(total);
            let off = 0;
            for (const c of chunks) { pcm.set(c, off); off += c.length; }
            audioRef.current = pcm;
            setAudioLabel(`mic · ${(total / 16000).toFixed(2)}s @ 16 kHz`);
        } catch (err) { setError(`mic failed: ${err.message ?? err}`); }
    }

    async function runPipeline() {
        if (recipe.inputKind === 'image' && !fileRef.current) {
            setError('choose an image first'); return;
        }
        if (recipe.inputKind === 'audio' && !audioRef.current) {
            setError('load an audio file or record first'); return;
        }
        setStatus('running'); setError(''); setSteps([]); setRunMs(null);
        const t0 = performance.now();

        try {
            // Step 0: input setup.
            let intermediate = null;
            let imageInput = null;
            let audioInput = null;
            if (recipe.inputKind === 'image') {
                const bytes = new Uint8Array(await fileRef.current.arrayBuffer());
                imageInput = { data: bytes, format: inferImageFormat(fileRef.current) };
                intermediate = imageInput;
            } else if (recipe.inputKind === 'audio') {
                const pcm = audioRef.current;
                audioInput = {
                    samples: Array.from(pcm),
                    sampleRate: 16000,
                    channels: 1,
                };
                intermediate = audioInput;
            }

            const stepResults = [];
            for (let i = 0; i < recipe.steps.length; i++) {
                const step = recipe.steps[i];
                const stepT0 = performance.now();
                let out;
                switch (step.call) {
                    case 'caption':
                        out = await cognition.caption(imageInput);
                        break;
                    case 'whistle-transcribe': {
                        const result = await cognition.whistleTranscribe(audioInput, {});
                        out = typeof result === 'string'
                            ? result
                            : (result?.text ?? JSON.stringify(result));
                        break;
                    }
                    case 'ocr': {
                        // OCR returns per-region detections; join labels into text.
                        const ocrModel = await cognition.load({ ref: 'cognition://ocr/craft+trocr-small-printed' });
                        const regions = await ocrModel.recognize(imageInput);
                        out = Array.isArray(regions)
                            ? regions.map((r) => r.label ?? '').filter(Boolean).join('\n')
                            : String(regions);
                        break;
                    }
                    case 'translate': {
                        const genModel = await cognition.load({ ref: 'Xenova/t5-small' });
                        out = await cognition.translate(genModel, intermediate, { to: step.param });
                        break;
                    }
                    case 'sentiment':
                        out = await cognition.sentiment(intermediate);
                        break;
                    case 'summarize': {
                        const genModel = await cognition.load({ ref: 'Xenova/t5-small' });
                        out = await cognition.summarize(genModel, intermediate);
                        break;
                    }
                    case 'zero-shot-text-classify': {
                        const labels = step.param.split(',').map((s) => s.trim()).filter(Boolean);
                        out = await cognition.zeroShotTextClassify(intermediate, labels);
                        break;
                    }
                    default:
                        throw new Error(`unknown step call: ${step.call}`);
                }
                stepResults.push({
                    label: step.label,
                    output: out,
                    ms: performance.now() - stepT0,
                });
                intermediate = out;
                setSteps([...stepResults]);
            }
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) {
            setError(`pipeline failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    function renderOutput(step) {
        const o = step.output;
        if (Array.isArray(o)) {
            return (
                <ul style={{ margin: 0, paddingLeft: '1.2rem' }}>
                    {o.slice(0, 6).map((item, i) => (
                        <li key={i} style={{ fontFamily: 'monospace', fontSize: '0.9em' }}>
                            {typeof item === 'object' ? JSON.stringify(item) : String(item)}
                        </li>
                    ))}
                </ul>
            );
        }
        return <blockquote style={{ margin: 0, padding: '0.5rem', background: '#f6f6f6', borderLeft: '3px solid #2962ff' }}>{String(o)}</blockquote>;
    }

    return (
        <div className="panel">
            <h2>Composed pipeline (capability chaining)</h2>
            <p className="label">
                Chains two already-shipped capabilities end-to-end — shows how any <code>cognition.X</code>
                output feeds the next <code>cognition.Y</code> input without new WIT.  Second-batch Item N6.
                Downstream calls will surface <code>composed-artifact-pending</code> errors for capabilities
                whose composed <code>.wasm</code> hasn't landed yet.
            </p>
            <div className="row inline">
                <label>Recipe{' '}
                    <select value={recipeId} onChange={(e) => { setRecipeId(e.target.value); setSteps([]); }}>
                        {Object.entries(RECIPES).map(([id, r]) => <option key={id} value={id}>{r.label}</option>)}
                    </select>
                </label>
            </div>
            {recipe.inputKind === 'image' && (
                <>
                    <div className="row inline">
                        <input type="file" accept="image/*" onChange={handleFile} />
                        <button onClick={runPipeline} disabled={status === 'running'}>
                            {status === 'running' ? 'Running…' : 'Run pipeline'}
                        </button>
                        {runMs != null && <span className="label">· {runMs.toFixed(0)} ms total</span>}
                    </div>
                    <div className="row">
                        <canvas ref={inputCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc' }} />
                    </div>
                </>
            )}
            {recipe.inputKind === 'audio' && (
                <>
                    <div className="row inline">
                        <input type="file" accept="audio/*" onChange={handleFile} />
                        <button onClick={recordMic}>Record mic (5 s)</button>
                        <span className="label">{audioLabel}</span>
                    </div>
                    <div className="row inline">
                        <button onClick={runPipeline} disabled={status === 'running'}>
                            {status === 'running' ? 'Running…' : 'Run pipeline'}
                        </button>
                        {runMs != null && <span className="label">· {runMs.toFixed(0)} ms total</span>}
                    </div>
                </>
            )}
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            {steps.map((s, i) => (
                <div key={i} className="row">
                    <div className="label">
                        <strong>Step {i + 1}:</strong> {s.label} · {s.ms.toFixed(0)} ms
                    </div>
                    {renderOutput(s)}
                </div>
            ))}
        </div>
    );
}
