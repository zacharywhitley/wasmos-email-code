//! ADR-0035 Phase-4 workspace vocabulary.
//!
//! A workspace is the filesystem view a capability's command runs
//! against. It has:
//!
//! - a stable **id** (per project / lease boundary),
//! - a **generation** that content-addresses the current snapshot
//!   of the source tree so a worker can prove it ran against a
//!   specific state,
//! - a split into five logical **namespaces** (brief §17) — each
//!   namespace has its own persistence + sharing policy.
//!
//! The [`Workspace`] trait is what a provider receives at
//! `execute` time (Phase 4+). The Phase-1 LocalProvider doesn't
//! use it yet; a follow-on wires the capability -> workspace ->
//! provider path.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Stable per-tenant / per-project workspace handle. The id is a
/// slug the capability chose; collisions across unrelated tenants
/// must be prevented by whatever creates the id (not this crate).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WorkspaceId(pub String);

impl WorkspaceId {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for WorkspaceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Content-addressed generation identifier. The content hash is
/// computed by [`Generation::compute`] from a manifest-style stream
/// of (relative_path, blob_sha256) tuples — the hash commutes with
/// path order (sorted internally) so independent clients compute
/// the same id for the same tree.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Generation(pub String);

impl Generation {
    /// Build a generation hash from (path, blob-hash) manifest
    /// entries. The input order does not matter — we sort before
    /// hashing.
    pub fn compute<I, P, S>(entries: I) -> Self
    where
        I: IntoIterator<Item = (P, S)>,
        P: AsRef<str>,
        S: AsRef<str>,
    {
        let mut sorted: Vec<(String, String)> = entries
            .into_iter()
            .map(|(p, s)| (p.as_ref().to_string(), s.as_ref().to_string()))
            .collect();
        sorted.sort();
        let mut hasher = Sha256::new();
        for (p, s) in &sorted {
            hasher.update(p.as_bytes());
            hasher.update(b"\0");
            hasher.update(s.as_bytes());
            hasher.update(b"\n");
        }
        Self(format!("sha256:{}", hex(hasher.finalize().as_slice())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Generation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Namespace split per brief §17. Each namespace has distinct
/// persistence + sharing semantics.
///
/// - `Workspace`: project source. Read/write. Mutations propagate
///   back into the source generation (so `cargo fmt`, `cargo fix`,
///   `build.rs`-generated files survive).
/// - `Target`: build artifacts. Persistent per workspace × profile
///   if the capability opts in.
/// - `CargoRegistry`: cargo registry + Git cache. Content-addressed
///   and shareable across tenants for immutable public sources.
/// - `CompilerCache`: sccache or equivalent. Content-addressed and
///   shareable with the same restrictions as `CargoRegistry`.
/// - `Tmp`: ephemeral; destroyed with the lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Namespace {
    Workspace,
    Target,
    CargoRegistry,
    CompilerCache,
    Tmp,
}

impl Namespace {
    /// Guest-side path convention. Providers may map these to
    /// backend-specific host paths.
    pub fn guest_path(&self) -> &'static str {
        match self {
            Namespace::Workspace => "/workspace",
            Namespace::Target => "/target",
            Namespace::CargoRegistry => "/cache/cargo",
            Namespace::CompilerCache => "/cache/compiler",
            Namespace::Tmp => "/tmp",
        }
    }
    pub fn all() -> &'static [Namespace] {
        &[
            Namespace::Workspace,
            Namespace::Target,
            Namespace::CargoRegistry,
            Namespace::CompilerCache,
            Namespace::Tmp,
        ]
    }
}

#[derive(Debug, Error)]
pub enum WorkspaceError {
    #[error("workspace {id}: generation {gen} unknown")]
    UnknownGeneration { id: WorkspaceId, gen: Generation },
    #[error("workspace {id}: namespace {ns:?} not materialized")]
    UnmaterializedNamespace { id: WorkspaceId, ns: Namespace },
    #[error("workspace io: {0}")]
    Io(#[from] std::io::Error),
    #[error("workspace: {0}")]
    Other(String),
}

/// What a provider sees when it runs an invocation. A Workspace
/// handle is scoped to one lease; dropping it does NOT destroy the
/// underlying storage (`close` + policy do).
#[async_trait]
pub trait Workspace: Send + Sync {
    fn id(&self) -> &WorkspaceId;

    /// The generation this workspace was materialized at. Mutations
    /// since materialization land in a child generation on `commit`.
    fn generation(&self) -> &Generation;

    /// Resolve a namespace to a host filesystem path the worker
    /// can bind-mount / chroot / pass as cwd.
    async fn namespace_path(
        &self,
        ns: Namespace,
    ) -> Result<PathBuf, WorkspaceError>;

    /// Commit any mutations under `/workspace` back to a new
    /// generation. Returns the new generation. If nothing changed,
    /// returns the current generation unchanged.
    async fn commit_workspace(&self) -> Result<Generation, WorkspaceError>;
}

/// Local-filesystem backend. Everything materializes under
/// `root/<workspace_id>/<namespace>`; generations are directories
/// named by their hash. No sync; a provider running on the same
/// host just points its cwd at the resolved path.
pub struct LocalWorkspace {
    id: WorkspaceId,
    generation: Generation,
    root: PathBuf,
}

impl LocalWorkspace {
    pub async fn open(
        id: WorkspaceId,
        root: PathBuf,
        generation: Generation,
    ) -> Result<Arc<Self>, WorkspaceError> {
        for ns in Namespace::all() {
            let p = Self::ns_dir(&root, &id, &generation, *ns);
            tokio::fs::create_dir_all(&p).await?;
        }
        tracing::debug!(
            workspace = %id,
            generation = %generation,
            root = %root.display(),
            "LocalWorkspace: materialized namespaces",
        );
        Ok(Arc::new(Self {
            id,
            generation,
            root,
        }))
    }

    fn ns_dir(
        root: &Path,
        id: &WorkspaceId,
        gen: &Generation,
        ns: Namespace,
    ) -> PathBuf {
        let gen_slug = gen.as_str().replace(':', "_");
        root.join(id.as_str())
            .join(&gen_slug)
            .join(match ns {
                Namespace::Workspace => "workspace",
                Namespace::Target => "target",
                Namespace::CargoRegistry => "cache-cargo",
                Namespace::CompilerCache => "cache-compiler",
                Namespace::Tmp => "tmp",
            })
    }

    /// Materialize `/workspace` by copying `source` into the
    /// workspace namespace. Only used when the capability doesn't
    /// already have the source laid out at the right generation
    /// path. Phase 1 LocalProvider doesn't need this; later remote
    /// providers do.
    pub async fn seed_workspace(
        &self,
        source: &Path,
    ) -> Result<(), WorkspaceError> {
        let dst = Self::ns_dir(
            &self.root,
            &self.id,
            &self.generation,
            Namespace::Workspace,
        );
        copy_dir_all(source, &dst).await?;
        tracing::debug!(
            workspace = %self.id,
            source = %source.display(),
            dst = %dst.display(),
            "seed_workspace: copied source",
        );
        Ok(())
    }
}

#[async_trait]
impl Workspace for LocalWorkspace {
    fn id(&self) -> &WorkspaceId {
        &self.id
    }
    fn generation(&self) -> &Generation {
        &self.generation
    }
    async fn namespace_path(
        &self,
        ns: Namespace,
    ) -> Result<PathBuf, WorkspaceError> {
        Ok(Self::ns_dir(&self.root, &self.id, &self.generation, ns))
    }
    async fn commit_workspace(&self) -> Result<Generation, WorkspaceError> {
        let ws = Self::ns_dir(
            &self.root,
            &self.id,
            &self.generation,
            Namespace::Workspace,
        );
        let new_gen = scan_directory(&ws).await?;
        if new_gen == self.generation {
            tracing::debug!(
                workspace = %self.id,
                generation = %new_gen,
                "commit_workspace: no change",
            );
            return Ok(new_gen);
        }
        tracing::info!(
            workspace = %self.id,
            from = %self.generation,
            to = %new_gen,
            "commit_workspace: generation advanced",
        );
        Ok(new_gen)
    }
}

async fn scan_directory(root: &Path) -> Result<Generation, WorkspaceError> {
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let mut rd = tokio::fs::read_dir(&dir).await?;
        while let Some(e) = rd.next_entry().await? {
            let p = e.path();
            let md = e.metadata().await?;
            if md.is_dir() {
                stack.push(p);
                continue;
            }
            let rel = p
                .strip_prefix(root)
                .map(|r| r.to_string_lossy().to_string())
                .unwrap_or_else(|_| p.to_string_lossy().to_string());
            let content = tokio::fs::read(&p).await?;
            let mut h = Sha256::new();
            h.update(&content);
            let blob = format!("sha256:{}", hex(h.finalize().as_slice()));
            entries.push((rel, blob));
        }
    }
    Ok(Generation::compute(entries))
}

fn copy_dir_all<'a>(
    src: &'a Path,
    dst: &'a Path,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<(), WorkspaceError>> + Send + 'a>,
> {
    Box::pin(async move {
        tokio::fs::create_dir_all(dst).await?;
        let mut rd = tokio::fs::read_dir(src).await?;
        while let Some(e) = rd.next_entry().await? {
            let md = e.metadata().await?;
            let dst_path = dst.join(e.file_name());
            if md.is_dir() {
                copy_dir_all(&e.path(), &dst_path).await?;
            } else {
                tokio::fs::copy(e.path(), &dst_path).await?;
            }
        }
        Ok(())
    })
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_hash_is_order_insensitive() {
        let g1 = Generation::compute(vec![
            ("a.rs", "sha256:aaa"),
            ("b.rs", "sha256:bbb"),
        ]);
        let g2 = Generation::compute(vec![
            ("b.rs", "sha256:bbb"),
            ("a.rs", "sha256:aaa"),
        ]);
        assert_eq!(g1, g2);
    }

    #[test]
    fn generation_hash_distinguishes_content() {
        let g1 = Generation::compute(vec![("a.rs", "sha256:aaa")]);
        let g2 = Generation::compute(vec![("a.rs", "sha256:bbb")]);
        assert_ne!(g1, g2);
    }

    #[test]
    fn namespace_guest_paths_are_stable() {
        assert_eq!(Namespace::Workspace.guest_path(), "/workspace");
        assert_eq!(Namespace::Target.guest_path(), "/target");
        assert_eq!(Namespace::CargoRegistry.guest_path(), "/cache/cargo");
        assert_eq!(Namespace::CompilerCache.guest_path(), "/cache/compiler");
        assert_eq!(Namespace::Tmp.guest_path(), "/tmp");
    }

    #[tokio::test]
    async fn local_workspace_materializes_namespaces() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = LocalWorkspace::open(
            WorkspaceId::new("test-ws"),
            tmp.path().to_path_buf(),
            Generation("sha256:000000".into()),
        )
        .await
        .unwrap();
        for ns in Namespace::all() {
            let p = ws.namespace_path(*ns).await.unwrap();
            assert!(p.exists(), "{:?} path should exist: {}", ns, p.display());
        }
    }

    #[tokio::test]
    async fn commit_detects_mutations() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = LocalWorkspace::open(
            WorkspaceId::new("test-ws"),
            tmp.path().to_path_buf(),
            Generation("sha256:000000".into()),
        )
        .await
        .unwrap();
        let wspath = ws.namespace_path(Namespace::Workspace).await.unwrap();
        tokio::fs::write(wspath.join("hello.txt"), b"hi").await.unwrap();
        let committed = ws.commit_workspace().await.unwrap();
        assert_ne!(&committed, ws.generation());
    }

    #[tokio::test]
    async fn commit_without_changes_returns_same_generation() {
        let tmp = tempfile::tempdir().unwrap();
        let gen = Generation::compute(Vec::<(&str, &str)>::new());
        let ws = LocalWorkspace::open(
            WorkspaceId::new("test-ws"),
            tmp.path().to_path_buf(),
            gen.clone(),
        )
        .await
        .unwrap();
        let committed = ws.commit_workspace().await.unwrap();
        assert_eq!(committed, gen);
    }
}
