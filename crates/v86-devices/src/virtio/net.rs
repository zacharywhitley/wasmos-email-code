//! Virtio network device (§5.1) — H0.2 Phase 3.
//!
//! Two queues:
//!   * Queue 0 (receiveq): host → guest (incoming frames)
//!   * Queue 1 (transmitq): guest → host (outgoing frames)
//!
//! ## Compared to NE2000
//!
//! NE2000 transfers frames byte-by-byte through port I/O:
//!   TX: N OUT instructions to upload N bytes + 1 command write
//!   RX: device copies N bytes into 16 KiB local ring + IRQ
//!
//! Virtio-net transfers entire frames via DMA descriptors:
//!   TX: driver writes 1 descriptor → device reads N bytes via DMA
//!   RX: driver pre-posts receive descriptors → device fills them
//!       via DMA → single IRQ for batch
//!
//! For a 1500-byte frame, NE2000 needs ~1500 port writes;
//! virtio-net needs 1 descriptor + 1 notification.

use std::collections::VecDeque;

use super::queue::Virtqueue;
use super::types::*;
use crate::packet_net::PacketNet;

const QUEUE_SIZE: u16 = 128;
const RECEIVEQ: usize = 0;
const TRANSMITQ: usize = 1;

/// Virtio net header prepended to every frame (§5.1.6).
/// 10 bytes without mergeable buffers, 12 with.
#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct VirtioNetHeader {
    pub flags: u8,
    pub gso_type: u8,
    pub hdr_len: u16,
    pub gso_size: u16,
    pub csum_start: u16,
    pub csum_offset: u16,
    pub num_buffers: u16,
}

pub const VIRTIO_NET_HDR_SIZE: usize = std::mem::size_of::<VirtioNetHeader>();

/// Feature bits for virtio-net (§5.1.3).
pub const VIRTIO_NET_F_MAC: u64 = 1 << 5;
pub const VIRTIO_NET_F_STATUS: u64 = 1 << 16;
pub const VIRTIO_NET_F_MRG_RXBUF: u64 = 1 << 15;

// ----------------------------------------------------------------
// VirtioNet
// ----------------------------------------------------------------

pub struct VirtioNet {
    pub config: VirtioDeviceConfig,
    pub queues: [Virtqueue; 2],
    /// MAC address (6 bytes).
    pub mac: [u8; 6],
    /// Incoming frames waiting to be delivered to the guest.
    rx_staging: VecDeque<Vec<u8>>,
    /// Callback for transmitted frames (after stripping virtio header).
    /// Legacy path — superseded by `packet_net` when set.
    tx_callback: Option<Box<dyn Fn(&[u8]) + Send>>,
    /// Abstract network backend (Phase N3). When set, TX/RX goes through
    /// this instead of tx_callback + external push_rx_frame.
    packet_net: Option<Box<dyn PacketNet>>,
    pub irq: u8,
    pub irq_pending: bool,
    /// Statistics.
    pub tx_packets: u64,
    pub tx_bytes: u64,
    pub rx_packets: u64,
    pub rx_bytes: u64,
}

impl VirtioNet {
    pub fn new(irq: u8, mac: [u8; 6]) -> Self {
        Self {
            config: VirtioDeviceConfig::new(
                VIRTIO_DEVICE_NET,
                2,
                VIRTIO_NET_F_MAC | VIRTIO_NET_F_STATUS,
            ),
            queues: [Virtqueue::new(QUEUE_SIZE), Virtqueue::new(QUEUE_SIZE)],
            mac,
            rx_staging: VecDeque::new(),
            tx_callback: None,
            packet_net: None,
            irq,
            irq_pending: false,
            tx_packets: 0,
            tx_bytes: 0,
            rx_packets: 0,
            rx_bytes: 0,
        }
    }

    pub fn set_tx_callback(&mut self, cb: impl Fn(&[u8]) + Send + 'static) {
        self.tx_callback = Some(Box::new(cb));
    }

    /// Set the abstract network backend. When set, TX goes through
    /// `packet_net.transmit()` and poll drains `packet_net.receive()`
    /// into the RX staging queue. Supersedes `tx_callback`.
    pub fn set_packet_net(&mut self, net: Box<dyn PacketNet>) {
        self.packet_net = Some(net);
    }

    /// Queue an incoming frame for delivery to the guest.
    /// The virtio net header is prepended automatically.
    pub fn push_rx_frame(&mut self, frame: &[u8]) {
        let mut buf = Vec::with_capacity(VIRTIO_NET_HDR_SIZE + frame.len());
        buf.extend_from_slice(&[0u8; VIRTIO_NET_HDR_SIZE]);
        buf.extend_from_slice(frame);
        self.rx_staging.push_back(buf);
    }

    /// Process both queues.
    ///
    /// # Safety
    ///
    /// `mem` must point to valid guest RAM.
    pub unsafe fn process_queues(&mut self, mem: *mut u8) {
        if !self.config.is_driver_ok() {
            return;
        }
        self.process_transmitq(mem);
        // Poll the packet_net backend for incoming frames.
        self.poll_packet_net();
        self.process_receiveq(mem);
    }

    /// Poll the PacketNet backend: run its poll() then drain all
    /// pending frames into rx_staging.
    fn poll_packet_net(&mut self) {
        let Some(mut net) = self.packet_net.take() else { return };
        net.poll();
        let mut buf = [0u8; 1514]; // ETH_FRAME_LEN
        while net.has_pending() {
            match net.receive(&mut buf) {
                Ok(n) if n > 0 => {
                    let mut frame = Vec::with_capacity(VIRTIO_NET_HDR_SIZE + n);
                    frame.extend_from_slice(&[0u8; VIRTIO_NET_HDR_SIZE]);
                    frame.extend_from_slice(&buf[..n]);
                    self.rx_staging.push_back(frame);
                }
                _ => break,
            }
        }
        self.packet_net = Some(net);
    }

    unsafe fn process_transmitq(&mut self, mem: *mut u8) {
        let q = &mut self.queues[TRANSMITQ];
        q.sync_from_guest(mem);

        while let Some(chain) = q.pop() {
            let mut frame_buf = Vec::new();
            for desc in &chain.descriptors {
                if !desc.is_write() && desc.len > 0 {
                    let slice = std::slice::from_raw_parts(
                        mem.add(desc.addr as usize),
                        desc.len as usize,
                    );
                    frame_buf.extend_from_slice(slice);
                }
            }
            // Strip the virtio net header and forward the raw frame
            if frame_buf.len() > VIRTIO_NET_HDR_SIZE {
                let raw_frame = &frame_buf[VIRTIO_NET_HDR_SIZE..];
                self.tx_packets += 1;
                self.tx_bytes += raw_frame.len() as u64;
                // Prefer packet_net over legacy tx_callback
                if let Some(net) = &mut self.packet_net {
                    let _ = net.transmit(raw_frame);
                } else if let Some(cb) = &self.tx_callback {
                    cb(raw_frame);
                }
            }
            q.push_used(chain.head, 0);
        }

        q.sync_to_guest(mem);
    }

    unsafe fn process_receiveq(&mut self, mem: *mut u8) {
        if self.rx_staging.is_empty() {
            return;
        }
        let q = &mut self.queues[RECEIVEQ];
        q.sync_from_guest(mem);

        while let Some(frame) = self.rx_staging.front() {
            let Some(chain) = q.pop() else { break };
            let mut remaining = frame.as_slice();
            let mut total_written = 0u32;

            for desc in &chain.descriptors {
                if desc.is_write() && desc.len > 0 && !remaining.is_empty() {
                    let dst = std::slice::from_raw_parts_mut(
                        mem.add(desc.addr as usize),
                        desc.len as usize,
                    );
                    let n = dst.len().min(remaining.len());
                    dst[..n].copy_from_slice(&remaining[..n]);
                    remaining = &remaining[n..];
                    total_written += n as u32;
                }
            }

            self.rx_packets += 1;
            self.rx_bytes += total_written as u64;
            q.push_used(chain.head, total_written);
            self.rx_staging.pop_front();
        }

        q.sync_to_guest(mem);
        if self.rx_packets > 0 || q.used.idx != q.last_avail_idx {
            self.irq_pending = true;
        }
    }

    /// Read common config register.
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
            // Device-specific config: MAC address (6 bytes at offset 0x100)
            (0x100, 1) => self.mac[0] as u32,
            (0x101, 1) => self.mac[1] as u32,
            (0x102, 1) => self.mac[2] as u32,
            (0x103, 1) => self.mac[3] as u32,
            (0x104, 1) => self.mac[4] as u32,
            (0x105, 1) => self.mac[5] as u32,
            // Status field (2 bytes at 0x106)
            (0x106, 2) => 1, // VIRTIO_NET_S_LINK_UP
            _ => 0,
        }
    }

    /// Write common config register.
    pub fn write_config(&mut self, offset: u16, width: u8, value: u32) {
        match (offset, width) {
            (0x04, 4) => self.config.device_feature_select = value,
            (0x08, 4) => {
                if self.config.driver_feature_select == 0 {
                    self.config.driver_features =
                        (self.config.driver_features & 0xFFFFFFFF_00000000) | value as u64;
                } else {
                    self.config.driver_features =
                        (self.config.driver_features & 0x00000000_FFFFFFFF) | ((value as u64) << 32);
                }
            }
            (0x0C, 4) => self.config.driver_feature_select = value,
            (0x10, 2) => self.config.queue_select = value as u16,
            (0x14, 1) => {
                if value == 0 {
                    self.config.reset();
                    self.queues[0].reset();
                    self.queues[1].reset();
                    self.rx_staging.clear();
                    self.tx_packets = 0;
                    self.tx_bytes = 0;
                    self.rx_packets = 0;
                    self.rx_bytes = 0;
                } else {
                    self.config.device_status = value as u8;
                }
            }
            (0x20, 4) => { let qi = self.config.queue_select as usize; if qi < 2 { self.queues[qi].desc_addr = (self.queues[qi].desc_addr & !0xFFFFFFFF) | value as u64; } }
            (0x24, 4) => { let qi = self.config.queue_select as usize; if qi < 2 { self.queues[qi].desc_addr = (self.queues[qi].desc_addr & 0xFFFFFFFF) | ((value as u64) << 32); } }
            (0x28, 4) => { let qi = self.config.queue_select as usize; if qi < 2 { self.queues[qi].avail_addr = (self.queues[qi].avail_addr & !0xFFFFFFFF) | value as u64; } }
            (0x2C, 4) => { let qi = self.config.queue_select as usize; if qi < 2 { self.queues[qi].avail_addr = (self.queues[qi].avail_addr & 0xFFFFFFFF) | ((value as u64) << 32); } }
            (0x30, 4) => { let qi = self.config.queue_select as usize; if qi < 2 { self.queues[qi].used_addr = (self.queues[qi].used_addr & !0xFFFFFFFF) | value as u64; } }
            (0x34, 4) => { let qi = self.config.queue_select as usize; if qi < 2 { self.queues[qi].used_addr = (self.queues[qi].used_addr & 0xFFFFFFFF) | ((value as u64) << 32); } }
            (0x38, 2) => { let qi = self.config.queue_select as usize; if qi < 2 { self.queues[qi].enabled = value != 0; } }
            _ => {}
        }
    }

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
// Serialization
// ----------------------------------------------------------------

pub const VIRTIO_NET_SERIALIZATION_VERSION: u32 = 1;

pub fn save_snapshot(
    net: &VirtioNet,
    writer: &mut dyn std::io::Write,
) -> std::io::Result<()> {
    writer.write_all(&VIRTIO_NET_SERIALIZATION_VERSION.to_le_bytes())?;
    writer.write_all(&[net.config.device_status])?;
    writer.write_all(&net.config.driver_features.to_le_bytes())?;
    writer.write_all(&net.mac)?;
    writer.write_all(&[net.irq])?;
    writer.write_all(&[net.irq_pending as u8])?;
    writer.write_all(&net.tx_packets.to_le_bytes())?;
    writer.write_all(&net.tx_bytes.to_le_bytes())?;
    writer.write_all(&net.rx_packets.to_le_bytes())?;
    writer.write_all(&net.rx_bytes.to_le_bytes())?;
    let rx_count = net.rx_staging.len() as u32;
    writer.write_all(&rx_count.to_le_bytes())?;
    for frame in &net.rx_staging {
        let flen = frame.len() as u32;
        writer.write_all(&flen.to_le_bytes())?;
        writer.write_all(frame)?;
    }
    Ok(())
}

pub fn load_snapshot(
    net: &mut VirtioNet,
    reader: &mut dyn std::io::Read,
) -> std::io::Result<()> {
    let mut buf4 = [0u8; 4];
    let mut buf8 = [0u8; 8];
    let mut buf1 = [0u8; 1];
    reader.read_exact(&mut buf4)?;
    let ver = u32::from_le_bytes(buf4);
    if ver != VIRTIO_NET_SERIALIZATION_VERSION {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("virtio-net version mismatch: expected {}, found {}", VIRTIO_NET_SERIALIZATION_VERSION, ver),
        ));
    }
    reader.read_exact(&mut buf1)?;
    net.config.device_status = buf1[0];
    reader.read_exact(&mut buf8)?;
    net.config.driver_features = u64::from_le_bytes(buf8);
    reader.read_exact(&mut net.mac)?;
    reader.read_exact(&mut buf1)?;
    net.irq = buf1[0];
    reader.read_exact(&mut buf1)?;
    net.irq_pending = buf1[0] != 0;
    reader.read_exact(&mut buf8)?;
    net.tx_packets = u64::from_le_bytes(buf8);
    reader.read_exact(&mut buf8)?;
    net.tx_bytes = u64::from_le_bytes(buf8);
    reader.read_exact(&mut buf8)?;
    net.rx_packets = u64::from_le_bytes(buf8);
    reader.read_exact(&mut buf8)?;
    net.rx_bytes = u64::from_le_bytes(buf8);
    reader.read_exact(&mut buf4)?;
    let rx_count = u32::from_le_bytes(buf4) as usize;
    net.rx_staging.clear();
    for _ in 0..rx_count {
        reader.read_exact(&mut buf4)?;
        let flen = u32::from_le_bytes(buf4) as usize;
        let mut frame = vec![0u8; flen];
        reader.read_exact(&mut frame)?;
        net.rx_staging.push_back(frame);
    }
    Ok(())
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

    #[test]
    fn new_net_device() {
        let n = VirtioNet::new(11, TEST_MAC);
        assert_eq!(n.config.device_type, VIRTIO_DEVICE_NET);
        assert_eq!(n.config.num_queues, 2);
        assert_eq!(n.mac, TEST_MAC);
        assert_eq!(n.irq, 11);
        assert!(n.config.device_features & VIRTIO_NET_F_MAC != 0);
    }

    #[test]
    fn push_rx_frame_prepends_header() {
        let mut n = VirtioNet::new(11, TEST_MAC);
        n.push_rx_frame(&[0xAA, 0xBB, 0xCC]);
        assert_eq!(n.rx_staging.len(), 1);
        let frame = &n.rx_staging[0];
        assert_eq!(frame.len(), VIRTIO_NET_HDR_SIZE + 3);
        assert_eq!(frame[VIRTIO_NET_HDR_SIZE..], [0xAA, 0xBB, 0xCC]);
    }

    #[test]
    fn mac_readable_in_config() {
        let n = VirtioNet::new(11, TEST_MAC);
        assert_eq!(n.read_config(0x100, 1), 0x52);
        assert_eq!(n.read_config(0x105, 1), 0x56);
    }

    #[test]
    fn link_status_is_up() {
        let n = VirtioNet::new(11, TEST_MAC);
        assert_eq!(n.read_config(0x106, 2), 1);
    }

    #[test]
    fn reset_clears_stats() {
        let mut n = VirtioNet::new(11, TEST_MAC);
        n.tx_packets = 42;
        n.rx_bytes = 1000;
        n.push_rx_frame(&[0xFF]);
        n.write_config(0x14, 1, 0);
        assert_eq!(n.tx_packets, 0);
        assert_eq!(n.rx_bytes, 0);
        assert!(n.rx_staging.is_empty());
    }

    #[test]
    fn snapshot_roundtrip() {
        let mut n = VirtioNet::new(11, TEST_MAC);
        n.config.device_status = VIRTIO_STATUS_DRIVER_OK;
        n.tx_packets = 10;
        n.rx_bytes = 5000;
        n.push_rx_frame(&[1, 2, 3]);
        n.push_rx_frame(&[4, 5]);

        let mut buf = Vec::new();
        save_snapshot(&n, &mut buf).unwrap();

        let mut restored = VirtioNet::new(0, [0; 6]);
        load_snapshot(&mut restored, &mut buf.as_slice()).unwrap();

        assert_eq!(restored.config.device_status, VIRTIO_STATUS_DRIVER_OK);
        assert_eq!(restored.mac, TEST_MAC);
        assert_eq!(restored.tx_packets, 10);
        assert_eq!(restored.rx_bytes, 5000);
        assert_eq!(restored.rx_staging.len(), 2);
    }

    #[test]
    fn virtio_net_header_size() {
        assert_eq!(VIRTIO_NET_HDR_SIZE, 12);
    }
}
