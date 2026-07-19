//! Fixture directory scanner.
//!
//! [`load_fixtures`] walks a fixture-root directory (typically
//! `spec/conformance/fixtures/`) one level deep. Every subdirectory is
//! a *category* — its name is what the runner uses to derive the
//! deterministic-seed signer when a `<name>.trust-store.toml` sibling
//! is absent.
//!
//! For each `<name>.fc` inside a category subdirectory, the loader
//! looks for two siblings:
//!
//! * `<name>.expected.toml` — required. Absence surfaces as
//!   [`crate::ConformanceError::MissingExpectedSideCar`].
//! * `<name>.trust-store.toml` — optional. Absence triggers the
//!   category-default snapshot via
//!   [`crate::TrustStoreSnapshot::for_category`].
//!
//! The output vector is sorted by `(category, name)` so runs are
//! deterministic regardless of the underlying filesystem's read
//! order.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::ConformanceError;
use crate::expected::ExpectedOutcome;
use crate::trust_store::{self, TrustStoreSnapshot};

/// One loaded fixture — envelope bytes plus expected outcome and
/// optional trust-store side-car.
#[derive(Debug, Clone)]
pub struct Fixture {
    /// Fixture stem, e.g. `"allow"` for `verify/allow.fc`.
    pub name: String,
    /// Category name, i.e. the parent-directory name
    /// (e.g. `"verify"`, `"delegation"`).
    pub category: String,
    /// Raw envelope bytes read verbatim from `<name>.fc`.
    pub envelope: Vec<u8>,
    /// Expected outcome parsed from `<name>.expected.toml`.
    pub expected: ExpectedOutcome,
    /// Trust-store snapshot — either parsed from
    /// `<name>.trust-store.toml` or the category default.
    pub trust_store: TrustStoreSnapshot,
    /// Path of the envelope file (`<category>/<name>.fc`), retained
    /// verbatim so the diff engine can name the fixture in error
    /// messages.
    pub envelope_path: PathBuf,
}

impl Fixture {
    /// Human-readable fixture identifier, e.g. `"verify/allow"`.
    pub fn qualified_name(&self) -> String {
        format!("{}/{}", self.category, self.name)
    }
}

/// Load every fixture under `fixtures_dir`.
///
/// See the module docs for the exact directory layout.
pub fn load_fixtures(fixtures_dir: &Path) -> Result<Vec<Fixture>, ConformanceError> {
    let mut fixtures = Vec::new();
    let entries = fs::read_dir(fixtures_dir).map_err(|e| ConformanceError::Io {
        path: PathBuf::from(fixtures_dir),
        source: e,
    })?;
    let mut category_dirs: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| ConformanceError::Io {
            path: PathBuf::from(fixtures_dir),
            source: e,
        })?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(|e| ConformanceError::Io {
            path: path.clone(),
            source: e,
        })?;
        if file_type.is_dir() {
            category_dirs.push(path);
        }
    }
    category_dirs.sort();
    for category_dir in category_dirs {
        let category = category_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        collect_from_category(&category_dir, &category, &mut fixtures)?;
    }
    fixtures.sort_by(|a, b| {
        a.category
            .cmp(&b.category)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(fixtures)
}

fn collect_from_category(
    dir: &Path,
    category: &str,
    fixtures: &mut Vec<Fixture>,
) -> Result<(), ConformanceError> {
    let entries = fs::read_dir(dir).map_err(|e| ConformanceError::Io {
        path: PathBuf::from(dir),
        source: e,
    })?;
    let mut envelope_paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| ConformanceError::Io {
            path: PathBuf::from(dir),
            source: e,
        })?;
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some("fc") {
            envelope_paths.push(path);
        }
    }
    envelope_paths.sort();
    for envelope_path in envelope_paths {
        fixtures.push(load_one(&envelope_path, category)?);
    }
    Ok(())
}

fn load_one(envelope_path: &Path, category: &str) -> Result<Fixture, ConformanceError> {
    let stem = envelope_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let envelope = fs::read(envelope_path).map_err(|e| ConformanceError::Io {
        path: PathBuf::from(envelope_path),
        source: e,
    })?;
    let expected_path = envelope_path.with_extension("expected.toml");
    if !expected_path.exists() {
        return Err(ConformanceError::MissingExpectedSideCar {
            envelope: PathBuf::from(envelope_path),
            expected: expected_path,
        });
    }
    let expected = load_expected(&expected_path)?;
    let trust_path = envelope_path.with_extension("trust-store.toml");
    let trust_store = if trust_path.exists() {
        trust_store::load_side_car(&trust_path)?
    } else {
        TrustStoreSnapshot::for_category(category, category_seed_byte(category))
    };
    Ok(Fixture {
        name: stem,
        category: category.to_string(),
        envelope,
        expected,
        trust_store,
        envelope_path: PathBuf::from(envelope_path),
    })
}

fn load_expected(path: &Path) -> Result<ExpectedOutcome, ConformanceError> {
    let text = std::fs::read_to_string(path).map_err(|e| ConformanceError::Io {
        path: PathBuf::from(path),
        source: e,
    })?;
    let expected: ExpectedOutcome =
        toml::from_str(&text).map_err(|e| ConformanceError::ExpectedParse {
            path: PathBuf::from(path),
            source: e,
        })?;
    match (&expected.verification, &expected.error) {
        (Some(_), Some(_)) => Err(ConformanceError::ExpectedAmbiguousOutcome {
            path: PathBuf::from(path),
        }),
        (None, None) => Err(ConformanceError::ExpectedMissingOutcome {
            path: PathBuf::from(path),
        }),
        _ => Ok(expected),
    }
}

/// Deterministic seed byte assigned to each fixture category. The
/// mapping is the shared FC-0023 convention. Categories not listed
/// here get `0x00` — the default snapshot then carries `[0xFC, 0x00,
/// …]` which every agent recognises as "unpinned".
fn category_seed_byte(category: &str) -> u8 {
    match category {
        "verify" => 0x01,
        "signatures" => 0x02,
        "multi_signer" => 0x03,
        "delegation" => 0x04,
        "timing" => 0x05,
        "phase6_produce" => 0x06,
        "phase6_explain" => 0x07,
        "phase6_delegate" => 0x08,
        "phase6_authorize" => 0x09,
        "grants" => 0x0a,
        "constraints" => 0x0b,
        "attributes" => 0x0c,
        "parity" => 0x0d,
        _ => 0x00,
    }
}
