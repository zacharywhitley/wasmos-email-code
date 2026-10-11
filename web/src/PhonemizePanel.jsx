// Phonemizer demo panel — text → IPA phonemes through the Wit path.
// Backed by the static-table phonemizer (small embedded word→IPA
// lookup); real coverage comes from espeak-ng in the adopt-mode
// Speech panel.  Zero model bytes to fetch — pure component logic.

import React, { useState } from 'react';
import { cognition } from './runtime/cognition.js';

export default function PhonemizePanel() {
    const [service, setService] = useState(null);
    const [status, setStatus] = useState('idle');
    const [text, setText] = useState('Hello world — the quick brown fox.');
    const [voice, setVoice] = useState('en');
    const [phonemes, setPhonemes] = useState('');
    const [error, setError] = useState('');
    const [runMs, setRunMs] = useState(null);

    async function ensureService() {
        if (service) return service;
        setStatus('loading');
        try {
            const svc = await cognition.phonemize();
            setService(svc);
            setStatus('idle');
            return svc;
        } catch (e) {
            setError(`boot failed: ${e.message ?? e}`);
            setStatus('error');
            throw e;
        }
    }

    async function runPhonemize() {
        setError(''); setPhonemes(''); setRunMs(null);
        setStatus('running');
        const t0 = performance.now();
        try {
            const svc = await ensureService();
            const out = await svc.phonemize(text, voice);
            setPhonemes(out);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) {
            console.error('phonemize failed', e);
            setError(`phonemize failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Phonemize (static table demo · WIT path)</h2>
            <p className="label">
                Text → IPA via a small embedded word→IPA lookup table.  Weightless capability (no HF fetch,
                no OPFS, no inference host) — tests the Wit-components boot path on pure component logic.
                Real phonemizer coverage lives in espeak-ng (adopt-mode Speech panel).
            </p>

            <div className="row">
                <label className="label" style={{ display: 'block' }}>Text</label>
                <textarea rows={2} value={text} onChange={(e) => setText(e.target.value)} style={{ width: '100%' }} />
            </div>

            <div className="row inline">
                <label>Voice <input type="text" value={voice}
                    onChange={(e) => setVoice(e.target.value)} style={{ width: '5rem' }} /></label>
                <button onClick={runPhonemize} disabled={status === 'running'}>
                    {status === 'running' ? 'Phonemizing…' : 'Phonemize'}
                </button>
                {runMs != null && <span className="label">{runMs.toFixed(0)} ms</span>}
            </div>

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            {phonemes && (
                <div className="row">
                    <div className="label">phonemes</div>
                    <textarea readOnly value={phonemes} rows={3}
                        style={{ width: '100%', fontFamily: 'system-ui, sans-serif', fontSize: '1.05em' }} />
                </div>
            )}
        </div>
    );
}
