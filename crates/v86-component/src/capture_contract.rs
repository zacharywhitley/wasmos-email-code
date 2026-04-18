//! R0.5 — Capture contract.
//!
//! Defines the formal predicate for a valid activation snapshot
//! and classifies snapshots into capture classes based on machine
//! state at capture time.
//!
//! ## Capture invariants
//!
//! A snapshot suitable for activation-optimized restore must
//! satisfy all of:
//!
//! 1. **GDT valid**: GDTR points to a non-empty descriptor table
//!    within guest memory bounds.
//! 2. **IDT valid**: IDTR points to a non-empty descriptor table
//!    within guest memory bounds (or IDT is unused in the current
//!    protection mode).
//! 3. **Paging settled**: If paging is enabled, CR3 points to a
//!    valid page directory within guest memory, and the page table
//!    entries for EIP and ESP are present.
//! 4. **No init path**: EIP is not at a known kernel entry point
//!    (0x00100000 for Linux direct-boot), which would indicate
//!    the machine is in a state-construction phase.
//! 5. **Guest quiescent**: The CPU is in HLT (idle loop) or has
//!    executed a substantial number of instructions, indicating
//!    initialization is complete.
//!
//! ## Capture classes
//!
//! - **`BootReady`**: Machine loaded, initialization not started
//!   or in progress. Valid for cold-boot replay but NOT suitable
//!   for activation-optimized restore.
//!
//! - **`ShellReady`**: Machine has completed initialization, guest
//!   is quiescent. Suitable for activation-optimized restore.

use v86_core::cpu::{global_pointers, memory};

const GUEST_MEM_LIMIT: u64 = 64 * 1024 * 1024;

/// Known kernel entry points that indicate state-construction phase.
const KERNEL_ENTRY_POINTS: &[u64] = &[
    0x00100000, // Linux direct-boot protected-mode entry
    0x00010000, // Linux real-mode entry (unlikely in protected mode)
    0x0000FFF0, // x86 reset vector (16-bit, mapped)
];

/// Minimum instruction count to consider initialization complete.
/// Linux boot to shell takes ~600M instructions in v86.
const MIN_INIT_INSNS: u64 = 1_000_000;

// ----------------------------------------------------------------
// CaptureClass
// ----------------------------------------------------------------

/// Classification of a snapshot's capture boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CaptureClass {
    /// Machine loaded, init not complete. NOT suitable for
    /// activation-optimized restore.
    BootReady,
    /// Machine fully initialized, guest quiescent. Suitable
    /// for activation-optimized restore.
    ShellReady,
}

impl CaptureClass {
    pub fn name(&self) -> &'static str {
        match self {
            Self::BootReady => "boot-ready",
            Self::ShellReady => "shell-ready",
        }
    }

    /// Whether this class supports activation-optimized restore.
    pub fn activation_safe(&self) -> bool {
        matches!(self, Self::ShellReady)
    }
}

impl std::fmt::Display for CaptureClass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name())
    }
}

// ----------------------------------------------------------------
// Invariant checks
// ----------------------------------------------------------------

/// Result of a single invariant check.
#[derive(Debug, Clone)]
pub struct InvariantCheck {
    pub name: &'static str,
    pub passed: bool,
    pub detail: String,
}

// ----------------------------------------------------------------
// CaptureReport
// ----------------------------------------------------------------

/// Full capture validation report.
#[derive(Debug, Clone)]
pub struct CaptureReport {
    /// Capture class determined by invariant evaluation.
    pub capture_class: CaptureClass,
    /// Whether the snapshot passes the activation contract.
    pub activation_safe: bool,
    /// Individual invariant check results.
    pub invariants: Vec<InvariantCheck>,
    /// CPU state summary at capture time.
    pub eip: u64,
    pub esp: u64,
    pub cr0: u64,
    pub cr3: u64,
    pub gdtr_offset: u64,
    pub gdtr_size: u64,
    pub idtr_offset: u64,
    pub idtr_size: u64,
    pub in_hlt: bool,
    pub instruction_count: u64,
    pub paging_enabled: bool,
    pub protected_mode: bool,
}

impl CaptureReport {
    /// How many invariants passed?
    pub fn passed_count(&self) -> usize {
        self.invariants.iter().filter(|c| c.passed).count()
    }

    /// How many invariants failed?
    pub fn failed_count(&self) -> usize {
        self.invariants.iter().filter(|c| !c.passed).count()
    }

    /// Emit the report to stderr.
    pub fn report(&self) {
        eprintln!("v86 capture-contract: === Capture Validation Report ===");
        eprintln!(
            "v86 capture-contract: class: {} (activation-safe: {})",
            self.capture_class, self.activation_safe,
        );
        eprintln!(
            "v86 capture-contract: invariants: {}/{} passed",
            self.passed_count(),
            self.invariants.len(),
        );
        eprintln!("v86 capture-contract: CPU state:");
        eprintln!(
            "v86 capture-contract:   EIP={:#010x}  ESP={:#010x}  in_hlt={}",
            self.eip, self.esp, self.in_hlt,
        );
        eprintln!(
            "v86 capture-contract:   CR0={:#010x}  CR3={:#010x}  paging={} protected={}",
            self.cr0, self.cr3, self.paging_enabled, self.protected_mode,
        );
        eprintln!(
            "v86 capture-contract:   GDTR: offset={:#010x} size={:#06x}",
            self.gdtr_offset, self.gdtr_size,
        );
        eprintln!(
            "v86 capture-contract:   IDTR: offset={:#010x} size={:#06x}",
            self.idtr_offset, self.idtr_size,
        );
        eprintln!(
            "v86 capture-contract:   instructions: {}",
            self.instruction_count,
        );
        for check in &self.invariants {
            let status = if check.passed { "PASS" } else { "FAIL" };
            eprintln!(
                "v86 capture-contract:   [{}] {}: {}",
                status, check.name, check.detail,
            );
        }
        if !self.activation_safe {
            eprintln!(
                "v86 capture-contract: WARNING: snapshot is class '{}' — \
                 not suitable for activation-optimized restore",
                self.capture_class,
            );
        }
        eprintln!("v86 capture-contract: === end ===");
    }

    /// Compact one-line summary for snapshot metadata.
    pub fn summary(&self) -> String {
        format!(
            "class={} activation_safe={} invariants={}/{} insns={} in_hlt={}",
            self.capture_class,
            self.activation_safe,
            self.passed_count(),
            self.invariants.len(),
            self.instruction_count,
            self.in_hlt,
        )
    }
}

// ----------------------------------------------------------------
// Validator
// ----------------------------------------------------------------

/// Validate the current machine state and produce a capture report.
///
/// # Safety
///
/// Reads global_pointers and memory::mem8. Must be called while
/// the vCPU is quiesced (no concurrent execution).
pub unsafe fn validate_capture() -> CaptureReport {
    let eip = *global_pointers::instruction_pointer as u64;
    let esp = *global_pointers::reg32.add(4) as u64;
    let cr0 = *global_pointers::cr.add(0) as u64;
    let cr3 = *global_pointers::cr.add(3) as u64;
    let gdtr_offset = *global_pointers::gdtr_offset as u64;
    let gdtr_size = *global_pointers::gdtr_size as u64;
    let idtr_offset = *global_pointers::idtr_offset as u64;
    let idtr_size = *global_pointers::idtr_size as u64;
    let in_hlt = *global_pointers::in_hlt;
    let instruction_count = *global_pointers::instruction_counter as u64;
    let paging_enabled = cr0 & 0x8000_0000 != 0;
    let protected_mode = cr0 & 1 != 0;

    let mut invariants = Vec::new();

    // 1. GDT valid
    invariants.push(check_gdt_valid(gdtr_offset, gdtr_size, paging_enabled));

    // 2. IDT valid
    invariants.push(check_idt_valid(idtr_offset, idtr_size, protected_mode, paging_enabled));

    // 3. Paging settled
    invariants.push(check_paging_settled(
        paging_enabled, cr3, eip, esp,
    ));

    // 4. No init path
    invariants.push(check_no_init_path(eip));

    // 5. Guest quiescent
    invariants.push(check_guest_quiescent(in_hlt, instruction_count));

    // Classify based on invariant results.
    let all_passed = invariants.iter().all(|c| c.passed);
    let capture_class = if all_passed {
        CaptureClass::ShellReady
    } else {
        CaptureClass::BootReady
    };

    CaptureReport {
        capture_class,
        activation_safe: all_passed,
        invariants,
        eip,
        esp,
        cr0,
        cr3,
        gdtr_offset,
        gdtr_size,
        idtr_offset,
        idtr_size,
        in_hlt,
        instruction_count,
        paging_enabled,
        protected_mode,
    }
}

fn check_gdt_valid(offset: u64, size: u64, paging_enabled: bool) -> InvariantCheck {
    if size == 0 {
        return InvariantCheck {
            name: "gdt-valid",
            passed: false,
            detail: "GDTR.size is 0 — no GDT loaded".into(),
        };
    }
    // When paging is enabled, GDT offset is a virtual address that
    // maps through page tables. Kernel virtual addresses (0xC0000000+)
    // are valid even though they exceed physical memory.
    let offset32 = offset & 0xFFFFFFFF;
    if !paging_enabled && offset32 + size > GUEST_MEM_LIMIT {
        return InvariantCheck {
            name: "gdt-valid",
            passed: false,
            detail: format!(
                "GDTR points beyond guest memory: offset={:#x} size={:#x}",
                offset, size,
            ),
        };
    }
    let min_entries = if size >= 24 { 3 } else { (size + 7) / 8 };
    InvariantCheck {
        name: "gdt-valid",
        passed: true,
        detail: format!(
            "GDTR at {:#x}, {} bytes, ~{} entries{}",
            offset, size, min_entries,
            if paging_enabled { " (virtual)" } else { "" },
        ),
    }
}

fn check_idt_valid(offset: u64, size: u64, protected_mode: bool, paging_enabled: bool) -> InvariantCheck {
    if !protected_mode {
        return InvariantCheck {
            name: "idt-valid",
            passed: true,
            detail: "real mode — IVT at 0x0000 (implicit)".into(),
        };
    }
    if size == 0 {
        return InvariantCheck {
            name: "idt-valid",
            passed: false,
            detail: "IDTR.size is 0 — no IDT in protected mode".into(),
        };
    }
    // When paging is enabled, IDT offset is a virtual address.
    let offset32 = offset & 0xFFFFFFFF;
    if !paging_enabled && offset32 + size > GUEST_MEM_LIMIT {
        return InvariantCheck {
            name: "idt-valid",
            passed: false,
            detail: format!(
                "IDTR points beyond guest memory: offset={:#x} size={:#x}",
                offset, size,
            ),
        };
    }
    let entries = (size + 1) / 8;
    InvariantCheck {
        name: "idt-valid",
        passed: true,
        detail: format!(
            "IDTR at {:#x}, {} bytes, {} entries{}",
            offset, size, entries,
            if paging_enabled { " (virtual)" } else { "" },
        ),
    }
}

unsafe fn check_paging_settled(
    paging_enabled: bool,
    cr3: u64,
    eip: u64,
    esp: u64,
) -> InvariantCheck {
    if !paging_enabled {
        return InvariantCheck {
            name: "paging-settled",
            passed: true,
            detail: "paging disabled — no page tables to validate".into(),
        };
    }

    let pd_base = cr3 & 0xFFFFF000;
    if pd_base + 4096 > GUEST_MEM_LIMIT {
        return InvariantCheck {
            name: "paging-settled",
            passed: false,
            detail: format!("CR3 page directory at {:#x} beyond guest memory", pd_base),
        };
    }

    if memory::mem8.is_null() {
        return InvariantCheck {
            name: "paging-settled",
            passed: false,
            detail: "mem8 is null — cannot validate page tables".into(),
        };
    }

    // Check PDE+PTE present for EIP.
    let eip_ok = check_pte_present(pd_base, eip);
    let esp_ok = check_pte_present(pd_base, esp);

    if !eip_ok && !esp_ok {
        return InvariantCheck {
            name: "paging-settled",
            passed: false,
            detail: format!(
                "page tables not present for EIP={:#x} or ESP={:#x}",
                eip, esp,
            ),
        };
    }
    if !eip_ok {
        return InvariantCheck {
            name: "paging-settled",
            passed: false,
            detail: format!("page table not present for EIP={:#x}", eip),
        };
    }
    if !esp_ok {
        return InvariantCheck {
            name: "paging-settled",
            passed: false,
            detail: format!("page table not present for ESP={:#x}", esp),
        };
    }

    InvariantCheck {
        name: "paging-settled",
        passed: true,
        detail: format!(
            "CR3={:#x}, PTE present for EIP={:#x} and ESP={:#x}",
            cr3, eip, esp,
        ),
    }
}

/// Check if a virtual address has a present PDE+PTE.
unsafe fn check_pte_present(pd_base: u64, vaddr: u64) -> bool {
    if memory::mem8.is_null() {
        return false;
    }
    let pde_idx = ((vaddr >> 22) & 0x3FF) as usize;
    let pde_addr = pd_base + (pde_idx as u64 * 4);
    if pde_addr + 4 > GUEST_MEM_LIMIT {
        return false;
    }
    let pde = std::ptr::read_unaligned(
        memory::mem8.add(pde_addr as usize) as *const u32,
    );
    if pde & 1 == 0 {
        return false; // PDE not present
    }
    if pde & 0x80 != 0 {
        return true; // 4 MiB page — present by PDE alone
    }
    let pt_base = (pde & 0xFFFFF000) as u64;
    let pte_idx = ((vaddr >> 12) & 0x3FF) as usize;
    let pte_addr = pt_base + (pte_idx as u64 * 4);
    if pte_addr + 4 > GUEST_MEM_LIMIT {
        return false;
    }
    let pte = std::ptr::read_unaligned(
        memory::mem8.add(pte_addr as usize) as *const u32,
    );
    pte & 1 != 0 // PTE present
}

fn check_no_init_path(eip: u64) -> InvariantCheck {
    // Mask to 32-bit address space (high bits may be sign-extended).
    let eip32 = eip & 0xFFFFFFFF;
    let at_entry = KERNEL_ENTRY_POINTS.iter().any(|&ep| eip32 == ep);
    if at_entry {
        InvariantCheck {
            name: "no-init-path",
            passed: false,
            detail: format!(
                "EIP={:#x} is a known kernel entry point — machine is in state-construction phase",
                eip32,
            ),
        }
    } else {
        InvariantCheck {
            name: "no-init-path",
            passed: true,
            detail: format!("EIP={:#x} is not a known entry point", eip32),
        }
    }
}

fn check_guest_quiescent(in_hlt: bool, instruction_count: u64) -> InvariantCheck {
    if in_hlt {
        return InvariantCheck {
            name: "guest-quiescent",
            passed: true,
            detail: format!(
                "CPU in HLT (idle loop), {} instructions executed",
                instruction_count,
            ),
        };
    }
    if instruction_count >= MIN_INIT_INSNS {
        return InvariantCheck {
            name: "guest-quiescent",
            passed: true,
            detail: format!(
                "not in HLT but {} instructions executed (past init threshold)",
                instruction_count,
            ),
        };
    }
    InvariantCheck {
        name: "guest-quiescent",
        passed: false,
        detail: format!(
            "not in HLT and only {} instructions (< {} threshold)",
            instruction_count, MIN_INIT_INSNS,
        ),
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_class_names() {
        assert_eq!(CaptureClass::BootReady.name(), "boot-ready");
        assert_eq!(CaptureClass::ShellReady.name(), "shell-ready");
    }

    #[test]
    fn capture_class_activation_safe() {
        assert!(!CaptureClass::BootReady.activation_safe());
        assert!(CaptureClass::ShellReady.activation_safe());
    }

    #[test]
    fn capture_class_display() {
        assert_eq!(format!("{}", CaptureClass::BootReady), "boot-ready");
        assert_eq!(format!("{}", CaptureClass::ShellReady), "shell-ready");
    }

    #[test]
    fn gdt_valid_zero_size_fails() {
        let check = check_gdt_valid(0x500, 0, false);
        assert!(!check.passed);
        assert!(check.detail.contains("size is 0"));
    }

    #[test]
    fn gdt_valid_normal_passes() {
        let check = check_gdt_valid(0x500, 0x1F, false);
        assert!(check.passed);
    }

    #[test]
    fn gdt_valid_out_of_bounds_fails() {
        let check = check_gdt_valid(GUEST_MEM_LIMIT, 0x100, false);
        assert!(!check.passed);
        assert!(check.detail.contains("beyond"));
    }

    #[test]
    fn gdt_valid_virtual_address_with_paging() {
        // Kernel virtual address 0xFFC01000 — valid when paging enabled.
        let check = check_gdt_valid(0xFFC01000, 0xFF, true);
        assert!(check.passed);
        assert!(check.detail.contains("virtual"));
    }

    #[test]
    fn idt_real_mode_always_passes() {
        let check = check_idt_valid(0, 0, false, false);
        assert!(check.passed);
    }

    #[test]
    fn idt_protected_mode_zero_fails() {
        let check = check_idt_valid(0, 0, true, false);
        assert!(!check.passed);
    }

    #[test]
    fn idt_protected_mode_valid_passes() {
        let check = check_idt_valid(0xC00000, 0x7FF, true, false);
        assert!(check.passed);
    }

    #[test]
    fn idt_valid_virtual_address_with_paging() {
        let check = check_idt_valid(0xFFC00000, 0x7FF, true, true);
        assert!(check.passed);
        assert!(check.detail.contains("virtual"));
    }

    #[test]
    fn no_init_path_kernel_entry_fails() {
        let check = check_no_init_path(0x00100000);
        assert!(!check.passed);
        assert!(check.detail.contains("entry point"));
    }

    #[test]
    fn no_init_path_normal_eip_passes() {
        let check = check_no_init_path(0xC11008EC);
        assert!(check.passed);
    }

    #[test]
    fn no_init_path_sign_extended_entry() {
        // EIP=0xFFFFFFFF00100000 should still match 0x00100000
        let check = check_no_init_path(0xFFFFFFFF00100000);
        assert!(!check.passed);
    }

    #[test]
    fn guest_quiescent_hlt_passes() {
        let check = check_guest_quiescent(true, 0);
        assert!(check.passed);
    }

    #[test]
    fn guest_quiescent_high_insns_passes() {
        let check = check_guest_quiescent(false, 100_000_000);
        assert!(check.passed);
    }

    #[test]
    fn guest_quiescent_low_insns_no_hlt_fails() {
        let check = check_guest_quiescent(false, 100);
        assert!(!check.passed);
    }

    #[test]
    fn capture_report_summary_format() {
        let report = CaptureReport {
            capture_class: CaptureClass::ShellReady,
            activation_safe: true,
            invariants: vec![
                InvariantCheck { name: "test", passed: true, detail: "ok".into() },
            ],
            eip: 0xC1100000,
            esp: 0xC2560000,
            cr0: 0x80050033,
            cr3: 0x01D82000,
            gdtr_offset: 0xC01000,
            gdtr_size: 0xFF,
            idtr_offset: 0xC00000,
            idtr_size: 0x7FF,
            in_hlt: true,
            instruction_count: 600_000_000,
            paging_enabled: true,
            protected_mode: true,
        };
        let summary = report.summary();
        assert!(summary.contains("shell-ready"));
        assert!(summary.contains("activation_safe=true"));
        assert!(summary.contains("1/1"));
    }

    #[test]
    fn capture_report_counts() {
        let report = CaptureReport {
            capture_class: CaptureClass::BootReady,
            activation_safe: false,
            invariants: vec![
                InvariantCheck { name: "a", passed: true, detail: String::new() },
                InvariantCheck { name: "b", passed: false, detail: String::new() },
                InvariantCheck { name: "c", passed: true, detail: String::new() },
            ],
            eip: 0, esp: 0, cr0: 0, cr3: 0,
            gdtr_offset: 0, gdtr_size: 0,
            idtr_offset: 0, idtr_size: 0,
            in_hlt: false, instruction_count: 0,
            paging_enabled: false, protected_mode: false,
        };
        assert_eq!(report.passed_count(), 2);
        assert_eq!(report.failed_count(), 1);
    }

    #[test]
    fn capture_class_serde_roundtrip() {
        let json = serde_json::to_string(&CaptureClass::ShellReady).unwrap();
        assert_eq!(json, "\"shell-ready\"");
        let parsed: CaptureClass = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, CaptureClass::ShellReady);
    }
}
