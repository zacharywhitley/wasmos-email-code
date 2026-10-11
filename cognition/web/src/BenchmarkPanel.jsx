// Time-to-first-inference benchmark panel (Phase 4 of
// docs/model-lifecycle-plan-2026-10-03.md).
//
// Walks each registered ref through three regimes:
//   cold         — xet cache cleared, pool evicted
//   cache-hit    — xet cache populated, pool evicted
//   steady       — pool warm, N infers
//
// Emits a CSV the user can copy out for offline comparison.

import React, { useEffect, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { metrics, formatRun } from './runtime/metrics.js';
import { clearXetCache, probeModelInCache } from './runtime/xet-model-fetch.js';

// Minimal probes per capability — small inputs so steady-state covers
// the inference hot path without IO dominating.
const PROBES = {
    embed: (model) => model.embed('time-to-first-inference benchmark probe.', 'query'),
    ner:   (model) => model.predictEntities(
        'Barack Obama was born in Hawaii.',
        ['person', 'location', 'organization', 'misc'],
        0.5,
    ),
    // detect needs image bytes.  We generate a 64×64 PNG at probe
    // time via OffscreenCanvas — avoids a fetch dependency (Vite's
    // SPA fallback would serve index.html HTML on a missing fixture,
    // which decode-rejects as "Invalid PNG signature") and produces
    // a canonical PNG the image crate's decoder accepts.
    detect: async (model) => {
        const bytes = await _makeProbePng(64);
        return model.detect(bytes, 'png', { confidenceThreshold: 0.25, iouThreshold: 0.7 });
    },
};

async function _makeProbePng(size) {
    const canvas = new OffscreenCanvas(size, size);
    const ctx = canvas.getContext('2d');
    // Non-uniform content so the detector has something to look at,
    // but it doesn't need to find anything — we only care about
    // steady-state latency, not accuracy.
    const grad = ctx.createLinearGradient(0, 0, size, size);
    grad.addColorStop(0, '#4080ff');
    grad.addColorStop(1, '#ff4040');
    ctx.fillStyle = grad; ctx.fillRect(0, 0, size, size);
    const blob = await canvas.convertToBlob({ type: 'image/png' });
    return new Uint8Array(await blob.arrayBuffer());
}

const STEADY_RUNS = 5;

function csvRow(fields) {
    return fields.map((f) => {
        const s = String(f);
        return /[,"\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
    }).join(',');
}

function sumByName(run, names) {
    let total = 0;
    for (const s of run.spans) {
        if (names.includes(s.name) && s.duration != null) total += s.duration;
    }
    return total;
}

function spanDur(run, name) {
    for (const s of run.spans) {
        if (s.name === name && s.duration != null) return s.duration;
    }
    return null;
}

export default function BenchmarkPanel() {
    const [results, setResults] = useState([]);
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [error, setError] = useState('');
    const [csv, setCsv] = useState('');

    const refs = cognition.knownRefs();

    async function runOne(ref, regime) {
        const entry = cognition.describeRef(ref);
        if (!entry) return { ref, capability: '?', regime, error: 'ref not in registry' };
        const probe = PROBES[entry.capability];
        if (!probe) return { ref, capability: entry.capability, regime, error: 'no probe for capability' };
        setProgress(`${ref} · ${regime}`);

        // Warm-matrix safety: for 'cache-hit' + 'steady' regimes,
        // skip refs that aren't actually cached — otherwise this
        // becomes a surprise cold download (potentially hundreds of
        // MB) that looks like a hang.  Caller runs 'cold' explicitly
        // to populate.
        if (regime === 'cache-hit' || regime === 'steady') {
            try {
                const cached = await probeModelInCache({
                    namespace: entry.namespace,
                    repo: entry.hfRepo,
                    revision: entry.modelRef.revision,
                    artifacts: entry.artifacts,
                });
                if (!cached) {
                    return {
                        ref, capability: entry.capability, regime,
                        error: 'not yet in xet cache — run a cold load first',
                    };
                }
            } catch (e) {
                return {
                    ref, capability: entry.capability, regime,
                    error: `cache probe failed: ${e.message ?? e}`,
                };
            }
        }

        try {
            if (regime === 'cold') {
                try { await clearXetCache(entry.namespace); } catch { /* ignore */ }
                cognition.pool.evict(ref);
            } else if (regime === 'cache-hit') {
                cognition.pool.evict(ref);
            } else if (regime === 'steady') {
                // No eviction: measure the pool-hot path.  Report
                // stages as nulls (nothing to attribute) since the
                // load() returns the already-materialized model.
            }
            const t0 = performance.now();
            const model = await cognition.load({
                ref,
                onProgress: (p) => setProgress(`${ref} · ${regime} · ${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            const loadMs = performance.now() - t0;
            // For cold / cache-hit regimes the lastRun is the one we
            // just created. For steady, pool returned a cached handle
            // and lastRun belongs to the previous regime — ignore it
            // so stage columns show null for pool-hit rows.
            const run = (regime === 'steady') ? null : metrics.lastRun();

            const inferTimes = [];
            // Always do one infer so we get infer.first.
            const i0 = performance.now();
            await probe(model);
            inferTimes.push(performance.now() - i0);
            if (regime === 'steady') {
                for (let i = 1; i < STEADY_RUNS; i++) {
                    const t = performance.now();
                    await probe(model);
                    inferTimes.push(performance.now() - t);
                }
            }

            return {
                ref,
                capability: entry.capability,
                regime,
                loadMs,
                acquireMs: run ? sumByName(run, ['acquire.cache-hit', 'acquire.remote']) : null,
                materializeMs: run ? spanDur(run, 'materialize.session-build') : null,
                prepareMs: run ? spanDur(run, 'prepare.device') : null,
                inferFirstMs: regime === 'steady' ? inferTimes[0] : (run && spanDur(run, 'infer.first')) ?? inferTimes[0],
                steadyMedianMs: inferTimes.length > 1 ? median(inferTimes.slice(1)) : null,
                error: null,
            };
        } catch (e) {
            console.error(`[bench] ${ref} · ${regime} failed:`, e);
            return {
                ref,
                capability: entry.capability,
                regime,
                error: `${e.message ?? e}`,
            };
        }
    }

    async function runAll(subset) {
        setStatus('running'); setError(''); setResults([]); setCsv('');
        const out = [];
        const total = refs.length * subset.length;
        let n = 0;
        try {
            for (const ref of refs) {
                for (const regime of subset) {
                    n++;
                    setProgress(`[${n}/${total}] ${ref} · ${regime} · starting…`);
                    // Give the browser a tick to repaint + run GC before
                    // the heavy load — this doesn't speed anything up
                    // but it keeps the UI responsive and surfaces
                    // "running" state even on cold multi-hundred-MB
                    // fetches.
                    await new Promise((r) => setTimeout(r, 0));
                    const row = await runOne(ref, regime).catch((e) => {
                        console.error(`[bench] runOne(${ref}, ${regime}) threw:`, e);
                        return {
                            ref, capability: cognition.describeRef(ref)?.capability ?? '?',
                            regime, error: `uncaught: ${e?.message ?? e}`,
                        };
                    });
                    out.push(row);
                    setResults([...out]);
                    console.log(`[bench] ${n}/${total} ${ref} ${regime} →`, row);
                }
            }
            setProgress(`done · ${out.length}/${total} rows`);
        } catch (e) {
            console.error('[bench] runAll crashed:', e);
            setError(`runAll crashed after ${out.length} rows: ${e.message ?? e}`);
        }
        // Build CSV
        const header = csvRow([
            'ref', 'capability', 'regime',
            'loadMs', 'acquireMs', 'materializeMs', 'prepareMs',
            'inferFirstMs', 'steadyMedianMs', 'error',
        ]);
        const lines = out.map((r) => csvRow([
            r.ref, r.capability, r.regime,
            fmt(r.loadMs), fmt(r.acquireMs), fmt(r.materializeMs), fmt(r.prepareMs),
            fmt(r.inferFirstMs), fmt(r.steadyMedianMs), r.error ?? '',
        ]));
        setCsv([header, ...lines].join('\n'));
        setStatus('idle');
        setProgress('done');
    }

    return (
        <div className="panel">
            <h2>Time-to-first-inference benchmark</h2>
            <p className="label">
                Walks each registered ref through <code>cold</code> (cache cleared) →
                <code> cache-hit</code> (cache populated, pool evicted) → <code>steady</code>
                (pool warm, {STEADY_RUNS} runs).  Emits per-stage breakdowns + a CSV.  See
                <code> docs/model-lifecycle-plan-2026-10-03.md</code>, Phase 4.
            </p>

            <div className="row inline">
                <button onClick={() => runAll(['cache-hit', 'steady'])} disabled={status === 'running'}>
                    Run warm matrix
                </button>
                <button onClick={() => runAll(['cold', 'cache-hit', 'steady'])}
                        disabled={status === 'running'}
                        title="DESTRUCTIVE — clears each ref's xet cache first">
                    Run full matrix (cold → cache-hit → steady)
                </button>
                <span className="label">{progress}</span>
            </div>

            <div className="row label" style={{ fontSize: '0.85em' }}>
                device: {cognition.pool.deviceMemoryGiB() != null
                    ? `${cognition.pool.deviceMemoryGiB()} GiB (navigator.deviceMemory)` : 'deviceMemory unavailable'}
                {' · '}WebGPU: {typeof navigator !== 'undefined' && navigator.gpu ? 'present' : 'absent'}
                {' · '}userAgent: {typeof navigator !== 'undefined' ? navigator.userAgent.slice(0, 80) : '—'}
            </div>

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            {results.length > 0 && (
                <table style={{ marginTop: '1rem', borderCollapse: 'collapse', fontSize: '0.9em' }}>
                    <thead>
                        <tr>
                            <th style={th()}>ref</th>
                            <th style={th()}>cap</th>
                            <th style={th()}>regime</th>
                            <th style={thR()}>load</th>
                            <th style={thR()}>acquire</th>
                            <th style={thR()}>materialize</th>
                            <th style={thR()}>prepare</th>
                            <th style={thR()}>infer first</th>
                            <th style={thR()}>steady median</th>
                            <th style={th()}>status</th>
                        </tr>
                    </thead>
                    <tbody>
                        {results.map((r, i) => (
                            <tr key={i} style={r.error ? { color: '#c42b2b' } : null}>
                                <td style={td()}>{r.ref}</td>
                                <td style={td()}>{r.capability}</td>
                                <td style={td()}>{r.regime}</td>
                                <td style={tdR()}>{fmt(r.loadMs)}</td>
                                <td style={tdR()}>{fmt(r.acquireMs)}</td>
                                <td style={tdR()}>{fmt(r.materializeMs)}</td>
                                <td style={tdR()}>{fmt(r.prepareMs)}</td>
                                <td style={tdR()}>{fmt(r.inferFirstMs)}</td>
                                <td style={tdR()}>{fmt(r.steadyMedianMs)}</td>
                                <td style={td()}>{r.error ?? 'ok'}</td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            )}

            {csv && (
                <details style={{ marginTop: '1rem' }}>
                    <summary className="label">CSV</summary>
                    <textarea readOnly value={csv} rows={10}
                        style={{ width: '100%', fontFamily: 'monospace', fontSize: '0.85em', background: '#f6f6f6', color: '#222' }} />
                </details>
            )}

            <PoolStatus />
        </div>
    );
}

function PoolStatus() {
    const [entries, setEntries] = useState([]);
    useEffect(() => {
        const tick = () => setEntries(cognition.pool.entries());
        tick();
        const h = setInterval(tick, 1500);
        return () => clearInterval(h);
    }, []);
    if (entries.length === 0) {
        return (
            <details style={{ marginTop: '1rem' }}>
                <summary className="label">Pool (0 entries)</summary>
                <div className="label" style={{ padding: '0.5rem' }}>
                    No handles loaded.  Click any panel's "Load model" to populate.
                </div>
            </details>
        );
    }
    return (
        <details style={{ marginTop: '1rem' }} open>
            <summary className="label">Pool ({entries.length} entry{entries.length === 1 ? '' : 'ies'})</summary>
            <table style={{ marginTop: '0.5rem', borderCollapse: 'collapse', fontSize: '0.85em' }}>
                <thead><tr>
                    <th style={th()}>ref</th>
                    <th style={th()}>cap</th>
                    <th style={th()}>state</th>
                    <th style={thR()}>size</th>
                    <th style={thR()}>last used</th>
                    <th style={th()}></th>
                </tr></thead>
                <tbody>
                    {entries.map((e, i) => (
                        <tr key={i}>
                            <td style={td()}>{e.ref}</td>
                            <td style={td()}>{e.capability}</td>
                            <td style={td()}>{e.state}</td>
                            <td style={tdR()}>{e.bytesSize ? `${(e.bytesSize / 1024 / 1024).toFixed(1)} MiB` : '—'}</td>
                            <td style={tdR()}>{e.lastUsedAt ? `${((Date.now() - e.lastUsedAt) / 1000).toFixed(0)}s ago` : '—'}</td>
                            <td style={td()}>
                                <button onClick={() => { cognition.pool.evict(e.ref); setEntries(cognition.pool.entries()); }}>evict</button>
                            </td>
                        </tr>
                    ))}
                </tbody>
            </table>
            <div className="row inline" style={{ marginTop: '0.5rem' }}>
                <button onClick={() => { cognition.pool.clear(); setEntries(cognition.pool.entries()); }}>
                    Clear all
                </button>
                <span className="label">
                    cap: {cognition.pool.deviceMemoryGiB() != null
                        ? `${cognition.pool.deviceMemoryGiB() >= 4 ? 8 : (cognition.pool.deviceMemoryGiB() >= 2 ? 4 : 2)} entries (deviceMemory-sized)`
                        : '8 entries (default)'}
                </span>
            </div>
        </details>
    );
}

function fmt(x) { return x == null ? '' : x.toFixed(0); }
function median(arr) { const s = arr.slice().sort((a, b) => a - b); return s[Math.floor(s.length / 2)]; }
function th()  { return { padding: '4px 10px', textAlign: 'left', borderBottom: '1px solid #ccc' }; }
function thR() { return { padding: '4px 10px', textAlign: 'right', borderBottom: '1px solid #ccc' }; }
function td()  { return { padding: '2px 10px', borderBottom: '1px solid #eee' }; }
function tdR() { return { padding: '2px 10px', textAlign: 'right', borderBottom: '1px solid #eee', fontVariantNumeric: 'tabular-nums' }; }
