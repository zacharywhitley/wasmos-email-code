# unwrap / reject-non-canonical-base64

Constructs a well-formed three-segment JWT whose payload contains a
`fc-envelope` claim value with a base64url padding character (`=`).
FC-0027 §Variant 1 §Encoding requires the claim to be canonical
base64url (RFC 4648 §5, no padding), so `unwrap` MUST reject.

**Inputs**

- `input.jwt` — the malformed JWT string.

**Expected**

- `expected.error` — the error variant name (`NonCanonicalBase64`).

Implementations SHOULD surface an error with a name matching the
`expected.error` file. Non-Rust implementations MAY use a different
label, but the check they perform must be equivalent — reject any
`fc-envelope` value that carries `=`, `+`, or `/`.
