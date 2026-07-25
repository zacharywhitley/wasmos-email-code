# wrap / roundtrip-identity

Same signed FC envelope as `wrap/happy-path`. This fixture proves the
identity property `unwrap(wrap(envelope)) == envelope` at the byte
level.

**Inputs**

- `input.fc` — the signed FC envelope bytes.

**Expected**

- `expected.fc` — the same envelope bytes. A conforming implementation
  computes `unwrap(wrap(input.fc, {}, signer))` and asserts the
  returned `Vec<u8>` is byte-equal to `expected.fc`.

`input.fc` and `expected.fc` are byte-identical files. They are kept
separate so the assertion in a second implementation reads as a
direction ("wrap then unwrap must return this"), not as a self-check.
