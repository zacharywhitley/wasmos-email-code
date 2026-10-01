//! Rust mirror of the `wasmos:data/tabular-source@1.0.0` interface
//! (Phase 6.b — design/database-api/design.md §15-16).
//!
//! # What lands here
//!
//! - [`ScanRequest`] — the WIT record projected onto Rust.
//! - [`TabularSource`] — the trait host-side consumers implement to
//!   expose themselves as a table.
//! - [`apply_scan_request`] — a pure evaluator that projects,
//!   offsets, and limits a stream of batches. Sources whose backend
//!   can't push down these operations use it as a
//!   server-side fallback.
//!
//! # What does NOT land here
//!
//! - **Predicate evaluation.** `ScanRequest.predicate` is reserved
//!   for Phase 6.d — a WIT expression language design call. Sources
//!   that see a `Some(predicate)` request today either fail with
//!   [`wasmos_runtime_api::RuntimeError`] or ignore it and let the
//!   caller filter after-the-fact. The evaluator ignores predicate.
//! - **The DuckDB replacement-scan adapter.** Turning a
//!   `TabularSource` into a DuckDB virtual table is Phase 6.b's
//!   downstream deliverable and lives in `wasmos-duckdb` when a
//!   real cross-service JOIN consumer emerges.

use wasmos_runtime_api::WitRecord;

use crate::{Batch, ColumnData, DatabaseError, ErrorCategory, Schema};

/// The scan directive a caller sends to a
/// [`TabularSource`]. Mirror of the `wasmos:data/tabular-source`
/// WIT record.
#[derive(Debug, Clone, Default, PartialEq, Eq, WitRecord)]
pub struct ScanRequest {
    /// Column-name subset to project. `None` means "all columns
    /// in schema order"; `Some(vec![])` means "no columns"
    /// (count-only queries).
    pub projection: Option<Vec<String>>,
    /// Reserved for Phase 6.d — WIT expression language.
    /// See module docs.
    pub predicate: Option<String>,
    /// Maximum rows to return across all batches.
    pub limit: Option<u64>,
    /// Rows to skip before the first returned row.
    pub offset: Option<u64>,
}

/// The host-side trait a component OR native impl wears to expose
/// itself as a `wasmos:data/tabular-source`.
///
/// Sources may push scan-request semantics down to their storage
/// (a database-backed source translates projection + limit +
/// offset to SQL) OR use [`apply_scan_request`] as a
/// server-side evaluator over an unfiltered batch stream.
pub trait TabularSource: Send + Sync + 'static {
    /// The table's schema. Stable across scans; the scan()
    /// results always conform to this schema (subject to
    /// projection).
    fn schema(&self) -> Schema;

    /// Run a scan. Returns a materialised list of batches; a
    /// future WASI 0.3 wire will replace this with a `stream<Batch>`
    /// (Phase 6.a).
    fn scan(&self, request: &ScanRequest) -> Result<Vec<Batch>, DatabaseError>;
}

/// Apply predicate + projection + offset + limit to an unfiltered
/// batch stream. Deferred-plan Item 6 wired the predicate step —
/// [`crate::predicate::parse_predicate`] parses the SQL-subset
/// predicate text (grammar documented in that module), and each
/// row's predicate result decides inclusion. NULL and FALSE both
/// exclude (SQL WHERE semantics).
///
/// Order of operations per row: (1) predicate filter; (2) offset
/// skip; (3) limit cap; (4) projection.
///
/// The schema in `source_schema` is authoritative for column
/// ordering + resolution. `request.projection` names are resolved
/// against `source_schema.columns[i].name`; unknown names surface
/// as [`ErrorCategory::InvalidParameter`].
///
/// Returns the projected schema alongside the batches so callers
/// can hand the pair to a `wasmos:data/result-set` shape.
pub fn apply_scan_request(
    source_schema: &Schema,
    input: impl IntoIterator<Item = Batch>,
    request: &ScanRequest,
) -> Result<(Schema, Vec<Batch>), DatabaseError> {
    // Resolve projection to column indices (in the ORDER the caller
    // asked for). None → identity projection.
    let projection_indices: Vec<usize> = match &request.projection {
        None => (0..source_schema.columns.len()).collect(),
        Some(names) => {
            let mut out = Vec::with_capacity(names.len());
            for name in names {
                let idx = source_schema
                    .columns
                    .iter()
                    .position(|c| &c.name == name)
                    .ok_or_else(|| {
                        DatabaseError::new(
                            ErrorCategory::InvalidParameter,
                            format!(
                                "tabular-source: projection column {name:?} not in \
                                 source schema (columns: {:?})",
                                source_schema
                                    .columns
                                    .iter()
                                    .map(|c| &c.name)
                                    .collect::<Vec<_>>()
                            ),
                        )
                    })?;
                out.push(idx);
            }
            out
        }
    };
    let projected_schema = Schema {
        columns: projection_indices
            .iter()
            .map(|&ix| source_schema.columns[ix].clone())
            .collect(),
    };

    // Deferred-plan Item 6 — parse the predicate ONCE at scan-time.
    // The parsed expression evaluates against every candidate row.
    let predicate_expr = match &request.predicate {
        Some(sql) if !sql.trim().is_empty() => Some(crate::predicate::parse_predicate(sql)?),
        _ => None,
    };

    if predicate_expr.is_none() {
        // Fast path — no predicate. Slice-copy per batch as before.
        return apply_slice_path(
            source_schema,
            input,
            request,
            &projection_indices,
            projected_schema,
        );
    }

    // Slow path — predicate present. Row-by-row filter,
    // accumulating projected rows into batches sized like the input.
    apply_row_path(
        source_schema,
        input,
        request,
        &projection_indices,
        projected_schema,
        predicate_expr.as_ref().unwrap(),
    )
}

fn apply_slice_path(
    source_schema: &Schema,
    input: impl IntoIterator<Item = Batch>,
    request: &ScanRequest,
    projection_indices: &[usize],
    projected_schema: Schema,
) -> Result<(Schema, Vec<Batch>), DatabaseError> {
    let mut skip = request.offset.unwrap_or(0);
    let mut remaining = request.limit;
    let mut out_batches = Vec::new();

    for batch in input {
        if remaining == Some(0) {
            break;
        }
        if batch.columns.len() != source_schema.columns.len() {
            return Err(DatabaseError::new(
                ErrorCategory::InvalidState,
                format!(
                    "tabular-source: input batch has {} columns, schema declares {}",
                    batch.columns.len(),
                    source_schema.columns.len()
                ),
            ));
        }
        if skip >= batch.row_count {
            skip -= batch.row_count;
            continue;
        }
        let start = skip as usize;
        let end_by_limit = match remaining {
            None => batch.row_count as usize,
            Some(r) => (start + r as usize).min(batch.row_count as usize),
        };
        let end = end_by_limit;
        skip = 0;
        let take = end - start;
        if take == 0 {
            continue;
        }

        let mut cols_out: Vec<ColumnData> = Vec::with_capacity(projection_indices.len());
        for &src_ix in projection_indices {
            let src = &batch.columns[src_ix].values;
            cols_out.push(ColumnData {
                values: src[start..end].to_vec(),
            });
        }
        let take_u64 = take as u64;
        out_batches.push(Batch {
            row_count: take_u64,
            columns: cols_out,
        });
        if let Some(r) = remaining.as_mut() {
            *r -= take_u64;
        }
    }
    Ok((projected_schema, out_batches))
}

/// Deferred-plan Item 6 slow path — row-by-row iteration so the
/// predicate can decide inclusion per row. Preserves order:
/// (1) predicate, (2) offset, (3) limit, (4) project.
fn apply_row_path(
    source_schema: &Schema,
    input: impl IntoIterator<Item = Batch>,
    request: &ScanRequest,
    projection_indices: &[usize],
    projected_schema: Schema,
    predicate: &crate::predicate::Expression,
) -> Result<(Schema, Vec<Batch>), DatabaseError> {
    let mut skip = request.offset.unwrap_or(0);
    let mut remaining = request.limit;
    let mut out_batches = Vec::new();
    let mut current: Vec<Vec<Option<crate::Value>>> =
        (0..projection_indices.len()).map(|_| Vec::new()).collect();
    let mut current_rows: u64 = 0;
    const OUT_BATCH_SIZE: usize = 1024;

    for batch in input {
        if remaining == Some(0) {
            break;
        }
        if batch.columns.len() != source_schema.columns.len() {
            return Err(DatabaseError::new(
                ErrorCategory::InvalidState,
                format!(
                    "tabular-source: input batch has {} columns, schema declares {}",
                    batch.columns.len(),
                    source_schema.columns.len()
                ),
            ));
        }
        let row_count = batch.row_count as usize;
        for row_ix in 0..row_count {
            // Materialise the row for the evaluator.
            let mut row: Vec<Option<crate::Value>> = Vec::with_capacity(batch.columns.len());
            for col in &batch.columns {
                row.push(col.values.get(row_ix).cloned().unwrap_or(None));
            }
            if !crate::predicate::apply_predicate(predicate, &row, source_schema)? {
                continue;
            }
            if skip > 0 {
                skip -= 1;
                continue;
            }
            if remaining == Some(0) {
                break;
            }
            for (out_ix, &src_ix) in projection_indices.iter().enumerate() {
                current[out_ix].push(row[src_ix].clone());
            }
            current_rows += 1;
            if let Some(r) = remaining.as_mut() {
                *r -= 1;
            }
            if current_rows as usize >= OUT_BATCH_SIZE {
                flush_current(
                    &mut out_batches,
                    &mut current,
                    &mut current_rows,
                    projection_indices.len(),
                );
            }
        }
    }
    if current_rows > 0 {
        flush_current(
            &mut out_batches,
            &mut current,
            &mut current_rows,
            projection_indices.len(),
        );
    }
    Ok((projected_schema, out_batches))
}

fn flush_current(
    out: &mut Vec<Batch>,
    current: &mut Vec<Vec<Option<crate::Value>>>,
    current_rows: &mut u64,
    col_count: usize,
) {
    let mut cols: Vec<ColumnData> = Vec::with_capacity(col_count);
    for c in current.iter_mut() {
        cols.push(ColumnData {
            values: std::mem::take(c),
        });
    }
    out.push(Batch {
        row_count: *current_rows,
        columns: cols,
    });
    *current_rows = 0;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Column, DataType, Value as DataValue};

    fn s(name: &str) -> Column {
        Column {
            name: name.into(),
            data_type: DataType::S64,
            nullable: true,
        }
    }

    fn batch(rows: &[&[Option<i64>]]) -> Batch {
        // rows is indexed [col][row]; adapt to columns.
        assert!(!rows.is_empty());
        let row_count = rows[0].len() as u64;
        for col in rows {
            assert_eq!(col.len() as u64, row_count, "ragged input");
        }
        Batch {
            row_count,
            columns: rows
                .iter()
                .map(|c| ColumnData {
                    values: c.iter().map(|v| v.map(DataValue::S64)).collect(),
                })
                .collect(),
        }
    }

    #[test]
    fn identity_scan_returns_every_row() {
        let schema = Schema {
            columns: vec![s("a"), s("b")],
        };
        let b = batch(&[
            &[Some(1), Some(2), Some(3)],
            &[Some(10), Some(20), Some(30)],
        ]);
        let (out_schema, out_batches) =
            apply_scan_request(&schema, vec![b], &ScanRequest::default()).unwrap();
        assert_eq!(out_schema.columns.len(), 2);
        assert_eq!(out_batches.len(), 1);
        assert_eq!(out_batches[0].row_count, 3);
    }

    #[test]
    fn projection_reorders_and_subsets_columns() {
        let schema = Schema {
            columns: vec![s("a"), s("b"), s("c")],
        };
        let b = batch(&[
            &[Some(1), Some(2)],
            &[Some(10), Some(20)],
            &[Some(100), Some(200)],
        ]);
        let req = ScanRequest {
            projection: Some(vec!["c".into(), "a".into()]),
            ..Default::default()
        };
        let (schema_out, batches) = apply_scan_request(&schema, vec![b], &req).unwrap();
        assert_eq!(
            schema_out
                .columns
                .iter()
                .map(|c| &c.name)
                .collect::<Vec<_>>(),
            vec!["c", "a"]
        );
        // First column of output = source "c" column.
        assert_eq!(
            batches[0].columns[0].values,
            vec![Some(DataValue::S64(100)), Some(DataValue::S64(200))]
        );
        assert_eq!(
            batches[0].columns[1].values,
            vec![Some(DataValue::S64(1)), Some(DataValue::S64(2))]
        );
    }

    #[test]
    fn unknown_projection_column_errors() {
        let schema = Schema {
            columns: vec![s("a")],
        };
        let req = ScanRequest {
            projection: Some(vec!["z".into()]),
            ..Default::default()
        };
        let err = apply_scan_request(&schema, Vec::<Batch>::new(), &req).unwrap_err();
        assert_eq!(err.category, ErrorCategory::InvalidParameter);
        assert!(err.message.contains("\"z\""));
    }

    #[test]
    fn offset_skips_rows_across_batches() {
        let schema = Schema {
            columns: vec![s("n")],
        };
        let b1 = batch(&[&[Some(1), Some(2), Some(3)]]);
        let b2 = batch(&[&[Some(4), Some(5), Some(6)]]);
        let req = ScanRequest {
            offset: Some(4),
            ..Default::default()
        };
        let (_s, batches) = apply_scan_request(&schema, vec![b1, b2], &req).unwrap();
        // 4 skipped → keep rows 4, 5 → values 5, 6.
        let mut all: Vec<i64> = Vec::new();
        for b in &batches {
            for v in &b.columns[0].values {
                if let Some(DataValue::S64(n)) = v {
                    all.push(*n);
                }
            }
        }
        assert_eq!(all, vec![5, 6]);
    }

    #[test]
    fn limit_caps_total_rows() {
        let schema = Schema {
            columns: vec![s("n")],
        };
        let b1 = batch(&[&[Some(1), Some(2), Some(3)]]);
        let b2 = batch(&[&[Some(4), Some(5), Some(6)]]);
        let req = ScanRequest {
            limit: Some(4),
            ..Default::default()
        };
        let (_s, batches) = apply_scan_request(&schema, vec![b1, b2], &req).unwrap();
        let total: u64 = batches.iter().map(|b| b.row_count).sum();
        assert_eq!(total, 4);
    }

    #[test]
    fn offset_plus_limit_combined() {
        let schema = Schema {
            columns: vec![s("n")],
        };
        let b = batch(&[&[
            Some(1),
            Some(2),
            Some(3),
            Some(4),
            Some(5),
            Some(6),
            Some(7),
            Some(8),
        ]]);
        let req = ScanRequest {
            offset: Some(2),
            limit: Some(3),
            ..Default::default()
        };
        let (_s, batches) = apply_scan_request(&schema, vec![b], &req).unwrap();
        let values: Vec<i64> = batches
            .iter()
            .flat_map(|b| b.columns[0].values.iter())
            .filter_map(|v| match v {
                Some(DataValue::S64(n)) => Some(*n),
                _ => None,
            })
            .collect();
        // Skip 2 → start at 3 → take 3 → [3, 4, 5].
        assert_eq!(values, vec![3, 4, 5]);
    }

    #[test]
    fn empty_projection_gives_zero_column_batches() {
        let schema = Schema {
            columns: vec![s("a")],
        };
        let b = batch(&[&[Some(1), Some(2)]]);
        let req = ScanRequest {
            projection: Some(vec![]),
            ..Default::default()
        };
        let (schema_out, batches) = apply_scan_request(&schema, vec![b], &req).unwrap();
        assert_eq!(schema_out.columns.len(), 0);
        assert_eq!(batches[0].columns.len(), 0);
        // Row count still preserved — a count-only query needs to
        // know how many rows exist.
        assert_eq!(batches[0].row_count, 2);
    }

    struct StaticSource {
        schema: Schema,
        batches: Vec<Batch>,
    }

    impl TabularSource for StaticSource {
        fn schema(&self) -> Schema {
            self.schema.clone()
        }
        fn scan(&self, request: &ScanRequest) -> Result<Vec<Batch>, DatabaseError> {
            let (_, batches) = apply_scan_request(&self.schema, self.batches.clone(), request)?;
            Ok(batches)
        }
    }

    #[test]
    fn tabular_source_trait_composes() {
        let src = StaticSource {
            schema: Schema {
                columns: vec![s("id"), s("value")],
            },
            batches: vec![batch(&[
                &[Some(1), Some(2), Some(3)],
                &[Some(100), Some(200), Some(300)],
            ])],
        };
        assert_eq!(src.schema().columns.len(), 2);
        let out = src
            .scan(&ScanRequest {
                projection: Some(vec!["value".into()]),
                limit: Some(2),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].row_count, 2);
        assert_eq!(out[0].columns.len(), 1);
    }

    #[test]
    fn predicate_filters_rows() {
        // Deferred-plan Item 6 — apply_scan_request evaluates the
        // predicate row-by-row before offset/limit.
        let schema = Schema {
            columns: vec![s("n")],
        };
        let b = batch(&[&[Some(1), Some(2), Some(3), Some(4), Some(5)]]);
        let req = ScanRequest {
            predicate: Some("n > 2 AND n < 5".into()),
            ..Default::default()
        };
        let (_, batches) = apply_scan_request(&schema, vec![b], &req).unwrap();
        let all: Vec<i64> = batches
            .iter()
            .flat_map(|b| b.columns[0].values.iter())
            .filter_map(|v| match v {
                Some(DataValue::S64(n)) => Some(*n),
                _ => None,
            })
            .collect();
        assert_eq!(all, vec![3, 4]);
    }

    #[test]
    fn predicate_combined_with_offset_limit() {
        let schema = Schema {
            columns: vec![s("n")],
        };
        let b = batch(&[&[
            Some(1),
            Some(2),
            Some(3),
            Some(4),
            Some(5),
            Some(6),
            Some(7),
            Some(8),
        ]]);
        // n > 1 keeps [2,3,4,5,6,7,8], offset=2 skips [2,3], limit=3 → [4,5,6].
        let req = ScanRequest {
            predicate: Some("n > 1".into()),
            offset: Some(2),
            limit: Some(3),
            ..Default::default()
        };
        let (_, batches) = apply_scan_request(&schema, vec![b], &req).unwrap();
        let all: Vec<i64> = batches
            .iter()
            .flat_map(|b| b.columns[0].values.iter())
            .filter_map(|v| match v {
                Some(DataValue::S64(n)) => Some(*n),
                _ => None,
            })
            .collect();
        assert_eq!(all, vec![4, 5, 6]);
    }

    #[test]
    fn predicate_null_row_excluded() {
        let schema = Schema {
            columns: vec![s("n")],
        };
        // 4 rows, one is NULL.
        let b = Batch {
            row_count: 4,
            columns: vec![ColumnData {
                values: vec![
                    Some(DataValue::S64(1)),
                    None,
                    Some(DataValue::S64(3)),
                    Some(DataValue::S64(5)),
                ],
            }],
        };
        let req = ScanRequest {
            predicate: Some("n > 0".into()),
            ..Default::default()
        };
        let (_, batches) = apply_scan_request(&schema, vec![b], &req).unwrap();
        let count: u64 = batches.iter().map(|b| b.row_count).sum();
        // NULL excluded per SQL WHERE semantics.
        assert_eq!(count, 3);
    }

    #[test]
    fn scan_request_wit_roundtrips() {
        use wasmos_runtime_api::WitBridge;
        let req = ScanRequest {
            projection: Some(vec!["a".into(), "b".into()]),
            predicate: Some("x = 1".into()),
            limit: Some(100),
            offset: Some(10),
        };
        let value = req.to_value();
        let recovered = ScanRequest::from_value(value).unwrap();
        assert_eq!(recovered, req);
    }
}
