// Speech (adopt-mode) panel — mirrors SpeechPanel.jsx but drives the
// wasmcm_runtime_guest.wasm-mediated pipeline instead of jco.
//
// The reference pipeline lives at ./adopt/speech.js. Booting the
// runtime-guest and parsing the composed component both succeed in
// isolation; the full end-to-end synthesize() call still needs
// provider registration for the composed component's 14 wasi:*
// imports + host:onnx-runtime. Until that's wired, the "Generate"
// button surfaces the specific error the pipeline stops at so the
// blocker is visible in the UI.
//
// A "Diagnostic (boot only)" button exercises the parts that DO
// work: runtime-guest fetch → boot → composed-component fetch →
// parseComponent. Useful to sanity-check the loader ports without
// running the whole synthesize path.

import React, { useEffect, useRef, useState } from 'react';
import { synthesize, bootDiagnostic, configureRuntimePipeline } from './runtime/speech.js';
import { createFetchFsProvider } from './runtime/wasi-fs-impl.js';
import {
  openCognitionStore,
  readByDigestOrNull,
} from './runtime/cognition-model-store.js';
import espeakDataManifest from './runtime/espeak-data-manifest.json';
import { pcmToWav } from './wav.js';

// Inflect-nano's on-disk bundle shape. `web/scripts/copy-models.mjs`
// stages these under `web/public/models/inflect-nano/`, and the
// Inflect wasm workload reads them via WASI preopens — see
// `wasi-fs-impl.js::createFetchFsProvider` for the browser-side
// implementation of that shape.
// Xet seeding: once the fetch resolves, mirror each byte blob into
// the xet-wasm content-addressed cache under the inflect-nano
// namespace. Enables sibling panels + future warm-load hooks to
// reach the same bytes by sha256 digest without a re-fetch. The
// record `speech-inflect-nano-xet-index` in localStorage catalogs
// (rel, digest, size) tuples so a probe-first warm-load can
// short-circuit HTTP on subsequent visits.
const INFLECT_XET_NAMESPACE = 'cognition-inflect-nano';
const INFLECT_XET_INDEX_KEY = 'speech-inflect-nano-xet-index';
const ESPEAK_XET_NAMESPACE = 'cognition-espeak-ng-data';
const ESPEAK_XET_INDEX_KEY = 'speech-espeak-ng-data-xet-index';

// Curry a recorder into a per-mount localStorage index. Keeping
// each mount in its own index key lets the probe path check a
// single mount's completeness without cross-referencing sibling
// mounts.
function recorderForIndex(indexKey) {
  return (rel, digest, size) => {
    try {
      const raw = localStorage.getItem(indexKey);
      const index = raw ? JSON.parse(raw) : {};
      index[rel] = { digest, size };
      localStorage.setItem(indexKey, JSON.stringify(index));
    } catch (e) {
      // eslint-disable-next-line no-console
      console.warn(`speech: xet-seed record for ${rel} under ${indexKey} failed:`, e);
    }
  };
}

const recordInflectSeed = recorderForIndex(INFLECT_XET_INDEX_KEY);
const recordEspeakSeed = recorderForIndex(ESPEAK_XET_INDEX_KEY);

const INFLECT_FILES = ['encoder.onnx', 'decoder.onnx', 'config.json'];

/**
 * Generic Xet warm-load probe. Reads the given localStorage
 * index of previously-seeded digests, then attempts
 * `readByDigestOrNull` for each expected file. Returns a
 * `Map<rel, Uint8Array>` covering ALL files, or `null` on any
 * miss (index missing, digest missing, or bytes missing from
 * OPFS). All-or-nothing so a partial hit doesn't leave us
 * assembling a Frankenstein bundle from stale digests.
 */
async function probeXetBundle(namespace, indexKey, requiredFiles) {
  let index = null;
  try {
    const raw = localStorage.getItem(indexKey);
    if (!raw) return null;
    index = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!index || typeof index !== 'object') return null;
  for (const rel of requiredFiles) {
    if (!index[rel] || !index[rel].digest) return null;
  }
  let store;
  try {
    store = await openCognitionStore(namespace);
  } catch {
    return null;
  }
  const bytesByRel = new Map();
  for (const rel of requiredFiles) {
    const digest = index[rel].digest;
    let bytes;
    try {
      bytes = await readByDigestOrNull(store, digest);
    } catch {
      return null;
    }
    if (!bytes) return null;
    bytesByRel.set(rel, bytes);
  }
  return bytesByRel;
}

function probeInflectXetBundle() {
  return probeXetBundle(INFLECT_XET_NAMESPACE, INFLECT_XET_INDEX_KEY, INFLECT_FILES);
}

function probeEspeakXetBundle() {
  return probeXetBundle(
    ESPEAK_XET_NAMESPACE,
    ESPEAK_XET_INDEX_KEY,
    espeakDataManifest.files,
  );
}

// Build the inflect-nano mount config. When `preloadedBytes` is
// present, createFetchFsProvider skips HTTP for those files;
// otherwise the standard fetch + Xet-seed path runs.
function buildInflectMount(preloadedBytes) {
  return {
    virtualPath: '/models/inflect-nano',
    baseUrl: '/models/inflect-nano',
    files: INFLECT_FILES,
    xetNamespace: INFLECT_XET_NAMESPACE,
    onXetSeeded: recordInflectSeed,
    preloadedBytes,
  };
}

function buildEspeakMount(preloadedBytes) {
  return {
    virtualPath: '/espeak-ng-data',
    baseUrl: '/espeak-ng-data',
    files: espeakDataManifest.files,
    xetNamespace: ESPEAK_XET_NAMESPACE,
    onXetSeeded: recordEspeakSeed,
    preloadedBytes,
  };
}

// espeak-ng-data (~1.3 MB, 113 files) the phonemizer-provider-piper
// wasm reads at first-`phonemize()`-call. Staged by
// `web/scripts/copy-espeak-data.mjs` from the vendored slice at
// `crates/phonemizer-provider-piper/vendor/espeak-ng-data/`; the file
// list rides via `espeak-data-manifest.json` written next to this
// module by the same script (regenerated on postinstall / predev).
// One-shot: build the fs provider (prefetches every mount's contents
// into memory) and hand it to the adopt pipeline. Memoised so
// re-clicking "Generate" doesn't re-fetch ~1.3 MB of espeak data.
//
// On warm reloads we probe the Xet CAS for BOTH the inflect-nano
// bundle AND the espeak-ng-data bundle. Full-bundle hits let
// createFetchFsProvider skip HTTP for those files entirely.
// Cache-misses fall through to the existing fetch + seed path.
let _fsBootPromise = null;
function ensureAdoptFsProvider() {
  if (!_fsBootPromise) {
    _fsBootPromise = (async () => {
      const [inflectPreloaded, espeakPreloaded] = await Promise.all([
        probeInflectXetBundle(),
        probeEspeakXetBundle(),
      ]);
      if (inflectPreloaded) {
        // eslint-disable-next-line no-console
        console.info(
          `speech: warm-load inflect-nano from Xet (${inflectPreloaded.size} files)`,
        );
      }
      if (espeakPreloaded) {
        // eslint-disable-next-line no-console
        console.info(
          `speech: warm-load espeak-ng-data from Xet (${espeakPreloaded.size} files)`,
        );
      }
      const provider = await createFetchFsProvider([
        buildInflectMount(inflectPreloaded),
        buildEspeakMount(espeakPreloaded),
      ]);
      // Fresh inflect.runtime.wasm rebuilt against wasmos HEAD;
      // imports the @0.2.12 wasi:cli family, so speech.js's
      // default registrations (both @0.2.3 and @0.2.12) match
      // and no skipInterfaces is needed.  If the composed
      // artifact ever pins back to @0.2.3, drop the @0.2.12
      // aliases explicitly here again.
      configureRuntimePipeline({
        fsProvider: provider,
        // Fresh inflect.runtime.wasm imports 22 primitives, but the
        // wire order differs from PRIMITIVES_NAMES_V2 — verified via
        // `wasm-tools print inflect.runtime.wasm` on the fresh
        // artifact.  Pass the exact wire order the guest declares
        // so slot 21 lands on `random-get-bytes` (bare `list<u8>`
        // return), not `fs-stat-at` (result<fs-stat-result, err>).
        primitivesNames: [
          'fs-open', 'fs-close', 'fs-stat', 'fs-preopen-count', 'fs-preopen-name',
          'fs-pread', 'fs-pwrite', 'fs-stat-at',
          'args-count', 'args-get', 'env-count', 'env-get-at', 'proc-exit',
          'clock-monotonic-now-ns', 'clock-wall-now-ns', 'clock-monotonic-resolution-ns',
          'stream-stdin-read', 'stream-stdout-write', 'stream-stderr-write',
          'fs-read', 'fs-write', 'random-get-bytes',
        ],
        skipInterfaces: [
          'wasi:cli/terminal-input@0.2.3',
          'wasi:cli/terminal-output@0.2.3',
          'wasi:cli/terminal-stdin@0.2.3',
          'wasi:cli/terminal-stdout@0.2.3',
          'wasi:cli/terminal-stderr@0.2.3',
        ],
      });
      return provider;
    })().catch((err) => { _fsBootPromise = null; throw err; });
  }
  return _fsBootPromise;
}

const DEFAULT_TEXT = 'A small voice can still have something meaningful to say.';
const SPEED = { min: 0.5, max: 2.0, step: 0.1, default: 1.0 };
const VARIATION = { min: 0.0, max: 1.5, step: 0.01, default: 0.667 };

function randomSeed() {
  return Math.floor(Math.random() * 1_000_000);
}

export default function SpeechRuntimePanel() {
  const [text, setText] = useState(DEFAULT_TEXT);
  const [speed, setSpeed] = useState(SPEED.default);
  const [variation, setVariation] = useState(VARIATION.default);
  const [seed, setSeed] = useState(7);
  const [advancedOpen, setAdvancedOpen] = useState(false);

  const [isBusy, setBusy] = useState(false);
  const [status, setStatus] = useState('');
  const [isError, setError] = useState(false);
  const [diag, setDiag] = useState([]);
  const [audioUrl, setAudioUrl] = useState(null);

  const audioRef = useRef(null);

  async function handleGenerate() {
    setBusy(true);
    setError(false);
    setStatus('Fetching model bundle…');
    setAudioUrl(null);
    setDiag([]);
    try {
      // First-click: prefetch encoder.onnx + decoder.onnx + config.json
      // from /models/inflect-nano/ and register them as a WASI preopen
      // the Inflect wasm workload can std::fs::read via the adopt
      // pipeline's fs-* handlers. Memoised across clicks; a re-click
      // just resolves the already-registered provider.
      await ensureAdoptFsProvider();
      setStatus('Booting adopt pipeline…');
      const audio = await synthesize(text, { speed, variation, seed });
      const wav = pcmToWav(audio.samples, audio.sampleRate, audio.channels);
      const url = URL.createObjectURL(new Blob([wav], { type: 'audio/wav' }));
      setAudioUrl(url);
      setStatus('');
    } catch (err) {
      // eslint-disable-next-line no-console
      console.error('adopt-mode synthesize failed:', err);
      setError(true);
      setStatus(err && err.message ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleDiagnostic() {
    setBusy(true);
    setError(false);
    setStatus('Running diagnostic…');
    setAudioUrl(null);
    try {
      const result = await bootDiagnostic();
      setDiag(result.stages);
      setError(!result.ok);
      setStatus(result.ok ? 'Diagnostic complete.' : 'Diagnostic reported failures.');
    } catch (err) {
      setError(true);
      setStatus(err && err.message ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  useEffect(() => {
    const audio = audioRef.current;
    if (!audioUrl || !audio) return undefined;
    audio.src = audioUrl;
    audio.load();
    audio.play().catch(() => {});
    return () => {
      audio.pause();
      audio.removeAttribute('src');
      audio.load();
      URL.revokeObjectURL(audioUrl);
    };
  }, [audioUrl]);

  return (
    <>
      <p className="subtitle">
        Adopt-mode: text → <code>wasmcm_runtime_guest.wasm</code> → composed
        Inflect component → audio. Same audio contract as the jco path
        but with a portable CM interpreter in place of per-component
        transpile glue.
      </p>

      <div className="row">
        <textarea
          className="grow"
          value={text}
          onChange={(e) => setText(e.target.value)}
          placeholder="Enter text to synthesize…"
        />
        <button className="primary" onClick={handleGenerate} disabled={isBusy}>
          {isBusy ? 'Working…' : 'Generate'}
        </button>
      </div>

      <div className="row" style={{ marginTop: '0.5rem' }}>
        <button type="button" onClick={handleDiagnostic} disabled={isBusy}>
          Diagnostic (boot only)
        </button>
      </div>

      <button
        className="advanced-toggle"
        type="button"
        onClick={() => setAdvancedOpen((o) => !o)}
      >
        {advancedOpen ? '▾ Advanced' : '▸ Advanced'}
      </button>

      {advancedOpen && (
        <div className="advanced">
          <div className="field">
            <label htmlFor="adopt-speed">Speed</label>
            <input
              id="adopt-speed"
              type="range"
              min={SPEED.min}
              max={SPEED.max}
              step={SPEED.step}
              value={speed}
              onChange={(e) => setSpeed(parseFloat(e.target.value))}
            />
            <span className="readout">{speed.toFixed(1)}×</span>
          </div>
          <div className="field">
            <label htmlFor="adopt-variation">Variation</label>
            <input
              id="adopt-variation"
              type="range"
              min={VARIATION.min}
              max={VARIATION.max}
              step={VARIATION.step}
              value={variation}
              onChange={(e) => setVariation(parseFloat(e.target.value))}
            />
            <span className="readout">{variation.toFixed(2)}</span>
          </div>
          <div className="field">
            <label htmlFor="adopt-seed">Seed</label>
            <input
              id="adopt-seed"
              type="number"
              value={seed}
              onChange={(e) => setSeed(parseInt(e.target.value, 10) || 0)}
            />
            <button
              type="button"
              onClick={() => setSeed(randomSeed())}
              title="Randomize seed"
            >
              Shuffle
            </button>
          </div>
        </div>
      )}

      <div className={`status${isError ? ' error' : ''}`}>{status}</div>

      {diag.length > 0 && (
        <pre
          style={{
            fontSize: '0.85rem',
            background: 'var(--panel-bg, #111)',
            color: 'var(--panel-fg, #eee)',
            padding: '0.75rem',
            borderRadius: '4px',
            overflow: 'auto',
            marginTop: '0.5rem',
          }}
        >
          {diag.map((s, i) => `${i + 1}. ${s}`).join('\n')}
        </pre>
      )}

      <audio ref={audioRef} controls className={audioUrl ? '' : 'hidden'} />
    </>
  );
}
