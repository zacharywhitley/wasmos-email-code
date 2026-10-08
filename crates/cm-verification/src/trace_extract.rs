//! TLC counterexample → `CanonicalTrace` extractor.
//!
//! Parses TLC's `-tool` output, which is a line-oriented stream of
//! `@!@!@STARTMSG <code>:<severity> @!@!@` ... `@!@!@ENDMSG <code> @!@!@`
//! blocks. The codes relevant to counterexample extraction are:
//!
//! - `2110` — "Invariant X is violated" (the trigger)
//! - `2121` — "The behavior up to this point is:"
//! - `2217` — one state in the counterexample trace
//!
//! Each 2217 message starts with `N: <ActionName(args)>` for N ≥ 2 or
//! `1: <Initial predicate>` for the initial state. The parser extracts
//! the action name and positional arguments, strips the `Base!` prefix
//! that comes from mutant modules using `INSTANCE ResourceLifecycle`,
//! and maps positional args to the named-argument shape the trace
//! schema requires via per-operation descriptors.
//!
//! The extractor does **not** invoke TLC itself; it takes the output as
//! a string. The runner in [`crate::tlc`] handles process spawning.

use std::collections::BTreeMap;

use crate::trace::{CanonicalTrace, ExpectedOutcome, TraceResult, TraceStep};

/// Errors from extraction.
#[derive(Debug, thiserror::Error)]
pub enum ExtractError {
    /// The TLC output never contained an `Invariant X is violated`
    /// message — the input was either from a passing run or truncated.
    #[error("no invariant-violation message found in TLC output")]
    NoViolation,
    /// The TLC output had a violation message but no trace states.
    #[error("invariant violation reported but no trace states found")]
    EmptyTrace,
    /// An action header had an unexpected shape.
    #[error("could not parse action header `{header}`: {reason}")]
    BadActionHeader {
        /// The raw header text.
        header: String,
        /// Why the parse failed.
        reason: String,
    },
    /// An action name does not have a positional-to-named mapping
    /// registered in [`operation_descriptor`].
    #[error("no argument descriptor for operation `{operation}` (register in trace_extract.rs)")]
    UnknownOperation {
        /// The unmapped operation.
        operation: String,
    },
    /// Positional-arg count disagrees with the descriptor.
    #[error("operation `{operation}` expected {expected} args, got {actual}")]
    WrongArity {
        /// Operation name.
        operation: String,
        /// Expected arity.
        expected: usize,
        /// Observed arity.
        actual: usize,
    },
}

/// Extract a canonical trace from TLC's `-tool` output.
///
/// # Errors
///
/// Returns an [`ExtractError`] when the output doesn't contain a
/// violation, when the trace is empty, when an action header fails
/// to parse, or when an operation has no argument descriptor
/// registered.
pub fn extract(
    tool_output: &str,
    model: &str,
    model_version: u32,
    configuration: &str,
) -> Result<CanonicalTrace, ExtractError> {
    let blocks = split_tool_blocks(tool_output);

    // Find the violated-invariant message. Code 2110 is "Invariant X
    // is violated"; its payload is the invariant name after the
    // literal "Invariant " prefix.
    let violated_property = blocks
        .iter()
        .find(|b| b.code == 2110)
        .map(|b| {
            // "Invariant NoUseAfterDrop is violated." → "NoUseAfterDrop"
            let body = b.body.trim();
            body.strip_prefix("Invariant ")
                .and_then(|s| s.strip_suffix(" is violated."))
                .or_else(|| {
                    body.strip_prefix("Invariant ")
                        .and_then(|s| s.split(' ').next())
                })
                .unwrap_or(body)
                .to_string()
        })
        .ok_or(ExtractError::NoViolation)?;

    // State blocks are code 2217. Parse in order.
    let mut steps = Vec::new();
    for block in blocks.iter().filter(|b| b.code == 2217) {
        let header_line = block.body.lines().next().unwrap_or("");
        if let Some(step) = parse_state_header(header_line, steps.len() as u32)? {
            steps.push(step);
        }
    }
    if steps.is_empty() {
        return Err(ExtractError::EmptyTrace);
    }

    Ok(CanonicalTrace {
        schema_version: 1,
        model: model.to_string(),
        model_version,
        configuration: configuration.to_string(),
        result: TraceResult::Counterexample,
        violated_property: Some(violated_property),
        steps,
    })
}

/// Positional argument descriptor for one model operation.
struct OpDescriptor {
    arg_names: &'static [&'static str],
}

/// Return the descriptor for an operation, or `None` if unknown.
///
/// The mutant modules in `verification/component-model/tla/
/// ResourceLifecycle_*.tla` suffix their mutated versions with
/// `_Buggy` — those map to the same slot as the base action.
fn operation_descriptor(op: &str) -> Option<&'static OpDescriptor> {
    const CREATE: OpDescriptor = OpDescriptor {
        arg_names: &["resource", "component", "handle"],
    };
    const TRANSFER: OpDescriptor = OpDescriptor {
        arg_names: &["resource", "h_old", "h_new", "from", "to"],
    };
    const BEGIN_SCOPE: OpDescriptor = OpDescriptor { arg_names: &["s"] };
    const BORROW: OpDescriptor = OpDescriptor {
        arg_names: &["resource", "h_own", "h_bor", "caller", "s"],
    };
    const RELEASE: OpDescriptor = OpDescriptor {
        arg_names: &["h_bor", "h_own"],
    };
    const END_SCOPE: OpDescriptor = OpDescriptor { arg_names: &["s"] };
    const DROP: OpDescriptor = OpDescriptor {
        arg_names: &["resource", "handle", "caller"],
    };
    const USE: OpDescriptor = OpDescriptor {
        arg_names: &["handle", "caller"],
    };

    // cm.component-instantiation operations (contracts/instantiation.md §3).
    const DECLARE_INSTANCE: OpDescriptor = OpDescriptor {
        arg_names: &["i", "c"],
    };
    const DECLARE_IMPORT: OpDescriptor = OpDescriptor {
        arg_names: &["i", "im", "n", "t"],
    };
    const DECLARE_EXPORT: OpDescriptor = OpDescriptor {
        arg_names: &["i", "e", "n", "t"],
    };
    const SUPPLY_IMPORT: OpDescriptor = OpDescriptor {
        arg_names: &["im", "supplier"],
    };
    const BEGIN_INSTANTIATE: OpDescriptor = OpDescriptor { arg_names: &["i"] };
    const RESOLVE_IMPORT: OpDescriptor = OpDescriptor {
        arg_names: &["i", "im"],
    };
    const ALLOCATE: OpDescriptor = OpDescriptor { arg_names: &["i"] };
    const INITIALIZE: OpDescriptor = OpDescriptor { arg_names: &["i"] };
    const PUBLISH_EXPORT: OpDescriptor = OpDescriptor {
        arg_names: &["i", "e"],
    };
    const COMPLETE: OpDescriptor = OpDescriptor { arg_names: &["i"] };
    const FAIL: OpDescriptor = OpDescriptor { arg_names: &["i"] };

    match op {
        "CreateResource" => Some(&CREATE),
        "TransferOwnership" | "TransferOwnership_Buggy" => Some(&TRANSFER),
        "BeginScope" | "BeginScope_Buggy" => Some(&BEGIN_SCOPE),
        "BorrowResource" | "BorrowResource_Buggy" => Some(&BORROW),
        "ReleaseBorrow" | "ReleaseBorrow_Buggy" => Some(&RELEASE),
        "EndScope" | "EndScope_Buggy" => Some(&END_SCOPE),
        "DropOwnedHandle" | "DropOwnedHandle_Buggy" => Some(&DROP),
        "UseResource" => Some(&USE),
        "DeclareInstance" => Some(&DECLARE_INSTANCE),
        "DeclareImport" => Some(&DECLARE_IMPORT),
        "DeclareExport" => Some(&DECLARE_EXPORT),
        "SupplyImport" => Some(&SUPPLY_IMPORT),
        "BeginInstantiate" => Some(&BEGIN_INSTANTIATE),
        "ResolveImport" => Some(&RESOLVE_IMPORT),
        "AllocateInstance" => Some(&ALLOCATE),
        "InitializeInstance" => Some(&INITIALIZE),
        "PublishExport" => Some(&PUBLISH_EXPORT),
        "CompleteInstantiate" => Some(&COMPLETE),
        "FailInstantiate" => Some(&FAIL),
        _ => None,
    }
}

/// Normalize an operation name for the canonical trace: strip
/// `_Buggy` suffixes so a counterexample from a mutant replays the
/// same way as a hand-authored trace of the same action.
fn canonicalize_op(op: &str) -> &str {
    op.strip_suffix("_Buggy").unwrap_or(op)
}

/// Parse `N: <ActionName(a,b,c) line ... of module ...>` into a step.
/// Returns `Ok(None)` for the initial state (step 1).
fn parse_state_header(header: &str, next_index: u32) -> Result<Option<TraceStep>, ExtractError> {
    // Headers look like `2: <Base!CreateResource(r0,c0,h0) line 23, …>`
    // or `1: <Initial predicate>`.
    let (step_num_str, rest) =
        header
            .split_once(':')
            .ok_or_else(|| ExtractError::BadActionHeader {
                header: header.to_string(),
                reason: "missing colon".to_string(),
            })?;
    let step_num: u32 = step_num_str
        .trim()
        .parse()
        .map_err(|_| ExtractError::BadActionHeader {
            header: header.to_string(),
            reason: "step number not an integer".to_string(),
        })?;
    if step_num == 1 {
        return Ok(None);
    }
    let action = rest.trim();
    if !action.starts_with('<') {
        return Err(ExtractError::BadActionHeader {
            header: header.to_string(),
            reason: "missing '<' before action".to_string(),
        });
    }
    let after_open = &action[1..];
    let open_paren = after_open
        .find('(')
        .ok_or_else(|| ExtractError::BadActionHeader {
            header: header.to_string(),
            reason: "missing '(' after action name".to_string(),
        })?;
    let raw_name = &after_open[..open_paren];
    // Strip `Base!` from INSTANCE'd operators.
    let raw_name = raw_name.strip_prefix("Base!").unwrap_or(raw_name);
    let name = canonicalize_op(raw_name);

    // Extract args between the first `(` and its matching `)`.
    let after_open_paren = &after_open[open_paren + 1..];
    let close_paren = after_open_paren
        .find(')')
        .ok_or_else(|| ExtractError::BadActionHeader {
            header: header.to_string(),
            reason: "missing matching ')'".to_string(),
        })?;
    let args_raw = &after_open_paren[..close_paren];
    let positional: Vec<&str> = if args_raw.is_empty() {
        Vec::new()
    } else {
        args_raw.split(',').map(str::trim).collect()
    };

    let descriptor = operation_descriptor(name).ok_or_else(|| ExtractError::UnknownOperation {
        operation: name.to_string(),
    })?;
    if positional.len() != descriptor.arg_names.len() {
        return Err(ExtractError::WrongArity {
            operation: name.to_string(),
            expected: descriptor.arg_names.len(),
            actual: positional.len(),
        });
    }

    let mut arguments: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    for (slot, value) in descriptor.arg_names.iter().zip(positional.iter()) {
        arguments.insert((*slot).to_string(), serde_json::json!(value));
    }

    // All steps emitted by the counterexample are the actions that
    // actually fired, so the model considers each one legal in its own
    // (buggy) semantics. We mark them `Succeeded` so replay against
    // the correct Rust implementation will diverge where the mutant
    // did — the whole point of extraction.
    Ok(Some(TraceStep {
        index: next_index,
        operation: name.to_string(),
        arguments,
        expected: Some(ExpectedOutcome::Succeeded),
    }))
}

#[derive(Debug)]
struct ToolBlock {
    code: u32,
    body: String,
}

/// Split TLC `-tool` output into (code, body) blocks. Unknown-shape
/// lines outside a block are discarded.
fn split_tool_blocks(output: &str) -> Vec<ToolBlock> {
    let mut blocks = Vec::new();
    let mut current: Option<(u32, Vec<String>)> = None;
    for line in output.lines() {
        if let Some(code) = parse_start_marker(line) {
            current = Some((code, Vec::new()));
            continue;
        }
        if parse_end_marker(line).is_some() {
            if let Some((code, body)) = current.take() {
                blocks.push(ToolBlock {
                    code,
                    body: body.join("\n"),
                });
            }
            continue;
        }
        if let Some((_, body)) = current.as_mut() {
            body.push(line.to_string());
        }
    }
    blocks
}

fn parse_start_marker(line: &str) -> Option<u32> {
    // `@!@!@STARTMSG <code>:<severity> @!@!@`
    let line = line.trim();
    let rest = line.strip_prefix("@!@!@STARTMSG ")?;
    let rest = rest.strip_suffix(" @!@!@")?;
    let code_str = rest.split(':').next()?;
    code_str.parse().ok()
}

fn parse_end_marker(line: &str) -> Option<u32> {
    let line = line.trim();
    let rest = line.strip_prefix("@!@!@ENDMSG ")?;
    let rest = rest.strip_suffix(" @!@!@")?;
    rest.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "@!@!@STARTMSG 2110:1 @!@!@
Invariant NoUseAfterDrop is violated.
@!@!@ENDMSG 2110 @!@!@
@!@!@STARTMSG 2121:1 @!@!@
The behavior up to this point is:
@!@!@ENDMSG 2121 @!@!@
@!@!@STARTMSG 2217:4 @!@!@
1: <Initial predicate>
/\\ valid = (h0 :> FALSE)
@!@!@ENDMSG 2217 @!@!@
@!@!@STARTMSG 2217:4 @!@!@
2: <Base!CreateResource(r0,c0,h0) line 23, col 1 to line 23, col 34 of module ResourceLifecycle_UseAfterDrop>
/\\ valid = (h0 :> TRUE)
@!@!@ENDMSG 2217 @!@!@
@!@!@STARTMSG 2217:4 @!@!@
3: <DropOwnedHandle_Buggy(r0,h0,c0) line 37, col 5 to line 50, col 43 of module ResourceLifecycle_UseAfterDrop>
/\\ live = (r0 :> FALSE)
@!@!@ENDMSG 2217 @!@!@
";

    #[test]
    fn extracts_use_after_drop_counterexample() {
        let t = extract(SAMPLE, "cm.resource-lifecycle", 1, "small").expect("extract");
        assert_eq!(t.violated_property.as_deref(), Some("NoUseAfterDrop"));
        assert_eq!(t.result, TraceResult::Counterexample);
        assert_eq!(t.steps.len(), 2);
        assert_eq!(t.steps[0].operation, "CreateResource");
        assert_eq!(
            t.steps[0].arguments.get("handle").and_then(|v| v.as_str()),
            Some("h0")
        );
        assert_eq!(t.steps[1].operation, "DropOwnedHandle");
        assert_eq!(
            t.steps[1].arguments.get("caller").and_then(|v| v.as_str()),
            Some("c0")
        );
    }

    #[test]
    fn errors_on_passing_output() {
        let passing = "@!@!@STARTMSG 2200:0 @!@!@\nModel checking completed. No error has been found.\n@!@!@ENDMSG 2200 @!@!@\n";
        let err = extract(passing, "x", 1, "small").unwrap_err();
        assert!(matches!(err, ExtractError::NoViolation));
    }

    #[test]
    fn strips_base_prefix() {
        let step = parse_state_header(
            "2: <Base!CreateResource(r0,c0,h0) line 1, col 1 to line 1, col 1 of module M>",
            1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(step.operation, "CreateResource");
    }

    #[test]
    fn canonicalizes_buggy_suffix() {
        let step = parse_state_header(
            "3: <DropOwnedHandle_Buggy(r0,h0,c0) line 1, col 1 to line 1, col 1 of module M>",
            2,
        )
        .unwrap()
        .unwrap();
        assert_eq!(step.operation, "DropOwnedHandle");
    }

    #[test]
    fn initial_state_yields_no_step() {
        let step = parse_state_header("1: <Initial predicate>", 0).unwrap();
        assert!(step.is_none());
    }

    #[test]
    fn unknown_operation_errors() {
        let err = parse_state_header(
            "2: <SomethingBogus(a,b) line 1, col 1 to line 1, col 1 of module M>",
            1,
        )
        .unwrap_err();
        assert!(matches!(err, ExtractError::UnknownOperation { .. }));
    }

    #[test]
    fn wrong_arity_errors() {
        let err = parse_state_header(
            "2: <CreateResource(r0,c0) line 1, col 1 to line 1, col 1 of module M>",
            1,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            ExtractError::WrongArity {
                expected: 3,
                actual: 2,
                ..
            }
        ));
    }
}
