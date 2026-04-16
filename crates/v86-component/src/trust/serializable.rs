//! Snapshot-serializable trait — Phase S1 of the disk snapshot
//! subsystem.
//!
//! Every device that participates in snapshots implements
//! [`SnapshotSerializable`], declaring its kind, instance id,
//! and serialization version so the restore path can reject
//! incompatible state (snapshot subsystem spec §15).

// ----------------------------------------------------------------
// SnapshotSerializable
// ----------------------------------------------------------------

/// Trait for subsystems whose state can be captured to and
/// restored from a binary segment in a disk snapshot.
pub trait SnapshotSerializable {
    /// Stable device kind (e.g. `"pit"`, `"rtc"`, `"uart"`).
    fn kind(&self) -> &'static str;

    /// Instance identifier (e.g. `"pit"`, `"uart-com1"`).
    fn instance_id(&self) -> &str;

    /// Bump this when the binary layout changes incompatibly.
    fn serialization_version(&self) -> u32;

    /// Write the device's complete restorable state to `writer`.
    fn save_snapshot(
        &self,
        writer: &mut dyn std::io::Write,
    ) -> Result<(), SnapshotSerializeError>;

    /// Restore device state from a previously saved segment.
    fn load_snapshot(
        &mut self,
        reader: &mut dyn std::io::Read,
    ) -> Result<(), SnapshotSerializeError>;
}

// ----------------------------------------------------------------
// SnapshotSerializeError
// ----------------------------------------------------------------

#[derive(Debug)]
pub enum SnapshotSerializeError {
    Io(std::io::Error),
    VersionMismatch { expected: u32, found: u32 },
    DataCorrupt(String),
}

impl std::fmt::Display for SnapshotSerializeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "snapshot I/O error: {}", e),
            Self::VersionMismatch { expected, found } => {
                write!(
                    f,
                    "serialization version mismatch: expected {}, found {}",
                    expected, found,
                )
            }
            Self::DataCorrupt(msg) => write!(f, "corrupt snapshot data: {}", msg),
        }
    }
}

impl std::error::Error for SnapshotSerializeError {}

impl From<std::io::Error> for SnapshotSerializeError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeDevice {
        value: u32,
    }

    impl SnapshotSerializable for FakeDevice {
        fn kind(&self) -> &'static str {
            "fake"
        }
        fn instance_id(&self) -> &str {
            "fake-0"
        }
        fn serialization_version(&self) -> u32 {
            1
        }
        fn save_snapshot(
            &self,
            writer: &mut dyn std::io::Write,
        ) -> Result<(), SnapshotSerializeError> {
            writer.write_all(&self.serialization_version().to_le_bytes())?;
            writer.write_all(&self.value.to_le_bytes())?;
            Ok(())
        }
        fn load_snapshot(
            &mut self,
            reader: &mut dyn std::io::Read,
        ) -> Result<(), SnapshotSerializeError> {
            let mut ver = [0u8; 4];
            reader.read_exact(&mut ver)?;
            let ver = u32::from_le_bytes(ver);
            if ver != self.serialization_version() {
                return Err(SnapshotSerializeError::VersionMismatch {
                    expected: self.serialization_version(),
                    found: ver,
                });
            }
            let mut val = [0u8; 4];
            reader.read_exact(&mut val)?;
            self.value = u32::from_le_bytes(val);
            Ok(())
        }
    }

    #[test]
    fn fake_device_roundtrip() {
        let dev = FakeDevice { value: 42 };
        let mut buf = Vec::new();
        dev.save_snapshot(&mut buf).unwrap();
        assert_eq!(buf.len(), 8);

        let mut restored = FakeDevice { value: 0 };
        restored
            .load_snapshot(&mut buf.as_slice())
            .unwrap();
        assert_eq!(restored.value, 42);
    }

    #[test]
    fn version_mismatch_detected() {
        let dev = FakeDevice { value: 42 };
        let mut buf = Vec::new();
        dev.save_snapshot(&mut buf).unwrap();
        // Corrupt the version byte
        buf[0] = 99;
        let mut restored = FakeDevice { value: 0 };
        let err = restored
            .load_snapshot(&mut buf.as_slice())
            .unwrap_err();
        assert!(matches!(
            err,
            SnapshotSerializeError::VersionMismatch { .. }
        ));
    }
}
