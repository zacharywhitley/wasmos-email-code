# wasmos-runtime-api surface discipline

**Date opened**: 2026-09-17
**Status**: canonical rule for `runtime/api/src/**`.
**Scope**: the API shape *and* its documentation, not just
docstring wording.

WasmOS is a general-purpose wasm runtime abstraction. Fiji is
one consumer of it, not an extension of its specification. The
same rule applies to every other consumer (girder, ducklink,
THWSP, fortunecookie): they consume; wasmos abstracts.

## The rule

1. **Do not add APIs to wasmos solely to accommodate a specific
   consumer.** If the only motivating workload is one consumer,
   the primitive belongs on the consumer side, not in wasmos.

2. **When a consumer port cannot be expressed through the
   existing wasmos API, stop and identify the missing
   general-purpose runtime capability.** Frame it in wasm-level
   terms — memory, tables, imports, callbacks, guest lifecycle
   — with no consumer-domain naming. Ask whether another
   consumer with a similar shape would use it too. If no,
   the primitive belongs on the consumer side.

3. **Prefer existing wasmos / WASI abstractions.** Before
   proposing a new primitive, exhaust the current surface. The
   fiji-substrate host-JIT install path today uses raw
   wasmtime because no existing wasmos primitive covers the
   host-thread install shape and the consumer chose to hold
   the wasmtime dep rather than push wasmos toward it — that
   is the correct application of this rule.

4. **A new wasmos API represents a runtime capability that
   makes sense independently of any one consumer.**
   `instantiate_dylink_pair` qualifies (wasi-sdk PIC is a
   standard tool-conventions concept; any PIC host would use
   it). A hypothetical `install_jvm_method_body` would not.

5. **No API names, types, semantics, or lifecycle assumptions
   may reference or encode consumer-domain concepts.** Not
   just the docstrings — the *shape* must stand on its own.
   Class-loading, JIT-broker patterns, actor mailboxes,
   grant-approval flows have their homes in the consumer
   crates.

## Where the workload trace lives

ADR-0029 §7 requires primitives to derive from a real workload.
That trace stays — it moves to design docs, not into the API
surface:

  * Phase docs (`phase-6-*.md`) record the driver at design
    time. This is the canonical record.
  * BACKLOG.md items link to whichever design doc carries the
    driver.
  * `git log` on `runtime/api/src/**` carries the "why did this
    change" narrative.
  * Docstrings on public items carry the "what does it do" in
    wasm-level terms.

## What the rule does NOT cover

  * Wasm-level naming that a consumer's domain happens to share
    (`wasi-sdk`, `dylink.0`, `_start`, `wasi:*` interfaces,
    `GOT.func`, `__indirect_function_table`) is fine — those
    are wasm / wasi tool-conventions concepts, not consumer
    names.
  * Workspace-level `Cargo.toml`, `CLAUDE.md`, `BACKLOG.md`,
    and doctrine files may reference consumers freely — those
    describe the ecosystem, not the abstraction.
  * Adapter implementations (`runtime/wasmtime/**/*.rs`) may
    reference consumers in *comments* when a specific workload
    drove an implementation choice (e.g. a workaround). Adapter
    code is not consumer-facing surface.

## Auditing an addition

Before landing a new primitive on `runtime/api/src/**`:

  * Read the primitive's proposed docstring aloud without the
    name of any consumer project mentally substituted. Does
    the description tell a new reader what the primitive does?
  * Grep the diff for consumer names: `fiji|openjdk|jdk|JNI|
    JVM|libjvm|girder|ducklink|thwsp|fortunecookie|fc-`. Hits
    on `runtime/api/src/**` are red flags.
  * Ask: "If fiji disappeared tomorrow, would this primitive
    still be in the API?" If no, retract.

## Enforcement

  * Grep gate:
    `grep -rn 'fiji\|openjdk\|jdk\|JNI\|JVM\|libjvm'
    runtime/api/src/` should return no hits. Same for other
    consumer names.
  * Reviewer discipline: fits a pre-commit hook if drift
    becomes a pattern.

## Precedents

  * 2026-09-17 — `ModuleInstance::compile_module_and_install_into_table`
    removed. Landed for a fiji host-JIT path, no consumer wired
    it. Retraction was clean; fiji-substrate keeps its raw-
    wasmtime host-thread install path.
  * 2026-09-17 — 23 `Motivating workload: fiji-*` blocks
    scrubbed from `runtime/api/src/*.rs`. Driver traces moved
    to design docs.

## Related

  * `security-posture.md` — same shared-doctrine format, same
    audience.
  * BACKLOG.md § "how to add to this backlog" — the workload
    trace convention.
  * ADR-0029 §7 — the per-workload derivation rule this
    complements (workload derivation ≠ workload naming on the
    API surface).
