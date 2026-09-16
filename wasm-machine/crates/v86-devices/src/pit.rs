//! 8253 Programmable Interval Timer — minimum viable implementation.
//!
//! Counter 0 is the only counter that actually ticks (and raises IRQ0).
//! Counters 1 and 2 (refresh / PC speaker) are stubbed to return 0 so the
//! BIOS's speaker init doesn't blow up. Port 0x43 is the control word;
//! reads/writes to 0x40..0x42 read/write the respective counter.
//!
//! Upstream v86 models this in ~360 lines of JS (src/pit.js); this port
//! covers just the subset SeaBIOS exercises during POST.

use core::sync::atomic::{AtomicI32, Ordering};
use std::sync::Mutex;

use v86_core::cpu::{cpu as v86cpu, pic};

const OSCILLATOR_FREQ_HZ: f64 = 1_193_181.666;

#[derive(Copy, Clone, Default)]
struct Counter {
    reload: u16,
    /// 0 = LSB next, 1 = MSB next, used for 2-byte read/write sequences
    next_low: bool,
    /// Access mode: 1 = LSB only, 2 = MSB only, 3 = LSB then MSB
    read_mode: u8,
    /// Operating mode from the control word (0..5)
    mode: u8,
    /// Wall-clock microtick (ms) at which the counter was loaded
    start_time_ms: f64,
    /// Counter value at start_time_ms
    start_value: u16,
    enabled: bool,
    latch_state: u8, // 2 = latched, expecting LSB read; 1 = expecting MSB; 0 = not latched
    latch_value: u16,
}

#[derive(Default)]
struct Pit {
    counters: [Counter; 3],
    /// Set to true the first time main_loop drives the PIT; used to tell
    /// whether IRQ0 should actually fire (we don't want spurious IRQs while
    /// the CPU is still inside reset_cpu).
    armed: bool,
}

static PIT: Mutex<Pit> = Mutex::new(Pit {
    counters: [
        Counter {
            reload: 0,
            next_low: true,
            read_mode: 3,
            mode: 0,
            start_time_ms: 0.0,
            start_value: 0,
            enabled: false,
            latch_state: 0,
            latch_value: 0,
        },
        Counter {
            reload: 0,
            next_low: true,
            read_mode: 3,
            mode: 0,
            start_time_ms: 0.0,
            start_value: 0,
            enabled: false,
            latch_state: 0,
            latch_value: 0,
        },
        Counter {
            reload: 0,
            next_low: true,
            read_mode: 3,
            mode: 0,
            start_time_ms: 0.0,
            start_value: 0,
            enabled: false,
            latch_state: 0,
            latch_value: 0,
        },
    ],
    armed: false,
});

/// IRQ0 is deasserted lazily; track raised state so we only toggle when
/// it actually changes.
static IRQ0_RAISED: AtomicI32 = AtomicI32::new(0);

/// Observability: how many times has the PIT raised IRQ0?
pub static IRQ0_RAISE_COUNT: AtomicI32 = AtomicI32::new(0);
/// Observability: how many times has tick() been called, regardless of
/// whether it fired.
pub static TICK_CALL_COUNT: AtomicI32 = AtomicI32::new(0);
/// Last mode written for counter 0 via port 0x43. 0xFF if untouched.
pub static CTR0_MODE: AtomicI32 = AtomicI32::new(0xFF);
pub static CTR0_RELOAD: AtomicI32 = AtomicI32::new(-1);
pub static CTR0_LAST_START_VALUE: AtomicI32 = AtomicI32::new(-1);
pub static CTR0_LAST_NOW_MS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

unsafe fn fire_irq0() {
    // Edge-retrigger: clear the PIC's internal line state first, then
    // re-assert it, so set_irq's "new edge" check passes. Bypasses
    // upstream's device_raise_irq / device_lower_irq wrappers because
    // each of those calls handle_irqs internally, and that intermediate
    // handle_irqs can acknowledge a stale IRR between clear and set
    // and drop the interrupt entirely.
    pic::clear_irq(0);
    pic::set_irq(0);
    v86cpu::handle_irqs();
}

fn compute_value(c: &Counter, now_ms: f64) -> u16 {
    if !c.enabled {
        return 0;
    }
    let diff_ms = (now_ms - c.start_time_ms).max(0.0);
    let diff_ticks = (diff_ms * (OSCILLATOR_FREQ_HZ / 1000.0)) as i64;
    let reload = if c.reload == 0 { 0x10000 } else { c.reload as i64 };
    let raw = c.start_value as i64 - diff_ticks;
    // wrap into [0, reload)
    let wrapped = raw.rem_euclid(reload);
    wrapped as u16
}

fn did_rollover(c: &Counter, now_ms: f64) -> bool {
    if !c.enabled {
        return false;
    }
    let diff_ms = now_ms - c.start_time_ms;
    if diff_ms < 0.0 {
        return true;
    }
    let diff_ticks = (diff_ms * (OSCILLATOR_FREQ_HZ / 1000.0)) as i64;
    (c.start_value as i64) < diff_ticks
}

pub fn read_counter(index: usize, now_ms: f64) -> u8 {
    let mut pit = PIT.lock().unwrap();
    let c = &mut pit.counters[index];

    if c.latch_state != 0 {
        let out = if c.latch_state == 2 {
            c.latch_value & 0xFF
        } else {
            c.latch_value >> 8
        };
        c.latch_state -= 1;
        return out as u8;
    }

    let value = compute_value(c, now_ms);
    let want_low = c.next_low;
    if c.read_mode == 3 {
        c.next_low = !c.next_low;
    }
    if want_low {
        (value & 0xFF) as u8
    } else {
        (value >> 8) as u8
    }
}

pub fn write_counter(index: usize, value: u8, now_ms: f64) {
    let mut pit = PIT.lock().unwrap();

    let arm = {
        let c = &mut pit.counters[index];
        if c.next_low {
            c.reload = (c.reload & 0xFF00) | value as u16;
        } else {
            c.reload = (c.reload & 0x00FF) | ((value as u16) << 8);
        }

        let fully_loaded = c.read_mode != 3 || !c.next_low;
        if fully_loaded {
            if c.reload == 0 {
                c.reload = 0xFFFF;
            }
            c.start_value = c.reload;
            c.enabled = true;
            c.start_time_ms = now_ms;
            if index == 0 {
                CTR0_RELOAD.store(c.reload as i32, Ordering::Relaxed);
            }
        }

        if c.read_mode == 3 {
            c.next_low = !c.next_low;
        }

        fully_loaded
    };

    if arm {
        pit.armed = true;
    }
}

pub fn write_control(reg_byte: u8, now_ms: f64) {
    let counter_sel = (reg_byte >> 6) & 3;
    let read_mode = (reg_byte >> 4) & 3;
    let mut mode = (reg_byte >> 1) & 7;

    if counter_sel == 3 {
        // Read-back — not implemented
        return;
    }
    let index = counter_sel as usize;

    if read_mode == 0 {
        // Latch current counter value for the next read.
        let mut pit = PIT.lock().unwrap();
        let c = &mut pit.counters[index];
        let value = compute_value(c, now_ms);
        c.latch_state = 2;
        c.latch_value = if value > 0 { value - 1 } else { 0 };
        return;
    }

    if mode >= 6 {
        mode &= !4; // 6/7 alias to 2/3
    }

    let mut pit = PIT.lock().unwrap();
    let c = &mut pit.counters[index];
    c.read_mode = read_mode;
    c.mode = mode;
    c.next_low = read_mode != 2;

    if index == 0 {
        CTR0_MODE.store(mode as i32, Ordering::Relaxed);
    }

    if index == 0 {
        // Lower IRQ0 when the timer is reprogrammed
        drop(pit);
        if IRQ0_RAISED.swap(0, Ordering::Relaxed) != 0 {
            pic::clear_irq(0);
        }
    }
}

/// Called from run_hardware_timers. Walks counter 0 and raises IRQ0 if it
/// has rolled over since the last tick. Returns the number of milliseconds
/// until the next expected rollover (upper-bounded arbitrarily — we don't
/// actually schedule anything).
pub fn tick(now_ms: f64) -> f64 {
    TICK_CALL_COUNT.fetch_add(1, Ordering::Relaxed);
    CTR0_LAST_NOW_MS.store(now_ms as u64, Ordering::Relaxed);
    let mut pit = PIT.lock().unwrap();

    if !pit.armed {
        return 100.0;
    }

    CTR0_LAST_START_VALUE.store(pit.counters[0].start_value as i32, Ordering::Relaxed);

    let c0 = &mut pit.counters[0];
    if !c0.enabled {
        return 100.0;
    }

    if did_rollover(c0, now_ms) {
        // advance the counter's notion of "start"
        c0.start_value = compute_value(c0, now_ms);
        c0.start_time_ms = now_ms;
        let is_one_shot = c0.mode == 0;
        if is_one_shot {
            c0.enabled = false;
        }
        drop(pit);

        IRQ0_RAISE_COUNT.fetch_add(1, Ordering::Relaxed);
        IRQ0_RAISED.store(1, Ordering::Relaxed);
        unsafe { fire_irq0() };
        return 10.0;
    }

    let diff_ms = (now_ms - c0.start_time_ms).max(0.0);
    let diff_ticks = (diff_ms * (OSCILLATOR_FREQ_HZ / 1000.0)) as i64;
    let remaining = (c0.start_value as i64 - diff_ticks).max(1);
    remaining as f64 / (OSCILLATOR_FREQ_HZ / 1000.0)
}

/// Port 0x61: PC speaker + refresh toggle. Bit 4 is the refresh bit
/// (toggles at ~15 kHz), bit 5 is counter 2 out. Reading this is how
/// early BIOS code calibrates delays. We produce a monotonic toggle
/// driven by microtick so any tight loop that reads this port
/// makes progress.
pub fn read_port_61(now_ms: f64) -> u8 {
    // Toggle at 15 kHz → flip every ~66.67 µs
    let ticks_15khz = (now_ms * 15.0) as u64;
    let refresh = (ticks_15khz & 1) as u8;
    let pit = PIT.lock().unwrap();
    let c2 = &pit.counters[2];
    let c2_out = if did_rollover(c2, now_ms) { 1 } else { 0 };
    (refresh << 4) | (c2_out << 5)
}

/// Return the maximum start_time_ms across all enabled counters.
/// Used by clock::reset_from_pit to set the virtual clock past
/// the PIT's next firing point after snapshot restore.
pub fn max_start_time() -> f64 {
    let pit = PIT.lock().unwrap();
    pit.counters
        .iter()
        .filter(|c| c.enabled)
        .map(|c| c.start_time_ms)
        .fold(0.0f64, f64::max)
}

pub fn write_port_61(_value: u8) {
    // PC speaker on/off — nothing to do headlessly.
}

pub const PIT_SERIALIZATION_VERSION: u32 = 1;

/// Save PIT state.  Per counter: reload(2) + next_low(1) +
/// read_mode(1) + mode(1) + start_time_ms(8) + start_value(2) +
/// enabled(1) + latch_state(1) + latch_value(2) = 19 bytes.
/// Total: version(4) + armed(1) + 3×19 = 62 bytes.
pub fn save_snapshot(writer: &mut dyn std::io::Write) -> std::io::Result<()> {
    let pit = PIT.lock().unwrap();
    writer.write_all(&PIT_SERIALIZATION_VERSION.to_le_bytes())?;
    writer.write_all(&[pit.armed as u8])?;
    for c in &pit.counters {
        writer.write_all(&c.reload.to_le_bytes())?;
        writer.write_all(&[c.next_low as u8])?;
        writer.write_all(&[c.read_mode])?;
        writer.write_all(&[c.mode])?;
        writer.write_all(&c.start_time_ms.to_le_bytes())?;
        writer.write_all(&c.start_value.to_le_bytes())?;
        writer.write_all(&[c.enabled as u8])?;
        writer.write_all(&[c.latch_state])?;
        writer.write_all(&c.latch_value.to_le_bytes())?;
    }
    Ok(())
}

pub fn load_snapshot(reader: &mut dyn std::io::Read) -> std::io::Result<()> {
    let mut ver = [0u8; 4];
    reader.read_exact(&mut ver)?;
    let ver = u32::from_le_bytes(ver);
    if ver != PIT_SERIALIZATION_VERSION {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("PIT version mismatch: expected {}, found {}", PIT_SERIALIZATION_VERSION, ver),
        ));
    }
    let mut armed = [0u8; 1];
    reader.read_exact(&mut armed)?;
    let mut counters = [Counter::default(); 3];
    for c in &mut counters {
        let mut buf2 = [0u8; 2];
        let mut buf1 = [0u8; 1];
        let mut buf8 = [0u8; 8];
        reader.read_exact(&mut buf2)?;
        c.reload = u16::from_le_bytes(buf2);
        reader.read_exact(&mut buf1)?;
        c.next_low = buf1[0] != 0;
        reader.read_exact(&mut buf1)?;
        c.read_mode = buf1[0];
        reader.read_exact(&mut buf1)?;
        c.mode = buf1[0];
        reader.read_exact(&mut buf8)?;
        c.start_time_ms = f64::from_le_bytes(buf8);
        reader.read_exact(&mut buf2)?;
        c.start_value = u16::from_le_bytes(buf2);
        reader.read_exact(&mut buf1)?;
        c.enabled = buf1[0] != 0;
        reader.read_exact(&mut buf1)?;
        c.latch_state = buf1[0];
        reader.read_exact(&mut buf2)?;
        c.latch_value = u16::from_le_bytes(buf2);
    }
    let mut pit = PIT.lock().unwrap();
    pit.armed = armed[0] != 0;
    pit.counters = counters;
    Ok(())
}
