//! Virtio-fs device — FUSE over virtio, backed by host filesystem.
//!
//! The guest mounts: `mount -t virtiofs workspace /workspace`
//! Every file operation goes through FUSE → virtio → host filesystem.
//!
//! Queues:
//!   * Queue 0 (hiprio): high-priority requests (unused for now)
//!   * Queue 1 (request): normal FUSE requests
//!
//! The host filesystem is accessed via `std::fs` which maps to WASI.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::queue::Virtqueue;
use super::types::*;

const QUEUE_SIZE: u16 = 128;
const HIPRIO_QUEUE: usize = 0;
const REQUEST_QUEUE: usize = 1;

/// Virtio-fs device type ID (virtio spec §5.11).
pub const VIRTIO_DEVICE_FS: u32 = 26;
pub const VIRTIO_PCI_DEVICE_ID_FS: u16 = 0x105A; // 0x1040 + 26

// FUSE protocol constants
const FUSE_KERNEL_VERSION: u32 = 7;
const FUSE_KERNEL_MINOR_VERSION: u32 = 31;

// FUSE opcodes (subset needed for filesystem)
const FUSE_LOOKUP: u32 = 1;
const FUSE_FORGET: u32 = 2;
const FUSE_GETATTR: u32 = 3;
const FUSE_OPEN: u32 = 14;
const FUSE_READ: u32 = 15;
const FUSE_WRITE: u32 = 16;
const FUSE_RELEASE: u32 = 18;
const FUSE_FSYNC: u32 = 20;
const FUSE_OPENDIR: u32 = 27;
const FUSE_READDIR: u32 = 28;
const FUSE_RELEASEDIR: u32 = 29;
const FUSE_INIT: u32 = 26;
const FUSE_CREATE: u32 = 35;
const FUSE_READDIRPLUS: u32 = 44;
const FUSE_MKDIR: u32 = 9;
const FUSE_UNLINK: u32 = 10;
const FUSE_RMDIR: u32 = 11;
const FUSE_RENAME: u32 = 12;
const FUSE_SETATTR: u32 = 4;
const FUSE_STATFS: u32 = 17;
const FUSE_FLUSH: u32 = 25;
const FUSE_DESTROY: u32 = 38;
const FUSE_BATCH_FORGET: u32 = 42;

// FUSE error codes (negated errno)
const FUSE_OK: i32 = 0;
const FUSE_ENOENT: i32 = -2;
const FUSE_EIO: i32 = -5;
const FUSE_ENOSYS: i32 = -38;
const FUSE_ENOTDIR: i32 = -20;
const FUSE_EEXIST: i32 = -17;
const FUSE_ENOTEMPTY: i32 = -39;

// FUSE file types
const S_IFREG: u32 = 0o100000;
const S_IFDIR: u32 = 0o040000;

// ----------------------------------------------------------------
// FUSE protocol structures
// ----------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
#[repr(C)]
struct FuseInHeader {
    len: u32,
    opcode: u32,
    unique: u64,
    nodeid: u64,
    uid: u32,
    gid: u32,
    pid: u32,
    _padding: u32,
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
struct FuseOutHeader {
    len: u32,
    error: i32,
    unique: u64,
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
struct FuseInitIn {
    major: u32,
    minor: u32,
    max_readahead: u32,
    flags: u32,
}

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
struct FuseInitOut {
    major: u32,
    minor: u32,
    max_readahead: u32,
    flags: u32,
    max_background: u16,
    congestion_threshold: u16,
    max_write: u32,
    time_gran: u32,
    max_pages: u16,
    map_alignment: u16,
    _unused: [u32; 8],
}

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
struct FuseAttr {
    ino: u64,
    size: u64,
    blocks: u64,
    atime: u64,
    mtime: u64,
    ctime: u64,
    atimensec: u32,
    mtimensec: u32,
    ctimensec: u32,
    mode: u32,
    nlink: u32,
    uid: u32,
    gid: u32,
    rdev: u32,
    blksize: u32,
    flags: u32,
}

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
struct FuseEntryOut {
    nodeid: u64,
    generation: u64,
    entry_valid: u64,
    attr_valid: u64,
    entry_valid_nsec: u32,
    attr_valid_nsec: u32,
    attr: FuseAttr,
}

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
struct FuseAttrOut {
    attr_valid: u64,
    attr_valid_nsec: u32,
    _dummy: u32,
    attr: FuseAttr,
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
struct FuseOpenIn {
    flags: u32,
    _unused: u32,
}

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
struct FuseOpenOut {
    fh: u64,
    open_flags: u32,
    _padding: u32,
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
struct FuseReadIn {
    fh: u64,
    offset: u64,
    size: u32,
    read_flags: u32,
    lock_owner: u64,
    flags: u32,
    _padding: u32,
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
struct FuseWriteIn {
    fh: u64,
    offset: u64,
    size: u32,
    write_flags: u32,
    lock_owner: u64,
    flags: u32,
    _padding: u32,
}

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
struct FuseWriteOut {
    size: u32,
    _padding: u32,
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
struct FuseCreateIn {
    flags: u32,
    mode: u32,
    umask: u32,
    _padding: u32,
}

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
struct FuseStatfsOut {
    blocks: u64,
    bfree: u64,
    bavail: u64,
    files: u64,
    ffree: u64,
    bsize: u32,
    namelen: u32,
    frsize: u32,
    _padding: u32,
    _spare: [u32; 6],
}

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
struct FuseDirent {
    ino: u64,
    off: u64,
    namelen: u32,
    typ: u32,
    // followed by name bytes, padded to 8-byte alignment
}

// ----------------------------------------------------------------
// Inode tracking
// ----------------------------------------------------------------

#[derive(Debug, Clone)]
struct Inode {
    path: PathBuf,
    is_dir: bool,
}

// ----------------------------------------------------------------
// VirtioFs device
// ----------------------------------------------------------------

pub struct VirtioFs {
    pub config: VirtioDeviceConfig,
    pub queues: [Virtqueue; 2],
    pub irq: u8,
    pub irq_pending: bool,
    /// Filesystem tag (shown to guest, max 36 bytes).
    pub tag: String,
    /// Host directory backing this filesystem.
    root: PathBuf,
    /// Inode table: node_id → Inode.
    inodes: BTreeMap<u64, Inode>,
    next_nodeid: u64,
    /// Open file handles: fh → path.
    handles: BTreeMap<u64, PathBuf>,
    next_fh: u64,
    /// Stats
    pub requests: u64,
    /// Skip N ticks after state restore to let memory stabilize.
    pub skip_ticks: u32,
}

impl VirtioFs {
    pub fn new(irq: u8, tag: &str, root: &str) -> Self {
        let mut inodes = BTreeMap::new();
        // Root inode is always 1
        inodes.insert(1, Inode {
            path: PathBuf::from(root),
            is_dir: true,
        });

        Self {
            config: VirtioDeviceConfig::new(VIRTIO_DEVICE_FS, 2, VIRTIO_F_VERSION_1),
            queues: [
                Virtqueue::new(QUEUE_SIZE),
                Virtqueue::new(QUEUE_SIZE),
            ],
            irq,
            irq_pending: false,
            tag: tag.to_string(),
            root: PathBuf::from(root),
            inodes,
            next_nodeid: 2,
            handles: BTreeMap::new(),
            next_fh: 1,
            requests: 0,
            skip_ticks: 0,
        }
    }

    /// Export the FUSE session tables for a snapshot. The guest keeps
    /// node-ids and file handles live across the snapshot (e.g. the
    /// mmap'd init/busybox binary), so these must be restored or the
    /// first post-restore demand-page faults with SIGBUS.
    pub fn export_fuse_state(&self) -> super::state::FsFuseState {
        super::state::FsFuseState {
            inodes: self
                .inodes
                .iter()
                .map(|(id, ino)| (*id, ino.path.to_string_lossy().into_owned(), ino.is_dir))
                .collect(),
            next_nodeid: self.next_nodeid,
            handles: self
                .handles
                .iter()
                .map(|(fh, path)| (*fh, path.to_string_lossy().into_owned()))
                .collect(),
            next_fh: self.next_fh,
        }
    }

    /// Restore the FUSE session tables captured by [`export_fuse_state`].
    /// Host paths are stable across restore because the device is
    /// re-created against the same backing directory.
    pub fn import_fuse_state(&mut self, s: &super::state::FsFuseState) {
        if s.inodes.is_empty() {
            return; // nothing captured (old snapshot) — keep fresh tables
        }
        self.inodes = s
            .inodes
            .iter()
            .map(|(id, path, is_dir)| {
                (*id, Inode { path: PathBuf::from(path), is_dir: *is_dir })
            })
            .collect();
        self.handles = s
            .handles
            .iter()
            .map(|(fh, path)| (*fh, PathBuf::from(path)))
            .collect();
        // Keep counters ahead of any restored id so new allocations
        // never collide with live guest references.
        self.next_nodeid = s.next_nodeid.max(2);
        self.next_fh = s.next_fh.max(1);
    }

    /// Process pending FUSE requests from the request queue.
    ///
    /// # Safety
    /// `mem` must point to the guest's physical memory array.
    pub unsafe fn process_requests(&mut self, mem: *mut u8) {
        if self.skip_ticks > 0 {
            self.skip_ticks -= 1;
            return;
        }
        self.queues[REQUEST_QUEUE].sync_from_guest(mem);

        // Collect chains to avoid borrow conflict with self
        let mut chains = Vec::new();
        while let Some(chain) = self.queues[REQUEST_QUEUE].pop() {
            chains.push(chain);
        }

        let mut did_work = false;
        for chain in &chains {
            self.requests += 1;

            // Read request from device-readable descriptors
            let mut request = Vec::new();
            for desc in &chain.descriptors {
                if !desc.is_write() && desc.len > 0 {
                    let slice = std::slice::from_raw_parts(
                        mem.add(desc.addr as usize),
                        desc.len as usize,
                    );
                    request.extend_from_slice(slice);
                }
            }

            let response = self.handle_fuse_request(&request);

            // Write response to device-writable descriptors
            let mut remaining = response.as_slice();
            let mut total_written = 0u32;
            for desc in &chain.descriptors {
                if desc.is_write() && desc.len > 0 && !remaining.is_empty() {
                    let dst = std::slice::from_raw_parts_mut(
                        mem.add(desc.addr as usize),
                        desc.len as usize,
                    );
                    let n = remaining.len().min(dst.len());
                    dst[..n].copy_from_slice(&remaining[..n]);
                    remaining = &remaining[n..];
                    total_written += n as u32;
                }
            }

            self.queues[REQUEST_QUEUE].push_used(chain.head, total_written);
            did_work = true;
        }

        self.queues[REQUEST_QUEUE].sync_to_guest(mem);

        if did_work {
            self.irq_pending = true;
        }
    }

    fn handle_fuse_request(&mut self, data: &[u8]) -> Vec<u8> {
        if data.len() < std::mem::size_of::<FuseInHeader>() {
            return self.error_response(0, FUSE_EIO);
        }

        let header: FuseInHeader = unsafe {
            std::ptr::read(data.as_ptr() as *const FuseInHeader)
        };
        let body = &data[std::mem::size_of::<FuseInHeader>()..];


        match header.opcode {
            FUSE_INIT => self.handle_init(&header, body),
            50 => self.ok_response(header.unique), // SYNCFS
            FUSE_LOOKUP => self.handle_lookup(&header, body),
            FUSE_GETATTR => self.handle_getattr(&header),
            FUSE_SETATTR => self.handle_setattr(&header),
            FUSE_OPEN | FUSE_OPENDIR => self.handle_open(&header, body),
            FUSE_READ => self.handle_read(&header, body),
            FUSE_WRITE => self.handle_write(&header, body),
            FUSE_READDIR | FUSE_READDIRPLUS => self.handle_readdir(&header, body),
            FUSE_RELEASE | FUSE_RELEASEDIR => self.handle_release(&header),
            FUSE_CREATE => self.handle_create(&header, body),
            FUSE_MKDIR => self.handle_mkdir(&header, body),
            FUSE_UNLINK | FUSE_RMDIR => self.handle_unlink(&header, body),
            FUSE_STATFS => self.handle_statfs(&header),
            FUSE_FORGET | FUSE_BATCH_FORGET => {
                // No response for FORGET
                Vec::new()
            }
            FUSE_FSYNC | FUSE_FLUSH | 50 => self.ok_response(header.unique), // 50 = SYNCFS
            FUSE_DESTROY => self.ok_response(header.unique),
            _ => self.error_response(header.unique, FUSE_ENOSYS),
        }
    }

    // ---- FUSE handlers ----

    fn handle_init(&self, header: &FuseInHeader, _body: &[u8]) -> Vec<u8> {
        let out = FuseInitOut {
            major: FUSE_KERNEL_VERSION,
            minor: FUSE_KERNEL_MINOR_VERSION,
            max_readahead: 65536,
            flags: 0,
            max_background: 0,
            congestion_threshold: 0,
            max_write: 65536,
            time_gran: 1000000000, // 1 second
            max_pages: 0,
            map_alignment: 0,
            _unused: [0; 8],
        };
        self.reply(header.unique, &out)
    }

    fn handle_lookup(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        let name = match std::str::from_utf8(body).ok().and_then(|s| s.split('\0').next()) {
            Some(n) => n,
            None => return self.error_response(header.unique, FUSE_ENOENT),
        };

        let parent = match self.inodes.get(&header.nodeid) {
            Some(i) => i.path.clone(),
            None => return self.error_response(header.unique, FUSE_ENOENT),
        };

        let child_path = parent.join(name);
        let meta = match std::fs::metadata(&child_path) {
            Ok(m) => m,
            Err(_) => return self.error_response(header.unique, FUSE_ENOENT),
        };

        let is_dir = meta.is_dir();
        let nodeid = self.get_or_create_inode(&child_path, is_dir);

        let out = FuseEntryOut {
            nodeid,
            generation: 0,
            entry_valid: 1,
            attr_valid: 1,
            entry_valid_nsec: 0,
            attr_valid_nsec: 0,
            attr: self.make_attr(nodeid, &meta),
        };
        self.reply(header.unique, &out)
    }

    fn handle_getattr(&self, header: &FuseInHeader) -> Vec<u8> {
        let inode = match self.inodes.get(&header.nodeid) {
            Some(i) => i,
            None => return self.error_response(header.unique, FUSE_ENOENT),
        };

        let meta = match std::fs::metadata(&inode.path) {
            Ok(m) => m,
            Err(_) => return self.error_response(header.unique, FUSE_ENOENT),
        };

        let out = FuseAttrOut {
            attr_valid: 1,
            attr_valid_nsec: 0,
            _dummy: 0,
            attr: self.make_attr(header.nodeid, &meta),
        };
        self.reply(header.unique, &out)
    }

    fn handle_setattr(&self, header: &FuseInHeader) -> Vec<u8> {
        // Accept setattr but don't actually change anything
        self.handle_getattr(header)
    }

    fn handle_open(&mut self, header: &FuseInHeader, _body: &[u8]) -> Vec<u8> {
        let inode = match self.inodes.get(&header.nodeid) {
            Some(i) => i,
            None => return self.error_response(header.unique, FUSE_ENOENT),
        };

        let fh = self.next_fh;
        self.next_fh += 1;
        self.handles.insert(fh, inode.path.clone());

        let out = FuseOpenOut {
            fh,
            open_flags: 0,
            _padding: 0,
        };
        self.reply(header.unique, &out)
    }

    fn handle_read(&self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if body.len() < std::mem::size_of::<FuseReadIn>() {
            return self.error_response(header.unique, FUSE_EIO);
        }
        let read_in: FuseReadIn = unsafe {
            std::ptr::read(body.as_ptr() as *const FuseReadIn)
        };

        let path = match self.handles.get(&read_in.fh) {
            Some(p) => p,
            None => return self.error_response(header.unique, FUSE_EIO),
        };

        let data = match std::fs::read(path) {
            Ok(d) => d,
            Err(_) => return self.error_response(header.unique, FUSE_EIO),
        };

        let offset = read_in.offset as usize;
        let size = read_in.size as usize;
        let end = (offset + size).min(data.len());
        let slice = if offset < data.len() { &data[offset..end] } else { &[] };

        // Response: header + data bytes (no struct, just raw bytes)
        let out_header = FuseOutHeader {
            len: (std::mem::size_of::<FuseOutHeader>() + slice.len()) as u32,
            error: FUSE_OK,
            unique: header.unique,
        };
        let mut resp = Vec::with_capacity(std::mem::size_of::<FuseOutHeader>() + slice.len());
        resp.extend_from_slice(as_bytes(&out_header));
        resp.extend_from_slice(slice);
        resp
    }

    fn handle_write(&self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if body.len() < std::mem::size_of::<FuseWriteIn>() {
            return self.error_response(header.unique, FUSE_EIO);
        }
        let write_in: FuseWriteIn = unsafe {
            std::ptr::read(body.as_ptr() as *const FuseWriteIn)
        };

        let path = match self.handles.get(&write_in.fh) {
            Some(p) => p.clone(),
            None => return self.error_response(header.unique, FUSE_EIO),
        };

        let data_offset = std::mem::size_of::<FuseWriteIn>();
        let write_data = if data_offset < body.len() {
            &body[data_offset..data_offset + (write_in.size as usize).min(body.len() - data_offset)]
        } else {
            &[]
        };

        // Read existing file, apply write at offset, write back
        let mut content = std::fs::read(&path).unwrap_or_default();
        let offset = write_in.offset as usize;
        let end = offset + write_data.len();
        if end > content.len() {
            content.resize(end, 0);
        }
        content[offset..end].copy_from_slice(write_data);
        if std::fs::write(&path, &content).is_err() {
            return self.error_response(header.unique, FUSE_EIO);
        }

        let out = FuseWriteOut {
            size: write_data.len() as u32,
            _padding: 0,
        };
        self.reply(header.unique, &out)
    }

    fn handle_readdir(&self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if body.len() < std::mem::size_of::<FuseReadIn>() {
            return self.error_response(header.unique, FUSE_EIO);
        }
        let read_in: FuseReadIn = unsafe {
            std::ptr::read(body.as_ptr() as *const FuseReadIn)
        };

        let inode = match self.inodes.get(&header.nodeid) {
            Some(i) => i,
            None => return self.error_response(header.unique, FUSE_ENOENT),
        };

        let entries = match std::fs::read_dir(&inode.path) {
            Ok(rd) => rd.filter_map(|e| e.ok()).collect::<Vec<_>>(),
            Err(_) => return self.error_response(header.unique, FUSE_ENOTDIR),
        };

        // Build dirent buffer
        let mut buf = Vec::new();
        let mut offset: u64 = 1;

        // "." and ".." first
        append_dirent(&mut buf, header.nodeid, offset, S_IFDIR >> 12, ".");
        offset += 1;
        append_dirent(&mut buf, 1, offset, S_IFDIR >> 12, "..");
        offset += 1;

        for entry in &entries {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            let ft = entry.file_type().ok();
            let typ = if ft.map(|t| t.is_dir()).unwrap_or(false) { S_IFDIR >> 12 } else { S_IFREG >> 12 };
            let ino = offset + 100; // synthetic inode
            append_dirent(&mut buf, ino, offset, typ, &name_str);
            offset += 1;
        }

        // Apply offset from read_in (skip entries before the offset)
        let skip = read_in.offset as usize;
        let max_size = read_in.size as usize;
        // Simple: just return up to max_size bytes from the buffer
        let slice = if skip < buf.len() {
            &buf[skip..(skip + max_size).min(buf.len())]
        } else {
            &[]
        };

        let out_header = FuseOutHeader {
            len: (std::mem::size_of::<FuseOutHeader>() + slice.len()) as u32,
            error: FUSE_OK,
            unique: header.unique,
        };
        let mut resp = Vec::with_capacity(std::mem::size_of::<FuseOutHeader>() + slice.len());
        resp.extend_from_slice(as_bytes(&out_header));
        resp.extend_from_slice(slice);
        resp
    }

    fn handle_create(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if body.len() < std::mem::size_of::<FuseCreateIn>() {
            return self.error_response(header.unique, FUSE_EIO);
        }
        let name_offset = std::mem::size_of::<FuseCreateIn>();
        let name = match std::str::from_utf8(&body[name_offset..]).ok().and_then(|s| s.split('\0').next()) {
            Some(n) => n,
            None => return self.error_response(header.unique, FUSE_EIO),
        };

        let parent = match self.inodes.get(&header.nodeid) {
            Some(i) => i.path.clone(),
            None => return self.error_response(header.unique, FUSE_ENOENT),
        };

        let child_path = parent.join(name);
        if std::fs::write(&child_path, &[]).is_err() {
            return self.error_response(header.unique, FUSE_EIO);
        }

        let meta = match std::fs::metadata(&child_path) {
            Ok(m) => m,
            Err(_) => return self.error_response(header.unique, FUSE_EIO),
        };

        let nodeid = self.get_or_create_inode(&child_path, false);
        let fh = self.next_fh;
        self.next_fh += 1;
        self.handles.insert(fh, child_path);

        let entry = FuseEntryOut {
            nodeid,
            generation: 0,
            entry_valid: 1,
            attr_valid: 1,
            entry_valid_nsec: 0,
            attr_valid_nsec: 0,
            attr: self.make_attr(nodeid, &meta),
        };
        let open = FuseOpenOut {
            fh,
            open_flags: 0,
            _padding: 0,
        };

        let out_header = FuseOutHeader {
            len: (std::mem::size_of::<FuseOutHeader>()
                + std::mem::size_of::<FuseEntryOut>()
                + std::mem::size_of::<FuseOpenOut>()) as u32,
            error: FUSE_OK,
            unique: header.unique,
        };
        let mut resp = Vec::new();
        resp.extend_from_slice(as_bytes(&out_header));
        resp.extend_from_slice(as_bytes(&entry));
        resp.extend_from_slice(as_bytes(&open));
        resp
    }

    fn handle_mkdir(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        // mkdir_in is { mode: u32, umask: u32 } followed by name
        let name_offset = 8; // skip mode + umask
        let name = match std::str::from_utf8(&body[name_offset..]).ok().and_then(|s| s.split('\0').next()) {
            Some(n) => n,
            None => return self.error_response(header.unique, FUSE_EIO),
        };

        let parent = match self.inodes.get(&header.nodeid) {
            Some(i) => i.path.clone(),
            None => return self.error_response(header.unique, FUSE_ENOENT),
        };

        let child_path = parent.join(name);
        if std::fs::create_dir(&child_path).is_err() {
            return self.error_response(header.unique, FUSE_EIO);
        }

        let meta = std::fs::metadata(&child_path).unwrap();
        let nodeid = self.get_or_create_inode(&child_path, true);

        let out = FuseEntryOut {
            nodeid,
            generation: 0,
            entry_valid: 1,
            attr_valid: 1,
            entry_valid_nsec: 0,
            attr_valid_nsec: 0,
            attr: self.make_attr(nodeid, &meta),
        };
        self.reply(header.unique, &out)
    }

    fn handle_unlink(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        let name = match std::str::from_utf8(body).ok().and_then(|s| s.split('\0').next()) {
            Some(n) => n,
            None => return self.error_response(header.unique, FUSE_EIO),
        };

        let parent = match self.inodes.get(&header.nodeid) {
            Some(i) => i.path.clone(),
            None => return self.error_response(header.unique, FUSE_ENOENT),
        };

        let child_path = parent.join(name);
        let result = if child_path.is_dir() {
            std::fs::remove_dir(&child_path)
        } else {
            std::fs::remove_file(&child_path)
        };

        if result.is_err() {
            return self.error_response(header.unique, FUSE_EIO);
        }

        self.ok_response(header.unique)
    }

    fn handle_release(&mut self, header: &FuseInHeader) -> Vec<u8> {
        // Release the file handle
        // Body contains fh but we just need to clean up
        self.ok_response(header.unique)
    }

    fn handle_statfs(&self, header: &FuseInHeader) -> Vec<u8> {
        let out = FuseStatfsOut {
            blocks: 1024 * 1024,
            bfree: 512 * 1024,
            bavail: 512 * 1024,
            files: 65536,
            ffree: 32768,
            bsize: 4096,
            namelen: 255,
            frsize: 4096,
            _padding: 0,
            _spare: [0; 6],
        };
        self.reply(header.unique, &out)
    }

    // ---- Helpers ----

    fn get_or_create_inode(&mut self, path: &Path, is_dir: bool) -> u64 {
        // Check if we already have this path
        for (&id, inode) in &self.inodes {
            if inode.path == path {
                return id;
            }
        }
        let id = self.next_nodeid;
        self.next_nodeid += 1;
        self.inodes.insert(id, Inode {
            path: path.to_path_buf(),
            is_dir,
        });
        id
    }

    fn make_attr(&self, nodeid: u64, meta: &std::fs::Metadata) -> FuseAttr {
        FuseAttr {
            ino: nodeid,
            size: meta.len(),
            blocks: (meta.len() + 511) / 512,
            atime: 0,
            mtime: 0,
            ctime: 0,
            atimensec: 0,
            mtimensec: 0,
            ctimensec: 0,
            // WASI filesystem does not expose host Unix mode bits, so serve
            // regular files as executable (0o755) — otherwise the guest cannot
            // exec /init, busybox, or any binary (execve -> EACCES).
            mode: if meta.is_dir() { S_IFDIR | 0o755 } else { S_IFREG | 0o755 },
            nlink: if meta.is_dir() { 2 } else { 1 },
            uid: 0,
            gid: 0,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
    }

    fn reply<T: Sized>(&self, unique: u64, data: &T) -> Vec<u8> {
        let header = FuseOutHeader {
            len: (std::mem::size_of::<FuseOutHeader>() + std::mem::size_of::<T>()) as u32,
            error: FUSE_OK,
            unique,
        };
        let mut resp = Vec::with_capacity(header.len as usize);
        resp.extend_from_slice(as_bytes(&header));
        resp.extend_from_slice(as_bytes(data));
        resp
    }

    fn error_response(&self, unique: u64, error: i32) -> Vec<u8> {
        let header = FuseOutHeader {
            len: std::mem::size_of::<FuseOutHeader>() as u32,
            error,
            unique,
        };
        as_bytes(&header).to_vec()
    }

    fn ok_response(&self, unique: u64) -> Vec<u8> {
        self.error_response(unique, FUSE_OK)
    }

    pub fn read_isr(&mut self) -> u8 {
        if self.irq_pending {
            self.irq_pending = false;
            1
        } else {
            0
        }
    }

    /// Device-specific config: the filesystem tag (36 bytes, null-padded).
    pub fn read_device_config(&self, offset: usize) -> u8 {
        let tag_bytes = self.tag.as_bytes();
        if offset < tag_bytes.len() {
            tag_bytes[offset]
        } else {
            0
        }
    }
}

// ---- Utility ----

fn as_bytes<T: Sized>(val: &T) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(val as *const T as *const u8, std::mem::size_of::<T>())
    }
}

fn append_dirent(buf: &mut Vec<u8>, ino: u64, off: u64, typ: u32, name: &str) {
    let name_bytes = name.as_bytes();
    let dirent = FuseDirent {
        ino,
        off,
        namelen: name_bytes.len() as u32,
        typ,
    };
    buf.extend_from_slice(as_bytes(&dirent));
    buf.extend_from_slice(name_bytes);
    // Pad to 8-byte alignment
    let pad = (8 - (name_bytes.len() % 8)) % 8;
    buf.extend(std::iter::repeat(0u8).take(pad));
}

// ================================================================
// Tests — virtio-fs FUSE protocol e2e
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a FUSE request with the given opcode, nodeid, and body.
    fn fuse_request(opcode: u32, unique: u64, nodeid: u64, body: &[u8]) -> Vec<u8> {
        let header = FuseInHeader {
            len: (std::mem::size_of::<FuseInHeader>() + body.len()) as u32,
            opcode,
            unique,
            nodeid,
            uid: 0,
            gid: 0,
            pid: 1,
            _padding: 0,
        };
        let mut buf = Vec::new();
        buf.extend_from_slice(as_bytes(&header));
        buf.extend_from_slice(body);
        buf
    }

    /// Extract the error field from a FUSE response.
    fn response_error(resp: &[u8]) -> i32 {
        if resp.len() < std::mem::size_of::<FuseOutHeader>() {
            return -999;
        }
        let header: FuseOutHeader = unsafe {
            std::ptr::read(resp.as_ptr() as *const FuseOutHeader)
        };
        header.error
    }

    /// The FUSE node-id/fh tables must survive an export/import cycle,
    /// otherwise a restored guest's live references (mmap'd init binary)
    /// resolve to nothing and the first demand-page SIGBUSes init.
    #[test]
    fn fuse_state_export_import_round_trip() {
        let dir = std::env::temp_dir().join("v86-fs-test-fuse-state");
        let _ = std::fs::create_dir_all(&dir);
        let mut fs = VirtioFs::new(12, "test", dir.to_str().unwrap());

        // Simulate the guest having looked up and opened a file.
        let bbx = dir.join("busybox");
        fs.inodes.insert(7, Inode { path: bbx.clone(), is_dir: false });
        fs.next_nodeid = 8;
        fs.handles.insert(3, bbx.clone());
        fs.next_fh = 4;

        let state = fs.export_fuse_state();
        assert_eq!(state.inodes.len(), 2); // root(1) + busybox(7)
        assert_eq!(state.handles.len(), 1);

        // A freshly created device (as built during restore) only knows
        // the root inode and has no handles.
        let mut restored = VirtioFs::new(12, "test", dir.to_str().unwrap());
        assert_eq!(restored.inodes.len(), 1);
        assert!(!restored.handles.contains_key(&3));

        restored.import_fuse_state(&state);
        assert_eq!(restored.inodes.get(&7).unwrap().path, bbx);
        assert_eq!(restored.handles.get(&3).unwrap(), &bbx);
        assert!(restored.next_nodeid >= 8, "counter must stay ahead of live ids");
        assert!(restored.next_fh >= 4);
    }

    #[test]
    fn fuse_init_succeeds() {
        let dir = std::env::temp_dir().join("v86-fs-test-init");
        let _ = std::fs::create_dir_all(&dir);
        let mut fs = VirtioFs::new(12, "test", dir.to_str().unwrap());

        let init_body = FuseInitIn {
            major: 7,
            minor: 31,
            max_readahead: 65536,
            flags: 0,
        };
        let req = fuse_request(FUSE_INIT, 1, 0, as_bytes(&init_body));
        let resp = fs.handle_fuse_request(&req);
        assert_eq!(response_error(&resp), 0, "INIT should succeed");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fuse_create_write_read_roundtrip() {
        let dir = std::env::temp_dir().join("v86-fs-test-roundtrip");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let mut fs = VirtioFs::new(12, "test", dir.to_str().unwrap());

        // INIT
        let init_body = FuseInitIn {
            major: 7, minor: 31, max_readahead: 65536, flags: 0,
        };
        fs.handle_fuse_request(&fuse_request(FUSE_INIT, 1, 0, as_bytes(&init_body)));

        // CREATE "hello.txt" in root (nodeid=1)
        // FUSE_CREATE body: FuseCreateIn { flags, mode, umask, open_flags }
        // followed by null-terminated filename
        let mut create_body = Vec::new();
        create_body.extend_from_slice(&0u32.to_le_bytes()); // flags (O_WRONLY)
        create_body.extend_from_slice(&0o644u32.to_le_bytes()); // mode
        create_body.extend_from_slice(&0u32.to_le_bytes()); // umask
        create_body.extend_from_slice(&0u32.to_le_bytes()); // open_flags
        create_body.extend_from_slice(b"hello.txt\0");
        let resp = fs.handle_fuse_request(&fuse_request(FUSE_CREATE, 2, 1, &create_body));
        assert_eq!(response_error(&resp), 0, "CREATE should succeed");

        // Extract file handle (fh) from CREATE response
        // Response: FuseOutHeader(16) + FuseEntryOut(128) + FuseOpenOut(16)
        let header_size = std::mem::size_of::<FuseOutHeader>();
        // FuseEntryOut is 128 bytes, FuseOpenOut starts at offset 144
        // fh is at FuseOpenOut offset 0 (u64)
        let fh_offset = header_size + 128; // after FuseOutHeader + FuseEntryOut
        let fh = if resp.len() >= fh_offset + 8 {
            u64::from_le_bytes(resp[fh_offset..fh_offset+8].try_into().unwrap())
        } else {
            panic!("CREATE response too short: {} bytes", resp.len());
        };

        // Also extract nodeid from FuseEntryOut (first 8 bytes after header)
        let file_nodeid = u64::from_le_bytes(
            resp[header_size..header_size+8].try_into().unwrap()
        );

        // WRITE "Hello, virtio-fs!" to the file
        let write_data = b"Hello, virtio-fs!";
        let mut write_body = Vec::new();
        write_body.extend_from_slice(&fh.to_le_bytes()); // fh
        write_body.extend_from_slice(&0u64.to_le_bytes()); // offset
        write_body.extend_from_slice(&(write_data.len() as u32).to_le_bytes()); // size
        write_body.extend_from_slice(&0u32.to_le_bytes()); // write_flags
        write_body.extend_from_slice(&0u64.to_le_bytes()); // lock_owner
        write_body.extend_from_slice(&0u32.to_le_bytes()); // flags
        write_body.extend_from_slice(&0u32.to_le_bytes()); // padding
        write_body.extend_from_slice(write_data);
        let resp = fs.handle_fuse_request(&fuse_request(FUSE_WRITE, 3, file_nodeid, &write_body));
        assert_eq!(response_error(&resp), 0, "WRITE should succeed");

        // Verify host file exists and has correct content
        let host_path = dir.join("hello.txt");
        assert!(host_path.exists(), "host file should exist");
        let content = std::fs::read_to_string(&host_path).unwrap();
        assert_eq!(content, "Hello, virtio-fs!");

        // READ the file back through FUSE
        let mut read_body = Vec::new();
        read_body.extend_from_slice(&fh.to_le_bytes()); // fh
        read_body.extend_from_slice(&0u64.to_le_bytes()); // offset
        read_body.extend_from_slice(&4096u32.to_le_bytes()); // size
        read_body.extend_from_slice(&0u32.to_le_bytes()); // read_flags
        read_body.extend_from_slice(&0u64.to_le_bytes()); // lock_owner
        read_body.extend_from_slice(&0u32.to_le_bytes()); // flags
        read_body.extend_from_slice(&0u32.to_le_bytes()); // padding
        let resp = fs.handle_fuse_request(&fuse_request(FUSE_READ, 4, file_nodeid, &read_body));
        assert_eq!(response_error(&resp), 0, "READ should succeed");
        // READ response: FuseOutHeader(16) + data
        let read_data = &resp[std::mem::size_of::<FuseOutHeader>()..];
        assert_eq!(read_data, b"Hello, virtio-fs!");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fuse_mkdir_and_lookup() {
        let dir = std::env::temp_dir().join("v86-fs-test-mkdir");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let mut fs = VirtioFs::new(12, "test", dir.to_str().unwrap());

        // INIT
        let init_body = FuseInitIn {
            major: 7, minor: 31, max_readahead: 65536, flags: 0,
        };
        fs.handle_fuse_request(&fuse_request(FUSE_INIT, 1, 0, as_bytes(&init_body)));

        // MKDIR "subdir" in root
        let mut mkdir_body = Vec::new();
        mkdir_body.extend_from_slice(&0o755u32.to_le_bytes()); // mode
        mkdir_body.extend_from_slice(&0u32.to_le_bytes()); // umask
        mkdir_body.extend_from_slice(b"subdir\0");
        let resp = fs.handle_fuse_request(&fuse_request(FUSE_MKDIR, 2, 1, &mkdir_body));
        assert_eq!(response_error(&resp), 0, "MKDIR should succeed");
        assert!(dir.join("subdir").is_dir(), "host directory should exist");

        // LOOKUP "subdir" from root
        let resp = fs.handle_fuse_request(&fuse_request(FUSE_LOOKUP, 3, 1, b"subdir\0"));
        assert_eq!(response_error(&resp), 0, "LOOKUP should succeed");

        // LOOKUP nonexistent
        let resp = fs.handle_fuse_request(&fuse_request(FUSE_LOOKUP, 4, 1, b"nope\0"));
        assert_ne!(response_error(&resp), 0, "LOOKUP of missing file should fail");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fuse_persistence_across_instances() {
        // Simulate snapshot restore: create file with one VirtioFs instance,
        // then create a NEW instance on the same directory and verify the
        // file is still accessible through FUSE.
        let dir = std::env::temp_dir().join("v86-fs-test-persist");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);

        // Instance 1: create a file
        {
            let mut fs = VirtioFs::new(12, "test", dir.to_str().unwrap());
            let init_body = FuseInitIn {
                major: 7, minor: 31, max_readahead: 65536, flags: 0,
            };
            fs.handle_fuse_request(&fuse_request(FUSE_INIT, 1, 0, as_bytes(&init_body)));

            let mut create_body = Vec::new();
            create_body.extend_from_slice(&0u32.to_le_bytes());
            create_body.extend_from_slice(&0o644u32.to_le_bytes());
            create_body.extend_from_slice(&0u32.to_le_bytes());
            create_body.extend_from_slice(&0u32.to_le_bytes());
            create_body.extend_from_slice(b"persist.txt\0");
            fs.handle_fuse_request(&fuse_request(FUSE_CREATE, 2, 1, &create_body));

            // Write via host (simulating what virtio-fs does)
            std::fs::write(dir.join("persist.txt"), "survived").unwrap();
        }

        // Instance 2: new VirtioFs on same directory (simulates restore)
        {
            let mut fs = VirtioFs::new(12, "test", dir.to_str().unwrap());
            let init_body = FuseInitIn {
                major: 7, minor: 31, max_readahead: 65536, flags: 0,
            };
            fs.handle_fuse_request(&fuse_request(FUSE_INIT, 1, 0, as_bytes(&init_body)));

            // LOOKUP should find the file
            let resp = fs.handle_fuse_request(&fuse_request(FUSE_LOOKUP, 2, 1, b"persist.txt\0"));
            assert_eq!(response_error(&resp), 0, "file should survive instance restart");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
