# `v86-posix-stub`

A strict-stub wasm component that exports `v86:posix/process@0.1.0` (see
[`../../wit/posix.wit`](../../wit/posix.wit)). Every `spawn` call returns
`SpawnError::GuestNotReady`; every method on the `process` resource
returns the safest possible default.

## Why this exists

The python-wasm side (`cpython-ext/_v86_posix/`) and the composectl plan
(`python-wasm/plans/python-v86.json`) are both wired against
`v86:posix/process@0.1.0`. Until [`v86-component`](../v86-component) grows
a real implementation that dispatches `spawn` into a guest-side `execve`
— the follow-on work described in
[`../../docs/posix-extension-wit.md`](../../docs/posix-extension-wit.md) —
composing the `python+v86` plan needs *something* to plug into that
import slot. This crate is that something: a 72 KB component that
satisfies the interface structurally so the plan can instantiate
end-to-end.

`SpawnError::GuestNotReady` is documented on the WIT variant as a
retriable transient — exactly the right shape for "the guest isn't
serving spawns yet", so callers branching on it don't see a misleading
permanent failure.

## Build

    cargo build --release --target wasm32-wasip2 -p v86-posix-stub

Output: `target/wasm32-wasip2/release/v86_posix_stub.wasm` (~72 KB).

## Use

    V86_COMPONENT_WASM=$(pwd)/target/wasm32-wasip2/release/v86_posix_stub.wasm \
        make composectl-plan-v86       # from python-wasm/

(Or pass the same path directly to a composectl emit invocation.)

## Replacing this with the real impl

When `v86-component` exports `v86:posix/process`, the swap is just a
different content digest for the `v86` component slot in
`plans/python-v86.json`. No consumer of the WIT changes — same package,
same interface, same types. This crate can be deleted at that point.

## Regenerating the bindings

If `~/git/v86/wit/posix.wit` changes:

    # Re-vendor the interface-only copy (the world block is stripped
    # because this crate declares its own world):
    python3 -c "
    import pathlib, re
    src = pathlib.Path('wit/posix.wit').read_text()
    out = re.sub(r'// -+\s*\n// World[^\n]*\n//[^\n]*\n// -+\s*\n\s*\nworld v86-posix \{[^}]*\}\s*\$', '', src, flags=re.DOTALL)
    pathlib.Path('crates/v86-posix-stub/wit/deps/v86-posix/posix.wit').write_text(out)
    "
    wit-bindgen rust --world v86-posix-stub --generate-all \
        --out-dir crates/v86-posix-stub/src \
        crates/v86-posix-stub/wit/
