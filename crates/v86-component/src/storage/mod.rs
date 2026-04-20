//! Storage Boundary — S0.1.
//!
//! Separates machine execution from disk/image persistence,
//! snapshotting, lineage, and distribution.
//!
//! ## Architecture
//!
//! Two layers:
//!
//! **Runtime layer** (emulator-facing):
//! - [`BlockDevice`] trait — read/write/flush/geometry
//! - [`OverlayBlockDevice`] — composed parent + writable overlay
//! - [`MemoryBlockDevice`] — simple in-memory backing
//!
//! **Control plane layer** (persistence/identity):
//! - [`BlobStore`] — content-addressed immutable chunk storage
//! - [`OverlayManager`] — overlay lifecycle + snapshot commit
//! - Types: [`ImageManifest`], [`StorageSnapshotManifest`],
//!   [`OverlayState`], [`ObjectDescriptor`]
//!
//! The emulator only sees [`BlockDevice`].  Everything about
//! persistence, identity, lineage, and distribution is behind
//! the control plane interfaces.

pub mod blob_store;
pub mod block_device;
pub mod file_device;
pub mod ide_adapter;
pub mod image_import;
pub mod overlay;
pub mod overlay_manager;
pub mod types;

pub use blob_store::{digest_of, BlobStore, MemoryBlobStore};
pub use block_device::{BlockDevice, MemoryBlockDevice};
pub use file_device::{FileBlockDevice, realize_volume, reset_volume, volume_store_dir};
pub use ide_adapter::{install_storage_device, IdeStorageAdapter, StorageOrchestrator};
pub use overlay::OverlayBlockDevice;
pub use image_import::{import_raw_image, load_image_from_store};
pub use overlay_manager::OverlayManager;
pub use types::*;
