All green. Summary of what landed:

M4 fixed-shape aggregate arms (record/tuple/flags/enum) landed in `crates/wasmcm-canonical/`. Workspace: 284 tests passing (up from 185), clippy pedantic clean with -D warnings, cargo check clean.

**Value layer** (`src/value.rs`): added `Record(Vec<(String, ComponentValue)>)`, `Tuple(Vec<ComponentValue>)`, `Flags(Vec<String>)`, and `Enum { case, case_index }` arms to `ComponentValue`. Dropped `Copy` (aggregates own data); kept `Clone` and hand-written `PartialEq/Eq`. Shared the enum with the parallel string+list agent, whose `Str`/`List` arms also landed.

**Layout** (`src/layout.rs`): added `FieldLayout { align, size }` plus `alignment_of_record`/`size_of_record`/`flatten_record` (empty-record safe, saturating add), tuple aliases, `alignment_of_flags`/`size_of_flags`/`flatten_flags`/`num_i32_flags` (per §Element Size: 0/1/2/4·ceil(N/32)), and `discriminant_size`/`alignment_of_enum`/`size_of_enum`/`flatten_enum`.

**Recursion pattern**: callbacks (task-brief option b). Callers walk their own type shape, pre-compute a `FieldLayout` per member (leaves via `alignment` + `size_of`, aggregates via recursive layout helpers), then pass a `FnMut(idx, mem, off)` load closure or `FnMut(idx, value, mem, off)` store closure — keeps the crate canonical-crate independent of any type struct.

**Memory** (`src/mem.rs`): `load_record`/`store_record` (padded field walk, positional name match), `load_tuple`/`store_tuple`, `load_flags`/`store_flags` (bit-packed LE across ceil(N/32) i32 slots), `load_enum`/`store_enum` (1/2/4-byte discriminant per case count). Also reordered `load_scalar` to reject `String`/`ErrorContext` before the read.

**Flat** (`src/flat.rs`): `flat_lift_record`/`flat_lower_record`, tuple analogues, `flat_lift_flags`/`flat_lower_flags` (packs bits via u128, then splits into i32 slots), `flat_lift_enum`/`flat_lower_enum` (single i32 discriminant).

**Error** (`src/error.rs`): added `EnumDiscriminantOutOfRange { discriminant, cases }`, `UnknownEnumCase(String)`, `UnknownFlagLabel(String)`.

**Tests**: +54 tests (24 aggregate layout in `tests/layout.rs`, 25 mem/flat round-trips in `tests/aggregates.rs`, plus updated existing tests to `&ComponentValue` since Copy was dropped). Coverage per brief: record{i32,i32}=8/align 4/[I32,I32], record{i8,i32}=8 (pad-to-4), nested record round-trip through mem, tuple{i32,f64}=16 (pad-to-8), flags N=5 into 1 byte / N=17 into 4 bytes / N=33 spans 2 i32 slots, enum-3 uses 1-byte discriminant, enum-257 widens to 2, flat-lift/flat-lower round-trips for each aggregate.

Files touched:
- `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-canonical/src/{value,error,layout,mem,flat,lib}.rs`
- `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-canonical/tests/{layout,flat,mem}.rs`
- `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-canonical/tests/aggregates.rs` (new)