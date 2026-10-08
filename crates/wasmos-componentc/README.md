# wasmos-componentc

The Component-Model compiler CLI. Drives the new two-level
component-opt chain (CSIR + CEIR) from the command line.

## Subcommands

| Subcommand           | Purpose                                                          |
|----------------------|------------------------------------------------------------------|
| `dump-csir`          | Decode a component to CSIR and print it.                         |
| `emit-wasm`          | Decode → lower → emit (byte-identical pass-through on unedited). |
| `compose`            | Execute a wac-lite plan and dump composed CSIR.                  |
| `optimize`           | Run the pipeline and emit optimized wasm bytes.                  |
| `validate`           | Frontend decode + CSIR verify + `wasmparser` validate.           |
| `inspect`            | Dump CSIR text or deterministic JSON.                            |
| `passes`             | List the registered passes for an `-O` level.                    |
| `inspect-optimize`   | Run the pipeline on a component and print applied / rejected / info remarks. |

Every subcommand accepts `-` as input path for stdin.

## Discovering what the optimizer did

Point `inspect-optimize` at a composed component to see:

- which WIT boundaries got fused (`applied`),
- which boundaries did NOT (`rejected`) and the specific guard
  that stopped the chain,
- diagnostic census remarks (`info`).

```sh
wasmos-componentc inspect-optimize path/to/composed.wasm --opt-level=O3
wasmos-componentc inspect-optimize path/to/composed.wasm --opt-level=O3 --json | jq .rejected
```

See **`docs/design/component-opt-usage.md`** for the output format,
how to act on a rejection, and the matching composer-side env-var
surface (`WASMOS_COMPOSE_OPTIMIZE`, `WASMOS_COMPOSE_TRACE`,
`WASMOS_COMPOSE_REPORT`).
