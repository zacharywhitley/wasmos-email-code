//! Runtime-guest role emitter (stub — filled in the next commit).
//!
//! This file exists so the `Role::RuntimeGuest` dispatch in `lib.rs`
//! and the `--role runtime-guest` CLI flag compile as of this commit.
//! The full byte-frame codec emitter (mirror of
//! `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs`), type
//! walker, resource handle lifecycle primitives, `bindRuntimeGuest`
//! factory, and `registerHostProviders` router ship in the follow-up
//! commit — see the plan doc for the landing sequence.

use anyhow::{bail, Result};
use wit_parser::{Resolve, WorldId};

pub fn generate(_resolve: &Resolve, _world: WorldId) -> Result<(String, String)> {
    bail!(
        "runtime-guest emitter: not yet implemented (stub — landing in the follow-up commit)"
    )
}
