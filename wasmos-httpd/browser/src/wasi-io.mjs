// wasi:io/poll — Pollable + poll implementations for a synchronous JS
// host.
//
// The wstd async runtime that ships in `wasmos-app-axum.wasm` polls
// this interface every time an axum handler awaits I/O (request body
// read, response body flush, timers, …). In a real system a pollable
// may not be ready — the runtime then calls `poll(list)` and blocks
// until at least one of the pollables becomes ready.
//
// In the JS host every backing resource is in-memory: the request
// body is already buffered, the response body writes into a Vec, the
// clocks stub returns instantly. So every Pollable we mint reports
// `ready() == true`, `block()` is a no-op, and `poll(list)` returns
// every index as ready. That keeps wstd's executor unwinding a
// deterministic future graph without ever actually parking.

export class Pollable {
  ready() {
    return true;
  }
  block() {
    // No-op: nothing is ever actually blocked in the JS host.
  }
}

// wasi:io/poll.poll — takes a list of borrow<pollable>, returns the
// indices of those that are ready. We always return every index.
export const Poll = {
  poll(list) {
    // wit-js-bindgen passes the list as a JS Array of Pollable
    // instances (already resolved through the handle table by
    // _readElem_anon2). Return a Uint32Array so the marshaller
    // writes u32s.
    const n = list.length;
    const out = new Uint32Array(n);
    for (let i = 0; i < n; i++) out[i] = i;
    return out;
  },
};
