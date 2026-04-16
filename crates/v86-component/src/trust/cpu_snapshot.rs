//! CPU state serialization — Phase S1 of the disk snapshot
//! subsystem.
//!
//! Reads v86-core's global pointer state into a fixed-layout
//! binary blob and restores it.  The binary format is versioned
//! and little-endian throughout.
//!
//! ## Binary layout (version 1, 544 bytes)
//!
//! | Offset | Size | Field |
//! |--------|------|-------|
//! | 0      | 4    | serialization version (LE u32) |
//! | 4      | 32   | GPR: EAX..EDI (8 × LE i32) |
//! | 36     | 4    | EIP (LE i32) |
//! | 40     | 4    | previous_ip (LE i32) |
//! | 44     | 4    | EFLAGS (LE i32) |
//! | 48     | 4    | flags_changed (LE i32) |
//! | 52     | 4    | last_op1 (LE i32) |
//! | 56     | 4    | last_result (LE i32) |
//! | 60     | 4    | last_op_size (LE i32) |
//! | 64     | 1    | state_flags (u8 packed) |
//! | 65     | 12   | segment selectors (6 × LE u16) |
//! | 77     | 32   | segment offsets (8 × LE i32) |
//! | 109    | 32   | segment limits (8 × LE u32) |
//! | 141    | 8    | segment_is_null (8 × u8 bool) |
//! | 149    | 8    | segment_access_bytes (8 × u8) |
//! | 157    | 32   | CR0..CR7 (8 × LE i32) |
//! | 189    | 4    | IDTR size (LE i32) |
//! | 193    | 4    | IDTR offset (LE i32) |
//! | 197    | 4    | GDTR size (LE i32) |
//! | 201    | 4    | GDTR offset (LE i32) |
//! | 205    | 1    | CPL (u8) |
//! | 206    | 1    | in_hlt (u8 bool) |
//! | 207    | 1    | protected_mode (u8 bool) |
//! | 208    | 1    | is_32 (u8 bool) |
//! | 209    | 1    | stack_size_32 (u8 bool) |
//! | 210    | 4    | sysenter_cs (LE i32) |
//! | 214    | 4    | sysenter_esp (LE i32) |
//! | 218    | 4    | sysenter_eip (LE i32) |
//! | 222    | 4    | instruction_counter (LE u32) |
//! | 226    | 8    | current_tsc (LE u64) |
//! | 234    | 32   | dreg (8 × LE i32) |
//! | 266    | 1    | fpu_stack_empty (u8) |
//! | 267    | 1    | fpu_stack_ptr (u8) |
//! | 268    | 2    | fpu_control_word (LE u16) |
//! | 270    | 2    | fpu_status_word (LE u16) |
//! | 272    | 4    | fpu_opcode (LE i32) |
//! | 276    | 4    | fpu_ip (LE i32) |
//! | 280    | 4    | fpu_ip_selector (LE i32) |
//! | 284    | 4    | fpu_dp (LE i32) |
//! | 288    | 4    | fpu_dp_selector (LE i32) |
//! | 292    | 96   | FPU ST(0..7) (8 × 12 bytes: u64 mantissa + u16 sign_exp + 2 pad) |
//! | 388    | 4    | MXCSR (LE i32) |
//! | 392    | 128  | XMM0..7 (8 × 16 bytes as u8 arrays) |
//! | 520    | 1    | page_fault (u8 bool) |
//! | 521    | 1    | tss_size_32 (u8 bool) |
//! | 522    | 1    | apic_enabled (u8 bool) |
//! | 523    | 1    | acpi_enabled (u8 bool) |
//! | 524    | 4    | last_virt_eip (LE i32) |
//! | 528    | 4    | eip_phys (LE i32) |
//! | 532    | 4    | memory_size (LE u32) |
//! | 536    | 8    | reserved / padding |
//! | **544** | — | **total** |

use std::io::{Read, Write};

use v86_core::cpu::global_pointers;

use super::serializable::SnapshotSerializeError;

pub const CPU_SERIALIZATION_VERSION: u32 = 1;
pub const CPU_SNAPSHOT_SIZE: usize = 544;

/// Save the entire v86-core CPU state to `writer`.
///
/// # Safety
///
/// Must be called while the vCPU is quiesced — no concurrent
/// reads or writes to global_pointers.
pub unsafe fn save_cpu_state(
    writer: &mut dyn Write,
) -> Result<(), SnapshotSerializeError> {
    let mut buf = [0u8; CPU_SNAPSHOT_SIZE];
    let mut off = 0;

    // Version
    put_u32(&mut buf, &mut off, CPU_SERIALIZATION_VERSION);

    // GPR: 8 × i32
    for i in 0..8 {
        put_i32(&mut buf, &mut off, *global_pointers::reg32.add(i));
    }

    // EIP, previous_ip
    put_i32(&mut buf, &mut off, *global_pointers::instruction_pointer);
    put_i32(&mut buf, &mut off, *global_pointers::previous_ip);

    // EFLAGS + lazy flags
    put_i32(&mut buf, &mut off, *global_pointers::flags);
    put_i32(&mut buf, &mut off, *global_pointers::flags_changed);
    put_i32(&mut buf, &mut off, *global_pointers::last_op1);
    put_i32(&mut buf, &mut off, *global_pointers::last_result);
    put_i32(&mut buf, &mut off, *global_pointers::last_op_size);

    // state_flags (1 byte packed)
    buf[off] = *(global_pointers::state_flags as *const u8);
    off += 1;

    // Segment selectors: 6 × u16
    for i in 0..6 {
        put_u16(&mut buf, &mut off, *global_pointers::sreg.add(i));
    }

    // Segment offsets: 8 × i32
    for i in 0..8 {
        put_i32(
            &mut buf,
            &mut off,
            *global_pointers::segment_offsets.add(i),
        );
    }

    // Segment limits: 8 × u32
    for i in 0..8 {
        put_u32(
            &mut buf,
            &mut off,
            *global_pointers::segment_limits.add(i),
        );
    }

    // segment_is_null: 8 × u8 bool
    for i in 0..8 {
        buf[off] = *global_pointers::segment_is_null.add(i) as u8;
        off += 1;
    }

    // segment_access_bytes: 8 × u8
    for i in 0..8 {
        buf[off] = *global_pointers::segment_access_bytes.add(i);
        off += 1;
    }

    // CR0..CR7
    for i in 0..8 {
        put_i32(&mut buf, &mut off, *global_pointers::cr.add(i));
    }

    // IDTR, GDTR
    put_i32(&mut buf, &mut off, *global_pointers::idtr_size);
    put_i32(&mut buf, &mut off, *global_pointers::idtr_offset);
    put_i32(&mut buf, &mut off, *global_pointers::gdtr_size);
    put_i32(&mut buf, &mut off, *global_pointers::gdtr_offset);

    // CPL, in_hlt, mode flags
    buf[off] = *global_pointers::cpl;
    off += 1;
    buf[off] = *global_pointers::in_hlt as u8;
    off += 1;
    buf[off] = *global_pointers::protected_mode as u8;
    off += 1;
    buf[off] = *global_pointers::is_32 as u8;
    off += 1;
    buf[off] = *global_pointers::stack_size_32 as u8;
    off += 1;

    // SYSENTER MSRs
    put_i32(&mut buf, &mut off, *global_pointers::sysenter_cs);
    put_i32(&mut buf, &mut off, *global_pointers::sysenter_esp);
    put_i32(&mut buf, &mut off, *global_pointers::sysenter_eip);

    // Counters
    put_u32(&mut buf, &mut off, *global_pointers::instruction_counter);
    put_u64(&mut buf, &mut off, *global_pointers::current_tsc);

    // Debug registers: 8 × i32
    for i in 0..8 {
        put_i32(&mut buf, &mut off, *global_pointers::dreg.add(i));
    }

    // FPU scalar state
    buf[off] = *global_pointers::fpu_stack_empty;
    off += 1;
    buf[off] = *global_pointers::fpu_stack_ptr;
    off += 1;
    put_u16(&mut buf, &mut off, *global_pointers::fpu_control_word);
    put_u16(&mut buf, &mut off, *global_pointers::fpu_status_word);
    put_i32(&mut buf, &mut off, *global_pointers::fpu_opcode);
    put_i32(&mut buf, &mut off, *global_pointers::fpu_ip);
    put_i32(&mut buf, &mut off, *global_pointers::fpu_ip_selector);
    put_i32(&mut buf, &mut off, *global_pointers::fpu_dp);
    put_i32(&mut buf, &mut off, *global_pointers::fpu_dp_selector);

    // FPU ST(0..7): 8 × F80 (10 useful bytes + 2 pad = 12)
    for i in 0..8 {
        let f80 = &*global_pointers::fpu_st.add(i);
        put_u64(&mut buf, &mut off, f80.mantissa);
        put_u16(&mut buf, &mut off, f80.sign_exponent);
        put_u16(&mut buf, &mut off, 0); // pad to 12
    }

    // MXCSR
    put_i32(&mut buf, &mut off, *global_pointers::mxcsr);

    // XMM0..7: 8 × 16 bytes
    for i in 0..8 {
        let xmm = &*global_pointers::reg_xmm.add(i);
        buf[off..off + 16].copy_from_slice(&xmm.u8);
        off += 16;
    }

    // Misc booleans
    buf[off] = *global_pointers::page_fault as u8;
    off += 1;
    buf[off] = *global_pointers::tss_size_32 as u8;
    off += 1;
    buf[off] = *global_pointers::apic_enabled as u8;
    off += 1;
    buf[off] = *global_pointers::acpi_enabled as u8;
    off += 1;

    // last_virt_eip, eip_phys
    put_i32(&mut buf, &mut off, *global_pointers::last_virt_eip);
    put_i32(&mut buf, &mut off, *global_pointers::eip_phys);

    // memory_size
    put_u32(&mut buf, &mut off, *global_pointers::memory_size);

    // reserved padding
    off += 8;

    debug_assert_eq!(off, CPU_SNAPSHOT_SIZE);
    writer.write_all(&buf)?;
    Ok(())
}

/// Restore the entire v86-core CPU state from `reader`.
///
/// # Safety
///
/// Must be called while the vCPU is quiesced.
pub unsafe fn load_cpu_state(
    reader: &mut dyn Read,
) -> Result<(), SnapshotSerializeError> {
    let mut buf = [0u8; CPU_SNAPSHOT_SIZE];
    reader.read_exact(&mut buf)?;
    let mut off = 0;

    let version = get_u32(&buf, &mut off);
    if version != CPU_SERIALIZATION_VERSION {
        return Err(SnapshotSerializeError::VersionMismatch {
            expected: CPU_SERIALIZATION_VERSION,
            found: version,
        });
    }

    for i in 0..8 {
        *global_pointers::reg32.add(i) = get_i32(&buf, &mut off);
    }

    *global_pointers::instruction_pointer = get_i32(&buf, &mut off);
    *global_pointers::previous_ip = get_i32(&buf, &mut off);
    *global_pointers::flags = get_i32(&buf, &mut off);
    *global_pointers::flags_changed = get_i32(&buf, &mut off);
    *global_pointers::last_op1 = get_i32(&buf, &mut off);
    *global_pointers::last_result = get_i32(&buf, &mut off);
    *global_pointers::last_op_size = get_i32(&buf, &mut off);

    *(global_pointers::state_flags as *mut u8) = buf[off];
    off += 1;

    for i in 0..6 {
        *global_pointers::sreg.add(i) = get_u16(&buf, &mut off);
    }
    for i in 0..8 {
        *global_pointers::segment_offsets.add(i) = get_i32(&buf, &mut off);
    }
    for i in 0..8 {
        *global_pointers::segment_limits.add(i) = get_u32(&buf, &mut off);
    }
    for i in 0..8 {
        *global_pointers::segment_is_null.add(i) = buf[off] != 0;
        off += 1;
    }
    for i in 0..8 {
        *global_pointers::segment_access_bytes.add(i) = buf[off];
        off += 1;
    }

    for i in 0..8 {
        *global_pointers::cr.add(i) = get_i32(&buf, &mut off);
    }

    *global_pointers::idtr_size = get_i32(&buf, &mut off);
    *global_pointers::idtr_offset = get_i32(&buf, &mut off);
    *global_pointers::gdtr_size = get_i32(&buf, &mut off);
    *global_pointers::gdtr_offset = get_i32(&buf, &mut off);

    *global_pointers::cpl = buf[off];
    off += 1;
    *global_pointers::in_hlt = buf[off] != 0;
    off += 1;
    *global_pointers::protected_mode = buf[off] != 0;
    off += 1;
    *global_pointers::is_32 = buf[off] != 0;
    off += 1;
    *global_pointers::stack_size_32 = buf[off] != 0;
    off += 1;

    *global_pointers::sysenter_cs = get_i32(&buf, &mut off);
    *global_pointers::sysenter_esp = get_i32(&buf, &mut off);
    *global_pointers::sysenter_eip = get_i32(&buf, &mut off);
    *global_pointers::instruction_counter = get_u32(&buf, &mut off);
    *global_pointers::current_tsc = get_u64(&buf, &mut off);

    for i in 0..8 {
        *global_pointers::dreg.add(i) = get_i32(&buf, &mut off);
    }

    *global_pointers::fpu_stack_empty = buf[off];
    off += 1;
    *global_pointers::fpu_stack_ptr = buf[off];
    off += 1;
    *global_pointers::fpu_control_word = get_u16(&buf, &mut off);
    *global_pointers::fpu_status_word = get_u16(&buf, &mut off);
    *global_pointers::fpu_opcode = get_i32(&buf, &mut off);
    *global_pointers::fpu_ip = get_i32(&buf, &mut off);
    *global_pointers::fpu_ip_selector = get_i32(&buf, &mut off);
    *global_pointers::fpu_dp = get_i32(&buf, &mut off);
    *global_pointers::fpu_dp_selector = get_i32(&buf, &mut off);

    for i in 0..8 {
        let f80 = &mut *global_pointers::fpu_st.add(i);
        f80.mantissa = get_u64(&buf, &mut off);
        f80.sign_exponent = get_u16(&buf, &mut off);
        off += 2; // skip pad
    }

    *global_pointers::mxcsr = get_i32(&buf, &mut off);

    for i in 0..8 {
        let xmm = &mut *global_pointers::reg_xmm.add(i);
        xmm.u8.copy_from_slice(&buf[off..off + 16]);
        off += 16;
    }

    *global_pointers::page_fault = buf[off] != 0;
    off += 1;
    *global_pointers::tss_size_32 = buf[off] != 0;
    off += 1;
    *global_pointers::apic_enabled = buf[off] != 0;
    off += 1;
    *global_pointers::acpi_enabled = buf[off] != 0;
    off += 1;

    *global_pointers::last_virt_eip = get_i32(&buf, &mut off);
    *global_pointers::eip_phys = get_i32(&buf, &mut off);
    *global_pointers::memory_size = get_u32(&buf, &mut off);

    off += 8; // reserved
    debug_assert_eq!(off, CPU_SNAPSHOT_SIZE);
    Ok(())
}

// ---- little-endian helpers ----

fn put_u32(buf: &mut [u8], off: &mut usize, v: u32) {
    buf[*off..*off + 4].copy_from_slice(&v.to_le_bytes());
    *off += 4;
}
fn put_i32(buf: &mut [u8], off: &mut usize, v: i32) {
    buf[*off..*off + 4].copy_from_slice(&v.to_le_bytes());
    *off += 4;
}
fn put_u16(buf: &mut [u8], off: &mut usize, v: u16) {
    buf[*off..*off + 2].copy_from_slice(&v.to_le_bytes());
    *off += 2;
}
fn put_u64(buf: &mut [u8], off: &mut usize, v: u64) {
    buf[*off..*off + 8].copy_from_slice(&v.to_le_bytes());
    *off += 8;
}

fn get_u32(buf: &[u8], off: &mut usize) -> u32 {
    let v = u32::from_le_bytes(buf[*off..*off + 4].try_into().unwrap());
    *off += 4;
    v
}
fn get_i32(buf: &[u8], off: &mut usize) -> i32 {
    let v = i32::from_le_bytes(buf[*off..*off + 4].try_into().unwrap());
    *off += 4;
    v
}
fn get_u16(buf: &[u8], off: &mut usize) -> u16 {
    let v = u16::from_le_bytes(buf[*off..*off + 2].try_into().unwrap());
    *off += 2;
    v
}
fn get_u64(buf: &[u8], off: &mut usize) -> u64 {
    let v = u64::from_le_bytes(buf[*off..*off + 8].try_into().unwrap());
    *off += 8;
    v
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_snapshot_size_is_correct() {
        assert_eq!(CPU_SNAPSHOT_SIZE, 544);
    }

    #[test]
    fn le_helpers_roundtrip() {
        let mut buf = [0u8; 20];
        let mut off = 0;
        put_u32(&mut buf, &mut off, 0xDEADBEEF);
        put_i32(&mut buf, &mut off, -42);
        put_u16(&mut buf, &mut off, 0xCAFE);
        put_u64(&mut buf, &mut off, 0x1234567890ABCDEF);
        assert_eq!(off, 18);

        let mut off = 0;
        assert_eq!(get_u32(&buf, &mut off), 0xDEADBEEF);
        assert_eq!(get_i32(&buf, &mut off), -42);
        assert_eq!(get_u16(&buf, &mut off), 0xCAFE);
        assert_eq!(get_u64(&buf, &mut off), 0x1234567890ABCDEF);
    }
}
