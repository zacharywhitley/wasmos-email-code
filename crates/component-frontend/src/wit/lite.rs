//! wit-lite in-house parser.

use component_ir::{
    interface::{Function, Interface, Param, ResultValue},
    metadata::Origin,
    types::{PrimitiveType, Type},
    Program,
};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum WitLiteError {
    #[error("line {line}: {message}")]
    Parse { line: usize, message: String },
}

#[derive(Debug, Clone)]
pub struct WitLiteProgram {
    pub package: Option<String>,
    pub interfaces: Vec<WitLiteInterface>,
}

impl WitLiteProgram {
    pub fn into_program(self) -> Program {
        let mut program = Program::new();
        let source =
            program
                .metadata
                .alloc_source(self.package.clone().unwrap_or_else(|| "<wit>".into()), 0);
        let origin = Origin::from_source(source, 0..0);
        for iface in self.interfaces {
            let mut funcs = Vec::new();
            for f in iface.functions {
                let func_id = program.functions.alloc(Function {
                    name: f.name,
                    params: f
                        .params
                        .into_iter()
                        .map(|(name, ty)| Param {
                            name,
                            ty: program.types.alloc(ty),
                        })
                        .collect(),
                    results: f
                        .result
                        .map(|ty| {
                            let id = program.types.alloc(ty);
                            vec![ResultValue { name: None, ty: id }]
                        })
                        .unwrap_or_default(),
                    is_async: false,
                    canonical_abi: None,
                    origin: origin.clone(),
                });
                funcs.push(func_id);
            }
            program.interfaces.alloc(Interface {
                name: Some(iface.name),
                functions: funcs,
                types: Vec::new(),
                resources: Vec::new(),
                origin: origin.clone(),
            });
        }
        program
    }
}

#[derive(Debug, Clone)]
pub struct WitLiteInterface {
    pub name: String,
    pub functions: Vec<WitLiteFunction>,
}

#[derive(Debug, Clone)]
pub struct WitLiteFunction {
    pub name: String,
    pub params: Vec<(String, Type)>,
    pub result: Option<Type>,
}

pub fn decode_wit_lite(source: &str) -> Result<WitLiteProgram, WitLiteError> {
    // Preprocess: split `{` and `}` onto their own lines so one-line
    // `interface x { ... }` definitions parse the same as block form.
    let normalized = normalize_braces(source);
    let lines: Vec<&str> = normalized.lines().collect();
    let mut i = 0usize;
    let mut package = None;
    let mut interfaces = Vec::new();
    while i < lines.len() {
        let line_no = i + 1;
        let raw = strip_comment(lines[i]).trim();
        if raw.is_empty() {
            i += 1;
            continue;
        }
        if let Some(rest) = raw.strip_prefix("package ") {
            let pkg = rest
                .strip_suffix(';')
                .ok_or_else(|| WitLiteError::Parse {
                    line: line_no,
                    message: "package needs ';'".into(),
                })?
                .trim();
            package = Some(pkg.to_string());
            i += 1;
            continue;
        }
        if let Some(rest) = raw.strip_prefix("interface ") {
            let name = rest.trim().to_string();
            // Expect next non-empty non-comment line to be `{`.
            i += 1;
            while i < lines.len() {
                let n = strip_comment(lines[i]).trim();
                if n.is_empty() {
                    i += 1;
                    continue;
                }
                if n != "{" {
                    return Err(WitLiteError::Parse {
                        line: i + 1,
                        message: "expected `{` after interface header".into(),
                    });
                }
                break;
            }
            let (iface, consumed) = parse_interface_body(&lines, i + 1, name, line_no)?;
            interfaces.push(iface);
            // consumed is `idx_of_closing_brace - start`, where start was
            // i+1. Advance past the closing brace: i = start + consumed + 1.
            i = i + 1 + consumed + 1;
            continue;
        }
        return Err(WitLiteError::Parse {
            line: line_no,
            message: format!("unexpected: `{}`", raw),
        });
    }
    Ok(WitLiteProgram { package, interfaces })
}

fn parse_interface_body(
    lines: &[&str],
    start: usize,
    name: String,
    header_line: usize,
) -> Result<(WitLiteInterface, usize), WitLiteError> {
    let mut functions = Vec::new();
    let mut idx = start;
    while idx < lines.len() {
        let line_no = idx + 1;
        let raw = strip_comment(lines[idx]).trim();
        if raw.is_empty() {
            idx += 1;
            continue;
        }
        if raw == "}" {
            return Ok((
                WitLiteInterface { name, functions },
                idx - start,
            ));
        }
        let func = parse_function(raw, line_no)?;
        functions.push(func);
        idx += 1;
    }
    Err(WitLiteError::Parse {
        line: header_line,
        message: format!("interface `{}` not closed with `}}`", name),
    })
}

fn parse_function(raw: &str, line: usize) -> Result<WitLiteFunction, WitLiteError> {
    let line_stripped = raw.strip_suffix(';').ok_or_else(|| WitLiteError::Parse {
        line,
        message: "function needs ';'".into(),
    })?;
    let (name_part, rest) = line_stripped.split_once(':').ok_or_else(|| WitLiteError::Parse {
        line,
        message: "function needs ':'".into(),
    })?;
    let name = name_part.trim().to_string();
    let rest = rest.trim();
    let after_func = rest.strip_prefix("func").ok_or_else(|| WitLiteError::Parse {
        line,
        message: "function must use `func`".into(),
    })?;
    let after_func = after_func.trim();
    let (params_segment, after_params) = extract_parens(after_func, line)?;
    let params = parse_params(&params_segment, line)?;
    let result = if let Some(arrow_rest) = after_params.trim().strip_prefix("->") {
        Some(parse_type(arrow_rest.trim(), line)?)
    } else {
        None
    };
    Ok(WitLiteFunction {
        name,
        params,
        result,
    })
}

fn extract_parens<'a>(expr: &'a str, line: usize) -> Result<(String, &'a str), WitLiteError> {
    let start = expr.find('(').ok_or_else(|| WitLiteError::Parse {
        line,
        message: "missing `(` in function".into(),
    })?;
    let end = expr.find(')').ok_or_else(|| WitLiteError::Parse {
        line,
        message: "missing `)` in function".into(),
    })?;
    if end <= start {
        return Err(WitLiteError::Parse {
            line,
            message: "malformed parens".into(),
        });
    }
    Ok((expr[start + 1..end].to_string(), &expr[end + 1..]))
}

fn parse_params(expr: &str, line: usize) -> Result<Vec<(String, Type)>, WitLiteError> {
    let expr = expr.trim();
    if expr.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for p in expr.split(',') {
        let p = p.trim();
        let (name, ty) = p.split_once(':').ok_or_else(|| WitLiteError::Parse {
            line,
            message: format!("param needs `name: type`, got `{}`", p),
        })?;
        let name = name.trim().to_string();
        let ty = parse_type(ty.trim(), line)?;
        out.push((name, ty));
    }
    Ok(out)
}

fn parse_type(expr: &str, line: usize) -> Result<Type, WitLiteError> {
    Ok(match expr {
        "u8" => Type::Primitive(PrimitiveType::U8),
        "u16" => Type::Primitive(PrimitiveType::U16),
        "u32" => Type::Primitive(PrimitiveType::U32),
        "u64" => Type::Primitive(PrimitiveType::U64),
        "s8" => Type::Primitive(PrimitiveType::S8),
        "s16" => Type::Primitive(PrimitiveType::S16),
        "s32" => Type::Primitive(PrimitiveType::S32),
        "s64" => Type::Primitive(PrimitiveType::S64),
        "f32" => Type::Primitive(PrimitiveType::F32),
        "f64" => Type::Primitive(PrimitiveType::F64),
        "bool" => Type::Primitive(PrimitiveType::Bool),
        "char" => Type::Primitive(PrimitiveType::Char),
        "string" => Type::Primitive(PrimitiveType::String),
        other => {
            return Err(WitLiteError::Parse {
                line,
                message: format!("unknown type: `{}`", other),
            });
        }
    })
}

fn strip_comment(line: &str) -> &str {
    match line.find("//") {
        Some(idx) => &line[..idx],
        None => line,
    }
}

fn normalize_braces(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for ch in source.chars() {
        match ch {
            '{' => {
                out.push('\n');
                out.push('{');
                out.push('\n');
            }
            '}' => {
                out.push('\n');
                out.push('}');
                out.push('\n');
            }
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_tiny_interface() {
        let src = r#"
            package wasmos:example@0.1.0;
            interface greeter {
                hello: func(name: string) -> string;
                answer: func() -> u32;
            }
        "#;
        let parsed = decode_wit_lite(src).unwrap();
        assert_eq!(parsed.package.as_deref(), Some("wasmos:example@0.1.0"));
        assert_eq!(parsed.interfaces.len(), 1);
        assert_eq!(parsed.interfaces[0].name, "greeter");
        assert_eq!(parsed.interfaces[0].functions.len(), 2);
    }

    #[test]
    fn into_program_populates_interfaces_and_functions() {
        let src = "interface tiny { answer: func() -> u32; }";
        let parsed = decode_wit_lite(src).unwrap();
        let program = parsed.into_program();
        assert_eq!(program.interfaces.len(), 1);
        assert_eq!(program.functions.len(), 1);
    }

    #[test]
    fn missing_arrow_is_fine_no_result() {
        let src = "interface x { f: func(a: u32); }";
        let parsed = decode_wit_lite(src).unwrap();
        assert_eq!(parsed.interfaces[0].functions[0].result, None);
    }
}
