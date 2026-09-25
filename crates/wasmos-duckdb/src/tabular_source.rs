//! Category-2 follow-on for the deferred-items pass — DuckDB
//! replacement-scan adapter for `wasmos:data/tabular-source`.
//!
//! Registers a `wasmos_source` table function on the DuckDB
//! connection at backend open-time. Consumers register their
//! [`TabularSource`] with the backend's registry, then reference
//! it in SQL via `SELECT ... FROM wasmos_source('name') t`.
//!
//! # Deliberate scope
//!
//! - **Scalar types only.** Boolean / S8..S64 / U8..U64 / F32,F64 /
//!   String / Bytes / Null map through the DuckDB C API cleanly.
//!   Temporal + decimal + UUID columns reject at bind time
//!   with `ErrorCategory::Unsupported`. Consumers whose source
//!   emits those types materialise as string first.
//! - **`SELECT * FROM wasmos_source('name')` syntax.** DuckDB's
//!   native replacement-scan (where `SELECT * FROM foo`
//!   transparently resolves to a custom source) requires a
//!   different C API surface duckdb-rs 1.10 doesn't expose. Table-
//!   function syntax is functionally equivalent for cross-service
//!   JOINs — see design §16 — with a slightly noisier SQL shape.
//! - **Full scan.** No projection or predicate pushdown into the
//!   TabularSource yet — the VTab calls `source.scan(&ScanRequest
//!   default)` and delivers every row. DuckDB's optimiser can
//!   still filter after the fact. Real pushdown wires
//!   `supports_pushdown() = true` and inspects
//!   [`BindInfo::projected_columns`] / predicate hints — Phase 6.d
//!   follow-on.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use duckdb::core::{DataChunkHandle, Inserter, LogicalTypeHandle, LogicalTypeId};
use duckdb::vtab::{BindInfo, InitInfo, TableFunctionInfo, VTab};
use duckdb::Connection;
use wasmos_data::tabular_source::{ScanRequest, TabularSource};
use wasmos_data::{Batch, DataType, DatabaseError, ErrorCategory, Schema, Value as DataValue};

/// Table-function name registered on the DuckDB connection.
pub const VTAB_NAME: &str = "wasmos_source";

/// Registry mapping table-name string → registered TabularSource.
///
/// The registry is cloned into DuckDB's catalog via
/// `register_table_function_with_extra_info` at connection setup
/// time; subsequent `TabularSourceRegistry::register` calls
/// propagate through the `Arc<Mutex<...>>` inner cell.
#[derive(Clone, Default)]
pub struct TabularSourceRegistry {
    inner: Arc<Mutex<HashMap<String, Arc<dyn TabularSource>>>>,
}

impl TabularSourceRegistry {
    /// Fresh empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register `source` under `name`. Later resolutions of the
    /// same name replace the entry — the last registration wins.
    pub fn register(&self, name: impl Into<String>, source: Arc<dyn TabularSource>) {
        if let Ok(mut m) = self.inner.lock() {
            m.insert(name.into(), source);
        }
    }

    /// Look up a source by name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn TabularSource>> {
        self.inner.lock().ok()?.get(name).cloned()
    }

    /// Number of registered sources.
    pub fn len(&self) -> usize {
        self.inner.lock().map(|m| m.len()).unwrap_or_default()
    }

    /// Whether the registry is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Register the `wasmos_source` table function on `conn` with the
/// given `registry` as extra info. Call once at connection setup.
pub fn install(conn: &Connection, registry: &TabularSourceRegistry) -> Result<(), DatabaseError> {
    conn.register_table_function_with_extra_info::<WasmosSourceVTab, _>(VTAB_NAME, registry)
        .map_err(|e| {
            DatabaseError::new(
                ErrorCategory::Engine,
                format!("wasmos-duckdb tabular-source install failed: {e}"),
            )
        })
}

/// Tier-2 landing — create a DuckDB view that transparently
/// resolves `SELECT * FROM <name>` to the table function
/// `wasmos_source('<name>')`. Enables the design §16 use case
/// (`SELECT p.npi, t.description FROM npi.providers p JOIN
/// terminology.nucc t ON …`) without needing a native replacement-
/// scan API — DuckDB's own view rewrite path serves as the
/// transparent-substitution mechanism.
///
/// Call AFTER [`install`] and after the source is registered in
/// the registry (the view references the vtab + name; either can
/// come first, but the vtab must be installed on the connection
/// before the view is queried).
///
/// The `qualified_name` must be a valid DuckDB table identifier —
/// `providers` or `analytics.events`. Names containing quotes /
/// backslashes reject at DuckDB's own catalog layer.
pub fn create_view_alias(
    conn: &Connection,
    qualified_name: &str,
) -> Result<(), DatabaseError> {
    // Escape single quotes in the arg — duckdb-rs's execute doesn't
    // parameterise CREATE VIEW body strings.
    let escaped = qualified_name.replace('\'', "''");
    let sql = format!(
        "CREATE OR REPLACE VIEW {qualified_name} AS \
         SELECT * FROM {VTAB_NAME}('{escaped}')"
    );
    conn.execute_batch(&sql).map_err(|e| {
        DatabaseError::new(
            ErrorCategory::Engine,
            format!(
                "wasmos-duckdb tabular-source view create for {qualified_name:?}: {e}"
            ),
        )
    })
}

/// Register + install the source AND create the view alias in one
/// call. Convenience for the common "make this source appear as a
/// regular table" flow.
pub fn register_with_view(
    conn: &Connection,
    registry: &TabularSourceRegistry,
    qualified_name: impl Into<String>,
    source: Arc<dyn TabularSource>,
) -> Result<(), DatabaseError> {
    let name = qualified_name.into();
    registry.register(name.clone(), source);
    create_view_alias(conn, &name)
}

/// Per-scan bind data — the resolved source + its schema.
pub struct WasmosSourceBindData {
    schema: Schema,
    source: Arc<dyn TabularSource>,
}

/// Per-scan init data — batches materialised at scan time. `func`
/// pops rows out chunk by chunk.
pub struct WasmosSourceInitData {
    /// Batches yet to emit. Held behind a Mutex so `func` can pop
    /// without needing `&mut Self` (duckdb-rs's VTab callbacks take
    /// `&Self`).
    remaining: Mutex<BatchCursor>,
    /// Tier-2 landing — projection pushdown. Column indices in the
    /// source schema that DuckDB actually wants. When
    /// `supports_pushdown = true`, DuckDB tells us the caller's
    /// SELECT-list here so we materialise only those columns.
    /// `None` if pushdown wasn't triggered (empty ids from duckdb).
    projected_columns: Vec<usize>,
}

struct BatchCursor {
    batches: std::collections::VecDeque<Batch>,
    /// Position within the front batch: `row_offset` rows already
    /// emitted from `batches[0]`.
    row_offset: usize,
}

impl BatchCursor {
    fn new(batches: Vec<Batch>) -> Self {
        Self {
            batches: batches.into_iter().collect(),
            row_offset: 0,
        }
    }
}

/// The VTab dispatcher. Zero-sized — all state lives in bind /
/// init data + the extra_info registry.
pub struct WasmosSourceVTab;

impl VTab for WasmosSourceVTab {
    type BindData = WasmosSourceBindData;
    type InitData = WasmosSourceInitData;

    fn bind(bind: &BindInfo) -> Result<Self::BindData, Box<dyn std::error::Error>> {
        let registry_ptr = bind.get_extra_info::<TabularSourceRegistry>();
        if registry_ptr.is_null() {
            return Err("wasmos_source: extra_info registry not set".into());
        }
        let registry = unsafe { &*registry_ptr };
        let name_value = bind.get_parameter(0);
        let name = name_value.to_string();
        let source = registry
            .get(&name)
            .ok_or_else(|| format!("wasmos_source: no source registered under {name:?}"))?;
        let schema = source.schema();
        for column in &schema.columns {
            let ty = data_type_to_duckdb(column.data_type).map_err(|e| e.message)?;
            bind.add_result_column(&column.name, ty);
        }
        Ok(WasmosSourceBindData { schema, source })
    }

    fn init(init: &InitInfo) -> Result<Self::InitData, Box<dyn std::error::Error>> {
        let bind_ptr: *const WasmosSourceBindData = init.get_bind_data();
        if bind_ptr.is_null() {
            return Err("wasmos_source: bind data missing at init".into());
        }
        let bind_data = unsafe { &*bind_ptr };

        // Tier-2 landing — projection pushdown. Ask DuckDB which
        // columns of the source schema it actually needs; pass
        // them as ScanRequest.projection so the source can skip
        // materialising unwanted columns.
        let raw_ids = init.get_column_indices();
        let projected_columns: Vec<usize> =
            raw_ids.iter().map(|&i| i as usize).collect();
        let projection_names: Option<Vec<String>> = if projected_columns.is_empty() {
            None
        } else {
            Some(
                projected_columns
                    .iter()
                    .filter_map(|&ix| {
                        bind_data
                            .schema
                            .columns
                            .get(ix)
                            .map(|c| c.name.clone())
                    })
                    .collect(),
            )
        };
        let scan_request = ScanRequest {
            projection: projection_names,
            ..ScanRequest::default()
        };
        let batches = bind_data.source.scan(&scan_request).map_err(|e| e.to_string())?;
        Ok(WasmosSourceInitData {
            remaining: Mutex::new(BatchCursor::new(batches)),
            projected_columns,
        })
    }

    fn func(
        func: &TableFunctionInfo<Self>,
        output: &mut DataChunkHandle,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let bind_data: &WasmosSourceBindData = func.get_bind_data();
        let init_data: &WasmosSourceInitData = func.get_init_data();

        // Tier-2 pushdown: when init_data.projected_columns is
        // populated, DuckDB's output chunk has one column per
        // projected id (in that order). The source's `scan()` was
        // asked to project too, so its batches carry the same
        // column count in the same order — we can index into them
        // linearly.
        let (proj_indices, output_column_count) = if init_data.projected_columns.is_empty() {
            (
                (0..bind_data.schema.columns.len()).collect::<Vec<_>>(),
                bind_data.schema.columns.len(),
            )
        } else {
            (
                init_data.projected_columns.clone(),
                init_data.projected_columns.len(),
            )
        };
        let capacity = if output_column_count == 0 {
            0
        } else {
            output.flat_vector(0).capacity()
        };
        let mut rows_written: usize = 0;

        let mut cursor = init_data
            .remaining
            .lock()
            .map_err(|_| "wasmos_source: cursor mutex poisoned")?;

        while rows_written < capacity {
            while let Some(batch) = cursor.batches.front() {
                if cursor.row_offset < batch.row_count as usize {
                    break;
                }
                cursor.batches.pop_front();
                cursor.row_offset = 0;
            }
            let Some(batch) = cursor.batches.front() else {
                break;
            };
            let batch_row_count = batch.row_count as usize;
            let take =
                (batch_row_count - cursor.row_offset).min(capacity - rows_written);
            if take == 0 {
                break;
            }
            for out_col_ix in 0..output_column_count {
                // batch.columns is already in the projected order
                // (the source respected our ScanRequest.projection),
                // so out_col_ix indexes it directly. proj_indices
                // maps back to the SOURCE schema position for
                // column-type resolution.
                let batch_col_ix = out_col_ix;
                let src_col_ix = proj_indices[out_col_ix];
                let col = &batch.columns[batch_col_ix];
                let col_meta = &bind_data.schema.columns[src_col_ix];
                let mut vec = output.flat_vector(out_col_ix);
                for row_ix in 0..take {
                    let src_ix = cursor.row_offset + row_ix;
                    let out_ix = rows_written + row_ix;
                    let cell = &col.values[src_ix];
                    write_cell(&mut vec, col_meta.data_type, out_ix, cell)
                        .map_err(|e| e.message)?;
                }
            }
            cursor.row_offset += take;
            rows_written += take;
        }
        output.set_len(rows_written);
        Ok(())
    }

    fn supports_pushdown() -> bool {
        // Tier-2 landing — projection pushdown wired through
        // ScanRequest.projection.
        true
    }

    fn parameters() -> Option<Vec<LogicalTypeHandle>> {
        Some(vec![LogicalTypeHandle::from(LogicalTypeId::Varchar)])
    }
}

fn data_type_to_duckdb(dt: DataType) -> Result<LogicalTypeHandle, DatabaseError> {
    Ok(LogicalTypeHandle::from(match dt {
        DataType::Boolean => LogicalTypeId::Boolean,
        DataType::S8 => LogicalTypeId::Tinyint,
        DataType::S16 => LogicalTypeId::Smallint,
        DataType::S32 => LogicalTypeId::Integer,
        DataType::S64 => LogicalTypeId::Bigint,
        DataType::U8 => LogicalTypeId::UTinyint,
        DataType::U16 => LogicalTypeId::USmallint,
        DataType::U32 => LogicalTypeId::UInteger,
        DataType::U64 => LogicalTypeId::UBigint,
        DataType::F32 => LogicalTypeId::Float,
        DataType::F64 => LogicalTypeId::Double,
        DataType::String | DataType::Uuid => LogicalTypeId::Varchar,
        DataType::Bytes => LogicalTypeId::Blob,
        DataType::Decimal | DataType::Date | DataType::Time
        | DataType::Timestamp | DataType::TimestampTz => {
            return Err(DatabaseError::new(
                ErrorCategory::Unsupported,
                format!(
                    "wasmos-duckdb tabular-source: column type {dt:?} not supported \
                     in v1 — materialise as VARCHAR on the source side"
                ),
            ));
        }
    }))
}

fn write_cell(
    vec: &mut duckdb::core::FlatVector<'_>,
    dt: DataType,
    row: usize,
    cell: &Option<DataValue>,
) -> Result<(), DatabaseError> {
    let Some(value) = cell else {
        vec.set_null(row);
        return Ok(());
    };
    macro_rules! set_primitive {
        ($rust_ty:ty, $variant:ident) => {{
            let val = match value {
                DataValue::$variant(v) => *v,
                other => {
                    return Err(DatabaseError::new(
                        ErrorCategory::InvalidState,
                        format!(
                            "wasmos-duckdb tabular-source: column {:?} expected {}, got {other:?}",
                            dt,
                            stringify!($variant)
                        ),
                    ));
                }
            };
            // SAFETY: DuckDB allocates the flat vector with the
            // physical storage matching the LogicalType we set at
            // bind. We wrote the mapping in data_type_to_duckdb
            // above.
            unsafe {
                let ptr = vec.as_mut_ptr::<$rust_ty>();
                *ptr.add(row) = val;
            }
        }};
    }
    match dt {
        DataType::Boolean => set_primitive!(bool, Boolean),
        DataType::S8 => set_primitive!(i8, S8),
        DataType::S16 => set_primitive!(i16, S16),
        DataType::S32 => set_primitive!(i32, S32),
        DataType::S64 => set_primitive!(i64, S64),
        DataType::U8 => set_primitive!(u8, U8),
        DataType::U16 => set_primitive!(u16, U16),
        DataType::U32 => set_primitive!(u32, U32),
        DataType::U64 => set_primitive!(u64, U64),
        DataType::F32 => set_primitive!(f32, F32),
        DataType::F64 => set_primitive!(f64, F64),
        DataType::String => match value {
            DataValue::String(s) => vec.insert(row, s.as_str()),
            other => {
                return Err(DatabaseError::new(
                    ErrorCategory::InvalidState,
                    format!(
                        "wasmos-duckdb tabular-source: expected String, got {other:?}"
                    ),
                ));
            }
        },
        DataType::Uuid => match value {
            DataValue::Uuid(s) => vec.insert(row, s.as_str()),
            other => {
                return Err(DatabaseError::new(
                    ErrorCategory::InvalidState,
                    format!("wasmos-duckdb tabular-source: expected Uuid, got {other:?}"),
                ));
            }
        },
        DataType::Bytes => match value {
            DataValue::Bytes(b) => vec.insert(row, b.as_slice()),
            other => {
                return Err(DatabaseError::new(
                    ErrorCategory::InvalidState,
                    format!("wasmos-duckdb tabular-source: expected Bytes, got {other:?}"),
                ));
            }
        },
        DataType::Decimal
        | DataType::Date
        | DataType::Time
        | DataType::Timestamp
        | DataType::TimestampTz => {
            return Err(DatabaseError::new(
                ErrorCategory::Unsupported,
                format!(
                    "wasmos-duckdb tabular-source: {dt:?} column type reached func — \
                     should have been rejected at bind"
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DuckdbBackend, DuckdbConfig};
    use wasmos_data::{Column, ColumnData};

    struct StaticSource {
        schema: Schema,
        batches: Vec<Batch>,
    }
    impl TabularSource for StaticSource {
        fn schema(&self) -> Schema {
            self.schema.clone()
        }
        fn scan(&self, _r: &ScanRequest) -> Result<Vec<Batch>, DatabaseError> {
            Ok(self.batches.clone())
        }
    }

    fn make_source() -> Arc<StaticSource> {
        Arc::new(StaticSource {
            schema: Schema {
                columns: vec![
                    Column {
                        name: "id".into(),
                        data_type: DataType::S64,
                        nullable: false,
                    },
                    Column {
                        name: "name".into(),
                        data_type: DataType::String,
                        nullable: true,
                    },
                ],
            },
            batches: vec![Batch {
                row_count: 3,
                columns: vec![
                    ColumnData {
                        values: vec![
                            Some(DataValue::S64(1)),
                            Some(DataValue::S64(2)),
                            Some(DataValue::S64(3)),
                        ],
                    },
                    ColumnData {
                        values: vec![
                            Some(DataValue::String("alpha".into())),
                            None,
                            Some(DataValue::String("gamma".into())),
                        ],
                    },
                ],
            }],
        })
    }

    #[test]
    fn tabular_source_visible_through_wasmos_source_table_function() {
        let backend = DuckdbBackend::open(&DuckdbConfig::in_memory()).unwrap();
        let registry = TabularSourceRegistry::new();
        registry.register("providers", make_source());

        // Open a fresh connection + install the vtab against a
        // clone of the registry. Both clones share the inner
        // Arc<Mutex<...>>, so the registration above is visible.
        let conn = backend.open_fresh_connection().unwrap();
        install(&conn, &registry).unwrap();

        // Read back through the table function.
        let mut stmt = conn
            .prepare("SELECT id, name FROM wasmos_source('providers') ORDER BY id")
            .unwrap();
        let mut rows = stmt.query([]).unwrap();
        let mut collected: Vec<(i64, Option<String>)> = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            let id: i64 = row.get(0).unwrap();
            let name: Option<String> = row.get(1).unwrap();
            collected.push((id, name));
        }
        assert_eq!(
            collected,
            vec![
                (1, Some("alpha".into())),
                (2, None),
                (3, Some("gamma".into())),
            ]
        );
    }

    #[test]
    fn missing_source_name_returns_error() {
        let backend = DuckdbBackend::open(&DuckdbConfig::in_memory()).unwrap();
        let registry = TabularSourceRegistry::new();
        let conn = backend.open_fresh_connection().unwrap();
        install(&conn, &registry).unwrap();
        let err = conn
            .prepare("SELECT * FROM wasmos_source('does-not-exist')")
            .and_then(|mut s| s.query([]).map(|_| ()))
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("does-not-exist"),
            "unexpected error message: {msg}"
        );
    }

    #[test]
    fn projection_pushdown_reaches_source() {
        // Tier-2 projection pushdown — DuckDB tells us via
        // InitInfo::get_column_indices which columns the caller's
        // SELECT actually wants; that maps into
        // ScanRequest.projection and reaches the source.
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct ProjectionObservingSource {
            schema: Schema,
            batches: Vec<Batch>,
            projection_observations: Arc<Mutex<Vec<Option<Vec<String>>>>>,
            scan_count: Arc<AtomicUsize>,
        }
        impl TabularSource for ProjectionObservingSource {
            fn schema(&self) -> Schema {
                self.schema.clone()
            }
            fn scan(&self, req: &ScanRequest) -> Result<Vec<Batch>, DatabaseError> {
                self.scan_count.fetch_add(1, Ordering::SeqCst);
                self.projection_observations
                    .lock()
                    .unwrap()
                    .push(req.projection.clone());
                // Materialise only the projected columns from
                // self.batches, if projection is set.
                match &req.projection {
                    None => Ok(self.batches.clone()),
                    Some(names) => {
                        let indices: Vec<usize> = names
                            .iter()
                            .map(|n| {
                                self.schema
                                    .columns
                                    .iter()
                                    .position(|c| &c.name == n)
                                    .expect("projection name must exist")
                            })
                            .collect();
                        let mut projected: Vec<Batch> = Vec::new();
                        for b in &self.batches {
                            projected.push(Batch {
                                row_count: b.row_count,
                                columns: indices
                                    .iter()
                                    .map(|&i| b.columns[i].clone())
                                    .collect(),
                            });
                        }
                        Ok(projected)
                    }
                }
            }
        }

        let obs = Arc::new(Mutex::new(Vec::new()));
        let count = Arc::new(AtomicUsize::new(0));
        let src = Arc::new(ProjectionObservingSource {
            schema: Schema {
                columns: vec![
                    Column {
                        name: "id".into(),
                        data_type: DataType::S64,
                        nullable: false,
                    },
                    Column {
                        name: "name".into(),
                        data_type: DataType::String,
                        nullable: true,
                    },
                    Column {
                        name: "score".into(),
                        data_type: DataType::F64,
                        nullable: true,
                    },
                ],
            },
            batches: vec![Batch {
                row_count: 2,
                columns: vec![
                    ColumnData {
                        values: vec![Some(DataValue::S64(1)), Some(DataValue::S64(2))],
                    },
                    ColumnData {
                        values: vec![
                            Some(DataValue::String("a".into())),
                            Some(DataValue::String("b".into())),
                        ],
                    },
                    ColumnData {
                        values: vec![Some(DataValue::F64(1.5)), Some(DataValue::F64(2.5))],
                    },
                ],
            }],
            projection_observations: Arc::clone(&obs),
            scan_count: Arc::clone(&count),
        });
        let backend = DuckdbBackend::open(&DuckdbConfig::in_memory()).unwrap();
        let registry = TabularSourceRegistry::new();
        registry.register("wide", src);
        let conn = backend.open_fresh_connection().unwrap();
        install(&conn, &registry).unwrap();

        // Query only two of the three columns — DuckDB should
        // push the projection down to our source.
        let mut stmt = conn
            .prepare("SELECT id, score FROM wasmos_source('wide') ORDER BY id")
            .unwrap();
        let mut rows = stmt.query([]).unwrap();
        let mut collected: Vec<(i64, f64)> = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            collected.push((row.get(0).unwrap(), row.get(1).unwrap()));
        }
        assert_eq!(collected, vec![(1, 1.5), (2, 2.5)]);

        // Verify the source received a projection request naming
        // exactly the columns DuckDB asked for.
        let observations = obs.lock().unwrap();
        assert_eq!(observations.len(), 1);
        let projection = observations[0]
            .as_ref()
            .expect("expected DuckDB to push down a projection");
        assert_eq!(*projection, vec!["id".to_string(), "score".to_string()]);
    }

    #[test]
    fn view_alias_supports_transparent_select() {
        // Tier-2 landing — CREATE VIEW substitutes for a real
        // replacement-scan surface, delivering the "SELECT * FROM
        // foo" transparent shape design §16 called for.
        let backend = DuckdbBackend::open(&DuckdbConfig::in_memory()).unwrap();
        let registry = TabularSourceRegistry::new();
        let conn = backend.open_fresh_connection().unwrap();
        install(&conn, &registry).unwrap();
        register_with_view(&conn, &registry, "providers", make_source()).unwrap();
        // NOTE the query names the view directly — no
        // `wasmos_source(...)` in the SQL.
        let mut stmt = conn
            .prepare("SELECT id FROM providers ORDER BY id")
            .unwrap();
        let mut rows = stmt.query([]).unwrap();
        let mut collected: Vec<i64> = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            collected.push(row.get(0).unwrap());
        }
        assert_eq!(collected, vec![1, 2, 3]);
    }

    #[test]
    fn tabular_source_supports_join_across_engine_data() {
        // The Phase 6.b design use case: JOIN a native DuckDB
        // table against a wasmos:data-served tabular-source.
        let backend = DuckdbBackend::open(&DuckdbConfig::in_memory()).unwrap();
        let registry = TabularSourceRegistry::new();
        registry.register("providers", make_source());
        let conn = backend.open_fresh_connection().unwrap();
        install(&conn, &registry).unwrap();

        // A native DuckDB table joined against the tabular-source.
        conn.execute_batch(
            "CREATE TABLE scores (id BIGINT, score DOUBLE); \
             INSERT INTO scores VALUES (1, 0.5), (3, 0.8);",
        )
        .unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT p.name, s.score \
                 FROM wasmos_source('providers') p JOIN scores s ON p.id = s.id \
                 ORDER BY p.id",
            )
            .unwrap();
        let mut rows = stmt.query([]).unwrap();
        let mut out: Vec<(String, f64)> = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            out.push((row.get(0).unwrap(), row.get(1).unwrap()));
        }
        assert_eq!(
            out,
            vec![("alpha".into(), 0.5), ("gamma".into(), 0.8)]
        );
    }
}
