//! The [`SnapshotStore`] trait.

use crate::error::SnapshotError;
use crate::key::SnapshotKey;
use crate::types::Snapshot;

/// Persist and retrieve [`Snapshot`]s keyed by [`SnapshotKey`].
///
/// Implementations must be safe for concurrent reads. Writes
/// under the same key are last-writer-wins; callers coordinating
/// simultaneous rebuilds of the same snapshot should serialize at
/// their layer.
///
/// Every method's `Ok(...)` value is authoritative: `get`
/// returning `Ok(None)` means the store does not have the key,
/// which is materially different from `Err(...)` (I/O or codec
/// failure that the caller may want to retry or report).
pub trait SnapshotStore {
    /// Fetch a snapshot. `Ok(None)` on miss.
    ///
    /// # Errors
    ///
    /// [`SnapshotError::Io`] or [`SnapshotError::Json`] on
    /// underlying storage or decode failure. Callers may treat
    /// these as "cache miss and please rebuild" — the snapshot is
    /// an accelerator, not a source of truth.
    fn get(&self, key: &SnapshotKey) -> Result<Option<Snapshot>, SnapshotError>;

    /// Store a snapshot. Replaces any existing entry for `key`.
    ///
    /// # Errors
    ///
    /// [`SnapshotError::Io`] or [`SnapshotError::Json`].
    fn put(&self, key: &SnapshotKey, snapshot: &Snapshot) -> Result<(), SnapshotError>;

    /// Delete a snapshot. No-op when the key was already absent.
    ///
    /// # Errors
    ///
    /// [`SnapshotError::Io`].
    fn delete(&self, key: &SnapshotKey) -> Result<(), SnapshotError>;
}
