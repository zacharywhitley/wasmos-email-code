# Examples

End-to-end examples showing how FortuneCookie is issued, presented, and
verified.

## Planned examples

- **hello-cookie** — the minimum viable FortuneCookie: one `verify` component
  that always allows, signed and packaged into a `.fc` artifact.
- **time-window** — a cookie whose sole constraint is a time-of-day interval.
- **delegated-github** — a cookie issued by an organisation, then attenuated
  by a user to further restrict access to a specific repository.
- **cloud-workload** — a resolver-driven cookie asserting a SPIFFE identity
  for a Kubernetes workload before allowing an API call.

Each example will contain:

- source for its components,
- an issuer script that produces the `.fc` artifact,
- a verifier invocation showing how to run it against the reference runtime,
- a walk-through in `README.md` explaining the authorization graph.

## Layout (planned)

```
examples/
  hello-cookie/
    components/
    build.sh
    hello.fc
    README.md
```

Nothing runnable lives here yet.
