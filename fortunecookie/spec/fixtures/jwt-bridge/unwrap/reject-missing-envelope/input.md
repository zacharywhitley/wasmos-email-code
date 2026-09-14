# unwrap / reject-missing-envelope

A valid Ed25519-signed JWT whose payload carries only the `iss` claim
(`did:web:conformance.example`) — no `fc-envelope`. The `unwrap` path
MUST reject with the pinned error variant.

**Inputs**

- `input.jwt` — the valid-but-non-wrapping JWT string.

**Expected**

- `expected.error` — the error variant name (`MissingEnvelope`).

A second implementation reports the same-shaped rejection: "payload
parsed but the fc-envelope claim is absent — not a wrapped envelope."
