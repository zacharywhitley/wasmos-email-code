# project / multi-interface

Exercises `project` on a cookie whose `static_grants` cover two
interfaces:

- `wasi:filesystem/types@0.2.3` (operations `[read]`)
- `wasi:http/outgoing-handler@0.2.0` (operations `[send]`)

The interfaces are inserted into the generator's `BTreeMap` in
non-sorted order (`wasi:http...` first, then `wasi:filesystem...`), so
the fixture proves that projection sorts by canonical WIT identity
before joining. Per FC-0027 §Variant 2 § `scope` derivation the
expected `scope` is:

```
wasi:filesystem/types@0.2.3 wasi:http/outgoing-handler@0.2.0
```

**Inputs**

- `input.fc` — the signed FC envelope with the two grants.

**Expected**

- `expected.jwt` — the projected JWT. `fc.grants` also renders sorted
  by interface identity (a byproduct of the same `BTreeMap` iteration
  order).
