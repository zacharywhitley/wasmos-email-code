//! Pluggable device backend for the imported `tegmentum:tpm/device` interface.
//!
//! The engine owns a `Box<dyn DeviceHandler>`. Ship the `LinuxTpmDevice`
//! default handler for `/dev/tpmrm0`; implement the trait yourself to plug in
//! swtpm sockets, Windows TBS, macOS shims, or a fake for tests.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// TPM 2.0 result code returned for any host-side I/O failure that has no
/// direct TPM equivalent. TPM_RC_FAILURE = 0x101.
pub const TPM_RC_FAILURE: u32 = 0x0000_0101;

/// TPM_RC_INITIALIZE (0x100) — device was not opened before use.
pub const TPM_RC_INITIALIZE: u32 = 0x0000_0100;

/// Host-side implementation of the `tegmentum:tpm/device` interface.
///
/// The guest component calls `open` during `lifecycle.init`, then `send` for
/// each TPM command it forwards, then `close` during `lifecycle.terminate`.
pub trait DeviceHandler: Send {
    /// Open the underlying TPM device.
    fn open(&mut self) -> Result<(), u32>;

    /// Write a full TPM command and read back the full response.
    fn send(&mut self, command: &[u8]) -> Result<Vec<u8>, u32>;

    /// Release the underlying TPM device.
    fn close(&mut self);
}

/// Default handler talking to a Linux TPM character device (typically
/// `/dev/tpmrm0`, the kernel resource manager).
pub struct LinuxTpmDevice {
    path: PathBuf,
    /// Response buffer size. 4096 matches the standard TPM 2.0
    /// `TPM_PT_MAX_RESPONSE_SIZE`; grow if the target device supports more.
    response_capacity: usize,
    file: Option<File>,
}

impl LinuxTpmDevice {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            response_capacity: 4096,
            file: None,
        }
    }

    /// The kernel-mediated resource manager. Recommended for userspace.
    pub fn resource_manager() -> Self {
        Self::new("/dev/tpmrm0")
    }

    /// Raw character device. Caller must manage transient handles.
    pub fn raw() -> Self {
        Self::new("/dev/tpm0")
    }

    /// Adjust the read buffer size used to receive each response.
    pub fn with_response_capacity(mut self, cap: usize) -> Self {
        self.response_capacity = cap;
        self
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl DeviceHandler for LinuxTpmDevice {
    fn open(&mut self) -> Result<(), u32> {
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.path())
            .map_err(|_| TPM_RC_FAILURE)?;
        self.file = Some(f);
        Ok(())
    }

    fn send(&mut self, command: &[u8]) -> Result<Vec<u8>, u32> {
        let file = self.file.as_mut().ok_or(TPM_RC_INITIALIZE)?;
        // The Linux TPM char driver requires a single write() with the full
        // command, then a single read() for the response.
        file.write_all(command).map_err(|_| TPM_RC_FAILURE)?;
        let mut buf = vec![0u8; self.response_capacity];
        let n = file.read(&mut buf).map_err(|_| TPM_RC_FAILURE)?;
        buf.truncate(n);
        Ok(buf)
    }

    fn close(&mut self) {
        self.file = None;
    }
}
