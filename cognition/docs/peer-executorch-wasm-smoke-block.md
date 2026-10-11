# Peer executorch-wasm smoke rebuild — scoped block

**Status 2026-08-29:** BLOCKED at peer's `~/git/executorch/build-wasi-sdk/` state.

## Failure

`cmake --build ~/git/executorch-wasm/examples/smoke-wasi-sdk-xnnpack/build --target smoke` fails at wasm-ld:

```
wasm-ld: error: CMakeFiles/smoke.dir/runner.cpp.obj: undefined symbol:
  executorch::extension::make_tensor_ptr(...)
```

## Why

`runner.cpp` uses `executorch::extension::from_blob` which
transitively references `make_tensor_ptr` from
`~/git/executorch/build-wasi-sdk/extension/tensor/libextension_tensor.a`.
That symbol isn't in the peer's wasi-sdk-compiled archive.

## Root cause path

- Upstream pytorch/executorch defines `make_tensor_ptr` in
  `extension/tensor/tensor_ptr_maker.cpp`.
- Peer's `~/git/executorch/build-wasi-sdk/` was built at a point
  when the wasi-sdk build recipe didn't include `tensor_ptr_maker.cpp`
  in libextension_tensor.a's source list.
- Since then, `runner.cpp` (in `~/git/executorch-wasm/examples/smoke-wasi-sdk-xnnpack/`)
  grew a `from_blob` call that pulled in the missing symbol.

## Unblock

Rebuild `~/git/executorch/build-wasi-sdk/` from upstream HEAD:

```
cd ~/git/executorch
git fetch origin
git checkout main && git pull   # or a recent tagged tip
python -m venv .venv && source .venv/bin/activate
pip install -e .
# Then rerun peer's wasi-sdk build recipe:
cd ~/git/executorch-wasm
bash scripts/build-wasi-sdk.sh --clean
```

~1 hour dep operation. Once complete, re-run the smoke build.

## Downstream impact

Blocks:
- `#545 executorch-adopt-xnnpack golden add` — the peer's runner.cpp
  argmax_value emit (`executorch-wasm@634a5f4`) can't be tested
  end-to-end until the smoke rebuilds.
- Same block on any future changes to `runner.cpp` that need to run
  under a wasmtime host.

## Related

- `docs/wasi-nn-tvm-native-block.md` — TVM native lane block (unrelated
  cause, same "peer state needs work before this lands" pattern).
- `docs/wasi-nn-litert-webgpu-scoping.md` — WebGPU LiteRT row wiring
  block on a different tooling issue (wasm-ld `--skip-wit-component`).
