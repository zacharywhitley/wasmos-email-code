# WasmMachine: Identity is content, not location

```
# same machine, different targets, identical identity
$ wasmmachine run hello.json
machine_id: blake3:9f3a7c12...

$ wasmmachine run hello.json --target ssh://host01
machine_id: blake3:9f3a7c12...
```

The digest doesn't change because identity is content, not location.

---

This is not a container image.

A WasmMachine:

- derives identity from a sealed spec (not tags)
- verifies every artifact by digest before execution
- admits deployment before running (capability + resource checks)
- runs the same machine across targets without changing identity

In Docker, moving an image across environments changes what it *means*.
In WasmMachine, moving a machine changes only where it runs, not what it is.

---

README (2-3 min read): [link]

- the comparison table (why this isn't Docker)
- the golden path (define, seal, validate, bundle, run — end to end)

Looking for feedback on:

- where the identity model is unclear
- where admission vs execution is confusing
