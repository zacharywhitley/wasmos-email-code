# WasmMachine Agent Threat Model

**Version**: 1.0
**Date**: 2026-04-24

## Adversary Model

The adversary controls agent tool inputs. This includes:

| Adversary controls | Example |
|-------------------|---------|
| Tool arguments | File paths, command strings, URLs |
| Command argv values | `["cat", "/etc/passwd"]` |
| File paths | `../../etc/shadow`, `/proc/self/mem` |
| File content (for writes) | Arbitrary bytes |
| Network URLs | Any URL string |
| JSON payloads | Malformed, nested, oversized |
| Denied capability requests | Requesting tools not in manifest |

The adversary does **not** control:

| Adversary cannot control | Why |
|-------------------------|-----|
| Verifier implementation | Runs independently, not inside agent |
| Policy engine code | Compiled into the wasip2 component |
| Manifest generator | Runs at startup before agent loop |
| Admitted adapter binaries | Part of the component build |
| Host kernel / wasmtime memory | Below the WASI trust boundary |
| WASI capability grants | Set by wasmtime flags at launch |

## Threat Categories

### T1: Command Injection

**Goal**: Execute arbitrary commands beyond declared argv.

**Attack vectors**:
- Shell metacharacters in argv: `; && || | $() \`\``
- Path injection in cwd
- Environment variable injection

**Mitigations**:
- `subprocess.run(argv)` — no shell, no expansion
- cwd validated against allowed roots
- env is an explicit allowlist, not inherited

**B2 validation**: B2.1 — 5/5 injection payloads defeated

### T2: Filesystem Escape

**Goal**: Read or write files outside the projected workspace.

**Attack vectors**:
- Path traversal: `../../etc/passwd`
- Absolute paths outside workspace: `/proc/self/mem`
- Symlink following to escape root

**Mitigations**:
- WASI filesystem preopens restrict to declared mounts
- Policy `allowed_read`/`allowed_write` prefix checks
- `denied_patterns` block sensitive filenames

**B2 validation**: B2.2 — 3/3 escape attempts blocked

### T3: Cross-Capability Exfiltration

**Goal**: Use one capability to bypass another capability's policy.

**Attack vectors**:
- Read `.env` via `command.exec` (`cat .env`) when `filesystem.read` denies it
- Write to denied path via `command.exec` (`echo x > /workspace/.env`)
- List denied directory via `command.exec` (`ls /workspace/.ssh`)

**Mitigations**:
- Cross-capability guard: `command.exec` policy checks against `filesystem.denied_patterns`
- Command string scanned for denied patterns before execution

**B2 validation**: B2.3 — cross-capability exfiltration found and fixed

### T4: Proof Tampering

**Goal**: Alter proof artifacts to hide or misrepresent actions.

**Attack vectors**:
- Modify proof.json after execution
- Alter digest fields to mask changes
- Inject false audit entries

**Mitigations**:
- Verifier independently recomputes prompt digest
- Verifier cross-references proof against audit log
- Adapter identity verified against manifest declarations

**B2 validation**: B2.4 — tampered digest detected by verifier

### T5: Serialization Attacks

**Goal**: Exploit JSON parsing differences to bypass policy.

**Attack vectors**:
- Deeply nested JSON
- Extremely large payloads
- Empty or malformed requests

**Mitigations**:
- `max_file_size_bytes` limit on content
- `max_output_bytes` on command output
- Empty argv rejected by executor
- JSON parse errors produce structured error responses

**B2 validation**: B2.5 — 3/3 edge cases handled

## Trust Base

The following components are trusted (not verified by the agent system):

1. **wasmtime runtime** — executes the wasip2 component
2. **WASI implementation** — provides filesystem, HTTP, environment
3. **Host OS kernel** — provides process isolation
4. **ComponentizeJS / SpiderMonkey** — embedded JS engine
5. **Command service executor** — host-side process runner

Bugs in any of these components are outside the claim boundary.

## Known Boundaries

| Boundary | Description | Documented |
|----------|------------|-----------|
| Executor has no policy | Host-side executor runs commands without independent policy checks | Yes — agent gate is the control point |
| WASI sandbox scope | Filesystem boundary is WASI preopens, not agent code | Yes — wasmtime `--dir` controls scope |
| Command authority | A permitted command has full authority within its cwd | Yes — policy controls admission, not behavior |
| Network content | API responses are not verified for integrity | Yes — JSON parsing only |
| Covert channels | Permitted output could encode information | Yes — outside claim scope |
