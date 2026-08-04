//! Read-only `wasi:filesystem/{types, preopens}` host impl over an
//! `object_store::ObjectStore` (Option A of `Backend::register`).
//!
//! Every registered `--preopen s3ro:<mount>:<uri>` materializes as one
//! preopened directory whose `Descriptor` resource dispatches read ops to
//! the wrapped ObjectStore. Writes trap through the `WriteTrappingObjectStore`
//! wrapper the store is already wrapped in -- the impl surfaces the trap as
//! `ErrorCode::NotPermitted` (EROFS-shaped) to the guest.
//!
//! # Model
//!
//! ObjectStore has no directory objects, only keys with `/` in them. We
//! synthesize directory descriptors on demand:
//!   * A key that exists literally (found via `head`) is a `RegularFile`.
//!   * A prefix with any child key is a `Directory`.
//!   * Nothing found → `NoEntry`.
//!
//! `readdir` uses `list_with_delimiter` to enumerate immediate children.
//! Symlinks / special files aren't representable in an ObjectStore, so those
//! ops return `Unsupported`.

use std::sync::Arc;

use object_store::path::Path as OsPath;
use object_store::{GetOptions, GetRange, ObjectStore, ObjectStoreExt};
use wasmtime::component::Resource;
use wasmtime::component::ResourceTable;

use super::read_only::WriteTrappingObjectStore;

// Bindgen for `wasi:filesystem/{types, preopens}` -- HOST side. `with:` maps
// the two resource types to our host state, and shares io/streams + wall-clock
// with wasmtime-wasi so preopens returned here compose with any consumer that
// also uses wasmtime-wasi's other interfaces.
wasmtime::component::bindgen!({
    path: "wit",
    world: "fs-provider-ro",
    imports: { default: async },
    require_store_data_send: true,
    with: {
        "wasi:io/error": wasmtime_wasi::p2::bindings::io::error,
        "wasi:io/poll": wasmtime_wasi::p2::bindings::io::poll,
        "wasi:io/streams": wasmtime_wasi::p2::bindings::io::streams,
        "wasi:clocks/wall-clock": wasmtime_wasi::p2::bindings::clocks::wall_clock,
        "wasi:filesystem/types.descriptor": RoDescriptor,
        "wasi:filesystem/types.directory-entry-stream": RoDirStream,
    },
});

use wasi::filesystem::preopens as wp;
use wasi::filesystem::types as wt;

/// One registered s3ro preopen. Held in `HostState` under
/// `Backend::ReadOnlyObjectStore`; the preopens impl iterates these and
/// synthesizes root descriptors for each.
#[derive(Clone)]
pub struct RoMount {
    /// The wasi-guest-visible mount path (e.g. `/mnt/ro`). Purely a label;
    /// no `/`-normalization is enforced -- CLI parses ensures it's non-empty.
    pub mount_path: String,
    /// Read-only view of an underlying `ObjectStore` (writes trap).
    pub store: Arc<WriteTrappingObjectStore>,
    /// Optional key prefix under which THIS mount lives. `Some("data")`
    /// makes the mount root correspond to `data/` in the store; children
    /// like `foo/bar` resolve to `data/foo/bar`.
    pub prefix: Option<OsPath>,
}

/// One live `Descriptor` resource in the ResourceTable. Cloneable so
/// `open-at` can fork a child descriptor cheaply.
#[derive(Clone)]
pub struct RoDescriptor {
    /// The mount this descriptor was opened against. Shared `Arc<Store>` +
    /// prefix + mount-path label all live here.
    pub mount: Arc<RoMount>,
    /// Guest-visible path RELATIVE to `mount.mount_path`, with no leading
    /// or trailing slash. The mount root itself is an empty vec.
    pub sub_components: Vec<String>,
    /// Kind of thing this descriptor names. Cached from open resolution so
    /// per-method stat calls don't re-`head` on every access.
    pub kind: RoKind,
}

/// What a resolved descriptor points at.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RoKind {
    /// A concrete key that exists in the object store.
    File,
    /// A prefix that has at least one child, or the mount root.
    Directory,
}

/// A materialized `read-directory` result, consumed one entry at a time.
pub struct RoDirStream {
    pub entries: std::cell::RefCell<std::collections::VecDeque<wt::DirectoryEntry>>,
}

/// Host state slot for the read-only preopens. Every consumer of the
/// generated `Host` traits needs a way to reach the registered mounts + a
/// mutable `ResourceTable` for push/get/delete of the descriptor / dir-stream
/// resources.
///
/// Concrete `HostState` types (e.g. `crate::state::HostState<O>`) hold one of
/// these and forward the trait impls through an accessor -- see
/// `RoFsAccess`.
#[derive(Default, Clone)]
pub struct RoFsRegistry {
    pub mounts: Vec<Arc<RoMount>>,
}

impl RoFsRegistry {
    pub fn new() -> Self {
        Self { mounts: Vec::new() }
    }

    pub fn register(&mut self, mount: RoMount) {
        self.mounts.push(Arc::new(mount));
    }

    pub fn is_empty(&self) -> bool {
        self.mounts.is_empty()
    }
}

/// Sidecar accessor for anything that wants to implement the `Host` traits.
/// A HostState provides `&mut self.table` and `&self.ro_registry` through
/// this trait so the impls in this file can be blanket-implemented against it.
pub trait RoFsAccess {
    fn table(&mut self) -> &mut ResourceTable;
    fn ro_registry(&self) -> &RoFsRegistry;
}

// Helper: full ObjectStore path for a descriptor's subpath.
fn full_os_path(desc: &RoDescriptor, extra: &[&str]) -> OsPath {
    let mut p = String::new();
    if let Some(pre) = desc.mount.prefix.as_ref() {
        p.push_str(pre.as_ref());
    }
    for c in &desc.sub_components {
        if !p.is_empty() {
            p.push('/');
        }
        p.push_str(c);
    }
    for c in extra {
        if !p.is_empty() {
            p.push('/');
        }
        p.push_str(c);
    }
    OsPath::from(p)
}

// Normalize a relative-to-descriptor path into subpath components under the
// descriptor's mount root. Rejects paths that try to escape via `..`.
fn resolve_child(base: &[String], rel: &str) -> Result<Vec<String>, wt::ErrorCode> {
    let start_absolute = rel.starts_with('/');
    let mut out: Vec<String> = if start_absolute { Vec::new() } else { base.to_vec() };
    for comp in rel.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                if out.pop().is_none() {
                    return Err(wt::ErrorCode::NotPermitted);
                }
            }
            c => out.push(c.to_string()),
        }
    }
    Ok(out)
}

// Best-effort classification of a resolved subpath: File / Directory / not-found.
async fn classify(mount: &RoMount, sub: &[String]) -> Result<RoKind, wt::ErrorCode> {
    if sub.is_empty() {
        // Mount root is always Directory.
        return Ok(RoKind::Directory);
    }
    // Build the ObjectStore path once (borrowing pattern -- avoid re-alloc).
    let mut p = String::new();
    if let Some(pre) = mount.prefix.as_ref() {
        p.push_str(pre.as_ref());
    }
    for c in sub {
        if !p.is_empty() {
            p.push('/');
        }
        p.push_str(c);
    }
    let os_path = OsPath::from(p.clone());

    // First try HEAD as a file.
    match mount.store.head(&os_path).await {
        Ok(_) => return Ok(RoKind::File),
        Err(object_store::Error::NotFound { .. }) => {}
        Err(_) => return Err(wt::ErrorCode::Io),
    }

    // Otherwise, treat as a directory if there's any child key under `<p>/`.
    let dir_prefix = OsPath::from(format!("{p}/"));
    let listing = mount
        .store
        .list_with_delimiter(Some(&dir_prefix))
        .await
        .map_err(|_| wt::ErrorCode::Io)?;
    if listing.objects.is_empty() && listing.common_prefixes.is_empty() {
        Err(wt::ErrorCode::NoEntry)
    } else {
        Ok(RoKind::Directory)
    }
}

// Fallback timestamp when the object has no known last-modified.
fn zero_dt() -> wt::Datetime {
    wt::Datetime {
        seconds: 0,
        nanoseconds: 0,
    }
}

// Free-standing so we don't have to name the chrono type (object_store's
// last_modified is a chrono::DateTime<Utc> re-export).
fn meta_to_dt(m: &object_store::ObjectMeta) -> wt::Datetime {
    wt::Datetime {
        seconds: m.last_modified.timestamp().max(0) as u64,
        nanoseconds: m.last_modified.timestamp_subsec_nanos(),
    }
}

// Blanket impls for anything that grants us `RoFsAccess`. Concrete HostState
// types (e.g. `crate::state::HostState<O>`) implement `RoFsAccess` and then
// the `wt::Host*` / `wp::Host` trait impls come for free.

impl<O: crate::stats::ObjectStoreObserver> wp::Host for crate::state::HostState<O> {
    async fn get_directories(&mut self) -> Vec<(Resource<RoDescriptor>, String)> {
        // One preopen per registered s3ro mount, rooted at that mount's
        // ObjectStore prefix.
        let mounts: Vec<Arc<RoMount>> = self.ro_fs.mounts.clone();
        let mut out = Vec::with_capacity(mounts.len());
        for m in mounts {
            let mount_path = m.mount_path.clone();
            let d = RoDescriptor {
                mount: m,
                sub_components: Vec::new(),
                kind: RoKind::Directory,
            };
            let fd = self.table.push(d).expect("push RoDescriptor root");
            out.push((fd, mount_path));
        }
        out
    }
}

impl<O: crate::stats::ObjectStoreObserver> wt::Host for crate::state::HostState<O> {
    async fn filesystem_error_code(
        &mut self,
        _err: Resource<wasmtime::Error>,
    ) -> Option<wt::ErrorCode> {
        // We don't carry a structured FsError through stream errors -- report
        // none so the guest sees a generic stream failure.
        None
    }
}

impl<O: crate::stats::ObjectStoreObserver> wt::HostDescriptor for crate::state::HostState<O> {
    async fn get_type(
        &mut self,
        fd: Resource<RoDescriptor>,
    ) -> Result<wt::DescriptorType, wt::ErrorCode> {
        let d = self
            .table
            .get(&fd)
            .map_err(|_| wt::ErrorCode::BadDescriptor)?;
        Ok(match d.kind {
            RoKind::File => wt::DescriptorType::RegularFile,
            RoKind::Directory => wt::DescriptorType::Directory,
        })
    }

    async fn get_flags(
        &mut self,
        fd: Resource<RoDescriptor>,
    ) -> Result<wt::DescriptorFlags, wt::ErrorCode> {
        self.table
            .get(&fd)
            .map_err(|_| wt::ErrorCode::BadDescriptor)?;
        // Read-only always.
        Ok(wt::DescriptorFlags::READ)
    }

    async fn stat(
        &mut self,
        fd: Resource<RoDescriptor>,
    ) -> Result<wt::DescriptorStat, wt::ErrorCode> {
        let (mount, sub, kind) = {
            let d = self
                .table
                .get(&fd)
                .map_err(|_| wt::ErrorCode::BadDescriptor)?;
            (d.mount.clone(), d.sub_components.clone(), d.kind)
        };
        stat_impl(&mount, &sub, kind).await
    }

    async fn stat_at(
        &mut self,
        fd: Resource<RoDescriptor>,
        _path_flags: wt::PathFlags,
        path: String,
    ) -> Result<wt::DescriptorStat, wt::ErrorCode> {
        let (mount, base) = {
            let d = self
                .table
                .get(&fd)
                .map_err(|_| wt::ErrorCode::BadDescriptor)?;
            (d.mount.clone(), d.sub_components.clone())
        };
        let child = resolve_child(&base, &path)?;
        let kind = classify(&mount, &child).await?;
        stat_impl(&mount, &child, kind).await
    }

    async fn read(
        &mut self,
        fd: Resource<RoDescriptor>,
        length: u64,
        offset: u64,
    ) -> Result<(Vec<u8>, bool), wt::ErrorCode> {
        let (mount, sub, kind) = {
            let d = self
                .table
                .get(&fd)
                .map_err(|_| wt::ErrorCode::BadDescriptor)?;
            (d.mount.clone(), d.sub_components.clone(), d.kind)
        };
        if kind != RoKind::File {
            return Err(wt::ErrorCode::IsDirectory);
        }
        // Build the ObjectStore path.
        let mut p = String::new();
        if let Some(pre) = mount.prefix.as_ref() {
            p.push_str(pre.as_ref());
        }
        for c in &sub {
            if !p.is_empty() {
                p.push('/');
            }
            p.push_str(c);
        }
        let os_path = OsPath::from(p);
        // Cap the length -- WIT lets huge values through; refuse >16 MiB so a
        // bogus caller doesn't wedge us.
        let cap = length.min(16 * 1024 * 1024);
        let end = offset.saturating_add(cap);
        let opts = GetOptions {
            range: Some(GetRange::Bounded(offset..end)),
            ..Default::default()
        };
        let res = mount
            .store
            .get_opts(&os_path, opts)
            .await
            .map_err(|e| match e {
                object_store::Error::NotFound { .. } => wt::ErrorCode::NoEntry,
                _ => wt::ErrorCode::Io,
            })?;
        let bytes = res.bytes().await.map_err(|_| wt::ErrorCode::Io)?;
        let eof = (bytes.len() as u64) < cap;
        Ok((bytes.to_vec(), eof))
    }

    async fn write(
        &mut self,
        _fd: Resource<RoDescriptor>,
        _buffer: Vec<u8>,
        _offset: u64,
    ) -> Result<u64, wt::ErrorCode> {
        Err(wt::ErrorCode::NotPermitted)
    }

    async fn open_at(
        &mut self,
        fd: Resource<RoDescriptor>,
        _path_flags: wt::PathFlags,
        path: String,
        open_flags: wt::OpenFlags,
        _flags: wt::DescriptorFlags,
    ) -> Result<Resource<RoDescriptor>, wt::ErrorCode> {
        // Any op that would MUTATE the tree (create, exclusive-create,
        // truncate) is forbidden on a read-only mount.
        if open_flags.intersects(
            wt::OpenFlags::CREATE | wt::OpenFlags::EXCLUSIVE | wt::OpenFlags::TRUNCATE,
        ) {
            return Err(wt::ErrorCode::NotPermitted);
        }
        let (mount, base) = {
            let d = self
                .table
                .get(&fd)
                .map_err(|_| wt::ErrorCode::BadDescriptor)?;
            (d.mount.clone(), d.sub_components.clone())
        };
        let child = resolve_child(&base, &path)?;
        let kind = classify(&mount, &child).await?;
        // The DIRECTORY flag would require kind==Directory. We honor an
        // explicit `OpenFlags::DIRECTORY` request; a hint of File/Dir
        // otherwise comes from classify.
        if open_flags.contains(wt::OpenFlags::DIRECTORY) && kind != RoKind::Directory {
            return Err(wt::ErrorCode::NotDirectory);
        }
        let new_desc = RoDescriptor {
            mount,
            sub_components: child,
            kind,
        };
        self.table
            .push(new_desc)
            .map_err(|_| wt::ErrorCode::Overflow)
    }

    async fn read_directory(
        &mut self,
        fd: Resource<RoDescriptor>,
    ) -> Result<Resource<RoDirStream>, wt::ErrorCode> {
        let (mount, sub, kind) = {
            let d = self
                .table
                .get(&fd)
                .map_err(|_| wt::ErrorCode::BadDescriptor)?;
            (d.mount.clone(), d.sub_components.clone(), d.kind)
        };
        if kind != RoKind::Directory {
            return Err(wt::ErrorCode::NotDirectory);
        }
        // Prefix under the store to list. Trailing slash so
        // `list_with_delimiter` returns immediate children only.
        let mut p = String::new();
        if let Some(pre) = mount.prefix.as_ref() {
            p.push_str(pre.as_ref());
        }
        for c in &sub {
            if !p.is_empty() {
                p.push('/');
            }
            p.push_str(c);
        }
        let prefix = if p.is_empty() {
            None
        } else {
            Some(OsPath::from(format!("{p}/")))
        };
        let listing = mount
            .store
            .list_with_delimiter(prefix.as_ref())
            .await
            .map_err(|_| wt::ErrorCode::Io)?;
        let mut entries = std::collections::VecDeque::new();
        // Files (objects directly under the prefix).
        for obj in listing.objects {
            let full = obj.location.as_ref();
            if let Some(name) = full.rsplit('/').next() {
                entries.push_back(wt::DirectoryEntry {
                    name: name.to_string(),
                    type_: wt::DescriptorType::RegularFile,
                });
            }
        }
        // Sub-directories (common prefixes).
        for cp in listing.common_prefixes {
            let s = cp.as_ref();
            // s ends without trailing slash from object_store's model; take
            // the last segment.
            if let Some(name) = s.rsplit('/').next() {
                if !name.is_empty() {
                    entries.push_back(wt::DirectoryEntry {
                        name: name.to_string(),
                        type_: wt::DescriptorType::Directory,
                    });
                }
            }
        }
        let stream = RoDirStream {
            entries: std::cell::RefCell::new(entries),
        };
        self.table
            .push(stream)
            .map_err(|_| wt::ErrorCode::Overflow)
    }

    // ---- Streams: read via a MemoryInputPipe (buffered); writes trap ----

    async fn read_via_stream(
        &mut self,
        fd: Resource<RoDescriptor>,
        offset: u64,
    ) -> Result<Resource<wasmtime_wasi::p2::DynInputStream>, wt::ErrorCode> {
        let (mount, sub, kind) = {
            let d = self
                .table
                .get(&fd)
                .map_err(|_| wt::ErrorCode::BadDescriptor)?;
            (d.mount.clone(), d.sub_components.clone(), d.kind)
        };
        if kind != RoKind::File {
            return Err(wt::ErrorCode::IsDirectory);
        }
        let mut p = String::new();
        if let Some(pre) = mount.prefix.as_ref() {
            p.push_str(pre.as_ref());
        }
        for c in &sub {
            if !p.is_empty() {
                p.push('/');
            }
            p.push_str(c);
        }
        let os_path = OsPath::from(p);
        let opts = GetOptions {
            range: Some(GetRange::Bounded(offset..u64::MAX)),
            ..Default::default()
        };
        let bytes = match mount.store.get_opts(&os_path, opts).await {
            Ok(r) => r.bytes().await.map_err(|_| wt::ErrorCode::Io)?,
            Err(object_store::Error::NotFound { .. }) => return Err(wt::ErrorCode::NoEntry),
            Err(_) => return Err(wt::ErrorCode::Io),
        };
        let reader: wasmtime_wasi::p2::DynInputStream =
            Box::new(wasmtime_wasi::p2::pipe::MemoryInputPipe::new(bytes.to_vec()));
        self.table.push(reader).map_err(|_| wt::ErrorCode::Io)
    }

    async fn write_via_stream(
        &mut self,
        _fd: Resource<RoDescriptor>,
        _offset: u64,
    ) -> Result<Resource<wasmtime_wasi::p2::DynOutputStream>, wt::ErrorCode> {
        Err(wt::ErrorCode::NotPermitted)
    }

    async fn append_via_stream(
        &mut self,
        _fd: Resource<RoDescriptor>,
    ) -> Result<Resource<wasmtime_wasi::p2::DynOutputStream>, wt::ErrorCode> {
        Err(wt::ErrorCode::NotPermitted)
    }

    // ---- Trivial no-ops on read-only ----

    async fn advise(
        &mut self,
        _fd: Resource<RoDescriptor>,
        _offset: u64,
        _length: u64,
        _advice: wt::Advice,
    ) -> Result<(), wt::ErrorCode> {
        Ok(())
    }

    async fn sync(&mut self, _fd: Resource<RoDescriptor>) -> Result<(), wt::ErrorCode> {
        Ok(())
    }

    async fn sync_data(&mut self, _fd: Resource<RoDescriptor>) -> Result<(), wt::ErrorCode> {
        Ok(())
    }

    // ---- Mutating ops: all EROFS ----

    async fn set_size(
        &mut self,
        _fd: Resource<RoDescriptor>,
        _size: u64,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::NotPermitted)
    }

    async fn set_times(
        &mut self,
        _fd: Resource<RoDescriptor>,
        _atim: wt::NewTimestamp,
        _mtim: wt::NewTimestamp,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::NotPermitted)
    }

    async fn set_times_at(
        &mut self,
        _fd: Resource<RoDescriptor>,
        _path_flags: wt::PathFlags,
        _path: String,
        _atim: wt::NewTimestamp,
        _mtim: wt::NewTimestamp,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::NotPermitted)
    }

    async fn create_directory_at(
        &mut self,
        _fd: Resource<RoDescriptor>,
        _path: String,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::NotPermitted)
    }

    async fn link_at(
        &mut self,
        _fd: Resource<RoDescriptor>,
        _path_flags: wt::PathFlags,
        _src: String,
        _new_desc: Resource<RoDescriptor>,
        _dst: String,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::NotPermitted)
    }

    async fn remove_directory_at(
        &mut self,
        _fd: Resource<RoDescriptor>,
        _path: String,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::NotPermitted)
    }

    async fn rename_at(
        &mut self,
        _fd: Resource<RoDescriptor>,
        _src: String,
        _new_desc: Resource<RoDescriptor>,
        _dst: String,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::NotPermitted)
    }

    async fn symlink_at(
        &mut self,
        _fd: Resource<RoDescriptor>,
        _target: String,
        _path: String,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::NotPermitted)
    }

    async fn unlink_file_at(
        &mut self,
        _fd: Resource<RoDescriptor>,
        _path: String,
    ) -> Result<(), wt::ErrorCode> {
        Err(wt::ErrorCode::NotPermitted)
    }

    // ---- Symlink read: ObjectStore has no symlink concept ----

    async fn readlink_at(
        &mut self,
        _fd: Resource<RoDescriptor>,
        _path: String,
    ) -> Result<String, wt::ErrorCode> {
        Err(wt::ErrorCode::Invalid)
    }

    // ---- Identity + hashing ----

    async fn is_same_object(
        &mut self,
        a: Resource<RoDescriptor>,
        b: Resource<RoDescriptor>,
    ) -> bool {
        let da = self.table.get(&a).ok().cloned();
        let db = self.table.get(&b).ok().cloned();
        match (da, db) {
            (Some(da), Some(db)) => {
                Arc::ptr_eq(&da.mount, &db.mount) && da.sub_components == db.sub_components
            }
            _ => false,
        }
    }

    async fn metadata_hash(
        &mut self,
        fd: Resource<RoDescriptor>,
    ) -> Result<wt::MetadataHashValue, wt::ErrorCode> {
        let d = self
            .table
            .get(&fd)
            .map_err(|_| wt::ErrorCode::BadDescriptor)?;
        Ok(hash_desc(&d.mount.mount_path, &d.sub_components))
    }

    async fn metadata_hash_at(
        &mut self,
        fd: Resource<RoDescriptor>,
        _path_flags: wt::PathFlags,
        path: String,
    ) -> Result<wt::MetadataHashValue, wt::ErrorCode> {
        let (mount_path, base) = {
            let d = self
                .table
                .get(&fd)
                .map_err(|_| wt::ErrorCode::BadDescriptor)?;
            (d.mount.mount_path.clone(), d.sub_components.clone())
        };
        let sub = resolve_child(&base, &path)?;
        Ok(hash_desc(&mount_path, &sub))
    }

    // ---- Resource drop ----

    async fn drop(&mut self, rep: Resource<RoDescriptor>) -> wasmtime::Result<()> {
        self.table
            .delete(rep)
            .map(|_: RoDescriptor| ())
            .map_err(Into::into)
    }
}

// A stable metadata-hash: FxHash-ish over (mount, subpath). Deterministic
// across ops on the same object.
fn hash_desc(mount: &str, sub: &[String]) -> wt::MetadataHashValue {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut lo = DefaultHasher::new();
    mount.hash(&mut lo);
    sub.hash(&mut lo);
    let mut hi = DefaultHasher::new();
    "ro-fs".hash(&mut hi);
    mount.hash(&mut hi);
    wt::MetadataHashValue {
        lower: lo.finish(),
        upper: hi.finish(),
    }
}

impl<O: crate::stats::ObjectStoreObserver> wt::HostDirectoryEntryStream
    for crate::state::HostState<O>
{
    async fn read_directory_entry(
        &mut self,
        s: Resource<RoDirStream>,
    ) -> Result<Option<wt::DirectoryEntry>, wt::ErrorCode> {
        let stream = self
            .table
            .get(&s)
            .map_err(|_| wt::ErrorCode::BadDescriptor)?;
        Ok(stream.entries.borrow_mut().pop_front())
    }

    async fn drop(&mut self, rep: Resource<RoDirStream>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_: RoDirStream| ()).map_err(Into::into)
    }
}

// Free-standing helper so `stat` and `stat_at` share code without borrowing
// the resource table across an await point.
async fn stat_impl(
    mount: &Arc<RoMount>,
    sub: &[String],
    kind: RoKind,
) -> Result<wt::DescriptorStat, wt::ErrorCode> {
    match kind {
        RoKind::Directory => Ok(wt::DescriptorStat {
            type_: wt::DescriptorType::Directory,
            link_count: 1,
            size: 0,
            data_access_timestamp: Some(zero_dt()),
            data_modification_timestamp: Some(zero_dt()),
            status_change_timestamp: Some(zero_dt()),
        }),
        RoKind::File => {
            let mut p = String::new();
            if let Some(pre) = mount.prefix.as_ref() {
                p.push_str(pre.as_ref());
            }
            for c in sub {
                if !p.is_empty() {
                    p.push('/');
                }
                p.push_str(c);
            }
            let os_path = OsPath::from(p);
            let meta = mount
                .store
                .head(&os_path)
                .await
                .map_err(|e| match e {
                    object_store::Error::NotFound { .. } => wt::ErrorCode::NoEntry,
                    _ => wt::ErrorCode::Io,
                })?;
            let dt = meta_to_dt(&meta);
            Ok(wt::DescriptorStat {
                type_: wt::DescriptorType::RegularFile,
                link_count: 1,
                size: meta.size,
                data_access_timestamp: Some(dt),
                data_modification_timestamp: Some(dt),
                status_change_timestamp: Some(dt),
            })
        }
    }
}
