//! Cheap SQL-text shape heuristics — result-shape detection and
//! quoted-reference extraction. Slice 9a inputs are entirely
//! controlled; slice 9b or later swaps these for a real parse-tree
//! check (sqlparser-rs).

/// Cheap heuristic — returns true for statements that produce
/// tabular results (SELECT + a handful of SQL utility surfaces).
/// Slice 9a inputs are entirely controlled; slice 9b or later
/// swaps this for a real parse-tree check.
pub(crate) fn looks_like_select_or_metadata(sql: &str) -> bool {
    let trimmed = sql.trim_start().to_lowercase();
    trimmed.starts_with("select")
        || trimmed.starts_with("with")
        || trimmed.starts_with("show")
        || trimmed.starts_with("describe")
        || trimmed.starts_with("explain")
        || trimmed.starts_with("pragma")
}

/// Extract quoted table references from a SQL string. The SqlService
/// routes on these — every catalog table uses quoted dotted
/// identifiers like `"wasmos.system.info"`, so quote-matching is a
/// good-enough parser for slice 9a. Unquoted identifiers (SQLite /
/// DuckDB built-ins like `sqlite_master`, `duckdb_tables`) don't
/// match and fall through to the default engine.
///
/// Slice 9b or later swaps this for a real SQL parser (sqlparser-rs)
/// when the routing needs to handle unquoted refs, CTEs, or
/// sub-queries with independent FROM lists.
pub(crate) fn extract_quoted_refs(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = sql.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end] != b'"' {
                end += 1;
            }
            if end < bytes.len() {
                if let Ok(s) = std::str::from_utf8(&bytes[start..end]) {
                    // Filter to identifiers that look like a
                    // catalog table (contain a dot). Excludes
                    // stringy quoted literals SQL might carry.
                    if s.contains('.') {
                        out.push(s.to_string());
                    }
                }
                i = end + 1;
            } else {
                break;
            }
        } else {
            i += 1;
        }
    }
    out
}
