//! Wasm-side `.bundle` argv parser + duration parser.
//!
//! Forked from `~/git/sqlink/sqlink-parsers::{bundle_cli_argv,
//! duration}` on 2026-09-28 as part of the wasmos vs. standalone
//! repo split. The shape contract is `sqlink:bundle-argv@0.1.0`
//! (see `wasmos/sqlink/wit/bundle-argv.wit`); the native side
//! ships an independent parser that produces the same WIT record
//! shapes.
//!
//! `no_std + alloc only` so any wasm extension can depend on it
//! without pulling std.

#![no_std]

extern crate alloc;

pub mod bundle_cli_argv;
pub mod duration;
