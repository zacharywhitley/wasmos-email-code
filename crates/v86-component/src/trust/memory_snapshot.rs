//! Guest memory chunk serialization — Phase S1 of the disk
//! snapshot subsystem.
//!
//! Serializes guest RAM as fixed-size 1 MiB chunks (per
//! `DEFAULT_MEMORY_CHUNK_BYTES`).  Each chunk is a raw binary
//! segment hashed by the manifest's integrity layer.

use std::io::{Read, Write};

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use v86_core::cpu::memory;

use super::serializable::SnapshotSerializeError;
use super::snapshot_format::DEFAULT_MEMORY_CHUNK_BYTES;

pub const FIRMWARE_WINDOW_SERIALIZATION_VERSION: u32 = 1;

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

/// Save the firmware window (ROM overlay above RAM).
///
/// Binary layout: version(4) + present(1).  If present:
/// base(4) + writable(1) + data_len(4) + data bytes.
///
/// # Safety
///
/// Must be called while the vCPU is quiesced.
pub unsafe fn save_firmware_window(
    writer: &mut dyn Write,
) -> Result<(), SnapshotSerializeError> {
    writer.write_all(&FIRMWARE_WINDOW_SERIALIZATION_VERSION.to_le_bytes())?;
    let fw_ptr = &raw const memory::firmware_window;
    match &*fw_ptr {
        Some(fw) => {
            writer.write_all(&[1u8])?; // present
            writer.write_all(&fw.base.to_le_bytes())?;
            writer.write_all(&[fw.writable as u8])?;
            let len = fw.data.len() as u32;
            writer.write_all(&len.to_le_bytes())?;
            writer.write_all(&fw.data)?;
        }
        None => {
            writer.write_all(&[0u8])?; // not present
        }
    }
    Ok(())
}

/// Restore the firmware window from a previously saved segment.
///
/// # Safety
///
/// Must be called while the vCPU is quiesced.
pub unsafe fn load_firmware_window(
    reader: &mut dyn Read,
) -> Result<(), SnapshotSerializeError> {
    let mut buf4 = [0u8; 4];
    let mut buf1 = [0u8; 1];
    reader.read_exact(&mut buf4)?;
    let ver = u32::from_le_bytes(buf4);
    if ver != FIRMWARE_WINDOW_SERIALIZATION_VERSION {
        return Err(SnapshotSerializeError::VersionMismatch {
            expected: FIRMWARE_WINDOW_SERIALIZATION_VERSION,
            found: ver,
        });
    }
    reader.read_exact(&mut buf1)?;
    if buf1[0] == 0 {
        memory::firmware_window = None;
        return Ok(());
    }
    reader.read_exact(&mut buf4)?;
    let base = u32::from_le_bytes(buf4);
    reader.read_exact(&mut buf1)?;
    let writable = buf1[0] != 0;
    reader.read_exact(&mut buf4)?;
    let len = u32::from_le_bytes(buf4) as usize;
    let mut data = vec![0u8; len];
    reader.read_exact(&mut data)?;
    memory::install_firmware_window(base, data, writable);
    Ok(())
}

/// Compress a raw memory chunk with gzip.
pub fn compress_chunk(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(data).expect("gzip write");
    encoder.finish().expect("gzip finish")
}

/// Decompress a gzip-compressed memory chunk.
pub fn decompress_chunk(compressed: &[u8]) -> Result<Vec<u8>, SnapshotSerializeError> {
    let mut decoder = GzDecoder::new(compressed);
    let mut out = Vec::new();
    decoder.read_to_end(&mut out).map_err(|e| {
        SnapshotSerializeError::DataCorrupt(format!("gzip decompress: {}", e))
    })?;
    Ok(out)
}

/// Check whether a memory region is entirely zeros.
///
/// # Safety
///
/// Must be called while the vCPU is quiesced and `memory::mem8`
/// is valid.
pub unsafe fn is_chunk_zero(guest_phys_start: u64, size: u64) -> bool {
    let ptr = memory::mem8;
    if ptr.is_null() {
        return true;
    }
    let slice = std::slice::from_raw_parts(
        ptr.add(guest_phys_start as usize),
        size as usize,
    );
    // Check 8 bytes at a time for speed
    let (prefix, aligned, suffix) = slice.align_to::<u64>();
    prefix.iter().all(|&b| b == 0)
        && aligned.iter().all(|&w| w == 0)
        && suffix.iter().all(|&b| b == 0)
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
