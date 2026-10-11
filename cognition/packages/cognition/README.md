# @tegmentum/cognition

JavaScript loader for `.cognition` model packages. Reads CMP archives, resolves `xet://` artifacts via a pluggable ArtifactResolver, and exposes a Transformers.js-shape `pipeline(task, model)` facade.

Companion to the Rust-side `cognitionc` packaging tool. Where cognitionc writes CMPs, this package reads them.

## Install

```bash
npm install @tegmentum/cognition
```

## Quick start

```js
import {
    pipeline,
    openCmpFromUrl,
    MemoryArtifactResolver,
    HuggingFaceXetResolver,
} from '@tegmentum/cognition';

// Local / test resolver — populate with bytes ahead of time.
const resolver = new MemoryArtifactResolver();
await resolver.put(await fs.readFile('piper-voice.model.onnx'));
await resolver.put(await fs.readFile('piper-voice.config.json'));

// Or a hub-backed resolver for production.
// const resolver = new HuggingFaceXetResolver({ token: process.env.HF_TOKEN });

const tts = await pipeline(
    'text-to-speech',
    'https://example.com/piper.cognition.zip',
    { resolver },
);

const result = await tts('Hello world');
```

## What ships

| Export | Purpose |
|---|---|
| `openCmp(zipBytes) / openCmpFromUrl(url)` | Parse a `.cognition` archive. Returns a `Cmp` handle. |
| `Cmp` | Holds parsed manifest + composed wasm + artifact index. |
| `MemoryArtifactResolver` | In-memory `xet://` resolver, keyed by sha256. |
| `HuggingFaceXetResolver` | Fetches missing bytes from HF's Xet hub; caches in-memory; re-hashes to catch corruption. |
| `pipeline(task, model, options)` | Transformers.js-shape facade. |
| `TASK_TO_CAPABILITY` | Task-slug → capability TRI dispatch table. |

## Slice status

This package is **slice 9a / 10a** — reads CMPs, wires the pipeline facade shape, ships the resolver interfaces. The `pipeline()` return value in this slice reports its plan (task, capability, input summary) without actually instantiating the composed wasm.

**Slice 9b** — browser-side runtime that instantiates `composed/pipeline.wasm` via `@tegmentum/wasmos-browser` or an equivalent jco-based shim, wires the WIT host imports (`host:onnx-runtime`, `host:llama-runtime`, `tegmentum:ai/cancel-signal`).

**Slice 10b** — per-task adapter functions mapping task-shape inputs to WIT verb params (audio → transcribe.transcribe, text → speech.synthesize, text → text-generation.generate, string → embed.embed).

## Supported tasks (in the registry)

```
automatic-speech-recognition  →  tegmentum:ai/transcribe@0.1.0
text-to-speech                →  tegmentum:ai/speech@0.1.0
feature-extraction            →  tegmentum:ai/embed@0.1.0
sentence-similarity           →  tegmentum:ai/embed@0.1.0
text-generation               →  tegmentum:ai/text-generation@0.1.0
text2text-generation          →  tegmentum:ai/text-generation@0.1.0
chat                          →  tegmentum:ai/text-generation@0.1.0
```

## License

MIT OR Apache-2.0.
