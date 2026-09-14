All checks pass: `cargo check`, `cargo clippy --all-targets -- -D warnings`, and 284 tests (up from the 185 M3 baseline).

---

## Summary

**Scope delivered:** strings + lists + canon-opt runtime carrier for `crates/wasmcm-canonical/`. Aggregate types (record/tuple/flags/enum) landed in a parallel agent's changes; my work sits alongside them additively.

### New API + module structure

- **`canon.rs` (new module)** — `CanonOpts<'a>` carrying `Option<&mut [u8]>` memory, `Option<ReallocFn<'a>>`, `StringEncoding`, `Option<PostReturnFn<'a>>`; `#[non_exhaustive]`, `Default`, custom `Debug` that redacts closure internals. `ReallocFn = &'a mut dyn FnMut(u32, u32, u32, u32) -> Result<u32, CanonError>` and `PostReturnFn = &'a mut dyn FnMut() -> Result<(), CanonError>`. Re-exports `wasmcm_ir::StringEncoding` (three arms Utf8/Utf16/Latin1Utf16) so ir and runtime share one vocabulary.

- **`layout.rs`** — fixed M3 P1 #2: `size_of(String) = 8`, `alignment(String) = 4`, `flatten(String) = [I32, I32]`; `size_of(ErrorContext) = 4`, `alignment = 4`, `flatten = [I32]`. Added `size_of_list`, `alignment_list`, `flatten_list` (all header-only: 8 / 4 / `[I32,I32]`), and `CANON_ABI_MAX_STRING_BYTES = (1 << 31) - 1` with the spec citation.

- **`mem.rs`** — added `pub const UTF16_TAG = 1 << 31` plus `load_string(mem, offset, encoding)`, `store_string(mem, realloc, encoding, offset, s)`, `load_list<F>(mem, offset, elem_size, load_elem)`, `store_list<F>(mem, realloc, offset, elem_size, elem_align, items, store_elem)`. Empty strings / lists short-circuit with `ptr = 0` so callers can pass a NULL sentinel.

- **`flat.rs`** — added `ParamMode { Flat, Memory { size, align } }`, `flat_or_memory_params(flats, size, align)`, `flat_or_memory_results(...)` for spilled-arg / spilled-result detection at the `MAX_FLAT_PARAMS = 16` / `MAX_FLAT_RESULTS = 1` boundaries.

- **`value.rs`** — added `ComponentValue::Str(String)` and `ComponentValue::List(Vec<ComponentValue>)` alongside existing arms; `kind_str` + `PartialEq` extended.

- **`lib.rs`** — re-exports all new items.

### Encoding round-trips

Each encoding is symmetric: `store_string` encodes to a per-encoding byte buffer, calls `realloc` for the payload region, writes the payload, then the `(ptr, tagged_code_units)` header. `load_string` reads the header, runs `resolve_tagged_code_units` (spec's `latin1+utf16` tag-bit demux), then decodes. UTF-8 uses `core::str::from_utf8`; UTF-16 uses `core::char::decode_utf16` (rejects unpaired surrogates as `InvalidChar`); latin1 maps each byte directly through `char::from(u8)`. `latin1+utf16` encoder tries latin1 first and only falls back to `utf16 | UTF16_TAG` when a code point exceeds `0x00FF`.

### Spilled-arg detection

Length-driven: `flat_or_memory_params` returns `Flat` iff `func_flat_types.len() <= MAX_FLAT_PARAMS`, else `Memory { size, align }` — the size/align of the enclosing params tuple, computed by the caller (typically `wasmcm-runtime` walking `wasmcm-ir` types with the layout helpers). Same shape for results at `MAX_FLAT_RESULTS`.

### Tests added

54 new tests across three files: `tests/string.rs` (29 — round-trips for empty/ASCII/two-byte `é`/four-byte `🦀` across all three encodings, latin1-vs-utf16 branch selection, invalid UTF-8/unpaired surrogate rejection, layout constants, `CANON_ABI_MAX_STRING_BYTES`, `UTF16_TAG`, OOB paths, realloc-error propagation), `tests/list.rs` (14 — u32 lists at 0/1/10/100 elements, char lists with ASCII/astral mix, surrogate rejection, count·elem overflow, OOB), `tests/canon_opts.rs` (11 — default field values, closure-redacting Debug, `ParamMode` behavior at the 16/1 boundaries). Total: 185 → 284 tests, all green; clippy pedantic clean with `-D warnings`.

Files touched:
- `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-canonical/src/canon.rs` (new)
- `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-canonical/src/layout.rs`
- `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-canonical/src/mem.rs`
- `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-canonical/src/flat.rs`
- `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-canonical/src/value.rs`
- `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-canonical/src/lib.rs`
- `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-canonical/tests/{string,list,canon_opts}.rs` (new)