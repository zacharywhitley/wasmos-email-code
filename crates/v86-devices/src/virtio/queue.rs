//! Virtqueue — split ring buffer implementation (§2.7).
//!
//! A [`Virtqueue`] manages the descriptor table, available ring,
//! and used ring for one direction of a virtio device.  The guest
//! driver populates descriptors and advances the available ring;
//! the device processes them and advances the used ring.
//!
//! ## Memory model
//!
//! In a real virtio device, the descriptor table and rings live in
//! guest physical memory.  Since v86's guest memory is a flat
//! `*mut u8` array accessible from Rust, we could read/write
//! descriptors directly.  However, for testability and to decouple
//! the virtqueue logic from v86-core's memory globals, this
//! implementation keeps its own copies of the rings and provides
//! explicit `sync_from_guest` / `sync_to_guest` methods.
//!
//! Concrete devices call:
//! 1. `sync_from_guest()` — pull avail ring updates from guest RAM
//! 2. `pop()` — get next available descriptor chain
//! 3. process the buffers
//! 4. `push_used(id, len)` — mark chain as consumed
//! 5. `sync_to_guest()` — push used ring updates to guest RAM

use super::types::*;

// ----------------------------------------------------------------
// Virtqueue
// ----------------------------------------------------------------

/// One virtqueue (descriptor table + available ring + used ring).
pub struct Virtqueue {
    /// Queue size (number of descriptors).  Must be power of 2.
    pub size: u16,
    /// Descriptor table.
    pub desc: Vec<VirtqDesc>,
    /// Available ring (populated by guest driver).
    pub avail: VirtqAvail,
    /// Used ring (populated by device).
    pub used: VirtqUsed,
    /// Last available index the device has seen.  Compared
    /// against `avail.idx` to detect new descriptors.
    pub last_avail_idx: u16,
    /// Guest physical address of the descriptor table (set by
    /// driver during queue setup).
    pub desc_addr: u64,
    /// Guest physical address of the available ring.
    pub avail_addr: u64,
    /// Guest physical address of the used ring.
    pub used_addr: u64,
    /// Whether this queue is enabled by the driver.
    pub enabled: bool,
    /// Whether the device should suppress notifications (avail
    /// ring flags bit 0).
    pub suppress_notifications: bool,
}

/// A popped descriptor chain ready for processing.
#[derive(Debug)]
pub struct DescriptorChain {
    /// Index of the head descriptor in the descriptor table.
    pub head: u16,
    /// The descriptors in the chain (in order).
    pub descriptors: Vec<VirtqDesc>,
}

impl DescriptorChain {
    /// Total readable bytes (device-readable, !WRITE).
    pub fn readable_bytes(&self) -> u64 {
        self.descriptors
            .iter()
            .filter(|d| !d.is_write())
            .map(|d| d.len as u64)
            .sum()
    }

    /// Total writable bytes (device-writable, WRITE).
    pub fn writable_bytes(&self) -> u64 {
        self.descriptors
            .iter()
            .filter(|d| d.is_write())
            .map(|d| d.len as u64)
            .sum()
    }
}

impl Virtqueue {
    pub fn new(size: u16) -> Self {
        assert!(size > 0 && size.is_power_of_two());
        Self {
            size,
            desc: vec![VirtqDesc::default(); size as usize],
            avail: VirtqAvail::new(size),
            used: VirtqUsed::new(size),
            last_avail_idx: 0,
            desc_addr: 0,
            avail_addr: 0,
            used_addr: 0,
            enabled: false,
            suppress_notifications: false,
        }
    }

    /// Number of descriptor chains available for processing.
    pub fn num_available(&self) -> u16 {
        self.avail.idx.wrapping_sub(self.last_avail_idx)
    }

    /// Whether there are any available descriptor chains.
    pub fn has_available(&self) -> bool {
        self.avail.idx != self.last_avail_idx
    }

    /// Pop the next available descriptor chain.  Returns `None`
    /// if the queue is empty.
    pub fn pop(&mut self) -> Option<DescriptorChain> {
        if !self.has_available() {
            return None;
        }

        let ring_idx = (self.last_avail_idx % self.size) as usize;
        let head = self.avail.ring[ring_idx];
        self.last_avail_idx = self.last_avail_idx.wrapping_add(1);

        let mut chain = Vec::new();
        let mut idx = head;
        let mut seen = 0u16;

        loop {
            if idx >= self.size {
                break;
            }
            let desc = self.desc[idx as usize];
            chain.push(desc);
            seen += 1;
            if seen > self.size {
                break;
            }
            if !desc.has_next() {
                break;
            }
            idx = desc.next;
        }

        Some(DescriptorChain {
            head,
            descriptors: chain,
        })
    }

    /// Mark a descriptor chain as used (consumed by the device).
    pub fn push_used(&mut self, head: u16, bytes_written: u32) {
        let ring_idx = (self.used.idx % self.size) as usize;
        self.used.ring[ring_idx] = VirtqUsedElem {
            id: head as u32,
            len: bytes_written,
        };
        self.used.idx = self.used.idx.wrapping_add(1);
    }

    /// Reset the queue to its initial state.
    pub fn reset(&mut self) {
        for d in &mut self.desc {
            *d = VirtqDesc::default();
        }
        self.avail = VirtqAvail::new(self.size);
        self.used = VirtqUsed::new(self.size);
        self.last_avail_idx = 0;
        self.desc_addr = 0;
        self.avail_addr = 0;
        self.used_addr = 0;
        self.enabled = false;
        self.suppress_notifications = false;
    }

    /// Sync the descriptor table and available ring from guest
    /// memory.  Called before processing to pick up new entries.
    ///
    /// # Safety
    ///
    /// `mem` must be a valid pointer to guest RAM of sufficient
    /// size, and the queue addresses must be within bounds.
    pub unsafe fn sync_from_guest(&mut self, mem: *const u8) {
        if !self.enabled || self.desc_addr == 0 {
            return;
        }
        // Read descriptor table
        let desc_bytes = std::slice::from_raw_parts(
            mem.add(self.desc_addr as usize),
            self.size as usize * 16,
        );
        for (i, chunk) in desc_bytes.chunks_exact(16).enumerate() {
            self.desc[i] = VirtqDesc {
                addr: u64::from_le_bytes(chunk[0..8].try_into().unwrap()),
                len: u32::from_le_bytes(chunk[8..12].try_into().unwrap()),
                flags: u16::from_le_bytes(chunk[12..14].try_into().unwrap()),
                next: u16::from_le_bytes(chunk[14..16].try_into().unwrap()),
            };
        }
        // Read available ring: flags(2) + idx(2) + ring(2*size)
        let avail_base = mem.add(self.avail_addr as usize);
        self.avail.flags =
            u16::from_le_bytes([*avail_base, *avail_base.add(1)]);
        self.avail.idx =
            u16::from_le_bytes([*avail_base.add(2), *avail_base.add(3)]);
        for i in 0..self.size as usize {
            let off = 4 + i * 2;
            self.avail.ring[i] = u16::from_le_bytes([
                *avail_base.add(off),
                *avail_base.add(off + 1),
            ]);
        }
        self.suppress_notifications = self.avail.flags & 1 != 0;
    }

    /// Sync the used ring back to guest memory.  Called after
    /// processing to notify the driver of consumed entries.
    ///
    /// # Safety
    ///
    /// Same requirements as `sync_from_guest`.
    pub unsafe fn sync_to_guest(&self, mem: *mut u8) {
        if !self.enabled || self.used_addr == 0 {
            return;
        }
        let used_base = mem.add(self.used_addr as usize);
        used_base.copy_from(
            &self.used.flags.to_le_bytes()[0],
            2,
        );
        used_base
            .add(2)
            .copy_from(&self.used.idx.to_le_bytes()[0], 2);
        for i in 0..self.size as usize {
            let off = 4 + i * 8;
            let elem = &self.used.ring[i];
            used_base
                .add(off)
                .copy_from(&elem.id.to_le_bytes()[0], 4);
            used_base
                .add(off + 4)
                .copy_from(&elem.len.to_le_bytes()[0], 4);
        }
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_queue_is_empty() {
        let q = Virtqueue::new(16);
        assert_eq!(q.size, 16);
        assert!(!q.has_available());
        assert_eq!(q.num_available(), 0);
    }

    #[test]
    fn pop_returns_none_when_empty() {
        let mut q = Virtqueue::new(16);
        assert!(q.pop().is_none());
    }

    #[test]
    fn single_descriptor_chain() {
        let mut q = Virtqueue::new(16);
        // Simulate guest writing a single-descriptor chain
        q.desc[0] = VirtqDesc {
            addr: 0x1000,
            len: 512,
            flags: 0,
            next: 0,
        };
        q.avail.ring[0] = 0;
        q.avail.idx = 1;

        assert!(q.has_available());
        assert_eq!(q.num_available(), 1);

        let chain = q.pop().unwrap();
        assert_eq!(chain.head, 0);
        assert_eq!(chain.descriptors.len(), 1);
        assert_eq!(chain.descriptors[0].addr, 0x1000);
        assert_eq!(chain.descriptors[0].len, 512);
        assert_eq!(chain.readable_bytes(), 512);
        assert_eq!(chain.writable_bytes(), 0);

        assert!(!q.has_available());
    }

    #[test]
    fn chained_descriptors() {
        let mut q = Virtqueue::new(16);
        q.desc[0] = VirtqDesc {
            addr: 0x1000,
            len: 256,
            flags: VIRTQ_DESC_F_NEXT,
            next: 1,
        };
        q.desc[1] = VirtqDesc {
            addr: 0x2000,
            len: 1024,
            flags: VIRTQ_DESC_F_WRITE,
            next: 0,
        };
        q.avail.ring[0] = 0;
        q.avail.idx = 1;

        let chain = q.pop().unwrap();
        assert_eq!(chain.descriptors.len(), 2);
        assert_eq!(chain.readable_bytes(), 256);
        assert_eq!(chain.writable_bytes(), 1024);
    }

    #[test]
    fn push_used_advances_index() {
        let mut q = Virtqueue::new(16);
        q.push_used(0, 256);
        assert_eq!(q.used.idx, 1);
        assert_eq!(q.used.ring[0].id, 0);
        assert_eq!(q.used.ring[0].len, 256);

        q.push_used(3, 1024);
        assert_eq!(q.used.idx, 2);
        assert_eq!(q.used.ring[1].id, 3);
    }

    #[test]
    fn multiple_chains_in_sequence() {
        let mut q = Virtqueue::new(4);
        // Two single-descriptor chains
        q.desc[0] = VirtqDesc { addr: 0x1000, len: 100, flags: 0, next: 0 };
        q.desc[1] = VirtqDesc { addr: 0x2000, len: 200, flags: 0, next: 0 };
        q.avail.ring[0] = 0;
        q.avail.ring[1] = 1;
        q.avail.idx = 2;

        assert_eq!(q.num_available(), 2);

        let c1 = q.pop().unwrap();
        assert_eq!(c1.head, 0);
        assert_eq!(c1.descriptors[0].len, 100);

        let c2 = q.pop().unwrap();
        assert_eq!(c2.head, 1);
        assert_eq!(c2.descriptors[0].len, 200);

        assert!(!q.has_available());
    }

    #[test]
    fn wrapping_indices() {
        let mut q = Virtqueue::new(4);
        // Advance indices past u16 wrap
        q.last_avail_idx = 65534;
        q.avail.idx = 65534;

        q.desc[0] = VirtqDesc { addr: 0x1000, len: 64, flags: 0, next: 0 };
        q.avail.ring[65534 % 4] = 0;
        q.avail.idx = 65535;

        assert_eq!(q.num_available(), 1);
        let chain = q.pop().unwrap();
        assert_eq!(chain.head, 0);

        // Wrap around
        q.desc[1] = VirtqDesc { addr: 0x2000, len: 128, flags: 0, next: 0 };
        q.avail.ring[65535 % 4] = 1;
        q.avail.idx = 0; // wraps

        assert_eq!(q.num_available(), 1);
        let chain = q.pop().unwrap();
        assert_eq!(chain.head, 1);
    }

    #[test]
    fn reset_clears_state() {
        let mut q = Virtqueue::new(8);
        q.desc[0] = VirtqDesc { addr: 0x1000, len: 64, flags: 0, next: 0 };
        q.avail.idx = 1;
        q.used.idx = 1;
        q.enabled = true;
        q.desc_addr = 0x5000;

        q.reset();

        assert!(!q.enabled);
        assert_eq!(q.desc_addr, 0);
        assert_eq!(q.avail.idx, 0);
        assert_eq!(q.used.idx, 0);
        assert_eq!(q.desc[0].addr, 0);
    }
}
