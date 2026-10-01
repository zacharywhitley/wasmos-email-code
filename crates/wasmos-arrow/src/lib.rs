//! `wasmos-arrow` — Arrow-compatible peer to `wasmos:data`.
//!
//! Deferred-plan Item 5 (2026-09-25) — gated in after the
//! `wasmos-data-bench` profiling harness observed +24% overhead
//! on the materialised-batch path (well above design §36's 5%
//! threshold).
//!
//! # Scope
//!
//! - [`ArrowBatch`] — Rust mirror of the WIT `arrow-batch` record
//!   (schema + row-count + Arrow IPC stream bytes).
//! - Explicit conversions between `wasmos_data::Batch` and
//!   `arrow::record_batch::RecordBatch` via
//!   [`data_batch_to_arrow`] and [`arrow_to_data_batch`].
//! - Explicit conversions between the ABI-facing bytes payload
//!   ([`ArrowBatch::encode`] / [`ArrowBatch::decode`]) and the
//!   `arrow::RecordBatch` runtime shape.
//!
//! # Not the default
//!
//! Design §26 explicit: Arrow is NOT mandatory. `wasmos:data`'s
//! materialised `Batch` remains the correctness baseline; this
//! crate serves perf-critical consumers who want columnar
//! zero-copy transport.
//!
//! # Not covered here
//!
//! - **DuckDB replacement-scan adapter.** DuckDB exposes Arrow
//!   natively via `arrow_stream` / `arrow_from_scan` in the
//!   duckdb-rs crate. Wiring wasmos-duckdb through that path is
//!   downstream work; the shape here is engine-agnostic.
//! - **Rich Arrow types.** v1 covers the subset of Arrow types
//!   that map naturally to `wasmos_data::DataType`. Struct /
//!   list / map / union / dictionary Arrow types are rejected
//!   with `Unsupported` — they don't have wasmos:data v1
//!   equivalents anyway (Slice A/B falsification already noted).
//! - **Fixed schema per stream.** Arrow's IPC stream format can
//!   carry schema changes mid-stream; wasmos:data assumes a stable
//!   schema per result-set. We encode a single schema at the
//!   stream head + one record-batch message. Consumers who need
//!   multi-schema streaming reach for `arrow::ipc` directly.

#![warn(missing_docs)]
#![warn(rust_2018_idioms)]

use std::io::Cursor;
use std::sync::Arc;

use arrow::array::{
    Array, ArrayRef, BinaryArray, BooleanArray, Float32Array, Float64Array, Int16Array, Int32Array,
    Int64Array, Int8Array, RecordBatch, StringArray, UInt16Array, UInt32Array, UInt64Array,
    UInt8Array,
};
use arrow::datatypes::{DataType as ArrowDataType, Field, Schema as ArrowSchema};
use arrow::ipc::{reader::StreamReader, writer::StreamWriter};

use wasmos_data::{
    Batch, Column, ColumnData, DataType, DatabaseError, ErrorCategory, Schema, Value as DataValue,
};
use wasmos_runtime_api::{RuntimeError, RuntimeResult, Value as AbstractValue, WitBridge};

/// Rust mirror of the WIT `arrow-batch` record.
///
/// Carries the Arrow IPC stream bytes plus an out-of-band
/// row-count for consumers that want the size without decoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrowBatch {
    /// The batch's schema (mirrors the Arrow logical schema).
    pub schema: ArrowBatchSchema,
    /// Row count.
    pub row_count: u64,
    /// Arrow IPC stream payload (self-describing — the receiver
    /// can decode schema + record-batch from these bytes alone).
    pub payload: Vec<u8>,
}

/// Ordered list of Arrow-compatible field descriptors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrowBatchSchema {
    /// Fields in declaration order.
    pub fields: Vec<ArrowField>,
}

/// One column's Arrow schema descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrowField {
    /// Column name.
    pub name: String,
    /// Canonical Arrow logical-type string (`int32`, `utf8`, etc.).
    pub data_type: String,
    /// Nullable flag.
    pub nullable: bool,
}

impl ArrowBatch {
    /// Decode into an `arrow::RecordBatch`. The IPC payload
    /// carries a schema message + one record-batch message; we
    /// return the batch.
    pub fn decode(&self) -> Result<RecordBatch, DatabaseError> {
        let cursor = Cursor::new(&self.payload);
        let mut reader = StreamReader::try_new(cursor, None).map_err(arrow_err)?;
        let batch = reader
            .next()
            .ok_or_else(|| {
                DatabaseError::new(
                    ErrorCategory::Corrupt,
                    "wasmos-arrow: payload contains no record batches",
                )
            })?
            .map_err(arrow_err)?;
        Ok(batch)
    }

    /// Encode an `arrow::RecordBatch` into an `ArrowBatch`.
    /// Wraps the schema + one record-batch message.
    pub fn encode(batch: &RecordBatch) -> Result<Self, DatabaseError> {
        let schema = batch.schema();
        let mut buf = Vec::new();
        {
            let mut writer = StreamWriter::try_new(&mut buf, schema.as_ref()).map_err(arrow_err)?;
            writer.write(batch).map_err(arrow_err)?;
            writer.finish().map_err(arrow_err)?;
        }
        Ok(ArrowBatch {
            schema: schema_to_wire(schema.as_ref()),
            row_count: batch.num_rows() as u64,
            payload: buf,
        })
    }
}

fn schema_to_wire(schema: &ArrowSchema) -> ArrowBatchSchema {
    ArrowBatchSchema {
        fields: schema
            .fields()
            .iter()
            .map(|f| ArrowField {
                name: f.name().clone(),
                data_type: format!("{}", f.data_type()),
                nullable: f.is_nullable(),
            })
            .collect(),
    }
}

fn arrow_err<E: std::fmt::Display>(e: E) -> DatabaseError {
    DatabaseError::new(
        ErrorCategory::Engine,
        format!("wasmos-arrow: arrow-rs error: {e}"),
    )
}

// ─── Batch conversion ───────────────────────────────────────────

/// Convert a `wasmos_data::Batch` (with its `Schema`) to an
/// `arrow::RecordBatch`. The mapping table:
///
/// | wasmos:data DataType   | Arrow DataType    | Notes                                     |
/// |------------------------|-------------------|-------------------------------------------|
/// | Boolean                | Boolean           | direct                                     |
/// | S8 / S16 / S32 / S64   | Int8 .. Int64     | direct                                     |
/// | U8 / U16 / U32 / U64   | UInt8 .. UInt64   | direct                                     |
/// | F32 / F64              | Float32 / Float64 | direct                                     |
/// | String                 | Utf8              | direct                                     |
/// | Bytes                  | Binary            | direct                                     |
/// | Uuid                   | Utf8              | UUID stored as string                      |
/// | Decimal                | Utf8              | v1 — decimal-string encoded (see §Notes)    |
/// | Date / Time / Timestamp / TimestampTz | Utf8 | v1 — ISO-8601 encoded (see §Notes)         |
///
/// Type-mismatches (e.g. a `DataType::S32` column carrying an
/// `S64` value) surface as `ErrorCategory::InvalidState`.
///
/// § Notes: Decimal + temporals collapse to Utf8 in v1 for the
/// same reason wasmos-sqlite carries them as TEXT — the wasmos:data
/// v1 shape encodes them as strings on the wire. A future v2 could
/// project onto Arrow's native `Decimal128` / `Date32` / `Time64` /
/// `Timestamp[ns]` types.
pub fn data_batch_to_arrow(batch: &Batch, schema: &Schema) -> Result<RecordBatch, DatabaseError> {
    if schema.columns.len() != batch.columns.len() {
        return Err(DatabaseError::new(
            ErrorCategory::InvalidState,
            format!(
                "wasmos-arrow: batch has {} columns, schema declares {}",
                batch.columns.len(),
                schema.columns.len()
            ),
        ));
    }
    let arrow_schema = Arc::new(data_schema_to_arrow(schema)?);
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(schema.columns.len());
    for (col_meta, col_data) in schema.columns.iter().zip(&batch.columns) {
        arrays.push(data_column_to_arrow(col_meta, col_data)?);
    }
    RecordBatch::try_new(arrow_schema, arrays).map_err(arrow_err)
}

/// Convert an `arrow::RecordBatch` back into a `wasmos_data::Batch`.
///
/// Returns the batch AND the recovered wasmos:data schema. The
/// schema is inferred from the Arrow field metadata — arrow types
/// that don't map cleanly to `wasmos_data::DataType` surface as
/// `ErrorCategory::Unsupported`.
pub fn arrow_to_data_batch(rb: &RecordBatch) -> Result<(Schema, Batch), DatabaseError> {
    let schema = arrow_schema_to_data(rb.schema().as_ref())?;
    let mut columns: Vec<ColumnData> = Vec::with_capacity(rb.num_columns());
    for (col_meta, array) in schema.columns.iter().zip(rb.columns()) {
        columns.push(arrow_array_to_data_column(col_meta, array.as_ref())?);
    }
    Ok((
        schema,
        Batch {
            row_count: rb.num_rows() as u64,
            columns,
        },
    ))
}

fn data_schema_to_arrow(schema: &Schema) -> Result<ArrowSchema, DatabaseError> {
    let fields: Result<Vec<Field>, DatabaseError> = schema
        .columns
        .iter()
        .map(|c| {
            let dt = data_type_to_arrow(c.data_type)?;
            Ok(Field::new(&c.name, dt, c.nullable))
        })
        .collect();
    Ok(ArrowSchema::new(fields?))
}

fn arrow_schema_to_data(schema: &ArrowSchema) -> Result<Schema, DatabaseError> {
    let cols: Result<Vec<Column>, DatabaseError> = schema
        .fields()
        .iter()
        .map(|f| {
            Ok(Column {
                name: f.name().clone(),
                data_type: arrow_type_to_data(f.data_type())?,
                nullable: f.is_nullable(),
            })
        })
        .collect();
    Ok(Schema { columns: cols? })
}

fn data_type_to_arrow(dt: DataType) -> Result<ArrowDataType, DatabaseError> {
    Ok(match dt {
        DataType::Boolean => ArrowDataType::Boolean,
        DataType::S8 => ArrowDataType::Int8,
        DataType::S16 => ArrowDataType::Int16,
        DataType::S32 => ArrowDataType::Int32,
        DataType::S64 => ArrowDataType::Int64,
        DataType::U8 => ArrowDataType::UInt8,
        DataType::U16 => ArrowDataType::UInt16,
        DataType::U32 => ArrowDataType::UInt32,
        DataType::U64 => ArrowDataType::UInt64,
        DataType::F32 => ArrowDataType::Float32,
        DataType::F64 => ArrowDataType::Float64,
        DataType::String
        | DataType::Uuid
        | DataType::Decimal
        | DataType::Date
        | DataType::Time
        | DataType::Timestamp
        | DataType::TimestampTz => ArrowDataType::Utf8,
        DataType::Bytes => ArrowDataType::Binary,
    })
}

fn arrow_type_to_data(dt: &ArrowDataType) -> Result<DataType, DatabaseError> {
    Ok(match dt {
        ArrowDataType::Boolean => DataType::Boolean,
        ArrowDataType::Int8 => DataType::S8,
        ArrowDataType::Int16 => DataType::S16,
        ArrowDataType::Int32 => DataType::S32,
        ArrowDataType::Int64 => DataType::S64,
        ArrowDataType::UInt8 => DataType::U8,
        ArrowDataType::UInt16 => DataType::U16,
        ArrowDataType::UInt32 => DataType::U32,
        ArrowDataType::UInt64 => DataType::U64,
        ArrowDataType::Float32 => DataType::F32,
        ArrowDataType::Float64 => DataType::F64,
        ArrowDataType::Utf8 | ArrowDataType::LargeUtf8 => DataType::String,
        ArrowDataType::Binary | ArrowDataType::LargeBinary => DataType::Bytes,
        other => {
            return Err(DatabaseError::new(
                ErrorCategory::Unsupported,
                format!("wasmos-arrow: Arrow type {other:?} has no wasmos:data v1 mapping"),
            ));
        }
    })
}

fn data_column_to_arrow(
    col_meta: &Column,
    col_data: &ColumnData,
) -> Result<ArrayRef, DatabaseError> {
    macro_rules! build_primitive {
        ($arr:ty, $variant:ident) => {{
            let vals: Vec<Option<_>> = col_data
                .values
                .iter()
                .map(|v| match v {
                    Some(DataValue::$variant(n)) => Ok(Some(*n)),
                    Some(other) => Err(DatabaseError::new(
                        ErrorCategory::InvalidState,
                        format!(
                            "wasmos-arrow {}: expected {}, got {:?}",
                            col_meta.name,
                            stringify!($variant),
                            other
                        ),
                    )),
                    None => Ok(None),
                })
                .collect::<Result<Vec<_>, _>>()?;
            let arr = <$arr>::from_iter(vals);
            Arc::new(arr) as ArrayRef
        }};
    }
    Ok(match col_meta.data_type {
        DataType::Boolean => {
            let vals: Vec<Option<bool>> = col_data
                .values
                .iter()
                .map(|v| match v {
                    Some(DataValue::Boolean(b)) => Ok(Some(*b)),
                    Some(other) => Err(DatabaseError::new(
                        ErrorCategory::InvalidState,
                        format!(
                            "wasmos-arrow {}: expected Boolean, got {other:?}",
                            col_meta.name
                        ),
                    )),
                    None => Ok(None),
                })
                .collect::<Result<Vec<_>, _>>()?;
            Arc::new(BooleanArray::from_iter(vals)) as ArrayRef
        }
        DataType::S8 => build_primitive!(Int8Array, S8),
        DataType::S16 => build_primitive!(Int16Array, S16),
        DataType::S32 => build_primitive!(Int32Array, S32),
        DataType::S64 => build_primitive!(Int64Array, S64),
        DataType::U8 => build_primitive!(UInt8Array, U8),
        DataType::U16 => build_primitive!(UInt16Array, U16),
        DataType::U32 => build_primitive!(UInt32Array, U32),
        DataType::U64 => build_primitive!(UInt64Array, U64),
        DataType::F32 => build_primitive!(Float32Array, F32),
        DataType::F64 => build_primitive!(Float64Array, F64),
        DataType::String
        | DataType::Uuid
        | DataType::Decimal
        | DataType::Date
        | DataType::Time
        | DataType::Timestamp
        | DataType::TimestampTz => {
            let vals: Vec<Option<String>> = col_data
                .values
                .iter()
                .map(|v| match v {
                    Some(DataValue::String(s)) => Ok(Some(s.clone())),
                    Some(DataValue::Uuid(s)) => Ok(Some(s.clone())),
                    Some(DataValue::Decimal(d)) => {
                        Ok(Some(format!("{}e-{}", d.unscaled_value, d.scale)))
                    }
                    Some(DataValue::Date(d)) => {
                        Ok(Some(format!("{:04}-{:02}-{:02}", d.year, d.month, d.day)))
                    }
                    Some(DataValue::Time(t)) => Ok(Some(format!(
                        "{:02}:{:02}:{:02}.{:09}",
                        t.hour, t.minute, t.second, t.nanosecond
                    ))),
                    Some(DataValue::Timestamp(ts)) => Ok(Some(format!(
                        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}",
                        ts.date.year,
                        ts.date.month,
                        ts.date.day,
                        ts.time.hour,
                        ts.time.minute,
                        ts.time.second,
                        ts.time.nanosecond,
                    ))),
                    Some(DataValue::TimestampTz(tz)) => Ok(Some(format!(
                        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}{:+05}",
                        tz.timestamp.date.year,
                        tz.timestamp.date.month,
                        tz.timestamp.date.day,
                        tz.timestamp.time.hour,
                        tz.timestamp.time.minute,
                        tz.timestamp.time.second,
                        tz.timestamp.time.nanosecond,
                        tz.offset_seconds / 60,
                    ))),
                    Some(other) => Err(DatabaseError::new(
                        ErrorCategory::InvalidState,
                        format!(
                            "wasmos-arrow {}: expected string-shape, got {other:?}",
                            col_meta.name
                        ),
                    )),
                    None => Ok(None),
                })
                .collect::<Result<Vec<_>, _>>()?;
            Arc::new(StringArray::from(vals)) as ArrayRef
        }
        DataType::Bytes => {
            let vals: Vec<Option<Vec<u8>>> = col_data
                .values
                .iter()
                .map(|v| match v {
                    Some(DataValue::Bytes(b)) => Ok(Some(b.clone())),
                    Some(other) => Err(DatabaseError::new(
                        ErrorCategory::InvalidState,
                        format!(
                            "wasmos-arrow {}: expected Bytes, got {other:?}",
                            col_meta.name
                        ),
                    )),
                    None => Ok(None),
                })
                .collect::<Result<Vec<_>, _>>()?;
            let refs: Vec<Option<&[u8]>> = vals.iter().map(|o| o.as_deref()).collect();
            Arc::new(BinaryArray::from_opt_vec(refs)) as ArrayRef
        }
    })
}

fn arrow_array_to_data_column(
    col_meta: &Column,
    array: &dyn Array,
) -> Result<ColumnData, DatabaseError> {
    macro_rules! read_primitive {
        ($arr:ty, $variant:ident) => {{
            let typed = array.as_any().downcast_ref::<$arr>().ok_or_else(|| {
                DatabaseError::new(
                    ErrorCategory::Corrupt,
                    format!(
                        "wasmos-arrow {}: expected {} array, got {:?}",
                        col_meta.name,
                        stringify!($arr),
                        array.data_type()
                    ),
                )
            })?;
            (0..typed.len())
                .map(|i| {
                    if typed.is_null(i) {
                        None
                    } else {
                        Some(DataValue::$variant(typed.value(i)))
                    }
                })
                .collect::<Vec<_>>()
        }};
    }
    let values: Vec<Option<DataValue>> = match col_meta.data_type {
        DataType::Boolean => {
            let typed = array
                .as_any()
                .downcast_ref::<BooleanArray>()
                .ok_or_else(|| {
                    DatabaseError::new(
                        ErrorCategory::Corrupt,
                        format!("wasmos-arrow {}: expected BooleanArray", col_meta.name),
                    )
                })?;
            (0..typed.len())
                .map(|i| {
                    if typed.is_null(i) {
                        None
                    } else {
                        Some(DataValue::Boolean(typed.value(i)))
                    }
                })
                .collect()
        }
        DataType::S8 => read_primitive!(Int8Array, S8),
        DataType::S16 => read_primitive!(Int16Array, S16),
        DataType::S32 => read_primitive!(Int32Array, S32),
        DataType::S64 => read_primitive!(Int64Array, S64),
        DataType::U8 => read_primitive!(UInt8Array, U8),
        DataType::U16 => read_primitive!(UInt16Array, U16),
        DataType::U32 => read_primitive!(UInt32Array, U32),
        DataType::U64 => read_primitive!(UInt64Array, U64),
        DataType::F32 => read_primitive!(Float32Array, F32),
        DataType::F64 => read_primitive!(Float64Array, F64),
        DataType::String
        | DataType::Uuid
        | DataType::Decimal
        | DataType::Date
        | DataType::Time
        | DataType::Timestamp
        | DataType::TimestampTz => {
            let typed = array
                .as_any()
                .downcast_ref::<StringArray>()
                .ok_or_else(|| {
                    DatabaseError::new(
                        ErrorCategory::Corrupt,
                        format!("wasmos-arrow {}: expected StringArray", col_meta.name),
                    )
                })?;
            (0..typed.len())
                .map(|i| {
                    if typed.is_null(i) {
                        None
                    } else {
                        // v1 asymmetry — we drop the wasmos:data
                        // type refinement on the way back. Callers
                        // who need typed temporals re-parse.
                        Some(DataValue::String(typed.value(i).to_string()))
                    }
                })
                .collect()
        }
        DataType::Bytes => {
            let typed = array
                .as_any()
                .downcast_ref::<BinaryArray>()
                .ok_or_else(|| {
                    DatabaseError::new(
                        ErrorCategory::Corrupt,
                        format!("wasmos-arrow {}: expected BinaryArray", col_meta.name),
                    )
                })?;
            (0..typed.len())
                .map(|i| {
                    if typed.is_null(i) {
                        None
                    } else {
                        Some(DataValue::Bytes(typed.value(i).to_vec()))
                    }
                })
                .collect()
        }
    };
    Ok(ColumnData { values })
}

// ─── Tier-2.4 — Arrow streaming pipeline ─────────────────────────

/// Adapt an iterator over `RecordBatch` results into the producer
/// shape [`wasmos_runtime_api::HostCallCtxImpl::new_host_stream`]
/// expects: each `RecordBatch` converts to a `wasmos_data::Batch`
/// (via [`arrow_to_data_batch`]) and lifts to a
/// `wasmos_runtime_api::Value`. Feeding this into
/// `ctx.new_host_stream(iface, resource_name, producer)` gives
/// the guest a `stream<batch>` whose data originated in Arrow —
/// completes the Tier-2 Arrow-native-transport story.
///
/// Errors during Arrow → wasmos:data conversion surface as
/// [`RuntimeError`] via the producer, aborting the stream mid-flight.
pub fn arrow_stream_to_batch_producer<I>(
    arrow_batches: I,
) -> Box<dyn Iterator<Item = RuntimeResult<AbstractValue>> + Send + 'static>
where
    I: IntoIterator<Item = Result<arrow::record_batch::RecordBatch, DatabaseError>>
        + Send
        + 'static,
    <I as IntoIterator>::IntoIter: Send + 'static,
{
    let iter = arrow_batches.into_iter();
    Box::new(iter.map(|rb_or| {
        let rb = rb_or.map_err(|e| RuntimeError::msg(e.to_string()))?;
        let (_schema, batch) =
            arrow_to_data_batch(&rb).map_err(|e| RuntimeError::msg(e.to_string()))?;
        Ok(batch.to_value())
    }))
}

// ─── Tier-2.5 — Zero-copy Arrow-side batch construction ─────────

/// Alternative to [`data_batch_to_arrow`] that avoids per-cell
/// `.clone()` of primitive slices — reads the wasmos-data batch's
/// primitive values directly into Arrow's typed buffer using
/// Arrow's builder API. Non-primitive types (String, Bytes) still
/// clone (Arrow's string/binary builder owns the buffer), so the
/// wins are largest on integer- and float-heavy workloads —
/// exactly the shapes wasmos-data-bench flagged as most
/// overhead-prone (+36% on all-i64 at 1M rows).
///
/// Semantics identical to [`data_batch_to_arrow`]; the two
/// functions produce the same `RecordBatch` for the same input.
/// Consumers pick this variant for hot paths.
pub fn data_batch_to_arrow_zero_copy(
    batch: &Batch,
    schema: &Schema,
) -> Result<arrow::record_batch::RecordBatch, DatabaseError> {
    use arrow::array::builder::{
        BinaryBuilder, BooleanBuilder, Float32Builder, Float64Builder, Int16Builder, Int32Builder,
        Int64Builder, Int8Builder, StringBuilder, UInt16Builder, UInt32Builder, UInt64Builder,
        UInt8Builder,
    };
    use arrow::array::ArrayRef;

    if schema.columns.len() != batch.columns.len() {
        return Err(DatabaseError::new(
            ErrorCategory::InvalidState,
            format!(
                "wasmos-arrow zero-copy: batch has {} columns, schema declares {}",
                batch.columns.len(),
                schema.columns.len()
            ),
        ));
    }
    let arrow_schema = std::sync::Arc::new(arrow::datatypes::Schema::new(
        schema
            .columns
            .iter()
            .map(|c| {
                let dt = data_type_to_arrow_dt(c.data_type)?;
                Ok(arrow::datatypes::Field::new(&c.name, dt, c.nullable))
            })
            .collect::<Result<Vec<_>, DatabaseError>>()?,
    ));
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(schema.columns.len());
    let capacity = batch.row_count as usize;
    for (col_meta, col_data) in schema.columns.iter().zip(&batch.columns) {
        macro_rules! build_via_builder {
            ($builder:ident, $variant:ident) => {{
                let mut b = $builder::with_capacity(capacity);
                for v in &col_data.values {
                    match v {
                        Some(DataValue::$variant(n)) => b.append_value(*n),
                        None => b.append_null(),
                        Some(other) => {
                            return Err(DatabaseError::new(
                                ErrorCategory::InvalidState,
                                format!(
                                    "wasmos-arrow zero-copy {}: expected {}, got {other:?}",
                                    col_meta.name,
                                    stringify!($variant)
                                ),
                            ));
                        }
                    }
                }
                std::sync::Arc::new(b.finish()) as ArrayRef
            }};
        }
        let arr: ArrayRef = match col_meta.data_type {
            DataType::Boolean => build_via_builder!(BooleanBuilder, Boolean),
            DataType::S8 => build_via_builder!(Int8Builder, S8),
            DataType::S16 => build_via_builder!(Int16Builder, S16),
            DataType::S32 => build_via_builder!(Int32Builder, S32),
            DataType::S64 => build_via_builder!(Int64Builder, S64),
            DataType::U8 => build_via_builder!(UInt8Builder, U8),
            DataType::U16 => build_via_builder!(UInt16Builder, U16),
            DataType::U32 => build_via_builder!(UInt32Builder, U32),
            DataType::U64 => build_via_builder!(UInt64Builder, U64),
            DataType::F32 => build_via_builder!(Float32Builder, F32),
            DataType::F64 => build_via_builder!(Float64Builder, F64),
            DataType::String
            | DataType::Uuid
            | DataType::Decimal
            | DataType::Date
            | DataType::Time
            | DataType::Timestamp
            | DataType::TimestampTz => {
                let mut b = StringBuilder::with_capacity(capacity, capacity * 16);
                for v in &col_data.values {
                    match v {
                        Some(DataValue::String(s)) => b.append_value(s.as_str()),
                        Some(DataValue::Uuid(s)) => b.append_value(s.as_str()),
                        Some(DataValue::Decimal(d)) => {
                            b.append_value(format!("{}e-{}", d.unscaled_value, d.scale));
                        }
                        Some(DataValue::Date(d)) => {
                            b.append_value(format!("{:04}-{:02}-{:02}", d.year, d.month, d.day));
                        }
                        Some(DataValue::Time(t)) => {
                            b.append_value(format!(
                                "{:02}:{:02}:{:02}.{:09}",
                                t.hour, t.minute, t.second, t.nanosecond
                            ));
                        }
                        Some(DataValue::Timestamp(ts)) => {
                            b.append_value(format!(
                                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}",
                                ts.date.year,
                                ts.date.month,
                                ts.date.day,
                                ts.time.hour,
                                ts.time.minute,
                                ts.time.second,
                                ts.time.nanosecond,
                            ));
                        }
                        Some(DataValue::TimestampTz(tz)) => {
                            b.append_value(format!(
                                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}{:+05}",
                                tz.timestamp.date.year,
                                tz.timestamp.date.month,
                                tz.timestamp.date.day,
                                tz.timestamp.time.hour,
                                tz.timestamp.time.minute,
                                tz.timestamp.time.second,
                                tz.timestamp.time.nanosecond,
                                tz.offset_seconds / 60,
                            ));
                        }
                        None => b.append_null(),
                        Some(other) => {
                            return Err(DatabaseError::new(
                                ErrorCategory::InvalidState,
                                format!(
                                    "wasmos-arrow zero-copy {}: expected string-shape, got {other:?}",
                                    col_meta.name
                                ),
                            ));
                        }
                    }
                }
                std::sync::Arc::new(b.finish()) as ArrayRef
            }
            DataType::Bytes => {
                let mut b = BinaryBuilder::with_capacity(capacity, capacity * 32);
                for v in &col_data.values {
                    match v {
                        Some(DataValue::Bytes(bytes)) => b.append_value(bytes.as_slice()),
                        None => b.append_null(),
                        Some(other) => {
                            return Err(DatabaseError::new(
                                ErrorCategory::InvalidState,
                                format!(
                                    "wasmos-arrow zero-copy {}: expected Bytes, got {other:?}",
                                    col_meta.name
                                ),
                            ));
                        }
                    }
                }
                std::sync::Arc::new(b.finish()) as ArrayRef
            }
        };
        arrays.push(arr);
    }
    arrow::record_batch::RecordBatch::try_new(arrow_schema, arrays).map_err(arrow_err)
}

fn data_type_to_arrow_dt(dt: DataType) -> Result<arrow::datatypes::DataType, DatabaseError> {
    use arrow::datatypes::DataType as A;
    Ok(match dt {
        DataType::Boolean => A::Boolean,
        DataType::S8 => A::Int8,
        DataType::S16 => A::Int16,
        DataType::S32 => A::Int32,
        DataType::S64 => A::Int64,
        DataType::U8 => A::UInt8,
        DataType::U16 => A::UInt16,
        DataType::U32 => A::UInt32,
        DataType::U64 => A::UInt64,
        DataType::F32 => A::Float32,
        DataType::F64 => A::Float64,
        DataType::String
        | DataType::Uuid
        | DataType::Decimal
        | DataType::Date
        | DataType::Time
        | DataType::Timestamp
        | DataType::TimestampTz => A::Utf8,
        DataType::Bytes => A::Binary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_data::{DataType as DT, Value as DV};

    fn make_schema() -> Schema {
        Schema {
            columns: vec![
                Column {
                    name: "id".into(),
                    data_type: DT::S64,
                    nullable: false,
                },
                Column {
                    name: "name".into(),
                    data_type: DT::String,
                    nullable: true,
                },
                Column {
                    name: "score".into(),
                    data_type: DT::F64,
                    nullable: true,
                },
                Column {
                    name: "payload".into(),
                    data_type: DT::Bytes,
                    nullable: true,
                },
            ],
        }
    }

    fn make_batch() -> Batch {
        Batch {
            row_count: 3,
            columns: vec![
                ColumnData {
                    values: vec![Some(DV::S64(1)), Some(DV::S64(2)), Some(DV::S64(3))],
                },
                ColumnData {
                    values: vec![
                        Some(DV::String("a".into())),
                        None,
                        Some(DV::String("c".into())),
                    ],
                },
                ColumnData {
                    values: vec![Some(DV::F64(1.5)), Some(DV::F64(2.5)), None],
                },
                ColumnData {
                    values: vec![
                        Some(DV::Bytes(vec![1, 2, 3])),
                        Some(DV::Bytes(vec![4, 5])),
                        None,
                    ],
                },
            ],
        }
    }

    #[test]
    fn batch_roundtrips_through_arrow() {
        let schema = make_schema();
        let batch = make_batch();
        let rb = data_batch_to_arrow(&batch, &schema).expect("to arrow");
        assert_eq!(rb.num_rows(), 3);
        assert_eq!(rb.num_columns(), 4);
        let (recovered_schema, recovered_batch) = arrow_to_data_batch(&rb).expect("from arrow");
        assert_eq!(recovered_schema.columns.len(), 4);
        assert_eq!(recovered_batch.row_count, 3);
        // Every column round-trips its values (nulls preserved).
        assert_eq!(recovered_batch.columns[0].values, batch.columns[0].values);
        assert_eq!(recovered_batch.columns[1].values, batch.columns[1].values);
        assert_eq!(recovered_batch.columns[2].values, batch.columns[2].values);
        assert_eq!(recovered_batch.columns[3].values, batch.columns[3].values);
    }

    #[test]
    fn arrow_batch_encode_decode_roundtrips() {
        let schema = make_schema();
        let batch = make_batch();
        let rb = data_batch_to_arrow(&batch, &schema).unwrap();
        let wire = ArrowBatch::encode(&rb).unwrap();
        assert_eq!(wire.row_count, 3);
        assert_eq!(wire.schema.fields.len(), 4);
        assert_eq!(wire.schema.fields[0].name, "id");
        assert_eq!(wire.schema.fields[0].data_type, "Int64");
        assert!(!wire.payload.is_empty());
        let decoded = wire.decode().unwrap();
        assert_eq!(decoded.num_rows(), rb.num_rows());
        assert_eq!(decoded.num_columns(), rb.num_columns());
    }

    #[test]
    fn type_mismatch_surfaces_invalid_state() {
        let schema = Schema {
            columns: vec![Column {
                name: "n".into(),
                data_type: DT::S32,
                nullable: false,
            }],
        };
        // batch column carries S64 values but schema declares S32
        let batch = Batch {
            row_count: 1,
            columns: vec![ColumnData {
                values: vec![Some(DV::S64(42))],
            }],
        };
        let err = data_batch_to_arrow(&batch, &schema).unwrap_err();
        assert_eq!(err.category, ErrorCategory::InvalidState);
    }

    #[test]
    fn schema_column_count_mismatch_rejected() {
        let schema = Schema {
            columns: vec![Column {
                name: "n".into(),
                data_type: DT::S32,
                nullable: false,
            }],
        };
        // batch has 2 columns but schema declares 1
        let batch = Batch {
            row_count: 0,
            columns: vec![ColumnData { values: vec![] }, ColumnData { values: vec![] }],
        };
        let err = data_batch_to_arrow(&batch, &schema).unwrap_err();
        assert_eq!(err.category, ErrorCategory::InvalidState);
    }

    #[test]
    fn zero_copy_write_matches_slow_path() {
        // Tier-2.5 — the zero-copy variant produces the same
        // RecordBatch as the per-cell path.
        let schema = make_schema();
        let batch = make_batch();
        let slow = data_batch_to_arrow(&batch, &schema).unwrap();
        let fast = data_batch_to_arrow_zero_copy(&batch, &schema).unwrap();
        assert_eq!(slow.num_rows(), fast.num_rows());
        assert_eq!(slow.num_columns(), fast.num_columns());
        // Compare per-column arrays via Arrow's own equality —
        // catches value + null-mask + column-type mismatches.
        for (a, b) in slow.columns().iter().zip(fast.columns().iter()) {
            assert_eq!(&**a, &**b, "column mismatch: slow != fast");
        }
    }

    #[test]
    fn arrow_stream_producer_yields_batch_values() {
        // Tier-2.4 — an Arrow-batch iterator becomes a
        // wasmos_data.batch Value iterator via
        // arrow_stream_to_batch_producer.
        use wasmos_runtime_api::WitBridge;
        let schema = make_schema();
        let batch1 = make_batch();
        let batch2 = make_batch();
        let rb1 = data_batch_to_arrow(&batch1, &schema).unwrap();
        let rb2 = data_batch_to_arrow(&batch2, &schema).unwrap();
        let producer = arrow_stream_to_batch_producer(vec![Ok(rb1), Ok(rb2)]);
        let mut count = 0;
        let mut total_rows = 0;
        for item in producer {
            let val = item.unwrap();
            let batch = Batch::from_value(val).unwrap();
            assert_eq!(batch.row_count, 3);
            total_rows += batch.row_count;
            count += 1;
        }
        assert_eq!(count, 2);
        assert_eq!(total_rows, 6);
    }

    #[test]
    fn unsupported_arrow_type_rejects() {
        // Construct an arrow RecordBatch with a list column and try
        // to lift it — should fail with Unsupported.
        use arrow::array::{Int32Array, ListArray};
        use arrow::buffer::OffsetBuffer;
        let values = Int32Array::from(vec![1, 2, 3]);
        let offsets = OffsetBuffer::new(vec![0, 3].into());
        let field = Arc::new(Field::new("item", ArrowDataType::Int32, false));
        let list = ListArray::new(field.clone(), offsets, Arc::new(values), None);
        let rb_schema = Arc::new(ArrowSchema::new(vec![Field::new(
            "xs",
            ArrowDataType::List(field),
            false,
        )]));
        let rb = RecordBatch::try_new(rb_schema, vec![Arc::new(list)]).unwrap();
        let err = arrow_to_data_batch(&rb).unwrap_err();
        assert_eq!(err.category, ErrorCategory::Unsupported);
    }
}
