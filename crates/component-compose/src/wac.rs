//! Minimal "wac-lite" plan parser (Phase 3.3).
//!
//! Full WAC syntax (via `wac-parser`) lands when the workspace adds it
//! as a pinned dep. Until then we parse a strict, line-oriented subset
//! that is sufficient to drive end-to-end composition tests + the
//! Phase 3.5 CLI:
//!
//! ```text
//! # comments start with `#`
//! component <name> = "<path/to/component.wasm>";
//! connect <producer-name>.<export-port> -> <consumer-name>.<import-port>;
//! ```
//!
//! Semicolons terminate every directive; whitespace between tokens is
//! irrelevant. The parser is deliberately pedantic — unknown directives
//! fail loudly rather than silently drop. The schema is a strict subset
//! of real WAC so plans written in wac-lite remain valid WAC-shape.

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum WacError {
    #[error("line {line}: {message}")]
    Parse { line: usize, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WacPlan {
    pub directives: Vec<WacDirective>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WacDirective {
    Component {
        name: String,
        path: String,
    },
    Connect {
        producer: String,
        producer_port: String,
        consumer: String,
        consumer_port: String,
    },
}

pub fn parse_wac_lite(source: &str) -> Result<WacPlan, WacError> {
    let mut directives = Vec::new();
    for (line_idx, raw) in source.lines().enumerate() {
        let line_no = line_idx + 1;
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        let stripped = line
            .strip_suffix(';')
            .ok_or_else(|| WacError::Parse {
                line: line_no,
                message: "directive must end with ';'".into(),
            })?
            .trim();
        if let Some(rest) = stripped.strip_prefix("component ") {
            let (name, path) = parse_component_decl(rest, line_no)?;
            directives.push(WacDirective::Component { name, path });
        } else if let Some(rest) = stripped.strip_prefix("connect ") {
            let (producer, producer_port, consumer, consumer_port) =
                parse_connect(rest, line_no)?;
            directives.push(WacDirective::Connect {
                producer,
                producer_port,
                consumer,
                consumer_port,
            });
        } else {
            return Err(WacError::Parse {
                line: line_no,
                message: format!("unknown directive: `{}`", stripped),
            });
        }
    }
    Ok(WacPlan { directives })
}

fn strip_comment(line: &str) -> &str {
    match line.find('#') {
        Some(idx) => &line[..idx],
        None => line,
    }
}

fn parse_component_decl(rest: &str, line: usize) -> Result<(String, String), WacError> {
    let (name_part, path_part) = rest.split_once('=').ok_or_else(|| WacError::Parse {
        line,
        message: "component directive needs `=`".into(),
    })?;
    let name = name_part.trim();
    if name.is_empty() || !is_ident(name) {
        return Err(WacError::Parse {
            line,
            message: format!("invalid component name: `{}`", name),
        });
    }
    let path = parse_string_literal(path_part.trim(), line)?;
    Ok((name.to_string(), path))
}

fn parse_connect(rest: &str, line: usize) -> Result<(String, String, String, String), WacError> {
    let (producer_side, consumer_side) =
        rest.split_once("->").ok_or_else(|| WacError::Parse {
            line,
            message: "connect directive needs `->`".into(),
        })?;
    let (producer, producer_port) = split_name_port(producer_side.trim(), line)?;
    let (consumer, consumer_port) = split_name_port(consumer_side.trim(), line)?;
    Ok((producer, producer_port, consumer, consumer_port))
}

fn split_name_port(expr: &str, line: usize) -> Result<(String, String), WacError> {
    let (name, port) = expr.split_once('.').ok_or_else(|| WacError::Parse {
        line,
        message: format!("expected `name.port`, got `{}`", expr),
    })?;
    let name = name.trim();
    let port = port.trim();
    if !is_ident(name) {
        return Err(WacError::Parse {
            line,
            message: format!("invalid participant name: `{}`", name),
        });
    }
    if port.is_empty() {
        return Err(WacError::Parse {
            line,
            message: "empty port name".into(),
        });
    }
    Ok((name.to_string(), port.to_string()))
}

fn parse_string_literal(expr: &str, line: usize) -> Result<String, WacError> {
    if expr.len() < 2 || !expr.starts_with('"') || !expr.ends_with('"') {
        return Err(WacError::Parse {
            line,
            message: format!("expected quoted string, got `{}`", expr),
        });
    }
    Ok(expr[1..expr.len() - 1].to_string())
}

fn is_ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_component_and_connect() {
        let src = r#"
            # a tiny plan
            component producer = "a.wasm";
            component consumer = "b.wasm";
            connect producer.export -> consumer.import;
        "#;
        let plan = parse_wac_lite(src).unwrap();
        assert_eq!(plan.directives.len(), 3);
        assert_eq!(
            plan.directives[0],
            WacDirective::Component {
                name: "producer".into(),
                path: "a.wasm".into()
            }
        );
        assert_eq!(
            plan.directives[2],
            WacDirective::Connect {
                producer: "producer".into(),
                producer_port: "export".into(),
                consumer: "consumer".into(),
                consumer_port: "import".into()
            }
        );
    }

    #[test]
    fn missing_semicolon_errors() {
        let err = parse_wac_lite("component a = \"x.wasm\"").unwrap_err();
        assert!(matches!(err, WacError::Parse { .. }));
    }

    #[test]
    fn unknown_directive_errors() {
        let err = parse_wac_lite("let x = 5;").unwrap_err();
        assert!(matches!(err, WacError::Parse { .. }));
    }

    #[test]
    fn comment_only_lines_are_fine() {
        let plan = parse_wac_lite("# nothing here\n# also nothing\n").unwrap();
        assert!(plan.directives.is_empty());
    }
}
