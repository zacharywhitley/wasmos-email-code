//! Tier-1 bridge — wasmtime `ComponentType` / `Lift` / `Lower`
//! derives for `wasmos:data`'s WIT record shapes.
//!
//! # Why this crate exists
//!
//! `wasmtime::component::StreamAny::try_from_stream_reader<T>`
//! requires `T: ComponentType + Lift + Lower + 'static` — a
//! **compile-time type**. The abstract `wasmos_data::Batch` is a
//! plain Rust struct (no wasmtime derives) because
//! `wasmos-data` is invariant §2.1 wasmtime-free. This crate
//! provides parallel `Wire*` types with the wasmtime derives so
//! adapter code (v48's `host_stream.rs`) can bridge dynamic
//! `wasmos_runtime_api::Value`s into a wasmtime-driven
//! `stream<batch>`.
//!
//! # Shape correspondence
//!
//! Every wire type mirrors its wasmos-data peer's WIT record /
//! variant layout exactly. Field names use the WIT-canonical
//! kebab-case via `#[component(name = "...")]`. Variant cases
//! keep the same discriminant names as the wasmos-data `WitVariant`
//! derive emits.
//!
//! # What consumers do with this crate
//!
//! - Convert `wasmos_data::Batch` → [`WireBatch`] via [`From`].
//! - Hand a `Vec<WireBatch>` to `StreamReader::new(store, vec)` —
//!   wasmtime's `impl<T, D> StreamProducer<D> for Vec<T>` blanket
//!   impl makes this trivial.
//! - Convert the resulting `StreamReader<WireBatch>` into
//!   `StreamAny` via `.try_into_stream_any(store)`.
//! - Register the `StreamAny` in the adapter's host_state and hand
//!   the guest a `Value::Stream` handle.

#![warn(missing_docs)]
#![warn(rust_2018_idioms)]

use wasmtime::component::{ComponentType, Lift, Lower};

use wasmos_data::{
    Batch as AbstractBatch, Column as AbstractColumn, ColumnData as AbstractColumnData,
    DataType as AbstractDataType, DatabaseError as AbstractDatabaseError,
    DateValue as AbstractDateValue, DecimalValue as AbstractDecimalValue,
    ErrorCategory as AbstractErrorCategory, Schema as AbstractSchema,
    TimeValue as AbstractTimeValue, TimestampTzValue as AbstractTimestampTzValue,
    TimestampValue as AbstractTimestampValue, Value as AbstractValue,
};

/// wasmtime-derived mirror of [`wasmos_data::DateValue`].
#[derive(ComponentType, Lift, Lower, Clone, Debug, PartialEq)]
#[component(record)]
pub struct WireDateValue {
    /// See [`wasmos_data::DateValue::year`].
    pub year: i32,
    /// See [`wasmos_data::DateValue::month`].
    pub month: u8,
    /// See [`wasmos_data::DateValue::day`].
    pub day: u8,
}

/// wasmtime-derived mirror of [`wasmos_data::TimeValue`].
#[derive(ComponentType, Lift, Lower, Clone, Debug, PartialEq)]
#[component(record)]
pub struct WireTimeValue {
    /// See [`wasmos_data::TimeValue::hour`].
    pub hour: u8,
    /// See [`wasmos_data::TimeValue::minute`].
    pub minute: u8,
    /// See [`wasmos_data::TimeValue::second`].
    pub second: u8,
    /// See [`wasmos_data::TimeValue::nanosecond`].
    pub nanosecond: u32,
}

/// wasmtime-derived mirror of [`wasmos_data::TimestampValue`].
#[derive(ComponentType, Lift, Lower, Clone, Debug, PartialEq)]
#[component(record)]
pub struct WireTimestampValue {
    /// See [`wasmos_data::TimestampValue::date`].
    pub date: WireDateValue,
    /// See [`wasmos_data::TimestampValue::time`].
    pub time: WireTimeValue,
}

/// wasmtime-derived mirror of [`wasmos_data::TimestampTzValue`].
#[derive(ComponentType, Lift, Lower, Clone, Debug, PartialEq)]
#[component(record)]
pub struct WireTimestampTzValue {
    /// See [`wasmos_data::TimestampTzValue::timestamp`].
    pub timestamp: WireTimestampValue,
    /// See [`wasmos_data::TimestampTzValue::offset_seconds`].
    #[component(name = "offset-seconds")]
    pub offset_seconds: i32,
}

/// wasmtime-derived mirror of [`wasmos_data::DecimalValue`].
#[derive(ComponentType, Lift, Lower, Clone, Debug, PartialEq)]
#[component(record)]
pub struct WireDecimalValue {
    /// See [`wasmos_data::DecimalValue::unscaled_value`].
    #[component(name = "unscaled-value")]
    pub unscaled_value: String,
    /// See [`wasmos_data::DecimalValue::scale`].
    pub scale: u8,
}

/// wasmtime-derived mirror of [`wasmos_data::Value`]. Every arm
/// preserves its wasmos-data spelling; the `#[component(name)]`
/// attributes on `null` / `string` handle WIT keyword escapes the
/// derive can't infer from Rust variant names.
#[derive(ComponentType, Lift, Lower, Clone, Debug, PartialEq)]
#[component(variant)]
pub enum WireValue {
    /// See [`wasmos_data::Value::Null`].
    #[component(name = "null")]
    Null,
    /// See [`wasmos_data::Value::Boolean`].
    #[component(name = "boolean")]
    Boolean(bool),
    /// See [`wasmos_data::Value::S8`].
    #[component(name = "s8")]
    S8(i8),
    /// See [`wasmos_data::Value::S16`].
    #[component(name = "s16")]
    S16(i16),
    /// See [`wasmos_data::Value::S32`].
    #[component(name = "s32")]
    S32(i32),
    /// See [`wasmos_data::Value::S64`].
    #[component(name = "s64")]
    S64(i64),
    /// See [`wasmos_data::Value::U8`].
    #[component(name = "u8")]
    U8(u8),
    /// See [`wasmos_data::Value::U16`].
    #[component(name = "u16")]
    U16(u16),
    /// See [`wasmos_data::Value::U32`].
    #[component(name = "u32")]
    U32(u32),
    /// See [`wasmos_data::Value::U64`].
    #[component(name = "u64")]
    U64(u64),
    /// See [`wasmos_data::Value::F32`].
    #[component(name = "f32")]
    F32(f32),
    /// See [`wasmos_data::Value::F64`].
    #[component(name = "f64")]
    F64(f64),
    /// See [`wasmos_data::Value::Decimal`].
    #[component(name = "decimal")]
    Decimal(WireDecimalValue),
    /// See [`wasmos_data::Value::String`].
    #[component(name = "string")]
    String(String),
    /// See [`wasmos_data::Value::Bytes`].
    #[component(name = "bytes")]
    Bytes(Vec<u8>),
    /// See [`wasmos_data::Value::Date`].
    #[component(name = "date")]
    Date(WireDateValue),
    /// See [`wasmos_data::Value::Time`].
    #[component(name = "time")]
    Time(WireTimeValue),
    /// See [`wasmos_data::Value::Timestamp`].
    #[component(name = "timestamp")]
    Timestamp(WireTimestampValue),
    /// See [`wasmos_data::Value::TimestampTz`].
    #[component(name = "timestamp-tz")]
    TimestampTz(WireTimestampTzValue),
    /// See [`wasmos_data::Value::Uuid`].
    #[component(name = "uuid")]
    Uuid(String),
}

/// wasmtime-derived mirror of [`wasmos_data::DataType`].
#[derive(ComponentType, Lift, Lower, Clone, Copy, Debug, PartialEq, Eq)]
#[component(enum)]
#[repr(u8)]
pub enum WireDataType {
    /// See [`wasmos_data::DataType::Boolean`].
    #[component(name = "boolean")]
    Boolean,
    /// See [`wasmos_data::DataType::S8`].
    #[component(name = "s8")]
    S8,
    /// See [`wasmos_data::DataType::S16`].
    #[component(name = "s16")]
    S16,
    /// See [`wasmos_data::DataType::S32`].
    #[component(name = "s32")]
    S32,
    /// See [`wasmos_data::DataType::S64`].
    #[component(name = "s64")]
    S64,
    /// See [`wasmos_data::DataType::U8`].
    #[component(name = "u8")]
    U8,
    /// See [`wasmos_data::DataType::U16`].
    #[component(name = "u16")]
    U16,
    /// See [`wasmos_data::DataType::U32`].
    #[component(name = "u32")]
    U32,
    /// See [`wasmos_data::DataType::U64`].
    #[component(name = "u64")]
    U64,
    /// See [`wasmos_data::DataType::F32`].
    #[component(name = "f32")]
    F32,
    /// See [`wasmos_data::DataType::F64`].
    #[component(name = "f64")]
    F64,
    /// See [`wasmos_data::DataType::Decimal`].
    #[component(name = "decimal")]
    Decimal,
    /// See [`wasmos_data::DataType::String`].
    #[component(name = "string")]
    String,
    /// See [`wasmos_data::DataType::Bytes`].
    #[component(name = "bytes")]
    Bytes,
    /// See [`wasmos_data::DataType::Date`].
    #[component(name = "date")]
    Date,
    /// See [`wasmos_data::DataType::Time`].
    #[component(name = "time")]
    Time,
    /// See [`wasmos_data::DataType::Timestamp`].
    #[component(name = "timestamp")]
    Timestamp,
    /// See [`wasmos_data::DataType::TimestampTz`].
    #[component(name = "timestamp-tz")]
    TimestampTz,
    /// See [`wasmos_data::DataType::Uuid`].
    #[component(name = "uuid")]
    Uuid,
}

/// wasmtime-derived mirror of [`wasmos_data::Column`].
#[derive(ComponentType, Lift, Lower, Clone, Debug, PartialEq)]
#[component(record)]
pub struct WireColumn {
    /// See [`wasmos_data::Column::name`].
    pub name: String,
    /// See [`wasmos_data::Column::data_type`].
    #[component(name = "data-type")]
    pub data_type: WireDataType,
    /// See [`wasmos_data::Column::nullable`].
    pub nullable: bool,
}

/// wasmtime-derived mirror of [`wasmos_data::Schema`].
#[derive(ComponentType, Lift, Lower, Clone, Debug, PartialEq)]
#[component(record)]
pub struct WireSchema {
    /// See [`wasmos_data::Schema::columns`].
    pub columns: Vec<WireColumn>,
}

/// wasmtime-derived mirror of [`wasmos_data::ColumnData`].
#[derive(ComponentType, Lift, Lower, Clone, Debug, PartialEq)]
#[component(record)]
pub struct WireColumnData {
    /// See [`wasmos_data::ColumnData::values`].
    pub values: Vec<Option<WireValue>>,
}

/// wasmtime-derived mirror of [`wasmos_data::Batch`]. This is the
/// primary reason the bridge crate exists — it satisfies
/// `T: ComponentType` for `StreamReader<Batch>`.
#[derive(ComponentType, Lift, Lower, Clone, Debug, PartialEq)]
#[component(record)]
pub struct WireBatch {
    /// See [`wasmos_data::Batch::columns`].
    pub columns: Vec<WireColumnData>,
    /// See [`wasmos_data::Batch::row_count`].
    #[component(name = "row-count")]
    pub row_count: u64,
}

/// wasmtime-derived mirror of [`wasmos_data::ErrorCategory`].
#[derive(ComponentType, Lift, Lower, Clone, Copy, Debug, PartialEq, Eq)]
#[component(enum)]
#[repr(u8)]
pub enum WireErrorCategory {
    /// See [`wasmos_data::ErrorCategory::Syntax`].
    #[component(name = "syntax")]
    Syntax,
    /// See [`wasmos_data::ErrorCategory::Constraint`].
    #[component(name = "constraint")]
    Constraint,
    /// See [`wasmos_data::ErrorCategory::Conflict`].
    #[component(name = "conflict")]
    Conflict,
    /// See [`wasmos_data::ErrorCategory::Busy`].
    #[component(name = "busy")]
    Busy,
    /// See [`wasmos_data::ErrorCategory::Locked`].
    #[component(name = "locked")]
    Locked,
    /// See [`wasmos_data::ErrorCategory::NotFound`].
    #[component(name = "not-found")]
    NotFound,
    /// See [`wasmos_data::ErrorCategory::InvalidParameter`].
    #[component(name = "invalid-parameter")]
    InvalidParameter,
    /// See [`wasmos_data::ErrorCategory::InvalidState`].
    #[component(name = "invalid-state")]
    InvalidState,
    /// See [`wasmos_data::ErrorCategory::Unsupported`].
    #[component(name = "unsupported")]
    Unsupported,
    /// See [`wasmos_data::ErrorCategory::PermissionDenied`].
    #[component(name = "permission-denied")]
    PermissionDenied,
    /// See [`wasmos_data::ErrorCategory::Io`].
    #[component(name = "io")]
    Io,
    /// See [`wasmos_data::ErrorCategory::Corrupt`].
    #[component(name = "corrupt")]
    Corrupt,
    /// See [`wasmos_data::ErrorCategory::Unavailable`].
    #[component(name = "unavailable")]
    Unavailable,
    /// See [`wasmos_data::ErrorCategory::Cancelled`].
    #[component(name = "cancelled")]
    Cancelled,
    /// See [`wasmos_data::ErrorCategory::Timeout`].
    #[component(name = "timeout")]
    Timeout,
    /// See [`wasmos_data::ErrorCategory::Internal`].
    #[component(name = "internal")]
    Internal,
    /// See [`wasmos_data::ErrorCategory::Engine`].
    #[component(name = "engine")]
    Engine,
}

/// wasmtime-derived mirror of [`wasmos_data::DatabaseError`].
#[derive(ComponentType, Lift, Lower, Clone, Debug, PartialEq)]
#[component(record)]
pub struct WireDatabaseError {
    /// See [`wasmos_data::DatabaseError::category`].
    pub category: WireErrorCategory,
    /// See [`wasmos_data::DatabaseError::message`].
    pub message: String,
    /// See [`wasmos_data::DatabaseError::engine_code`].
    #[component(name = "engine-code")]
    pub engine_code: Option<String>,
    /// See [`wasmos_data::DatabaseError::detail`].
    pub detail: Option<String>,
}

// ─── Conversions ────────────────────────────────────────────────

impl From<AbstractDateValue> for WireDateValue {
    fn from(d: AbstractDateValue) -> Self {
        Self {
            year: d.year,
            month: d.month,
            day: d.day,
        }
    }
}

impl From<AbstractTimeValue> for WireTimeValue {
    fn from(t: AbstractTimeValue) -> Self {
        Self {
            hour: t.hour,
            minute: t.minute,
            second: t.second,
            nanosecond: t.nanosecond,
        }
    }
}

impl From<AbstractTimestampValue> for WireTimestampValue {
    fn from(ts: AbstractTimestampValue) -> Self {
        Self {
            date: ts.date.into(),
            time: ts.time.into(),
        }
    }
}

impl From<AbstractTimestampTzValue> for WireTimestampTzValue {
    fn from(tz: AbstractTimestampTzValue) -> Self {
        Self {
            timestamp: tz.timestamp.into(),
            offset_seconds: tz.offset_seconds,
        }
    }
}

impl From<AbstractDecimalValue> for WireDecimalValue {
    fn from(d: AbstractDecimalValue) -> Self {
        Self {
            unscaled_value: d.unscaled_value,
            scale: d.scale,
        }
    }
}

impl From<AbstractValue> for WireValue {
    fn from(v: AbstractValue) -> Self {
        match v {
            AbstractValue::Null => WireValue::Null,
            AbstractValue::Boolean(b) => WireValue::Boolean(b),
            AbstractValue::S8(n) => WireValue::S8(n),
            AbstractValue::S16(n) => WireValue::S16(n),
            AbstractValue::S32(n) => WireValue::S32(n),
            AbstractValue::S64(n) => WireValue::S64(n),
            AbstractValue::U8(n) => WireValue::U8(n),
            AbstractValue::U16(n) => WireValue::U16(n),
            AbstractValue::U32(n) => WireValue::U32(n),
            AbstractValue::U64(n) => WireValue::U64(n),
            AbstractValue::F32(f) => WireValue::F32(f),
            AbstractValue::F64(f) => WireValue::F64(f),
            AbstractValue::Decimal(d) => WireValue::Decimal(d.into()),
            AbstractValue::String(s) => WireValue::String(s),
            AbstractValue::Bytes(b) => WireValue::Bytes(b),
            AbstractValue::Date(d) => WireValue::Date(d.into()),
            AbstractValue::Time(t) => WireValue::Time(t.into()),
            AbstractValue::Timestamp(ts) => WireValue::Timestamp(ts.into()),
            AbstractValue::TimestampTz(tz) => WireValue::TimestampTz(tz.into()),
            AbstractValue::Uuid(s) => WireValue::Uuid(s),
        }
    }
}

impl From<AbstractDataType> for WireDataType {
    fn from(dt: AbstractDataType) -> Self {
        match dt {
            AbstractDataType::Boolean => WireDataType::Boolean,
            AbstractDataType::S8 => WireDataType::S8,
            AbstractDataType::S16 => WireDataType::S16,
            AbstractDataType::S32 => WireDataType::S32,
            AbstractDataType::S64 => WireDataType::S64,
            AbstractDataType::U8 => WireDataType::U8,
            AbstractDataType::U16 => WireDataType::U16,
            AbstractDataType::U32 => WireDataType::U32,
            AbstractDataType::U64 => WireDataType::U64,
            AbstractDataType::F32 => WireDataType::F32,
            AbstractDataType::F64 => WireDataType::F64,
            AbstractDataType::Decimal => WireDataType::Decimal,
            AbstractDataType::String => WireDataType::String,
            AbstractDataType::Bytes => WireDataType::Bytes,
            AbstractDataType::Date => WireDataType::Date,
            AbstractDataType::Time => WireDataType::Time,
            AbstractDataType::Timestamp => WireDataType::Timestamp,
            AbstractDataType::TimestampTz => WireDataType::TimestampTz,
            AbstractDataType::Uuid => WireDataType::Uuid,
        }
    }
}

impl From<AbstractColumn> for WireColumn {
    fn from(c: AbstractColumn) -> Self {
        Self {
            name: c.name,
            data_type: c.data_type.into(),
            nullable: c.nullable,
        }
    }
}

impl From<AbstractSchema> for WireSchema {
    fn from(s: AbstractSchema) -> Self {
        Self {
            columns: s.columns.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<AbstractColumnData> for WireColumnData {
    fn from(c: AbstractColumnData) -> Self {
        Self {
            values: c
                .values
                .into_iter()
                .map(|opt| opt.map(Into::into))
                .collect(),
        }
    }
}

impl From<AbstractBatch> for WireBatch {
    fn from(b: AbstractBatch) -> Self {
        Self {
            columns: b.columns.into_iter().map(Into::into).collect(),
            row_count: b.row_count,
        }
    }
}

impl From<AbstractErrorCategory> for WireErrorCategory {
    fn from(c: AbstractErrorCategory) -> Self {
        match c {
            AbstractErrorCategory::Syntax => WireErrorCategory::Syntax,
            AbstractErrorCategory::Constraint => WireErrorCategory::Constraint,
            AbstractErrorCategory::Conflict => WireErrorCategory::Conflict,
            AbstractErrorCategory::Busy => WireErrorCategory::Busy,
            AbstractErrorCategory::Locked => WireErrorCategory::Locked,
            AbstractErrorCategory::NotFound => WireErrorCategory::NotFound,
            AbstractErrorCategory::InvalidParameter => WireErrorCategory::InvalidParameter,
            AbstractErrorCategory::InvalidState => WireErrorCategory::InvalidState,
            AbstractErrorCategory::Unsupported => WireErrorCategory::Unsupported,
            AbstractErrorCategory::PermissionDenied => WireErrorCategory::PermissionDenied,
            AbstractErrorCategory::Io => WireErrorCategory::Io,
            AbstractErrorCategory::Corrupt => WireErrorCategory::Corrupt,
            AbstractErrorCategory::Unavailable => WireErrorCategory::Unavailable,
            AbstractErrorCategory::Cancelled => WireErrorCategory::Cancelled,
            AbstractErrorCategory::Timeout => WireErrorCategory::Timeout,
            AbstractErrorCategory::Internal => WireErrorCategory::Internal,
            AbstractErrorCategory::Engine => WireErrorCategory::Engine,
        }
    }
}

impl From<AbstractDatabaseError> for WireDatabaseError {
    fn from(e: AbstractDatabaseError) -> Self {
        Self {
            category: e.category.into(),
            message: e.message,
            engine_code: e.engine_code,
            detail: e.detail,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_conversion_preserves_row_count_and_columns() {
        let abstract_batch = AbstractBatch {
            row_count: 2,
            columns: vec![AbstractColumnData {
                values: vec![Some(AbstractValue::S64(1)), Some(AbstractValue::S64(2))],
            }],
        };
        let wire: WireBatch = abstract_batch.into();
        assert_eq!(wire.row_count, 2);
        assert_eq!(wire.columns.len(), 1);
        assert_eq!(wire.columns[0].values.len(), 2);
        assert_eq!(wire.columns[0].values[0], Some(WireValue::S64(1)));
    }

    #[test]
    fn every_value_variant_converts() {
        for v in [
            AbstractValue::Null,
            AbstractValue::Boolean(true),
            AbstractValue::S8(-1),
            AbstractValue::S16(-2),
            AbstractValue::S32(-3),
            AbstractValue::S64(-4),
            AbstractValue::U8(1),
            AbstractValue::U16(2),
            AbstractValue::U32(3),
            AbstractValue::U64(4),
            AbstractValue::F32(1.5),
            AbstractValue::F64(3.14),
            AbstractValue::String("hi".into()),
            AbstractValue::Bytes(vec![0, 1, 2]),
            AbstractValue::Uuid("uuid-str".into()),
            AbstractValue::Date(AbstractDateValue {
                year: 2026,
                month: 9,
                day: 26,
            }),
        ] {
            let _wire: WireValue = v.into();
        }
    }
}
