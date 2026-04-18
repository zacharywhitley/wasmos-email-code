//! R0.1g — Hot-set policy framework.
//!
//! Pluggable policies that determine which chunks to prefetch
//! before resume.  Each policy produces a set of "hot" addresses
//! that the lazy providers use to classify chunks into Tier 0.
//!
//! ## Memory policies
//!
//! - **Bootstrap**: Tier 0 = first 2 MiB only (baseline).
//! - **CpuState**: Tier 0 = chunks containing EIP, ESP, CR3,
//!   IDT, GDT (current default from R0.1f).
//! - **CpuStatePlusNeighbors**: CpuState + neighboring code
//!   pages around EIP, + page directory entries reachable from
//!   CR3, + segment base pages.
//!
//! ## Block policies
//!
//! - **FirstN**: First N chunks (baseline).
//! - **BootMetadata**: Chunk 0 (MBR/GPT) + detected partition
//!   lead chunks.

use v86_core::cpu::{global_pointers, memory};

// ----------------------------------------------------------------
// Memory hot-set policies
// ----------------------------------------------------------------

/// Available memory hot-set policies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryHotSetPolicy {
    /// Only low memory (first 2 MiB) is Tier 0/1.
    Bootstrap,
    /// EIP, ESP, CR3, IDT, GDT pages are Tier 0.
    CpuState,
    /// CpuState + neighboring code pages, page directory walk,
    /// segment bases.
    CpuStatePlusNeighbors,
}

impl MemoryHotSetPolicy {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "bootstrap" => Some(Self::Bootstrap),
            "cpu-state" => Some(Self::CpuState),
            "cpu-state-plus-neighbors" | "neighbors" => Some(Self::CpuStatePlusNeighbors),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Bootstrap => "bootstrap",
            Self::CpuState => "cpu-state",
            Self::CpuStatePlusNeighbors => "cpu-state-plus-neighbors",
        }
    }

    /// Compute the set of hot physical addresses for this policy.
    ///
    /// # Safety
    ///
    /// Reads CPU state from global_pointers.  Must be called after
    /// CPU restore.
    pub unsafe fn hot_addresses(&self) -> Vec<u64> {
        match self {
            Self::Bootstrap => bootstrap_hot_addresses(),
            Self::CpuState => cpu_state_hot_addresses(),
            Self::CpuStatePlusNeighbors => cpu_state_plus_neighbors(),
        }
    }
}

/// Bootstrap: only address 0 (triggers low-memory tier).
fn bootstrap_hot_addresses() -> Vec<u64> {
    vec![0]
}

/// CpuState: EIP, ESP, CR3, IDTR, GDTR.
unsafe fn cpu_state_hot_addresses() -> Vec<u64> {
    vec![
        *global_pointers::instruction_pointer as u64,
        *global_pointers::reg32.add(4) as u64, // ESP
        *global_pointers::cr.add(3) as u64,    // CR3
        *global_pointers::idtr_offset as u64,
        *global_pointers::gdtr_offset as u64,
    ]
}

/// CpuStatePlusNeighbors: CpuState + neighboring code pages,
/// page directory entries from CR3, segment descriptor bases.
unsafe fn cpu_state_plus_neighbors() -> Vec<u64> {
    let mut addrs = cpu_state_hot_addresses();
    let eip = *global_pointers::instruction_pointer as u64;
    let cr3 = *global_pointers::cr.add(3) as u64;
    let cr0 = *global_pointers::cr.add(0) as u64;

    // Neighboring code pages around EIP (±4 pages = ±16 KiB).
    // Covers typical function prologues and short jump targets.
    let page_size = 4096u64;
    for delta in 1..=4 {
        if eip >= delta * page_size {
            addrs.push(eip - delta * page_size);
        }
        addrs.push(eip + delta * page_size);
    }

    // ESP neighborhood (±2 pages for stack frames).
    let esp = *global_pointers::reg32.add(4) as u64;
    for delta in 1..=2 {
        if esp >= delta * page_size {
            addrs.push(esp - delta * page_size);
        }
        addrs.push(esp + delta * page_size);
    }

    // Page directory walk from CR3 (if paging is enabled).
    let paging_enabled = cr0 & 0x8000_0000 != 0;
    if paging_enabled && !memory::mem8.is_null() {
        let pd_base = (cr3 & 0xFFFFF000) as u64;
        addrs.push(pd_base);

        // Read the page directory entry for the EIP page.
        // PDE index = EIP[31:22], PTE index = EIP[21:12].
        let pde_idx = ((eip >> 22) & 0x3FF) as usize;
        let pde_addr = pd_base + (pde_idx as u64 * 4);

        // Read the PDE to find the page table.
        if (pde_addr + 4) <= (64 * 1024 * 1024) {
            let pde = std::ptr::read_unaligned(
                memory::mem8.add(pde_addr as usize) as *const u32,
            );
            let pde_present = pde & 1 != 0;
            let pde_is_4mb = pde & 0x80 != 0;
            if pde_present && !pde_is_4mb {
                let pt_base = (pde & 0xFFFFF000) as u64;
                addrs.push(pt_base);
            }
        }

        // Also grab the page table for ESP's page.
        let esp_pde_idx = ((esp >> 22) & 0x3FF) as usize;
        let esp_pde_addr = pd_base + (esp_pde_idx as u64 * 4);
        if esp_pde_idx != pde_idx
            && (esp_pde_addr + 4) <= (64 * 1024 * 1024)
        {
            let esp_pde = std::ptr::read_unaligned(
                memory::mem8.add(esp_pde_addr as usize) as *const u32,
            );
            if esp_pde & 1 != 0 && esp_pde & 0x80 == 0 {
                let pt_base = (esp_pde & 0xFFFFF000) as u64;
                addrs.push(pt_base);
            }
        }
    }

    // Segment descriptor table bases.
    // GDT and IDT are already included.  Add segment bases for
    // CS, DS, SS from the hidden segment registers if they point
    // to non-zero bases.
    for i in 0..6 {
        let seg_off = *global_pointers::segment_offsets.add(i) as u64;
        if seg_off > 0 {
            addrs.push(seg_off);
        }
    }

    // Deduplicate.
    addrs.sort_unstable();
    addrs.dedup();
    addrs
}

// ----------------------------------------------------------------
// Block hot-set policies
// ----------------------------------------------------------------

/// Available block hot-set policies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockHotSetPolicy {
    /// First N chunks (baseline).
    FirstN(usize),
    /// Chunk 0 + detected boot metadata regions.
    BootMetadata,
}

impl BlockHotSetPolicy {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "first-2" => Some(Self::FirstN(2)),
            "first-4" => Some(Self::FirstN(4)),
            "boot-metadata" => Some(Self::BootMetadata),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::FirstN(2) => "first-2",
            Self::FirstN(4) => "first-4",
            Self::FirstN(_) => "first-n",
            Self::BootMetadata => "boot-metadata",
        }
    }

    /// Compute the set of hot chunk indices for this policy.
    ///
    /// For BootMetadata, inspects the disk buffer (which may be
    /// partially loaded) to discover partition structures.
    pub fn hot_chunks(&self, disk_buffer: &[u8], chunk_size: u64) -> Vec<u64> {
        match self {
            Self::FirstN(n) => {
                let total = if chunk_size > 0 {
                    (disk_buffer.len() as u64 + chunk_size - 1) / chunk_size
                } else {
                    0
                };
                (0..(*n as u64).min(total)).collect()
            }
            Self::BootMetadata => {
                boot_metadata_hot_chunks(disk_buffer, chunk_size)
            }
        }
    }
}

/// Inspect the disk buffer for MBR/GPT structures and return
/// hot chunk indices.
fn boot_metadata_hot_chunks(disk_buffer: &[u8], chunk_size: u64) -> Vec<u64> {
    if chunk_size == 0 || disk_buffer.is_empty() {
        return vec![];
    }

    let mut hot = vec![0u64]; // Always include chunk 0 (MBR/GPT header).

    // If we have at least 512 bytes, check for MBR signature.
    if disk_buffer.len() >= 512 {
        let sig = u16::from_le_bytes([disk_buffer[510], disk_buffer[511]]);
        if sig == 0xAA55 {
            // Check MBR partition entries (at offsets 446, 462, 478, 494).
            for i in 0..4 {
                let entry_offset = 446 + i * 16;
                if entry_offset + 16 <= disk_buffer.len() {
                    let lba_start = u32::from_le_bytes([
                        disk_buffer[entry_offset + 8],
                        disk_buffer[entry_offset + 9],
                        disk_buffer[entry_offset + 10],
                        disk_buffer[entry_offset + 11],
                    ]);
                    if lba_start > 0 {
                        // Convert LBA to chunk index.
                        let byte_offset = lba_start as u64 * 512;
                        let chunk_idx = byte_offset / chunk_size;
                        if !hot.contains(&chunk_idx) {
                            hot.push(chunk_idx);
                        }
                    }
                }
            }
        }
    }

    // Check for GPT header at LBA 1 (offset 512).
    if disk_buffer.len() >= 1024 {
        let gpt_sig = &disk_buffer[512..520];
        if gpt_sig == b"EFI PART" {
            // GPT partition entry array starts at LBA 2 typically.
            // The header at offset 512 contains:
            //   offset 72: partition entry start LBA (8 bytes)
            //   offset 80: number of partition entries (4 bytes)
            //   offset 84: size of each entry (4 bytes)
            if disk_buffer.len() >= 512 + 88 {
                let entry_lba = u64::from_le_bytes([
                    disk_buffer[512 + 72], disk_buffer[512 + 73],
                    disk_buffer[512 + 74], disk_buffer[512 + 75],
                    disk_buffer[512 + 76], disk_buffer[512 + 77],
                    disk_buffer[512 + 78], disk_buffer[512 + 79],
                ]);
                let entry_byte = entry_lba * 512;
                let entry_chunk = entry_byte / chunk_size;
                if !hot.contains(&entry_chunk) {
                    hot.push(entry_chunk);
                }

                // First partition's start LBA is at the first entry
                // (entry_lba * 512 + 32, 8 bytes for first LBA).
                let first_entry_off = (entry_lba * 512) as usize;
                if first_entry_off + 40 <= disk_buffer.len() {
                    let part_start_lba = u64::from_le_bytes([
                        disk_buffer[first_entry_off + 32],
                        disk_buffer[first_entry_off + 33],
                        disk_buffer[first_entry_off + 34],
                        disk_buffer[first_entry_off + 35],
                        disk_buffer[first_entry_off + 36],
                        disk_buffer[first_entry_off + 37],
                        disk_buffer[first_entry_off + 38],
                        disk_buffer[first_entry_off + 39],
                    ]);
                    if part_start_lba > 0 {
                        let part_byte = part_start_lba * 512;
                        let part_chunk = part_byte / chunk_size;
                        if !hot.contains(&part_chunk) {
                            hot.push(part_chunk);
                        }
                    }
                }
            }
        }
    }

    hot.sort_unstable();
    hot.dedup();
    hot
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // --- Memory policy tests ---

    #[test]
    fn memory_policy_from_name() {
        assert_eq!(
            MemoryHotSetPolicy::from_name("bootstrap"),
            Some(MemoryHotSetPolicy::Bootstrap),
        );
        assert_eq!(
            MemoryHotSetPolicy::from_name("cpu-state"),
            Some(MemoryHotSetPolicy::CpuState),
        );
        assert_eq!(
            MemoryHotSetPolicy::from_name("neighbors"),
            Some(MemoryHotSetPolicy::CpuStatePlusNeighbors),
        );
        assert_eq!(
            MemoryHotSetPolicy::from_name("cpu-state-plus-neighbors"),
            Some(MemoryHotSetPolicy::CpuStatePlusNeighbors),
        );
        assert!(MemoryHotSetPolicy::from_name("invalid").is_none());
    }

    #[test]
    fn memory_policy_names_roundtrip() {
        for policy in [
            MemoryHotSetPolicy::Bootstrap,
            MemoryHotSetPolicy::CpuState,
            MemoryHotSetPolicy::CpuStatePlusNeighbors,
        ] {
            let name = policy.name();
            assert_eq!(MemoryHotSetPolicy::from_name(name), Some(policy));
        }
    }

    #[test]
    fn bootstrap_returns_zero() {
        let addrs = bootstrap_hot_addresses();
        assert_eq!(addrs, vec![0]);
    }

    // --- Block policy tests ---

    #[test]
    fn block_policy_from_name() {
        assert_eq!(
            BlockHotSetPolicy::from_name("first-2"),
            Some(BlockHotSetPolicy::FirstN(2)),
        );
        assert_eq!(
            BlockHotSetPolicy::from_name("boot-metadata"),
            Some(BlockHotSetPolicy::BootMetadata),
        );
        assert!(BlockHotSetPolicy::from_name("invalid").is_none());
    }

    #[test]
    fn first_n_hot_chunks() {
        let buf = vec![0u8; 256 * 1024]; // 256 KiB
        let chunks = BlockHotSetPolicy::FirstN(2).hot_chunks(&buf, 64 * 1024);
        assert_eq!(chunks, vec![0, 1]);
    }

    #[test]
    fn first_n_clamps_to_total() {
        let buf = vec![0u8; 64 * 1024]; // 1 chunk
        let chunks = BlockHotSetPolicy::FirstN(4).hot_chunks(&buf, 64 * 1024);
        assert_eq!(chunks, vec![0]);
    }

    #[test]
    fn boot_metadata_empty_disk() {
        let chunks = BlockHotSetPolicy::BootMetadata.hot_chunks(&[], 64 * 1024);
        assert!(chunks.is_empty());
    }

    #[test]
    fn boot_metadata_with_mbr() {
        let mut buf = vec![0u8; 256 * 1024];
        // MBR signature
        buf[510] = 0x55;
        buf[511] = 0xAA;
        // First partition entry at offset 446: LBA start = 2048
        let lba: u32 = 2048;
        buf[446 + 8..446 + 12].copy_from_slice(&lba.to_le_bytes());

        let chunks = BlockHotSetPolicy::BootMetadata.hot_chunks(&buf, 64 * 1024);
        // Chunk 0 always included.
        assert!(chunks.contains(&0));
        // LBA 2048 = byte 1048576 = chunk 16 with 64K chunks.
        let expected_chunk = (2048u64 * 512) / (64 * 1024);
        assert!(
            chunks.contains(&expected_chunk),
            "expected chunk {} in {:?}",
            expected_chunk, chunks,
        );
    }

    #[test]
    fn boot_metadata_with_gpt() {
        let mut buf = vec![0u8; 256 * 1024];
        // GPT signature at LBA 1 (offset 512)
        buf[512..520].copy_from_slice(b"EFI PART");
        // Partition entry start LBA at offset 512+72 = 584
        let entry_lba: u64 = 2;
        buf[584..592].copy_from_slice(&entry_lba.to_le_bytes());
        // First partition start LBA at entry offset + 32
        let entry_byte_off = (entry_lba * 512) as usize;
        let part_start: u64 = 2048;
        buf[entry_byte_off + 32..entry_byte_off + 40]
            .copy_from_slice(&part_start.to_le_bytes());

        let chunks = BlockHotSetPolicy::BootMetadata.hot_chunks(&buf, 64 * 1024);
        assert!(chunks.contains(&0));
        // Entry LBA 2 = byte 1024 = chunk 0 (same chunk).
        // Partition start LBA 2048 = byte 1048576 = chunk 16.
        let expected = (2048u64 * 512) / (64 * 1024);
        assert!(
            chunks.contains(&expected),
            "expected chunk {} in {:?}",
            expected, chunks,
        );
    }

    #[test]
    fn boot_metadata_no_signature() {
        let buf = vec![0u8; 256 * 1024]; // no MBR/GPT
        let chunks = BlockHotSetPolicy::BootMetadata.hot_chunks(&buf, 64 * 1024);
        // Only chunk 0.
        assert_eq!(chunks, vec![0]);
    }

    #[test]
    fn block_policy_names() {
        assert_eq!(BlockHotSetPolicy::FirstN(2).name(), "first-2");
        assert_eq!(BlockHotSetPolicy::FirstN(4).name(), "first-4");
        assert_eq!(BlockHotSetPolicy::BootMetadata.name(), "boot-metadata");
    }
}
