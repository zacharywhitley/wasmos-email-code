//! component-opt: an optimizer and transformation framework for
//! WebAssembly Component Model binaries.
//!
//! This crate is in an early bootstrap state. The public surface will
//! grow as the phases described in the project specification land.

pub mod canonical;
pub mod canonical_analysis;
pub mod capabilities;
pub mod core_opt;
pub mod cost;
pub mod facade;
pub mod fusion;
pub mod graph;
pub mod inspect;
pub mod ir;
pub mod metabolix;
pub mod passes;
pub mod reader;
pub mod survey;
pub mod verify;
pub mod writer;

pub use facade::{Optimizer, RunStats};

pub use inspect::{UnitReport, inspect as inspect_bytes};
pub use ir::Component;
pub use passes::{
    OptLevel, Pass, PassContext, PassInfo, Pipeline, make_pass,
    pipeline_boxes_for_level, pipeline_for, pipeline_for_canonical_elision,
    registered_passes,
};
pub use reader::parse;
pub use survey::{CorpusReport, survey_dir};
pub use verify::validate_binary;
pub use writer::{
    WriterStats, encode, reset_writer_stats, take_writer_stats, writer_stats,
};
