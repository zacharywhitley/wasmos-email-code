//! R0.2c — Activation set ground truth analysis.
//!
//! After CPU restore, walks machine state to enumerate the exact
//! set of physical pages required for first instruction execution.
//! Produces a page-level census and chunk-level summary.

use v86_core::cpu::{global_pointers, memory};

const PAGE_SIZE: u64 = 4096;
const GUEST_MEM_LIMIT: u64 = 64 * 1024 * 1024;

/// A single page in the activation set.
#[derive(Debug, Clone)]
pub struct ActivationPage {
    /// Physical page number.
    pub pfn: u64,
    /// Physical address (pfn * 4096).
    pub phys_addr: u64,
    /// Why this page is in the activation set.
    pub reason: &'static str,
}

/// Full activation census result.
#[derive(Debug)]
pub struct ActivationCensus {
    pub pages: Vec<ActivationPage>,
    /// Total bytes in the activation set.
    pub total_bytes: u64,
    /// CPU state at analysis time.
    pub eip: u64,
    pub esp: u64,
    pub cr0: u64,
    pub cr3: u64,
    pub idtr_offset: u64,
    pub idtr_size: u64,
    pub gdtr_offset: u64,
    pub gdtr_size: u64,
    pub paging_enabled: bool,
}

impl ActivationCensus {
    /// Which 1 MiB chunks are touched?
    pub fn touched_chunks(&self, chunk_size: u64) -> Vec<u64> {
        let mut chunks: Vec<u64> = self.pages.iter()
            .map(|p| p.phys_addr / chunk_size)
            .collect();
        chunks.sort_unstable();
        chunks.dedup();
        chunks
    }

    /// Total unique pages.
    pub fn unique_pages(&self) -> usize {
        let mut pfns: Vec<u64> = self.pages.iter().map(|p| p.pfn).collect();
        pfns.sort_unstable();
        pfns.dedup();
        pfns.len()
    }

    /// Emit a report to stderr.
    pub fn report(&self) {
        let unique = self.unique_pages();
        let chunks_1m = self.touched_chunks(1024 * 1024);
        let chunks_256k = self.touched_chunks(256 * 1024);
        let chunks_64k = self.touched_chunks(64 * 1024);

        eprintln!("v86 activation-census: === Activation Set Ground Truth ===");
        eprintln!("v86 activation-census: CPU state:");
        eprintln!("v86 activation-census:   EIP={:#010x}  ESP={:#010x}", self.eip, self.esp);
        eprintln!("v86 activation-census:   CR0={:#010x}  CR3={:#010x}  paging={}", self.cr0, self.cr3, self.paging_enabled);
        eprintln!("v86 activation-census:   IDTR: offset={:#010x} size={:#06x}", self.idtr_offset, self.idtr_size);
        eprintln!("v86 activation-census:   GDTR: offset={:#010x} size={:#06x}", self.gdtr_offset, self.gdtr_size);
        eprintln!("v86 activation-census: touched pages: {} ({} KiB)", unique, unique * 4);
        eprintln!("v86 activation-census: touched at 1 MiB chunks: {} ({} MiB)", chunks_1m.len(), chunks_1m.len());
        eprintln!("v86 activation-census: touched at 256 KiB chunks: {} ({} KiB)", chunks_256k.len(), chunks_256k.len() * 256);
        eprintln!("v86 activation-census: touched at 64 KiB chunks: {} ({} KiB)", chunks_64k.len(), chunks_64k.len() * 64);
        eprintln!("v86 activation-census: page breakdown:");
        // Group by reason.
        let mut by_reason: std::collections::BTreeMap<&str, Vec<u64>> = std::collections::BTreeMap::new();
        for p in &self.pages {
            by_reason.entry(p.reason).or_default().push(p.phys_addr);
        }
        for (reason, addrs) in &by_reason {
            let mut unique_addrs = addrs.clone();
            unique_addrs.sort_unstable();
            unique_addrs.dedup();
            eprintln!(
                "v86 activation-census:   {:30} {} pages ({} KiB)",
                reason, unique_addrs.len(), unique_addrs.len() * 4,
            );
            for addr in unique_addrs.iter().take(8) {
                eprintln!("v86 activation-census:     {:#010x}", addr);
            }
            if unique_addrs.len() > 8 {
                eprintln!("v86 activation-census:     ... ({} more)", unique_addrs.len() - 8);
            }
        }
        eprintln!("v86 activation-census: === granularity comparison ===");
        eprintln!(
            "v86 activation-census:   4 KiB pages:  {} units, {} KiB total",
            unique, unique * 4,
        );
        eprintln!(
            "v86 activation-census:   64 KiB chunks: {} units, {} KiB total",
            chunks_64k.len(), chunks_64k.len() * 64,
        );
        eprintln!(
            "v86 activation-census:   256 KiB chunks: {} units, {} KiB total",
            chunks_256k.len(), chunks_256k.len() * 256,
        );
        eprintln!(
            "v86 activation-census:   1 MiB chunks: {} units, {} KiB total",
            chunks_1m.len(), chunks_1m.len() * 1024,
        );
        eprintln!("v86 activation-census: === end ===");
    }
}

/// Analyze the activation set from current CPU state.
///
/// # Safety
///
/// Reads global_pointers and memory::mem8. Must be called after
/// CPU + memory restore (at least T0 chunks loaded).
pub unsafe fn analyze_activation_set() -> ActivationCensus {
    let eip = *global_pointers::instruction_pointer as u64;
    let esp = *global_pointers::reg32.add(4) as u64;
    let cr0 = *global_pointers::cr.add(0) as u64;
    let cr3 = *global_pointers::cr.add(3) as u64;
    let idtr_offset = *global_pointers::idtr_offset as u64;
    let idtr_size = *global_pointers::idtr_size as u64;
    let gdtr_offset = *global_pointers::gdtr_offset as u64;
    let gdtr_size = *global_pointers::gdtr_size as u64;
    let paging_enabled = cr0 & 0x8000_0000 != 0;

    let mut pages = Vec::new();

    // 1. Instruction fetch: EIP page + neighboring code pages.
    add_page(&mut pages, eip, "instruction-fetch (EIP)");
    // Next few instruction pages (short jumps, fall-through).
    for delta in 1..=2 {
        add_page(&mut pages, eip + delta * PAGE_SIZE, "instruction-fetch (EIP+)");
        if eip >= delta * PAGE_SIZE {
            add_page(&mut pages, eip - delta * PAGE_SIZE, "instruction-fetch (EIP-)");
        }
    }

    // 2. Stack: ESP page + neighboring stack frames.
    add_page(&mut pages, esp, "stack (ESP)");
    if esp >= PAGE_SIZE {
        add_page(&mut pages, esp - PAGE_SIZE, "stack (ESP-)");
    }
    add_page(&mut pages, esp + PAGE_SIZE, "stack (ESP+)");

    // 3. Page tables from CR3 (if paging enabled).
    if paging_enabled && !memory::mem8.is_null() {
        let pd_base = cr3 & 0xFFFFF000;
        add_page(&mut pages, pd_base, "page-directory (CR3)");

        // Walk ALL present page directory entries to include every
        // page table page.  This is required because any page fault
        // (including in interrupt handlers) triggers a page table
        // walk, and if the page table page itself is unhydrated,
        // the guest enters a recursive page fault loop.
        //
        // This adds ~12-48 KiB of page table pages to the activation
        // set (one 4 KiB page per present 4 MiB region).
        for pde_idx in 0..1024 {
            let pde_addr = pd_base + (pde_idx as u64 * 4);
            if pde_addr + 4 > GUEST_MEM_LIMIT {
                continue;
            }
            let pde = std::ptr::read_unaligned(
                memory::mem8.add(pde_addr as usize) as *const u32,
            );
            if pde & 1 == 0 {
                continue; // not present
            }
            if pde & 0x80 != 0 {
                continue; // 4 MiB page — no page table
            }
            let pt_base = (pde & 0xFFFFF000) as u64;
            add_page(&mut pages, pt_base, "page-table (full-walk)");
        }

        // Also specifically mark the EIP/ESP/IDT/GDT mapped pages.
        let eip_pde_idx = ((eip >> 22) & 0x3FF) as usize;
        walk_pde(&mut pages, pd_base, eip_pde_idx, eip, "EIP");

        let esp_pde_idx = ((esp >> 22) & 0x3FF) as usize;
        walk_pde(&mut pages, pd_base, esp_pde_idx, esp, "ESP");

        if idtr_offset > 0 {
            let idt_pde_idx = ((idtr_offset >> 22) & 0x3FF) as usize;
            walk_pde(&mut pages, pd_base, idt_pde_idx, idtr_offset, "IDT");
        }

        if gdtr_offset > 0 {
            let gdt_pde_idx = ((gdtr_offset >> 22) & 0x3FF) as usize;
            walk_pde(&mut pages, pd_base, gdt_pde_idx, gdtr_offset, "GDT");
        }
    }

    // 4. IDT: interrupt descriptor table pages.
    if idtr_offset > 0 && idtr_size > 0 {
        let idt_end = idtr_offset + idtr_size;
        let mut addr = idtr_offset & !0xFFF;
        while addr < idt_end {
            add_page(&mut pages, addr, "IDT");
            addr += PAGE_SIZE;
        }
    }

    // 5. GDT: global descriptor table pages.
    if gdtr_offset > 0 && gdtr_size > 0 {
        let gdt_end = gdtr_offset + gdtr_size;
        let mut addr = gdtr_offset & !0xFFF;
        while addr < gdt_end {
            add_page(&mut pages, addr, "GDT");
            addr += PAGE_SIZE;
        }
    }

    // 6. Segment base pages (CS, DS, SS, ES, FS, GS).
    for i in 0..6 {
        let seg_off = *global_pointers::segment_offsets.add(i) as u64;
        if seg_off > 0 && seg_off < GUEST_MEM_LIMIT {
            let seg_name = match i {
                0 => "segment-base (ES)",
                1 => "segment-base (CS)",
                2 => "segment-base (SS)",
                3 => "segment-base (DS)",
                4 => "segment-base (FS)",
                5 => "segment-base (GS)",
                _ => "segment-base",
            };
            add_page(&mut pages, seg_off, seg_name);
        }
    }

    // 7. Low memory: IVT (0x0000-0x03FF) and BDA (0x0400-0x04FF)
    // are touched by interrupt delivery in real/protected mode.
    add_page(&mut pages, 0, "low-memory (IVT)");

    // Deduplicate by physical address.
    pages.sort_by_key(|p| p.phys_addr);

    let total_bytes = {
        let mut pfns: Vec<u64> = pages.iter().map(|p| p.pfn).collect();
        pfns.sort_unstable();
        pfns.dedup();
        pfns.len() as u64 * PAGE_SIZE
    };

    ActivationCensus {
        pages,
        total_bytes,
        eip,
        esp,
        cr0,
        cr3,
        idtr_offset,
        idtr_size,
        gdtr_offset,
        gdtr_size,
        paging_enabled,
    }
}

fn add_page(pages: &mut Vec<ActivationPage>, addr: u64, reason: &'static str) {
    if addr >= GUEST_MEM_LIMIT {
        return;
    }
    let pfn = addr / PAGE_SIZE;
    let phys_addr = pfn * PAGE_SIZE;
    pages.push(ActivationPage {
        pfn,
        phys_addr,
        reason,
    });
}

/// Walk a page directory entry and add the page table page + target page.
unsafe fn walk_pde(
    pages: &mut Vec<ActivationPage>,
    pd_base: u64,
    pde_idx: usize,
    target_addr: u64,
    label: &'static str,
) {
    let pde_addr = pd_base + (pde_idx as u64 * 4);
    if pde_addr + 4 > GUEST_MEM_LIMIT || memory::mem8.is_null() {
        return;
    }
    let pde = std::ptr::read_unaligned(
        memory::mem8.add(pde_addr as usize) as *const u32,
    );
    let present = pde & 1 != 0;
    if !present {
        return;
    }
    let is_4mb = pde & 0x80 != 0;
    if is_4mb {
        // 4 MiB page — no page table to walk.
        return;
    }
    let pt_base = (pde & 0xFFFFF000) as u64;
    // The page table page itself.
    let pt_reason = match label {
        "EIP" => "page-table (EIP)",
        "ESP" => "page-table (ESP)",
        "IDT" => "page-table (IDT)",
        "GDT" => "page-table (GDT)",
        _ => "page-table",
    };
    add_page(pages, pt_base, pt_reason);

    // The PTE for the target address.
    let pte_idx = ((target_addr >> 12) & 0x3FF) as usize;
    let pte_addr = pt_base + (pte_idx as u64 * 4);
    if pte_addr + 4 <= GUEST_MEM_LIMIT {
        let pte = std::ptr::read_unaligned(
            memory::mem8.add(pte_addr as usize) as *const u32,
        );
        if pte & 1 != 0 {
            let target_phys = (pte & 0xFFFFF000) as u64;
            let target_reason = match label {
                "EIP" => "mapped-page (EIP)",
                "ESP" => "mapped-page (ESP)",
                "IDT" => "mapped-page (IDT)",
                "GDT" => "mapped-page (GDT)",
                _ => "mapped-page",
            };
            add_page(pages, target_phys, target_reason);
        }
    }
}

// ----------------------------------------------------------------
// Runtime access trace
// ----------------------------------------------------------------

/// Records EIP chunk visits during the first N cycles after resume.
pub struct RuntimeAccessTrace {
    /// (cycle, eip, chunk_index_1mib)
    entries: Vec<(u32, u64, u64)>,
    max_entries: usize,
}

impl RuntimeAccessTrace {
    pub fn new(max_entries: usize) -> Self {
        Self {
            entries: Vec::with_capacity(max_entries),
            max_entries,
        }
    }

    /// Record an EIP sample.
    pub fn record(&mut self, cycle: u32, eip: u64) {
        if self.entries.len() < self.max_entries {
            let chunk = eip / (1024 * 1024);
            self.entries.push((cycle, eip, chunk));
        }
    }

    /// Is the trace full?
    pub fn is_full(&self) -> bool {
        self.entries.len() >= self.max_entries
    }

    /// Emit the trace report.
    pub fn report(&self) {
        if self.entries.is_empty() {
            return;
        }
        eprintln!("v86 access-trace: === Runtime EIP Trace ({} samples) ===", self.entries.len());

        // Unique chunks visited, in order of first appearance.
        let mut chunk_order: Vec<u64> = Vec::new();
        for &(_, _, chunk) in &self.entries {
            if !chunk_order.contains(&chunk) {
                chunk_order.push(chunk);
            }
        }
        eprintln!(
            "v86 access-trace: unique 1MiB chunks visited: {} ({:?})",
            chunk_order.len(), chunk_order,
        );

        // First and last EIP.
        let first = &self.entries[0];
        let last = &self.entries[self.entries.len() - 1];
        eprintln!(
            "v86 access-trace: first: cycle={} EIP={:#010x} chunk={}",
            first.0, first.1, first.2,
        );
        eprintln!(
            "v86 access-trace: last:  cycle={} EIP={:#010x} chunk={}",
            last.0, last.1, last.2,
        );

        // Temporal chunk transitions.
        eprintln!("v86 access-trace: chunk transitions:");
        let mut prev_chunk = u64::MAX;
        for &(cycle, eip, chunk) in &self.entries {
            if chunk != prev_chunk {
                eprintln!(
                    "v86 access-trace:   cycle={:5} → chunk {} (EIP={:#010x})",
                    cycle, chunk, eip,
                );
                prev_chunk = chunk;
            }
        }
        eprintln!("v86 access-trace: === end ===");
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_page_filters_out_of_bounds() {
        let mut pages = Vec::new();
        add_page(&mut pages, 0x1000, "test");
        add_page(&mut pages, GUEST_MEM_LIMIT + 1, "oob");
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].pfn, 1);
    }

    #[test]
    fn activation_page_pfn_calculation() {
        let mut pages = Vec::new();
        add_page(&mut pages, 0x00100500, "test");
        assert_eq!(pages[0].pfn, 0x100);
        assert_eq!(pages[0].phys_addr, 0x00100000);
    }

    #[test]
    fn census_touched_chunks() {
        let pages = vec![
            ActivationPage { pfn: 0, phys_addr: 0, reason: "a" },
            ActivationPage { pfn: 256, phys_addr: 0x100000, reason: "b" },
            ActivationPage { pfn: 260, phys_addr: 0x104000, reason: "c" },
        ];
        let census = ActivationCensus {
            pages,
            total_bytes: 12288,
            eip: 0, esp: 0, cr0: 0, cr3: 0,
            idtr_offset: 0, idtr_size: 0,
            gdtr_offset: 0, gdtr_size: 0,
            paging_enabled: false,
        };
        // At 1 MiB: chunks 0 and 1.
        let chunks_1m = census.touched_chunks(1024 * 1024);
        assert_eq!(chunks_1m, vec![0, 1]);
        // At 64 KiB: chunks 0, 16, 16 (deduped).
        let chunks_64k = census.touched_chunks(64 * 1024);
        assert_eq!(chunks_64k, vec![0, 16]);
    }

    #[test]
    fn census_unique_pages() {
        let pages = vec![
            ActivationPage { pfn: 0, phys_addr: 0, reason: "a" },
            ActivationPage { pfn: 0, phys_addr: 0, reason: "b" },
            ActivationPage { pfn: 1, phys_addr: 4096, reason: "c" },
        ];
        let census = ActivationCensus {
            pages,
            total_bytes: 8192,
            eip: 0, esp: 0, cr0: 0, cr3: 0,
            idtr_offset: 0, idtr_size: 0,
            gdtr_offset: 0, gdtr_size: 0,
            paging_enabled: false,
        };
        assert_eq!(census.unique_pages(), 2);
    }

    #[test]
    fn runtime_trace_records_and_fills() {
        let mut trace = RuntimeAccessTrace::new(3);
        assert!(!trace.is_full());
        trace.record(0, 0x100000);
        trace.record(1, 0x100010);
        trace.record(2, 0x200000);
        assert!(trace.is_full());
        assert_eq!(trace.entries.len(), 3);
        // Won't add more.
        trace.record(3, 0x300000);
        assert_eq!(trace.entries.len(), 3);
    }

    #[test]
    fn runtime_trace_report_no_panic() {
        let mut trace = RuntimeAccessTrace::new(5);
        trace.record(0, 0x100000);
        trace.record(1, 0x100000);
        trace.record(2, 0x200000);
        trace.report();
    }
}
