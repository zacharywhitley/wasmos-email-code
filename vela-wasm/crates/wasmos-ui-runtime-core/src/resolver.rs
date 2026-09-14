//! Resolves `mount-request.component` strings into wasm-component bytes.
//!
//! Phase 1 ships only a filesystem-backed resolver: the ident is treated
//! as an absolute or working-directory-relative path. Content-addressed,
//! registry-backed, and wasmos-CM-backed resolvers are Phase 2+ concerns.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bytes::Bytes;

use crate::error::ResolveError;

/// A resolver knows how to turn a `mount-request.component` string
/// (content hash, package name, filesystem path — implementation
/// defined) into the raw bytes of a `.component.wasm`.
///
/// Implementations MUST be `Send + Sync` because the runtime shares a
/// single resolver across every session.
#[async_trait::async_trait]
pub trait ComponentResolver: Send + Sync {
    /// Resolve `ident` to component bytes. May do I/O.
    async fn resolve(&self, ident: &str) -> Result<Bytes, ResolveError>;
}

/// Minimal resolver: interprets `ident` as a filesystem path and reads
/// the file. Sufficient for Phase 1's counter example and Phase 2's
/// SSR renderer.
#[derive(Debug, Clone, Default)]
pub struct FilesystemResolver {
    /// Optional base directory. When set, relative idents resolve
    /// against this; absolute idents ignore it.
    base: Option<PathBuf>,
}

impl FilesystemResolver {
    #[must_use]
    pub fn new() -> Self {
        Self { base: None }
    }

    #[must_use]
    pub fn with_base(base: impl Into<PathBuf>) -> Self {
        Self { base: Some(base.into()) }
    }

    fn resolve_path(&self, ident: &str) -> PathBuf {
        let p = Path::new(ident);
        if p.is_absolute() {
            p.to_owned()
        } else if let Some(base) = &self.base {
            base.join(p)
        } else {
            p.to_owned()
        }
    }
}

#[async_trait::async_trait]
impl ComponentResolver for FilesystemResolver {
    async fn resolve(&self, ident: &str) -> Result<Bytes, ResolveError> {
        let path = self.resolve_path(ident);
        let bytes = tokio::fs::read(&path)
            .await
            .map_err(|e| ResolveError::new(format!("read {}: {e}", path.display())))?;
        Ok(Bytes::from(bytes))
    }
}

/// Convenience alias — the runtime always stores resolvers as `Arc<dyn>`.
pub type SharedResolver = Arc<dyn ComponentResolver>;
