// Vela 2.0 — semantic-routing / decision-model panel.
// All five question types shipped: Choice / Noul / Set / Score / Span.
// Backbone is vllm-sr/Vela-2.0-0.3B (ModernBERT ONNX).  See
// docs/vela2-integration-plan-2026-10-09.md.

import React, { useState } from 'react';
import { cognition } from './runtime/cognition.js';

const REF = 'vllm-sr/Vela-2.0-0.3B';

const DEFAULT_STATE = {
    request: "Hi, I'm Tom Baker (tom.baker@example.com). What is the maximum daily dose of paracetamol for an adult?",
};
const DEFAULT_CHOICE_INSTRUCTIONS = 'Which subject area is this request about?';
const DEFAULT_CHOICE_LABELS = [
    { key: 'health', description: 'medicine, clinical practice, nutrition, ageing or sexual health' },
    { key: 'math',   description: 'arithmetic, algebra, geometry, statistics or other mathematics' },
    { key: 'other',  description: 'a subject that fits none of the listed areas' },
];
const DEFAULT_NOUL_INSTRUCTIONS = 'Does this request contain personal information?';
const DEFAULT_SET_INSTRUCTIONS = 'Which issues does the customer report?';
const DEFAULT_SET_LABELS = [
    { key: 'billing',  description: 'payments, charges, refunds or invoices' },
    { key: 'shipping', description: 'delivery of an order or a parcel' },
    { key: 'login',    description: 'signing in, passwords or account access' },
];
const DEFAULT_SCORE_INSTRUCTIONS = 'How urgent is this request?';
const DEFAULT_SCORE_LEVELS = ['Routine', 'Needs prompt attention', 'Critical'];
const DEFAULT_SPAN_INSTRUCTIONS = 'Label the personal information in this request.';
const DEFAULT_SPAN_LABELS = [
    { key: 'name',  description: 'a person\'s name' },
    { key: 'email', description: 'an email address' },
    { key: 'phone', description: 'a phone number' },
];

function LabelsEditor({ labels, setLabels }) {
    return (
        <div className="row" style={{ display: 'flex', flexDirection: 'column', gap: '0.25rem' }}>
            {labels.map((lab, i) => (
                <div key={i} style={{ display: 'flex', gap: '0.5rem', alignItems: 'center' }}>
                    <input value={lab.key} onChange={(e) => {
                        const next = [...labels]; next[i] = { ...lab, key: e.target.value }; setLabels(next);
                    }} style={{ width: '8rem', fontFamily: 'monospace', fontSize: '0.85em' }} />
                    <input value={lab.description} onChange={(e) => {
                        const next = [...labels]; next[i] = { ...lab, description: e.target.value }; setLabels(next);
                    }} style={{ flex: 1, fontSize: '0.85em' }} />
                    <button onClick={() => setLabels(labels.filter((_, j) => j !== i))}>×</button>
                </div>
            ))}
            <div>
                <button onClick={() => setLabels([...labels, { key: '', description: '' }])}>+ label</button>
            </div>
        </div>
    );
}

export default function Vela2Panel() {
    const [tab, setTab] = useState('choice');
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [request, setRequest] = useState(DEFAULT_STATE.request);
    const [over, setOver] = useState('request');

    // Choice state
    const [choiceInstructions, setChoiceInstructions] = useState(DEFAULT_CHOICE_INSTRUCTIONS);
    const [choiceLabels, setChoiceLabels] = useState(DEFAULT_CHOICE_LABELS);
    const [choiceResult, setChoiceResult] = useState(null);

    // Noul state
    const [noulInstructions, setNoulInstructions] = useState(DEFAULT_NOUL_INSTRUCTIONS);
    const [noulResult, setNoulResult] = useState(null);

    // Set state
    const [setInstructions, setSetInstructions] = useState(DEFAULT_SET_INSTRUCTIONS);
    const [setLabelsVal, setSetLabels] = useState(DEFAULT_SET_LABELS);
    const [setThreshold, setSetThreshold] = useState('');
    const [setResult, setSetResult] = useState(null);

    // Score state
    const [scoreInstructions, setScoreInstructions] = useState(DEFAULT_SCORE_INSTRUCTIONS);
    const [scoreLevels, setScoreLevels] = useState(DEFAULT_SCORE_LEVELS);
    const [scoreResult, setScoreResult] = useState(null);

    // Span state
    const [spanInstructions, setSpanInstructions] = useState(DEFAULT_SPAN_INSTRUCTIONS);
    const [spanLabelsVal, setSpanLabels] = useState(DEFAULT_SPAN_LABELS);
    const [spanThreshold, setSpanThreshold] = useState('');
    const [spanResult, setSpanResult] = useState(null);

    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');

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

    const state = { request, context: null, answer: null };

    async function runChoice() {
        if (!model) { setError('load the model first'); return; }
        setStatus('running'); setError(''); setChoiceResult(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const r = await model.choice(state, choiceInstructions, over, choiceLabels);
            setChoiceResult(r); setRunMs(performance.now() - t0); setStatus('idle');
        } catch (e) { setError(`choice failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function runNoul() {
        if (!model) { setError('load the model first'); return; }
        setStatus('running'); setError(''); setNoulResult(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const p = await model.noul(state, noulInstructions, over);
            setNoulResult(p); setRunMs(performance.now() - t0); setStatus('idle');
        } catch (e) { setError(`noul failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function runSet() {
        if (!model) { setError('load the model first'); return; }
        setStatus('running'); setError(''); setSetResult(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const thr = setThreshold === '' ? null : Number(setThreshold);
            const r = await model.set(state, setInstructions, over, setLabelsVal, thr);
            setSetResult(r); setRunMs(performance.now() - t0); setStatus('idle');
        } catch (e) { setError(`set failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function runScore() {
        if (!model) { setError('load the model first'); return; }
        setStatus('running'); setError(''); setScoreResult(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const r = await model.score(state, scoreInstructions, over, scoreLevels);
            setScoreResult(r); setRunMs(performance.now() - t0); setStatus('idle');
        } catch (e) { setError(`score failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function runSpan() {
        if (!model) { setError('load the model first'); return; }
        setStatus('running'); setError(''); setSpanResult(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const thr = spanThreshold === '' ? null : Number(spanThreshold);
            const r = await model.span(state, spanInstructions, over, spanLabelsVal, thr);
            setSpanResult(r); setRunMs(performance.now() - t0); setStatus('idle');
        } catch (e) { setError(`span failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Vela 2.0 (semantic router · decision model)</h2>
            <p className="label">
                <code>tegmentum:ai/vela2-decide</code> — vllm-sr/Vela-2.0-0.3B is a 22-layer
                ModernBERT encoder (apache-2.0, multilingual, 8K-32K context).  Supply a
                state + instructions + labels; the model picks a choice, scores yes/no, or
                selects a label set.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load Vela 2.0 (0.3B)')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>State · request</label>
                <textarea rows={3} value={request} onChange={(e) => setRequest(e.target.value)}
                    style={{ width: '100%' }} />
            </div>
            <div className="row inline">
                <label className="label">Target field</label>
                <select value={over} onChange={(e) => setOver(e.target.value)}>
                    <option value="request">request</option>
                    <option value="context">context</option>
                    <option value="answer">answer</option>
                </select>
            </div>
            <div className="row inline" style={{ gap: '0.5rem' }}>
                {['choice', 'noul', 'set', 'score', 'span'].map(k => (
                    <button key={k}
                        onClick={() => setTab(k)}
                        style={{ fontWeight: tab === k ? 'bold' : 'normal' }}>
                        {k}
                    </button>
                ))}
            </div>

            {tab === 'choice' && (
                <>
                    <div className="row">
                        <label className="label" style={{ display: 'block' }}>Choice instructions</label>
                        <input value={choiceInstructions} onChange={(e) => setChoiceInstructions(e.target.value)}
                            style={{ width: '100%' }} />
                    </div>
                    <div className="row">
                        <div className="label">Labels</div>
                        <LabelsEditor labels={choiceLabels} setLabels={setChoiceLabels} />
                    </div>
                    <div className="row inline">
                        <button onClick={runChoice} disabled={!model || status === 'running'}>
                            {status === 'running' ? 'Running…' : 'Run choice'}
                        </button>
                        {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
                    </div>
                    {choiceResult && (
                        <div className="row">
                            <div className="label">
                                choice = <b>{choiceResult.choice}</b> · confidence = {choiceResult.confidence.toFixed(3)}
                            </div>
                            <pre style={{ background: '#f6f6f6', padding: '0.5rem', fontSize: '0.85em' }}>
                                {JSON.stringify(choiceResult.probabilities, null, 2)}
                            </pre>
                        </div>
                    )}
                </>
            )}

            {tab === 'noul' && (
                <>
                    <div className="row">
                        <label className="label" style={{ display: 'block' }}>Yes/no instructions</label>
                        <input value={noulInstructions} onChange={(e) => setNoulInstructions(e.target.value)}
                            style={{ width: '100%' }} />
                    </div>
                    <div className="row inline">
                        <button onClick={runNoul} disabled={!model || status === 'running'}>
                            {status === 'running' ? 'Running…' : 'Run noul'}
                        </button>
                        {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
                    </div>
                    {noulResult != null && (
                        <div className="row">
                            <div className="label">P(yes) = <b>{noulResult.toFixed(3)}</b></div>
                        </div>
                    )}
                </>
            )}

            {tab === 'set' && (
                <>
                    <div className="row">
                        <label className="label" style={{ display: 'block' }}>Set instructions</label>
                        <input value={setInstructions} onChange={(e) => setSetInstructions(e.target.value)}
                            style={{ width: '100%' }} />
                    </div>
                    <div className="row">
                        <div className="label">Labels</div>
                        <LabelsEditor labels={setLabelsVal} setLabels={setSetLabels} />
                    </div>
                    <div className="row inline">
                        <label className="label">Threshold (optional)</label>
                        <input value={setThreshold} onChange={(e) => setSetThreshold(e.target.value)}
                            placeholder="0.5" style={{ width: '5rem' }} />
                    </div>
                    <div className="row inline">
                        <button onClick={runSet} disabled={!model || status === 'running'}>
                            {status === 'running' ? 'Running…' : 'Run set'}
                        </button>
                        {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
                    </div>
                    {setResult && (
                        <div className="row">
                            <div className="label">
                                selected = {JSON.stringify(setResult.selected)} · threshold = {setResult.threshold.toFixed(3)}
                            </div>
                            <pre style={{ background: '#f6f6f6', padding: '0.5rem', fontSize: '0.85em' }}>
                                {JSON.stringify(setResult.probabilities, null, 2)}
                            </pre>
                        </div>
                    )}
                </>
            )}

            {tab === 'score' && (
                <>
                    <div className="row">
                        <label className="label" style={{ display: 'block' }}>Score instructions</label>
                        <input value={scoreInstructions} onChange={(e) => setScoreInstructions(e.target.value)}
                            style={{ width: '100%' }} />
                    </div>
                    <div className="row">
                        <div className="label">Levels (ordered, low → high)</div>
                        <div style={{ display: 'flex', flexDirection: 'column', gap: '0.25rem' }}>
                            {scoreLevels.map((lv, i) => (
                                <div key={i} style={{ display: 'flex', gap: '0.5rem', alignItems: 'center' }}>
                                    <span className="label" style={{ width: '2rem', textAlign: 'right' }}>{i}</span>
                                    <input value={lv} onChange={(e) => {
                                        const next = [...scoreLevels]; next[i] = e.target.value; setScoreLevels(next);
                                    }} style={{ flex: 1, fontSize: '0.85em' }} />
                                    <button onClick={() => setScoreLevels(scoreLevels.filter((_, j) => j !== i))}>×</button>
                                </div>
                            ))}
                            <div>
                                <button onClick={() => setScoreLevels([...scoreLevels, ''])}>+ level</button>
                            </div>
                        </div>
                    </div>
                    <div className="row inline">
                        <button onClick={runScore} disabled={!model || status === 'running'}>
                            {status === 'running' ? 'Running…' : 'Run score'}
                        </button>
                        {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
                    </div>
                    {scoreResult && (
                        <div className="row">
                            <div className="label">
                                score = <b>{scoreResult.score.toFixed(3)}</b>
                                {' '}· nearest = <b>{scoreResult.legend[Math.round(scoreResult.score)] ?? '—'}</b>
                                {' '}· confidence = {scoreResult.confidence.toFixed(3)}
                            </div>
                            <pre style={{ background: '#f6f6f6', padding: '0.5rem', fontSize: '0.85em' }}>
                                {JSON.stringify(scoreResult.probabilities, null, 2)}
                            </pre>
                        </div>
                    )}
                </>
            )}

            {tab === 'span' && (
                <>
                    <div className="row">
                        <label className="label" style={{ display: 'block' }}>Span instructions</label>
                        <input value={spanInstructions} onChange={(e) => setSpanInstructions(e.target.value)}
                            style={{ width: '100%' }} />
                    </div>
                    <div className="row">
                        <div className="label">Span labels</div>
                        <LabelsEditor labels={spanLabelsVal} setLabels={setSpanLabels} />
                    </div>
                    <div className="row inline">
                        <label className="label">Threshold (optional)</label>
                        <input value={spanThreshold} onChange={(e) => setSpanThreshold(e.target.value)}
                            placeholder="0.5" style={{ width: '5rem' }} />
                    </div>
                    <div className="row inline">
                        <button onClick={runSpan} disabled={!model || status === 'running'}>
                            {status === 'running' ? 'Running…' : 'Run span'}
                        </button>
                        {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
                    </div>
                    {spanResult && (
                        <div className="row">
                            <div className="label">{spanResult.length} span(s)</div>
                            {spanResult.length === 0
                                ? <div className="label">(no spans above threshold)</div>
                                : (
                                    <pre style={{ background: '#f6f6f6', padding: '0.5rem', fontSize: '0.85em' }}>
                                        {JSON.stringify(spanResult, null, 2)}
                                    </pre>
                                )}
                        </div>
                    )}
                </>
            )}

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
        </div>
    );
}
