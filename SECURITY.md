# Security Policy

`wasmos-httpd` is a research project exploring how WasmOS integrates with
HTTP — both as a host that runs `wasi:http/proxy` application components
and (in the case-2 spike) as an eventual in-Wasm HTTP protocol engine.
Nothing here is production-grade. In particular, `crates/spike-hyper/` is
a feasibility spike that type-checks hyper's HTTP/1 machinery against a
WASI I/O adapter; it is not a deployed server.

## Supported Versions

There are no tagged releases yet. Security work targets `main` only.

| Version | Supported          |
| ------- | ------------------ |
| `main`  | :white_check_mark: |
| other   | :x:                |

## Reporting a Vulnerability

Please report suspected vulnerabilities privately, **before** filing a
public issue or pull request. Email:

    security@example.invalid

(placeholder — replace with the project's real security contact once one
is established).

Include, where possible:

- the commit SHA the report applies to,
- the crate or file involved (`crates/…`, `browser/…`),
- a minimal reproduction (component `.wasm`, `curl` invocation, or Node
  test), and
- your assessment of impact (crash, panic, sandbox escape, request
  smuggling, session confusion, etc.).

We will acknowledge receipt within a reasonable window given this is a
research project without a paid on-call rotation.

## What NOT to Report Publicly

Until a fix or mitigation is in `main`, please do **not** open GitHub
issues, pull requests, discussions, or public gists that:

- describe an exploitable defect in the CLI hosts (`wasmos http serve`,
  `wasmos http gateway`, `wasmos registry serve`),
- describe request smuggling, session-id confusion, or store leakage in
  the per-session gateway,
- describe sandbox-escape paths from the guest component through
  `wasi:http` or the Service Worker adapter under `browser/`.

Non-exploitable bugs, panics on obviously malformed input, and general
hardening ideas are fine to file as normal issues.

## Scope Notes

- The case-2 spike (`crates/spike-hyper/`) is **not** production HTTP
  server code. Findings there are welcome but should be framed as
  spike-level observations, not exploits of a shipped server.
- Third-party dependencies (hyper, wasmtime, wstd-axum, etc.) should be
  reported upstream when the defect is in their code, not in our
  integration.
