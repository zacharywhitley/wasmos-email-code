// Extractive QA panel — closes second-batch Item N3.

import React, { useState } from 'react';
import { cognition } from './runtime/cognition.js';

const REF = 'Xenova/distilbert-base-cased-distilled-squad';

const DEFAULT_CONTEXT = `WebAssembly (abbreviated Wasm) is a binary instruction format for a stack-based virtual machine. Wasm is designed as a portable compilation target for programming languages, enabling deployment on the web for client and server applications. It was first released in 2017 by the W3C's WebAssembly Working Group. The format aims to execute at near-native speed by taking advantage of common hardware capabilities available on a wide range of platforms.`;

const DEFAULT_QUESTION = 'When was WebAssembly first released?';

export default function QaRuntimePanel() {
    const [question, setQuestion] = useState(DEFAULT_QUESTION);
    const [context, setContext] = useState(DEFAULT_CONTEXT);
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [answer, setAnswer] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setAnswer(null);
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

    async function runAsk() {
        if (!model) { setError('load the model first'); return; }
        setStatus('running'); setError(''); setAnswer(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const r = await model.ask(question, context);
            setAnswer(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) { setError(`ask failed: ${e.message ?? e}`); setStatus('error'); }
    }

    // Render the context with the answer span highlighted.
    const highlighted = answer && answer.start < answer.end
        ? [
            context.slice(0, answer.start),
            <mark key="hit" style={{ background: '#fff176' }}>{context.slice(answer.start, answer.end)}</mark>,
            context.slice(answer.end),
        ]
        : context;

    return (
        <div className="panel">
            <h2>Extractive QA (DistilBERT-SQuAD)</h2>
            <p className="label">
                <code>tegmentum:ai/qa#ask</code> — pair-encodes <code>(question, context)</code>, forwards,
                picks the span with the highest <code>start_logit + end_logit</code>.  Second-batch Item N3.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load DistilBERT-SQuAD')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>Question</label>
                <input type="text" value={question} onChange={(e) => setQuestion(e.target.value)} style={{ width: '100%' }} />
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>Context</label>
                <textarea rows={6} value={context} onChange={(e) => setContext(e.target.value)} style={{ width: '100%' }} />
            </div>
            <div className="row inline">
                <button onClick={runAsk} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Searching…' : 'Ask'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            {answer && (
                <>
                    <div className="row">
                        <div className="label">Answer (score {answer.score.toFixed(2)})</div>
                        <blockquote style={{ fontSize: '1.1em', margin: 0, padding: '0.75rem', background: '#f6f6f6', borderLeft: '3px solid #2962ff' }}>
                            {answer.text || '(empty)'}
                        </blockquote>
                    </div>
                    <div className="row">
                        <div className="label">Highlighted context</div>
                        <div style={{ fontFamily: 'system-ui, sans-serif', lineHeight: 1.5 }}>{highlighted}</div>
                    </div>
                </>
            )}
        </div>
    );
}
