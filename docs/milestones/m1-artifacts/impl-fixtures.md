All 12 fixtures build and validate cleanly. Here is the summary.

---

Authored all 12 Milestone 1 seed fixtures under `tests/fixtures/`:

- `00-empty/source.wat` — bare `(component)`
- `01-scalar/source.wat` — `add(u32,u32) -> u32`, no memory needed
- `02-multi-param/source.wat` — `sum9` with 9 u32 params
- `03-string-in/{source.wat,world.wit}` — `log(string)` (exported, not imported)
- `04-string-out/{source.wat,world.wit}` — `hello() -> string` with post-return
- `05-list/{source.wat,world.wit}` — `sum(list<u32>) -> u32`
- `06-record/{source.wat,world.wit}` — `translate(point) -> point`
- `07-tuple/{source.wat,world.wit}` — `swap(tuple<u32,string>) -> tuple<string,u32>`
- `08-variant-option-result/{source.wat,world.wit}` — `process(status, option<u32>) -> result<string,u32>`
- `09-flags-enum/{source.wat,world.wit}` — `set-perm(perm)` + `set-color(color)`
- `10-nested-records/{source.wat,world.wit}` — record → record → list<record>
- `11-two-modules/source.wat` — two core modules, both instantiated, one export each

wasm-tools 1.252.0 was available. All 12 `.wasm` files were regenerated (matching what `just regenerate-fixtures` would do — `just` itself is not on the shell PATH, so I invoked the recipe's inner loop directly) and all 12 pass `wasm-tools validate`.

Two things were harder than expected:
1. Slot 04 (post-return): wasmparser requires the spilled-result convention where the core func returns a single i32 pointer and the post-return receives that same i32 (not a flat `(param i32 i32)` for `(ptr,len)`). Fixed the sig and comment explains it.
2. Slots 06/08/09/10: any component-level exported func whose signature mentions an internal named record/variant/flags/enum type is rejected with "func not valid to be used as export". The fix is to first export the type at the component boundary (`(export $out "name" (type $t))`) and reference the exported alias in the func signature. Tuples/options/results are structural and don't need this. This pattern is now documented inline in the affected `.wat` sources.

Slot 03 diverges from the design-doc snippet, which imports `log` — that pattern requires a cyclic memory/realloc setup orthogonal to what the fixture actually tests. I made it an export and noted the deviation in the file's header comment. Nothing is speculative; every fixture parses and validates.