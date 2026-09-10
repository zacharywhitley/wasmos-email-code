# CounterPoint execution visualizer — Phase 1 trace prototype

This is the first slice of the CounterPoint execution-visualization
spec (spec §50, "trace-driven local prototype"). Its job is to
establish the visual grammar — nodes on a stable circle, animated
signal chords, node pulses for activation / collect / state change,
suppression ticks, quiescence — before any live CounterPoint or
WasmOS transport is wired in.

The example ships with one canonical fixture, `mutation-wave`:

    computation is quiescent
      → one state mutation at v0
      → a localized region wakes up (v1, v23, v8)
      → signals propagate (three chords fan out)
      → some inputs are suppressed at already-updated vertices
      → necessary vertices collect and change state
      → wave settles
      → the graph becomes quiet again

At 1× speed the whole trace runs in ~2 seconds. Slow the playback
down with the speed selector or press `0`-`4` to see the individual
lifecycle events.

## Running

    cd examples/counterpoint-viz
    pnpm dev

Then open <http://localhost:5182>.

    pnpm build          # produce a static bundle in ./dist

## Keyboard

- `space` — play / pause
- `←` / `→` — step (40 ms of trace-time each)
- `0`-`4` — 0.01×, 0.1×, 0.25×, 0.5×, 1×
- `5`-`7` — 2×, 4×, 10×
- `r` — restart

## Files

- `src/schema.mjs` — event kinds + envelope factory (§6-8). The
  runtime that will eventually produce these events does not know
  about visualization concepts; this module is the shared
  vocabulary.
- `src/traces/mutation-wave.mjs` — canonical fixture generator.
- `src/layout.mjs` — fixed circular layout math + chord bezier
  helpers.
- `src/reducer.mjs` — semantic events → visual state (pure).
- `src/playback.mjs` — playback controller (cursor, speed, step).
- `src/renderer.mjs` — Canvas 2D drawing.
- `src/ui.mjs` — counters, event log, keyboard, playback DOM.
- `src/main.mjs` — entry; ties the pieces together.

## Deliberate non-goals for Phase 1

Per spec §3 and §50:

- No live CounterPoint runtime.
- No WasmOS transport (WireGuard, Zenoh, QUIC).
- No worker view (§27 — Phase 5).
- No trace-file loader from disk (traces are generated in-page).
- No editing / mutation from the visualizer.
- No dozens-of-thousands-of-vertices support (see §33-34).

Later phases layer these in without changing the semantic model.
