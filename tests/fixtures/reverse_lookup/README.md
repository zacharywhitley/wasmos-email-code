# Reverse-lookup coverage fixtures (`tests/wiring_reverse_lookup.rs`)

Hand-authored fixtures covering the six coverage gaps A-F flagged in
the async series PR 2 adversarial review (commit `9512563` body).
Each fixture is a corner of the reverse core-import → WIT walk that
the shipped `tests/fixtures/wasm/` set does not exercise.

Two fixture homes:

* `tests/fixtures/wasm/` — baseline PR 2e fixtures (shared with the
  transpile tests).
* `tests/fixtures/reverse_lookup/` — Gap A-F reverse-lookup-only
  fixtures (this directory).

`tests/wiring_reverse_lookup.rs` reads baseline fixtures via
`fixture()` / `bytes()` / `resolve()`; this directory's fixtures via
`fixture_rl()` / `bytes_rl()` / `resolve_rl()`.

---

## 86-jco-root-shape.wasm — Gap A (positive)

**Test:** `root_wire_shape_86_hits`, `root_wire_shape_86_unknown_field_misses`.

**Shape:** literal `$root` at the core-module wire mod-name AND at
the enclosing Instantiate arg-name. First fixture to prove the
walker's step-1 strict compare matches jco's `$root` convention.

**Source:** [`86-jco-root-shape.wat`](86-jco-root-shape.wat) (direct
component form).

**Rebuild:**

```sh
wasm-tools parse \
  tests/fixtures/reverse_lookup/86-jco-root-shape.wat \
  -o tests/fixtures/reverse_lookup/86-jco-root-shape.wasm
```

---

## 83-iface-plain-func.wasm — Gap B (positive)

**Test:** `iface_plain_func_83_hits`, `iface_plain_func_83_unknown_field_misses`.

**Shape:** interface-literal wire (`local:demo/calc`, `double`)
reaching a plain (non-method, non-resource) iface func. Guards
against a regression where the Instance-typed-export scan only
recognises `[method]`-prefixed names on iface literals.

**Source:** [`83-iface-plain-func.wit`](83-iface-plain-func.wit) +
[`83-iface-plain-func.wat`](83-iface-plain-func.wat) (WIT world +
hand-authored core module).

**Rebuild:**

```sh
wasm-tools component embed \
  --world w \
  tests/fixtures/reverse_lookup/83-iface-plain-func.wit \
  tests/fixtures/reverse_lookup/83-iface-plain-func.wat \
  -o /tmp/83.embed.wasm
wasm-tools component new \
  /tmp/83.embed.wasm \
  -o tests/fixtures/reverse_lookup/83-iface-plain-func.wasm
```

---

## 82b-constructor-import.wasm — Gap C (positive)

**Test:** `iface_resource_constructor_82b_hits`,
`iface_resource_constructor_method_82b_hits`,
`iface_resource_drop_82b_misses`.

**Shape:** interface-literal wire whose core module imports
`[constructor]session` alongside `[method]session.get` and the
canon-intrinsic `[resource-drop]session`. Proves the Instance-typed-
export scan covers bracket-prefixed constructor mangling; a silent-
`None` here would have excluded constructors from PR 3's Asyncify
allow-list.

**Source:** [`82b-constructor-import.wit`](82b-constructor-import.wit) +
[`82b-constructor-import.wat`](82b-constructor-import.wat).

**Rebuild:**

```sh
wasm-tools component embed \
  --world w \
  tests/fixtures/reverse_lookup/82b-constructor-import.wit \
  tests/fixtures/reverse_lookup/82b-constructor-import.wat \
  -o /tmp/82b.embed.wasm
wasm-tools component new \
  /tmp/82b.embed.wasm \
  -o tests/fixtures/reverse_lookup/82b-constructor-import.wasm
```

---

## 84-static-import.wasm — Gap D (positive)

**Test:** `iface_resource_static_84_hits`,
`iface_resource_static_84_method_still_hits`.

**Shape:** interface-literal wire whose core module imports
`[static]session.make-default` alongside `[method]session.get-id`
and canon `[resource-drop]session`. Static-method mangling is a
distinct canonical-ABI form from method/constructor; the walker's
Instance-typed-export scan must traverse it identically.

**Source:** [`84-static-import.wit`](84-static-import.wit) +
[`84-static-import.wat`](84-static-import.wat).

**Rebuild:**

```sh
wasm-tools component embed \
  --world w \
  tests/fixtures/reverse_lookup/84-static-import.wit \
  tests/fixtures/reverse_lookup/84-static-import.wat \
  -o /tmp/84.embed.wasm
wasm-tools component new \
  /tmp/84.embed.wasm \
  -o tests/fixtures/reverse_lookup/84-static-import.wasm
```

---

## 95-nested-import-passthrough.wasm — Gap E (positive)

**Test:** `nested_import_passthrough_95_hits`,
`nested_import_passthrough_95_root_scope_missing`.

**Shape:** root re-declares a freestanding WIT import and passes it
as an Instantiate arg to a nested component whose inner core module
imports `env.log`. The reverse walk chases through the outer
Instantiate arg back to the root freestanding import, terminating
at `Some(("$root", "log"))`. Highest-signal gap: the exact walk
shape PR 3's Asyncify allow-list will run against real jco output
with nested-component adopts.

**Source:** [`95-nested-import-passthrough.wat`](95-nested-import-passthrough.wat)
(direct component form).

**Rebuild:**

```sh
wasm-tools parse \
  tests/fixtures/reverse_lookup/95-nested-import-passthrough.wat \
  -o tests/fixtures/reverse_lookup/95-nested-import-passthrough.wasm
```

---

## 87-dup-key-two-ci.wasm — Gap F (positive)

**Test:** `dup_key_two_ci_disambiguates_87`.

**Shape:** same core module `$mod` instantiated twice at root, each
Instantiate's `env` arg wired to a DIFFERENT canon-lower FromExports
bag (`$env_a` → `op-a`, `$env_b` → `op-b`). Both instantiates import
the same wire pair `(env, foo)`. Proves the walker keys
`core_import_provenance` on
`(component_path, local_core_inst_idx, imp_mod, imp_field)` so the
same wire pair at two CIs resolves independently. Companion canary
for the deferred PR 2.5 fix #3 (activation-id disambiguation in
`find_activating_instantiate`); passes on today's walker because
the reverse walk exercises forward steps 1-4 only.

**Source:** [`87-dup-key-two-ci.wat`](87-dup-key-two-ci.wat) (direct
component form).

**Rebuild:**

```sh
wasm-tools parse \
  tests/fixtures/reverse_lookup/87-dup-key-two-ci.wat \
  -o tests/fixtures/reverse_lookup/87-dup-key-two-ci.wasm
```

---

## Verifying byte-equal rebuilds

Every fixture .wasm is committed. To verify a fresh build matches
the committed bytes, run the rebuild recipe for each fixture and
diff:

```sh
for name in \
    86-jco-root-shape \
    83-iface-plain-func \
    82b-constructor-import \
    84-static-import \
    95-nested-import-passthrough \
    87-dup-key-two-ci ; do
  # ...run its recipe into /tmp/${name}.rebuilt.wasm, then:
  diff \
    tests/fixtures/reverse_lookup/${name}.wasm \
    /tmp/${name}.rebuilt.wasm \
  && echo "${name}: byte-equal"
done
```
