# wasmos:browser-* — resolved design decisions

Each paragraph answers one open question from `README.md`.  WIT in
`0.3` must match these.

## 1. OPFS preopens vs. absolute paths

**Decision: preopens-by-index, flat paths within.**

The wasi:filesystem WIT already models preopens — `preopens.get-directories()`
returns `list<descriptor>` with a path label.  Our `wasmos:browser-opfs`
mirrors that: callers get a preopen list at startup (`list-preopens`
→ `list<string>`), then address every subsequent operation by a
`preopen-index: u32` + a relative `path: string`.

Rationale:
- OPFS's native API is directory-handle-oriented (`getDirectoryHandle(name)`
  then `getFileHandle(name)`); a flat absolute-path model would force
  the primitive to re-walk the directory tree on every call.
- Absolute paths (`/models/foo.tflite`) remain the shape *inside*
  the wasi-browser-fs component — it maps them to
  `(preopen-index, relative-path)` by prefix match.  Callers of
  wasi:filesystem never see the primitive-side preopen index.
- Matches cognition's existing in-memory FS provider shape
  (`virtualPath + files` map) 1-to-1.

**Consequence:** `wasmos:browser-opfs.open(preopen-index, path, …)` —
not `open(absolute-path, …)`.

## 2. Fetch streaming shape

**Decision: chunked read via a response-handle resource.**

`send-request` returns an opaque `response-handle`; callers pull
bytes with `read-response-chunk(handle, max) -> result<list<u8>>`.
EOF signals via a zero-length ok return.  Full headers available
immediately via `response-info(handle) -> record` (added when the
http arc lands in 2.6).

Rationale:
- Collect-and-return would pin whole response bodies in memory.
  Models from HF are >100 MB; a composed wasm would have to accept
  the full byte copy before it can even start to stream into OPFS.
- Chunked matches wasi:http's natural `input-stream`-flavored read
  pattern, so the wasi-browser-http component maps 1-to-1 without
  buffering.
- `AbortController` on the JS side maps to a `cancel(handle)` op
  for backpressure + user-cancel.

**Consequence:** response bodies are a resource-flavored stream in
the WIT, not a flat byte list.  Pay the resource-table cost on
both sides to avoid the memory cost.

## 3. Console write granularity

**Decision: byte-level writes, JS-side per-newline buffering for display.**

`write-stdout(bytes)` / `write-stderr(bytes)` accept raw bytes.
The JS implementor accumulates in a per-stream line buffer and
flushes to `console.log`/`console.error` on newlines (or on buffer
exceeding ~8KB without one).  A stray non-newline-terminated write
on component exit still displays via a final flush at destroy.

Rationale:
- The composed wasm's writes are byte-level — logging libraries
  may emit a line in multiple writes, or multiple lines in one.
  A line-level primitive would force every writer to know this.
- DevTools console treats each `.log()` call as a distinct message;
  firing one per byte would spam.  Per-newline grouping matches
  how terminal programs feel.
- Keeps the WIT shape clean (just `list<u8>` in; nothing out).

**Consequence:** JS buffering is implementation detail, not WIT.
Alternative providers (xterm.js) can discard the buffering layer.

## 4. Version strategy

**Decision: single `@0.1.0` per interface; additive evolution; breaking
changes get a new interface name.**

Every `wasmos:browser-*` interface in Phase 0.3 ships as `@0.1.0`.
Adding a function or a new variant case is backwards-compatible —
old composed artifacts resolve against the newer interface fine.
A breaking change (removing a func, changing a sig, renaming) is
rare, and when it happens the next-generation interface takes a
new name (`wasmos:browser-opfs2@0.1.0`), *not* a version bump of
the existing one.

Rationale:
- WIT's version resolution is strict — a composed artifact
  importing `@0.1.0` can't resolve against `@0.1.1` even if the
  change was additive.
- The wasi:* interfaces themselves have been proliferating version
  tags (`@0.2.3`, `@0.2.4`, …, `@0.2.12`) because they chose the
  bump-on-additive strategy.  That's exactly the pattern we're
  trying to avoid for the browser primitives.
- Breaking changes rename.  Encourages caller-side migration via
  the new name while old consumers keep working.

**Consequence:** no version-aliasing registrations in Phase 1
(unlike cognition's current @0.2.3 + @0.2.12 doubles).

## 5. env/args scope

**Decision: static at construction.  No mutation API.**

The JS primitives host receives `env: Record<string,string>` and
`args: string[]` at construction time.  Once a composed wasm boots
and calls `wasmos:browser-env.get-env` once, that value is frozen
for that boot.  Re-booting with a different host-construction opt
is the way to change env.

Rationale:
- Matches wasi:cli/environment semantics exactly — WASI treats env
  as process-startup immutable.
- A mutation API opens questions (what triggers re-reads?  what
  does the component observe mid-execution?) that aren't worth
  solving speculatively.
- If a future workload needs reactive env, that gets its own WIT
  (`wasmos:browser-dynamic-env` or similar), not retrofitted.

**Consequence:** `wasmos:browser-env` has only reads; no writes.
Component authors who need "current time" use `wasmos:browser-clock`,
not env variables.

## Non-decisions (explicitly deferred)

- **Which Rust crate to anchor Phase 2 on** (wasi-rs fork vs.
  greenfield) — called out in the plan's open-questions.  Decide
  after 2.2 clocks+random prototype shows how clean greenfield
  feels.
- **Resource-table sharing wire** between wasi-browser-cli (returns
  stdout handles) and wasi-browser-io (reads from those handles).
  Prototyped during 2.4; may need an extra `wasmos:browser-shared/
  stream-registry` interface or may fit inside io's own
  resource definition.
- **host:onnx-runtime relocation.**  Stays in cognition for the
  arc.  A follow-up could migrate it to a wasmos ML primitives
  interface, but it's out of scope here.

## Pointers

- Enumeration: `./README.md`
- Phase plan: `cognition/docs/browser-wasi-wit-components-plan-2026-10-01.md`
- Scoping: `cognition/docs/browser-wasi-wit-components-2026-10-01.md`
