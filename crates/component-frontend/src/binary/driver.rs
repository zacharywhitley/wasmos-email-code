//! `Parser::parse_all` driver.

use component_ir::Program;

use super::DecodeError;

pub(super) fn decode(bytes: &[u8], source_name: &str) -> Result<Program, DecodeError> {
    let mut program = Program::new();
    let source = program.metadata.alloc_source(source_name.to_string(), bytes.len());
    let root = super::nested::decode_component_body(&mut program, bytes, source, 0, None)?;
    program.set_root(root);
    super::aliases::resolve_all(&mut program);
    Ok(program)
}
