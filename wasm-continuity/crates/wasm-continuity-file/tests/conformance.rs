//! [`wasm_continuity_conformance`] fixture and runner for
//! [`FileResourceProfile`].
//!
//! Seeds a file in a shared [`InMemoryFileStore`] so the profile can
//! digest it during freeze and rediscover it during restore. The fresh
//! destination profile is deliberately constructed against the *same*
//! store `Arc` as the source, modelling the real-world round-trip: the
//! file profile promises "the file exists at the same path with the
//! same digest on the destination filesystem" — sharing the store is
//! the in-process analogue of that promise.

use std::sync::Arc;

use wasm_continuity::ResourceProfile;
use wasm_continuity_conformance::{assert_conformant, ProfileFixture};
use wasm_continuity_file::{FileResourceProfile, InMemoryFileStore};

const SEEDED_PATH: &str = "/conformance/seeded.bin";
const SEEDED_CONTENT: &[u8] = b"conformance-seed";

struct FileFixture {
    store: Arc<InMemoryFileStore>,
    profile: FileResourceProfile,
}

impl FileFixture {
    fn new() -> Self {
        let store = Arc::new(InMemoryFileStore::new());
        let profile = FileResourceProfile::new(Arc::clone(&store));
        Self { store, profile }
    }
}

impl ProfileFixture for FileFixture {
    fn profile(&self) -> &dyn ResourceProfile {
        &self.profile
    }

    fn seed_valid_resource(&self) -> String {
        self.store.write(SEEDED_PATH, SEEDED_CONTENT.to_vec());
        SEEDED_PATH.to_owned()
    }

    // seed_valid_effect intentionally left at the default `None` — the
    // file profile has no effect journal.

    fn fresh_destination_profile(&self) -> Option<Box<dyn ResourceProfile + Send + Sync>> {
        // Share the store: a file profile round-trips only when the
        // destination filesystem has the same file at the same path with
        // matching content. Cloning the `Arc` models that.
        Some(Box::new(FileResourceProfile::new(Arc::clone(&self.store))))
    }
}

#[test]
fn profile_is_conformant() {
    assert_conformant(&FileFixture::new());
}
