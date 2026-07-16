# Standard component library

Reusable, signed WebAssembly components that implement common authorization
building blocks.

## Component categories

Components fall into four categories (FC-0001, §9):

- **Constraint components** — decide whether authorization should continue
  (time-of-day, source IP range, MFA freshness, license validity, ...).
- **Attribute producers** — compute or fetch attributes consumed downstream
  (department, clearance level, cloud account, Kubernetes namespace, ...).
- **Resolvers** — retrieve information from external systems (LDAP, OIDC,
  SPIFFE, Kubernetes, cloud metadata, TPM measurements, ...).
- **Explanation components** — produce human-readable diagnostics for
  authorization outcomes.

## Initial candidates

The following are anticipated as first-party components once the interfaces
stabilise:

- `time-window` — allow only inside a given interval.
- `ip-cidr` — allow only from listed CIDRs.
- `oidc-claim` — assert an OIDC ID token contains a required claim.
- `spiffe-id` — match a SPIFFE ID against a pattern.
- `github-team` — assert membership in a GitHub team.
- `tpm-measurement` — verify a TPM PCR quote.

Each component ships as:

- source (any language that targets the Component Model);
- a compiled `.wasm` component pinned by content hash;
- a signed FortuneCookie manifest fragment that references it.

## Layout (planned)

```
components/
  README.md
  <category>/<name>/
    src/
    wit/                # component-specific WIT (in addition to the standard interfaces)
    README.md
```

Nothing lives here yet — components will land alongside FC-0004 and FC-0009.
