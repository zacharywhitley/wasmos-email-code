//! Virtio console device (§5.3) — H0.2 Phase 2.
//!
//! Two queues:
//!   * Queue 0 (receiveq): host → guest (input bytes)
//!   * Queue 1 (transmitq): guest → host (output bytes)
//!
//! The guest driver writes output bytes as descriptor chains on
//! the transmitq.  The device reads them and forwards to a
//! callback.  For input, the host pushes bytes into a staging
//! buffer; on the next tick, the device fills receiveq
//! descriptors and raises an IRQ.
//!
//! ## Compared to UART
//!
//! UART transfers one byte per IN/OUT instruction.  Virtio-console
//! transfers an entire buffer per descriptor — a 4 KiB write is
//! one descriptor instead of 4096 OUT instructions.

use std::collections::VecDeque;

use super::queue::Virtqueue;
use super::types::*;

const QUEUE_SIZE: u16 = 64;
const RECEIVEQ: usize = 0;
const TRANSMITQ: usize = 1;

// ----------------------------------------------------------------
// VirtioConsole
// ----------------------------------------------------------------

pub struct VirtioConsole {
    pub config: VirtioDeviceConfig,
    pub queues: [Virtqueue; 2],
    rx_staging: VecDeque<u8>,
    tx_callback: Option<Box<dyn Fn(&[u8]) + Send>>,
    pub irq: u8,
    pub irq_pending: bool,
}

impl VirtioConsole {
    pub fn new(irq: u8) -> Self {
        Self {
            config: VirtioDeviceConfig::new(
                VIRTIO_DEVICE_CONSOLE,
                2,
                0,
            ),
            queues: [Virtqueue::new(QUEUE_SIZE), Virtqueue::new(QUEUE_SIZE)],
            rx_staging: VecDeque::new(),
            tx_callback: None,
            irq,
            irq_pending: false,
        }
    }

    pub fn set_tx_callback(&mut self, cb: impl Fn(&[u8]) + Send + 'static) {
        self.tx_callback = Some(Box::new(cb));
    }

    /// Push bytes from the host into the receive staging buffer.
    /// They'll be delivered to the guest on the next `process_queues`.
    pub fn push_rx(&mut self, data: &[u8]) {
        self.rx_staging.extend(data);
    }

    /// Process both queues.  Called once per main_loop tick.
    ///
    /// # Safety
    ///
    /// `mem` must point to valid guest RAM.
    pub unsafe fn process_queues(&mut self, mem: *mut u8) {
        if !self.config.is_driver_ok() {
            return;
        }
        self.process_transmitq(mem);
        self.process_receiveq(mem);
    }

    /// Drain the transmitq: read guest output from descriptor
    /// chains and forward to the TX callback.
    unsafe fn process_transmitq(&mut self, mem: *mut u8) {
        let q = &mut self.queues[TRANSMITQ];
        q.sync_from_guest(mem);

        while let Some(chain) = q.pop() {
            let mut buf = Vec::new();
            for desc in &chain.descriptors {
                if !desc.is_write() && desc.len > 0 {
                    let slice = std::slice::from_raw_parts(
                        mem.add(desc.addr as usize),
                        desc.len as usize,
                    );
                    buf.extend_from_slice(slice);
                }
            }
            if let Some(cb) = &self.tx_callback {
                cb(&buf);
            }
            q.push_used(chain.head, 0);
        }

        q.sync_to_guest(mem);
        if q.used.idx != q.last_avail_idx || !self.rx_staging.is_empty() {
            self.irq_pending = true;
        }
    }

    /// Fill receiveq descriptors with staged input bytes.
    unsafe fn process_receiveq(&mut self, mem: *mut u8) {
        if self.rx_staging.is_empty() {
            return;
        }
        let q = &mut self.queues[RECEIVEQ];
        q.sync_from_guest(mem);

        while !self.rx_staging.is_empty() {
            let Some(chain) = q.pop() else { break };
            let mut total_written = 0u32;
            for desc in &chain.descriptors {
                if desc.is_write() && desc.len > 0 {
                    let dst = std::slice::from_raw_parts_mut(
                        mem.add(desc.addr as usize),
                        desc.len as usize,
                    );
                    let n = dst.len().min(self.rx_staging.len());
                    for byte in dst[..n].iter_mut() {
                        *byte = self.rx_staging.pop_front().unwrap();
                    }
                    total_written += n as u32;
                    if self.rx_staging.is_empty() {
                        break;
                    }
                }
            }
            q.push_used(chain.head, total_written);
        }

        q.sync_to_guest(mem);
        self.irq_pending = true;
    }

    /// Read a common config register (PCI MMIO or PIO offset).
    pub fn read_config(&self, offset: u16, width: u8) -> u32 {
        match (offset, width) {
            (0x00, 4) => {
                if self.config.device_feature_select == 0 {
                    self.config.device_features as u32
                } else {
                    (self.config.device_features >> 32) as u32
                }
            }
            (0x08, 4) => {
                if self.config.driver_feature_select == 0 {
                    self.config.driver_features as u32
                } else {
                    (self.config.driver_features >> 32) as u32
                }
            }
            (0x10, 2) => self.config.queue_select as u32,
            (0x12, 2) => {
                let qi = self.config.queue_select as usize;
                if qi < 2 { self.queues[qi].size as u32 } else { 0 }
            }
            (0x14, 1) => self.config.device_status as u32,
            (0x15, 1) => self.config.config_generation as u32,
            _ => 0,
        }
    }

    /// Write a common config register.
    pub fn write_config(&mut self, offset: u16, width: u8, value: u32) {
        match (offset, width) {
            (0x04, 4) => self.config.device_feature_select = value,
            (0x08, 4) => {
                if self.config.driver_feature_select == 0 {
                    self.config.driver_features =
                        (self.config.driver_features & 0xFFFFFFFF_00000000)
                            | value as u64;
                } else {
                    self.config.driver_features =
                        (self.config.driver_features & 0x00000000_FFFFFFFF)
                            | ((value as u64) << 32);
                }
            }
            (0x0C, 4) => self.config.driver_feature_select = value,
            (0x10, 2) => self.config.queue_select = value as u16,
            (0x12, 2) => {
                let qi = self.config.queue_select as usize;
                if qi < 2 {
                    // Queue size is read-only in virtio 1.x
                }
            }
            (0x14, 1) => {
                let new_status = value as u8;
                if new_status == 0 {
                    self.config.reset();
                    self.queues[0].reset();
                    self.queues[1].reset();
                    self.rx_staging.clear();
                } else {
                    self.config.device_status = new_status;
                }
            }
            // Queue descriptor table address (low 32 bits)
            (0x20, 4) => {
                let qi = self.config.queue_select as usize;
                if qi < 2 {
                    self.queues[qi].desc_addr =
                        (self.queues[qi].desc_addr & 0xFFFFFFFF_00000000)
                            | value as u64;
                }
            }
            // Queue descriptor table address (high 32 bits)
            (0x24, 4) => {
                let qi = self.config.queue_select as usize;
                if qi < 2 {
                    self.queues[qi].desc_addr =
                        (self.queues[qi].desc_addr & 0x00000000_FFFFFFFF)
                            | ((value as u64) << 32);
                }
            }
            // Queue available ring address
            (0x28, 4) => {
                let qi = self.config.queue_select as usize;
                if qi < 2 {
                    self.queues[qi].avail_addr =
                        (self.queues[qi].avail_addr & 0xFFFFFFFF_00000000)
                            | value as u64;
                }
            }
            (0x2C, 4) => {
                let qi = self.config.queue_select as usize;
                if qi < 2 {
                    self.queues[qi].avail_addr =
                        (self.queues[qi].avail_addr & 0x00000000_FFFFFFFF)
                            | ((value as u64) << 32);
                }
            }
            // Queue used ring address
            (0x30, 4) => {
                let qi = self.config.queue_select as usize;
                if qi < 2 {
                    self.queues[qi].used_addr =
                        (self.queues[qi].used_addr & 0xFFFFFFFF_00000000)
                            | value as u64;
                }
            }
            (0x34, 4) => {
                let qi = self.config.queue_select as usize;
                if qi < 2 {
                    self.queues[qi].used_addr =
                        (self.queues[qi].used_addr & 0x00000000_FFFFFFFF)
                            | ((value as u64) << 32);
                }
            }
            // Queue enable
            (0x38, 2) => {
                let qi = self.config.queue_select as usize;
                if qi < 2 {
                    self.queues[qi].enabled = value != 0;
                }
            }
            // Queue notify (kick)
            (0x3A, 2) => {
                // Notification — process_queues will handle it
            }
            _ => {}
        }
    }

    /// ISR status read (clears pending).
    pub fn read_isr(&mut self) -> u8 {
        if self.irq_pending {
            self.irq_pending = false;
            1
        } else {
            0
        }
    }
}

// ----------------------------------------------------------------
// Serialization version for snapshots
// ----------------------------------------------------------------

pub const VIRTIO_CONSOLE_SERIALIZATION_VERSION: u32 = 1;

pub fn save_snapshot(
    console: &VirtioConsole,
    writer: &mut dyn std::io::Write,
) -> std::io::Result<()> {
    writer.write_all(&VIRTIO_CONSOLE_SERIALIZATION_VERSION.to_le_bytes())?;
    writer.write_all(&[console.config.device_status])?;
    writer.write_all(&console.config.driver_features.to_le_bytes())?;
    writer.write_all(&[console.irq])?;
    writer.write_all(&[console.irq_pending as u8])?;
    let rx_len = console.rx_staging.len() as u32;
    writer.write_all(&rx_len.to_le_bytes())?;
    let (a, b) = console.rx_staging.as_slices();
    writer.write_all(a)?;
    writer.write_all(b)?;
    Ok(())
}

pub fn load_snapshot(
    console: &mut VirtioConsole,
    reader: &mut dyn std::io::Read,
) -> std::io::Result<()> {
    let mut buf4 = [0u8; 4];
    let mut buf8 = [0u8; 8];
    let mut buf1 = [0u8; 1];
    reader.read_exact(&mut buf4)?;
    let ver = u32::from_le_bytes(buf4);
    if ver != VIRTIO_CONSOLE_SERIALIZATION_VERSION {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("virtio-console version mismatch: expected {}, found {}", VIRTIO_CONSOLE_SERIALIZATION_VERSION, ver),
        ));
    }
    reader.read_exact(&mut buf1)?;
    console.config.device_status = buf1[0];
    reader.read_exact(&mut buf8)?;
    console.config.driver_features = u64::from_le_bytes(buf8);
    reader.read_exact(&mut buf1)?;
    console.irq = buf1[0];
    reader.read_exact(&mut buf1)?;
    console.irq_pending = buf1[0] != 0;
    reader.read_exact(&mut buf4)?;
    let rx_len = u32::from_le_bytes(buf4) as usize;
    let mut rx_data = vec![0u8; rx_len];
    reader.read_exact(&mut rx_data)?;
    console.rx_staging.clear();
    console.rx_staging.extend(rx_data.iter());
    Ok(())
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_console_has_two_queues() {
        let c = VirtioConsole::new(10);
        assert_eq!(c.config.device_type, VIRTIO_DEVICE_CONSOLE);
        assert_eq!(c.config.num_queues, 2);
        assert_eq!(c.queues.len(), 2);
        assert_eq!(c.irq, 10);
    }

    #[test]
    fn push_rx_stages_bytes() {
        let mut c = VirtioConsole::new(10);
        c.push_rx(b"hello");
        assert_eq!(c.rx_staging.len(), 5);
        c.push_rx(b" world");
        assert_eq!(c.rx_staging.len(), 11);
    }

    #[test]
    fn config_read_write_status() {
        let mut c = VirtioConsole::new(10);
        assert_eq!(c.read_config(0x14, 1), 0);
        c.write_config(0x14, 1, VIRTIO_STATUS_ACKNOWLEDGE as u32);
        assert_eq!(
            c.read_config(0x14, 1),
            VIRTIO_STATUS_ACKNOWLEDGE as u32,
        );
    }

    #[test]
    fn config_reset_clears_state() {
        let mut c = VirtioConsole::new(10);
        c.write_config(0x14, 1, VIRTIO_STATUS_DRIVER_OK as u32);
        c.push_rx(b"data");
        c.write_config(0x14, 1, 0); // write 0 = reset
        assert_eq!(c.config.device_status, 0);
        assert!(c.rx_staging.is_empty());
    }

    #[test]
    fn read_isr_clears_pending() {
        let mut c = VirtioConsole::new(10);
        c.irq_pending = true;
        assert_eq!(c.read_isr(), 1);
        assert!(!c.irq_pending);
        assert_eq!(c.read_isr(), 0);
    }

    #[test]
    fn queue_select_and_size() {
        let c = VirtioConsole::new(10);
        // Default queue select = 0, size should be QUEUE_SIZE
        assert_eq!(c.read_config(0x12, 2), QUEUE_SIZE as u32);
    }

    #[test]
    fn snapshot_roundtrip() {
        let mut c = VirtioConsole::new(10);
        c.config.device_status = VIRTIO_STATUS_DRIVER_OK;
        c.config.driver_features = 0x12345678;
        c.irq_pending = true;
        c.push_rx(b"test data");

        let mut buf = Vec::new();
        save_snapshot(&c, &mut buf).unwrap();

        let mut restored = VirtioConsole::new(0);
        load_snapshot(&mut restored, &mut buf.as_slice()).unwrap();

        assert_eq!(restored.config.device_status, VIRTIO_STATUS_DRIVER_OK);
        assert_eq!(restored.config.driver_features, 0x12345678);
        assert_eq!(restored.irq, 10);
        assert!(restored.irq_pending);
        assert_eq!(restored.rx_staging.len(), 9);
    }
}
