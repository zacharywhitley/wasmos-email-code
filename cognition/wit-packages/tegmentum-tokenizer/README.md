# tegmentum:tokenizer — vendored WIT (source of truth: stringcheese)

Canonical WIT for the `tegmentum:tokenizer@0.1.0` interface. Vendored
here from `~/git/stringcheese/component/wit/tokenizer/stringcheese-
tokenizer.wit`.

## Ownership

**stringcheese owns the WIT.** This directory ships a byte-for-byte
copy so cognition's cargo-component path-deps + wit-parser walks
resolve the interface without requiring the sibling repo on disk.
Updates flow FROM stringcheese TO cognition — never edit
`wit/tokenizer.wit` here directly.

## Positioning

Tokenizer is treated as a wasm COMPONENT, not a host primitive:

- **Consumer** — an LLM guest (e.g. `cognition-t5-component-ort`,
  `cognition-t5-component-ort-past-kv`) imports
  `tegmentum:tokenizer/tokenizer@0.1.0`. No tokenizer state lives
  in the guest.
- **Provider** — a stringcheese pack component exports the same
  interface. `stringcheese-tokenizer-component` is the reference
  BPE implementation; sibling packs ship pre-loaded backends
  (`stringcheese-tokenizer-component-cl100k`,
  `stringcheese-tokenizer-component-whisper`, etc.).
- **Composition** — happens at cognition boot time via wasmos'
  `sys:compose@1.0.0` (plan-v1 CBOR). The cognitionc `submit-plan`
  subcommand (already shipped) hands a plan describing "this guest
  imports tokenizer, plug in that provider" to the wasmos runtime,
  which stitches the two components. `wac plug` is NOT used.

Contrast with the two other tokenizer WITs previously present in the
tree:

- `hf:tokenizers/tokenizer-interface` — host-satisfied (never wired
  in cognition; kept in `wit/deps/hf-tokenizers/` as a historical
  import; T5 slice-4 previously imported it but has been retrofitted
  to `tegmentum:tokenizer`).
- `cognition:tokenizer@1.0.0` (retired) — my speculative host-
  satisfied duplicate, deleted in favor of stringcheese's
  component-satisfied model.

## Layout

```
wit-packages/
  tegmentum-tokenizer/
    wit/
      tokenizer.wit   — vendored copy (source of truth: stringcheese)
    README.md         — this file
```

`wit/deps/tegmentum-tokenizer/tokenizer.wit` is a symlink to the file
above so cargo-component's per-crate `[target.dependencies]` walk +
`wasm-tools component wit` resolution both find the interface via the
existing `wit/deps/` convention.

Guest crates that import `tegmentum:tokenizer` copy the same WIT under
their local `wit/deps/tegmentum-tokenizer/` (matching the copy pattern
`cognition-t5-component-ort` uses for its own deps subtree).

## Refresh procedure

To pull a newer stringcheese WIT:

```sh
cp ~/git/stringcheese/component/wit/tokenizer/stringcheese-tokenizer.wit \
   wit-packages/tegmentum-tokenizer/wit/tokenizer.wit
# Update the same file under each importing crate's wit/deps/:
for crate in cognition-t5-component-ort cognition-t5-component-ort-past-kv; do
  cp wit-packages/tegmentum-tokenizer/wit/tokenizer.wit \
     crates/$crate/wit/deps/tegmentum-tokenizer/tokenizer.wit
done
# Then rebuild + confirm the WIT round-trip check still passes on each
# consumer's build script.
```
