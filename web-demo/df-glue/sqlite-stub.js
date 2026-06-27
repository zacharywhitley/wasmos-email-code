// sqlite-stub.js — stub for the `sqlite:wasm/high-level@0.1.0` import
// the browser-host wasm declares (via crates/connectors-catalog::
// sqlite_backend's wasm-target wit-bindgen block).
//
// The in-memory browser path never reaches these — `SystemCatalog`
// stays None on the JS side. We provide a `Connection` class whose
// methods throw on use; if any path tries to invoke one in production
// the error is loud and actionable.

class StubConnection {
  constructor() {
    throw 'sqlite:wasm/high-level: Connection() called from in-memory ' +
          'browser path — no SQLite backend is wired in this demo.';
  }
}

export { StubConnection as Connection };
