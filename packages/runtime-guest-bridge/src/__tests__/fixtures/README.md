# Fixtures

Verbatim copies of the `wit-js-bindgen --role runtime-guest`
snapshot outputs from the W1a work in `~/git/wit-js-bindgen`. They
are consumed by the bridge's integration tests as the canonical
example of what W1c-lane consumers will import at runtime.

| File                                     | Source WIT (in `wit-js-bindgen`)               | Purpose                                                              |
|------------------------------------------|------------------------------------------------|----------------------------------------------------------------------|
| `record.runtime-guest.mjs`               | `tests/fixtures/06-record.wit`                 | Freestanding export, primitive record type round-trip.               |
| `counter-resource.runtime-guest.mjs`     | `tests/fixtures/12-counter-resource.wit`       | Guest-exported resource with constructor + methods.                  |
| `import-iface.runtime-guest.mjs`         | `tests/fixtures/20-import-iface.wit`           | Imported interface with two free functions — host provider path.     |
| `import-resource-ops.runtime-guest.mjs`  | `tests/fixtures/35-import-resource-ops.wit`    | Imported interface with a resource — router covers `[constructor]`, `[method]`, `[static]` alongside freestanding funcs. |

Refresh by re-copying from
`~/git/wit-js-bindgen/tests/expected/<n>/w.runtime-guest.mjs`
whenever the emitter's byte-frame contract changes; the bridge's
tests treat these as the source of truth for the emit contract.
