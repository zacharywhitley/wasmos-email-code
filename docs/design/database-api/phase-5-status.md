# Phase 5 — `wasmos:duckdb@1.0.0` (Slice A) — the falsification report

**Status:** Slice A LANDED 2026-09-25.

**Design charter (§33 Phase 5):** "Move the Wasm-hosted DuckDB implementation onto the same substrate. **Critical falsification step.** If DuckDB requires substantial changes to `wasmos:data`, determine whether the abstraction was SQLite-shaped. Do not simply add exceptions until DuckDB passes."

This document is the falsification report.

## The finding: wasmos:data v1 IS SQLite-shaped at the scalar-type level. Nested types are a wasmos:data v2 concern.

DuckDB's native `duckdb::types::Value` covers 24 variants. `wasmos_data::Value` covers 20. The overlap is clean; the gap is real; the crate rejects rather than coerces.

### Overlap — mapping holds cleanly

| DuckDB variant | wasmos:data mapping | Verified in tests |
|---|---|---|
| `Boolean` | `Value::Boolean` | `query_three_rows` |
| `TinyInt(i8)` | `Value::S8` | `integer_widths_roundtrip` |
| `SmallInt(i16)` | `Value::S16` | `integer_widths_roundtrip` |
| `Int(i32)` | `Value::S32` | `integer_widths_roundtrip` |
| `BigInt(i64)` | `Value::S64` | `integer_widths_roundtrip` |
| `UTinyInt(u8)` | `Value::U8` | `integer_widths_roundtrip` |
| `USmallInt(u16)` | `Value::U16` | `integer_widths_roundtrip` |
| `UInt(u32)` | `Value::U32` | `integer_widths_roundtrip` |
| `UBigInt(u64)` | `Value::U64` | `integer_widths_roundtrip` |
| `Float(f32)` | `Value::F32` | `float_and_double` |
| `Double(f64)` | `Value::F64` | `float_and_double` |
| `Text` | `Value::String` | `query_three_rows` + `null_roundtrip` |
| `Blob` | `Value::Bytes` | `blob_roundtrip` |
| `Geometry(WKB bytes)` | `Value::Bytes` (WKB carried as-is) | (no test — DuckDB emits Geometry only from spatial-extension SQL) |
| `Null` | `Value::Null` | `null_roundtrip` |

### Gap — DuckDB variants wasmos:data v1 does NOT cover

| DuckDB variant | Slice A behavior | Test |
|---|---|---|
| `HugeInt(i128)` | Read rejected with `ErrorCategory::Unsupported` | `hugeint_rejected_on_read` |
| `UHugeInt(u128)` | Rejected on read | (falls out of same code path) |
| `Interval { months, days, nanos }` | Rejected on read | `interval_rejected_on_read` |
| `Decimal` | Rejected on read (the `duckdb::types::Decimal → wasmos:data.Decimal` conversion — from rust_decimal to `{unscaled_value: string, scale: u8}` — is not authored in Slice A) | `decimal_bind_coerces_to_text_but_read_unsupported` |
| `Timestamp(TimeUnit, i64)` | Rejected on read (Slice A doesn't split `(TimeUnit, i64)` into wasmos:data `TimestampValue { date, time }`) | (no test — CAST-to-VARCHAR workaround is what real consumers use today) |
| `Date32(i32)` (days-since-epoch) | Rejected on read (Slice A doesn't compute year/month/day from days-since-epoch) | (same) |
| `Time64(TimeUnit, i64)` | Rejected on read | (same) |
| `Enum(EnumType, usize)` | Rejected on read | (same) |
| `List(Vec<Value>)` | Rejected on read | `list_rejected_on_read` |
| `Struct(OrderedMap<String, Value>)` | Rejected on read | `struct_rejected_on_read` |
| `Array(Vec<Value>)` | Rejected on read | same code path |
| `Map(OrderedMap<Value, Value>)` | Rejected on read | same code path |
| `Union(Box<Value>)` | Rejected on read | same code path |

**The rejection posture is deliberate.** Design §33 Phase 5: "Do not simply add exceptions until DuckDB passes." Silent coerce-to-string fallbacks for the unmapped types would let the crate compile without addressing the underlying design question.

### Two classes of gap

The unsupported set has two distinct shapes:

**Class 1 — scalar coverage extensions.** `HugeInt` / `UHugeInt` / `Interval` / `Decimal` (proper mapping) / `Date` / `Time` / `Timestamp` (proper mapping) all have straightforward wasmos:data v2 shape. They're either:

- Adding new `Value` variants (`S128(i128)`, `U128(u128)`, `Interval(IntervalValue)`).
- Authoring the missing conversion from DuckDB's representation to wasmos:data's existing types (`Decimal`, `Date`, `Time`, `Timestamp` — the wasmos types exist; the DuckDB-side glue doesn't).

Both are additive to wasmos:data. Neither invalidates the current SQLite integration (Phase 4 Slice A carries these types through unchanged; adding new `Value` variants leaves the SQLite side to either accept them or map to TEXT via its existing coerce-on-bind path).

**Class 2 — nested type shape.** `List` / `Struct` / `Array` / `Map` / `Union` / `Enum` push against a genuine design invariant. wasmos:data v1's tabular-data-not-SQL premise implicitly assumes rows carry scalar values. Nested types force decisions:

- Recursive `Value` variants (`Value::List(Vec<Value>)`, `Value::Struct(Vec<(String, Value)>)`). Cheap syntactically, expensive semantically — every downstream consumer that iterates a column now has to recurse.
- Or: a separate `wasmos:data-nested@1.0.0` package that model these as first-class types with their own schema descriptors (parallel to how `wasmos:arrow` is anticipated per design §26).

**Class 2 is a wasmos:data v2 design decision, not a Slice A follow-on.** Any real DuckDB consumer that needs nested types drives the decision when they surface — the current Slice A explicit-rejection posture means they can't accidentally consume with the crate without noticing.

## What the falsification says about wasmos:data v1

- **The scalar overlap works.** 15 of DuckDB's 24 native variants map cleanly to existing wasmos:data types. This is the majority of what real analytical SQL workloads carry.
- **Class 1 gaps are additions, not rewrites.** Extending wasmos:data with `S128` / `U128` / `Interval` and adding the missing DuckDB Date/Time/Timestamp/Decimal conversions is a bounded, non-breaking evolution. wasmos:data v1 stays live.
- **Class 2 gaps are a design fork.** Nested types either land as recursive `Value` variants (v2 breaking evolution) or as a companion `wasmos:data-nested` package (v1 stays live, new package for recursive types). This decision waits for a real consumer.

**wasmos:data v1 was not SQLite-shaped in a fatal way.** It was SQLite-shaped in the sense that its scalar coverage happens to match the SQLite intersection with DuckDB's most-common-native subset, which is the correct starting point. The remaining gaps are known, documented, and rejected explicitly at the ABI boundary — the opposite of "silently coerce until DuckDB passes".

## What landed

- `wit/deps/wasmos-duckdb/duckdb.wit` — `wasmos:duckdb@1.0.0`. Same resource shape as `wasmos:sqlite/session` (database / connection / statement / transaction / execution-result / transaction-mode), **plus** design §25's `resource appender` on `connection` with `append-row` / `flush` / `close`.
- `crates/wasmos-duckdb/` — Rust crate. Zero wasmtime dep (design §2.1 + §35). Deps: `wasmos-data`, `wasmos-runtime-api`, `duckdb 1.10` (bundled).
- `DuckdbConfig` + `DuckdbBackend` + `DuckdbService` mirror the wasmos-sqlite structure. `DuckdbService::bind` is a documented no-op (same Slice A/B posture as wasmos-sqlite; Slice B wires the WIT resource dispatch).
- 17/17 tests green including:
  - Backend basics: open, CREATE TABLE, INSERT rows_affected + last_insert_id-always-None.
  - Query flow: empty table, 3-row batch across INTEGER + VARCHAR + BOOLEAN columns.
  - Type coverage: all 8 integer widths (TINYINT / SMALLINT / INTEGER / BIGINT / UTINYINT / USMALLINT / UINTEGER / UBIGINT); FLOAT + DOUBLE; BLOB; NULL bind + read.
  - **Explicit-rejection tests: HUGEINT / INTERVAL / LIST / STRUCT / DECIMAL-read.** Every rejection surfaces as `DatabaseError { category: Unsupported, ... }` — the caller sees a typed refusal, not a garbage cast.
  - Decimal-bind-write path (coerce to VARCHAR literal) + explicit Slice A limitation note in the same test: `CAST(d AS VARCHAR)` is the current workaround for Decimal round-trip through Slice A.
  - Service registration + registry bind.

## Recommendations for wasmos:data v2

Ordered by evidence strength (i.e. by how much a real DuckDB consumer would need each):

1. **Add `Value::Decimal` DuckDB conversion.** wasmos:data already has `DecimalValue`; wasmos-duckdb Slice A just didn't author the DuckDB → wasmos direction. This is a follow-on within Slice A / B, not a v2 concern. Estimate: ~30 lines + a test.
2. **Add DuckDB Date/Time/Timestamp conversion.** Same shape — wasmos:data has the types, wasmos-duckdb needs to write the days-since-epoch → year/month/day arithmetic (and its inverse). Estimate: ~80 lines + tests.
3. **Add `Value::S128(i128)` + `Value::U128(u128)`.** Genuine v2 additions. Consider whether to add them as top-level variants or as an escape-hatch `Value::Wide(Vec<u8>)` big-endian representation. Recommend variants (better ergonomics; SQLite's TEXT-fallback path handles them uniformly).
4. **Add `Value::Interval(IntervalValue)`.** IntervalValue matches DuckDB's `{ months: i32, days: i32, nanos: i64 }`. Genuine v2 addition.
5. **Nested types — separate decision.** Class 2 above. Requires a design pass that considers recursive `Value` variants vs. a companion package. Defer until a consumer surfaces.

## Design invariants — held

- **§2.1** (Wasmtime is an implementation detail) — verified.
- **§3** (wasmos:data is tabular data, not SQL) — held; the falsification finding preserves this by choosing rejection over silent coercion.
- **§4** (SQLite and DuckDB retain separate semantic interfaces) — held; `wasmos-duckdb` and `wasmos-sqlite` are peer crates with zero cross-import.
- **§9** (no engine-specific runtime primitive) — verified; wasmos-runtime-api untouched.

## Cross-crate verification

- `wasmos-duckdb`: 17/17 green.
- `wasmos-sqlite`: 15/15 green (unchanged).
- `wasmos-data`: 19/19 green (unchanged — Phase 5 lands with **zero changes to wasmos:data v1**, which is itself part of the falsification finding).
- `wasmos-runtime-api`: 369/369 green.
- **Cross-crate aggregate: 420/420.**

## What Phase 6 has to consider

Phase 6 is "Advanced tabular integration" (design §33: tabular-source / batch streams / Arrow / DuckDB virtual tables / component-backed table functions / predicate+projection pushdown). Phase 5's finding steers what Phase 6 has to build:

1. **Any Phase 6 work that touches DuckDB's rich types** — analytical queries returning nested aggregates, virtual tables emitting Struct/List — starts by picking a Class 2 resolution.
2. **`wasmos:arrow`** (design §26 anticipates this as a peer package) is the natural home for zero-copy columnar transport. Arrow's schema model already handles nested types, so the Class 2 decision may resolve itself if `wasmos:arrow` becomes the vehicle.
3. **Predicate pushdown** demands schema round-trips a component understands; the current wasmos:data.Schema is enough for scalar predicates, insufficient for nested-column predicates. Same design fork.

Phase 6 waits for real consumer evidence per design §37; Phase 5's finding gives Phase 6 the specific gaps to target when that evidence arrives.
