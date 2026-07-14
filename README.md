# wasi-fs-overlay

A copy-on-write [WASI Preview 2](https://github.com/WebAssembly/WASI/tree/main/wasip2)
`wasi:filesystem` decorator.

Composed onto any `wasi:filesystem` provider (host preopen,
[`zerofs-wasm`](https://github.com/tegmentum/zerofs-wasm), another
overlay), it exposes a **union view**: reads fall through
`overlay → base`, writes always land in the overlay, deletions
create whiteout markers so the base doesn't leak back through.

```text
    guest imports wasi:filesystem
                │
                ▼
         ┌────────────┐
         │  overlay   │  (this component)
         │  decorator │
         └──┬───────┬─┘
   base  ▼        ▼  overlay
  ┌──────────┐  ┌──────────┐
  │ any fs   │  │ any fs   │
  │ (ro or   │  │ (writes  │
  │  rw)     │  │  land)   │
  └──────────┘  └──────────┘
```

Composition-friendly: base and overlay are separate imports named
`base` and `overlay` so `wac plug` can wire different providers into
each slot. Ship-alongside adapter shims translate a standard
`wasi:filesystem` provider into the small `overlay-fs:backing`
interface this component consumes.

## Whiteout scheme

Union mounts have to answer: how does the overlay say "the file that
would be at path `foo` no longer exists, don't fall through to base"?

We use the same convention AUFS pioneered and OverlayFS uses in
"file-based" mode: a regular file named `.wh.<name>` in the same
directory shadows an entry `<name>` from the base. A directory
becomes _opaque_ (no base entries leak through it at all) when it
contains a file named `.wh..wh.opq`.

Chosen this way because it works over any `wasi:filesystem` provider
— no character-device or xattr support required. Trade-off: guest
programs that create files literally named `.wh.foo` see the overlay
misbehave. That collision is documented, not prevented.

## Status

Under construction. See `crates/overlay/` for the component and
`docs/` (forthcoming) for the internal design.

## License

MIT or Apache-2.0, at your option.
