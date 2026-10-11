# ExecuTorch peer branch state — 2026-09-14

`~/git/executorch/` was downgraded from HEAD (ExecuTorch 1.5.0 +
cognition-side patches) to `v1.4.1` on branch `downgrade-v1.4.1-pinned`
to fix the `make_tensor_ptr` ABI drift that broke `executorch-bench-native`
linking through `executorch-sys 0.12.1` (which explicitly targets 1.4.1
per its README).

## Result

Full `scripts/native-build.sh build --workspace` runs to `Finished` in
51 seconds with zero errors — every previously-failing bin
(including `executorch-bench-native`) now links cleanly.

## What was preserved

- **Backup branch:** `backup-pre-downgrade-2026-09-14` on `~/git/executorch/`
  points at the pre-downgrade HEAD.  To restore the 1.5.0 state:
      cd ~/git/executorch && git checkout backup-pre-downgrade-2026-09-14

- **MobileNetV2 export scripts patch** (`feat(scripts): MobileNetV2
  export scripts for CoreML / MPS / Identity smoke variants`) was
  cherry-picked onto v1.4.1 and lives at `downgrade-v1.4.1-pinned` HEAD.

## What did NOT re-apply cleanly

- **`wasi-sdk-p2.patch`** (this dir) — the cognition-side
  `chore(wasi-sdk): apply executorch-wasm patches for wasi-sdk-p2 build`
  commit touches `backends/webgpu/CMakeLists.txt` which is a 1.5.0
  addition that does NOT exist in v1.4.1.  Aborted the `git am`.

  The full wasm-sdk patch set lives at `~/git/executorch-wasm/patches/`
  and applies via `apply.sh` — that's the authoritative source when
  wasm builds are needed again.  To re-establish the wasm lane
  against a peer at 1.5.0:

      cd ~/git/executorch
      git checkout backup-pre-downgrade-2026-09-14
      # (1.5.0 with the wasi-sdk patch already in tree)

  Or against v1.4.1 with a subset of the patches:

      cd ~/git/executorch
      # apply the patches that don't need backends/webgpu
      bash ~/git/executorch-wasm/patches/apply.sh
      # some hunks will fail; skip the webgpu-adjacent ones

The `wasi-sdk-p2.patch` here is kept as a portable snapshot of the
exact commit that was on the pre-downgrade HEAD, useful when
rebasing the peer to a future version that has `backends/webgpu`.
