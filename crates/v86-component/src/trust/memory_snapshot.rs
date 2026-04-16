//! Guest memory chunk serialization — Phase S1 of the disk
//! snapshot subsystem.
//!
//! Serializes guest RAM as fixed-size 1 MiB chunks (per
//! `DEFAULT_MEMORY_CHUNK_BYTES`).  Each chunk is a raw binary
//! segment hashed by the manifest's integrity layer.

use std::io::{Read, Write};

use v86_core::cpu::memory;

use super::serializable::SnapshotSerializeError;
use super::snapshot_format::DEFAULT_MEMORY_CHUNK_BYTES;

/// Save a single memory chunk from guest RAM.
///
/// # Safety
///
/// Must be called while the vCPU is quiesced and `memory::mem8`
/// is a valid, allocated pointer with at least `memory_size`
/// bytes.
pub unsafe fn save_memory_chunk(
    writer: &mut dyn Write,
    guest_phys_start: u64,
    size: u64,
) -> Result<(), SnapshotSerializeError> {
    let ptr = memory::mem8;
    if ptr.is_null() {
        return Err(SnapshotSerializeError::DataCorrupt(
            "mem8 is null".into(),
        ));
    }
    let slice = std::slice::from_raw_parts(
        ptr.add(guest_phys_start as usize),
        size as usize,
    );
    writer.write_all(slice)?;
    Ok(())
}

/// Restore a single memory chunk into guest RAM.
///
/// # Safety
///
/// Must be called while the vCPU is quiesced.
pub unsafe fn load_memory_chunk(
    reader: &mut dyn Read,
    guest_phys_start: u64,
    size: u64,
) -> Result<(), SnapshotSerializeError> {
    let ptr = memory::mem8;
    if ptr.is_null() {
        return Err(SnapshotSerializeError::DataCorrupt(
            "mem8 is null".into(),
        ));
    }
    let slice = std::slice::from_raw_parts_mut(
        ptr.add(guest_phys_start as usize),
        size as usize,
    );
    reader.read_exact(slice)?;
    Ok(())
}

/// Compute the list of chunk descriptors for a given memory size.
/// Returns `(guest_phys_start, chunk_size)` pairs.
pub fn chunk_plan(memory_bytes: u64) -> Vec<(u64, u64)> {
    let chunk = DEFAULT_MEMORY_CHUNK_BYTES;
    let full_chunks = memory_bytes / chunk;
    let remainder = memory_bytes % chunk;
    let mut plan = Vec::with_capacity((full_chunks + 1) as usize);
    for i in 0..full_chunks {
        plan.push((i * chunk, chunk));
    }
    if remainder > 0 {
        plan.push((full_chunks * chunk, remainder));
    }
    plan
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_plan_64m() {
        let plan = chunk_plan(64 * 1024 * 1024);
        assert_eq!(plan.len(), 64);
        assert_eq!(plan[0], (0, DEFAULT_MEMORY_CHUNK_BYTES));
        assert_eq!(
            plan[63],
            (63 * DEFAULT_MEMORY_CHUNK_BYTES, DEFAULT_MEMORY_CHUNK_BYTES),
        );
    }

    #[test]
    fn chunk_plan_with_remainder() {
        let plan = chunk_plan(DEFAULT_MEMORY_CHUNK_BYTES + 500);
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0].1, DEFAULT_MEMORY_CHUNK_BYTES);
        assert_eq!(plan[1], (DEFAULT_MEMORY_CHUNK_BYTES, 500));
    }

    #[test]
    fn chunk_plan_smaller_than_one_chunk() {
        let plan = chunk_plan(4096);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0], (0, 4096));
    }

    #[test]
    fn chunk_plan_zero() {
        let plan = chunk_plan(0);
        assert!(plan.is_empty());
    }
}
