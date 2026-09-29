//! Read-only `wasi:filesystem/{types, preopens}` host impl backed by an
//! `object_store::ObjectStore`. Serves `--preopen s3ro:<mount>:<uri>`.
//!
//! Model:
//! - `RoFsRegistry` holds N `RoMount` entries; each becomes ONE preopened
//!   directory `Resource<Descriptor>` served by `get_directories`.
//! - Descriptor state (root vs. subpath, mount id) lives in
//!   `HostState.ro_descriptors: HashMap<u32, RoDescriptorState>`.
//! - `read_directory` allocates a `DirectoryEntryStream` whose state is
//!   the list of entries + cursor.
//!
//! Read-only: mutating methods return `ErrorCode::NotPermitted`.
//! Streams: `*_via_stream` return `ErrorCode::Unsupported` — object-store
//! reads are chunk-size-bounded blocking round-trips through
//! `descriptor_read`, matching how `std::fs::File::read` decomposes on
//! a wasip2 target.

use std::collections::HashMap;
use std::sync::Arc;

use object_store::path::Path as OsPath;
use object_store::{GetOptions, ObjectStore};
use wasmos_runtime_api::{HostCallContext, HostImports, Resource, RuntimeError, RuntimeResult};

use crate::stats::ObjectStoreObserver;
use crate::state::HostState;
use crate::wasi_fs_ro_bindings::wasi::filesystem::{preopens, types};
use crate::wasi_fs_ro_bindings::{
    Advice, Descriptor, DescriptorFlags, DescriptorStat, DescriptorType, DirectoryEntry,
    DirectoryEntryStream, ErrorCode, Error as WasiError, MetadataHashValue, NewTimestamp,
    OpenFlags, PathFlags,
};

use super::read_only::WriteTrappingObjectStore;

/// One s3ro preopen: the guest-visible mount + the object-store prefix
/// each guest-relative path is joined onto.
pub struct RoMount {
    pub mount_path: String,
    pub store: Arc<WriteTrappingObjectStore>,
    pub prefix: Option<OsPath>,
}

/// Registry of s3ro preopens threaded through `HostState.ro_fs`.
#[derive(Default)]
pub struct RoFsRegistry {
    pub mounts: Vec<Arc<RoMount>>,
}

impl RoFsRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn is_empty(&self) -> bool {
        self.mounts.is_empty()
    }
    pub fn register(&mut self, mount: RoMount) {
        self.mounts.push(Arc::new(mount));
    }
}

/// Per-Descriptor state stored in `HostState.ro_descriptors` indexed by
/// `Resource<Descriptor>.handle()`.
pub struct RoDescriptorState {
    pub mount: Arc<RoMount>,
    /// Guest-relative path INSIDE the mount (never includes mount path).
    /// Empty string == the mount root.
    pub sub: String,
    /// `true` for a directory descriptor; `false` for a file. Determined
    /// at open-at time via existence check.
    pub is_dir: bool,
}

/// Per-DirectoryEntryStream state: pre-materialised entries + cursor.
pub struct RoDirEntryStreamState {
    pub entries: Vec<DirectoryEntry>,
    pub cursor: usize,
}

/// The provider impl. Registered against the wasi:filesystem/{types,
/// preopens} Host traits emitted by `wasi_fs_ro_bindings`.
pub struct WasiFsRoProvider<O: ObjectStoreObserver> {
    _marker: std::marker::PhantomData<fn() -> O>,
}

impl<O: ObjectStoreObserver> WasiFsRoProvider<O> {
    pub fn new() -> Self {
        Self { _marker: std::marker::PhantomData }
    }
}

impl<O: ObjectStoreObserver> Default for WasiFsRoProvider<O> {
    fn default() -> Self {
        Self::new()
    }
}

/// Register this provider on `imports`. Only bothers when the registry
/// is non-empty — otherwise the adapter's default WASI filesystem stays
/// in charge.
pub fn add_to_host_imports<O: ObjectStoreObserver + 'static>(
    imports: HostImports,
    provider: Arc<WasiFsRoProvider<O>>,
) -> HostImports {
    let imports = types::add_to_host_imports(imports, provider.clone());
    preopens::add_to_host_imports(imports, provider)
}

fn state<'a, O: ObjectStoreObserver + 'static>(
    ctx: &'a mut HostCallContext<'_>,
) -> RuntimeResult<&'a mut HostState<O>> {
    ctx.consumer_state::<HostState<O>>()
        .ok_or_else(|| RuntimeError::msg("wasi-fs-ro: consumer_state missing HostState<O>"))
}

/// Compose an object-store key from `mount.prefix + sub + path`.
fn compose_key(mount: &RoMount, sub: &str, path: &str) -> OsPath {
    let mut parts: Vec<String> = Vec::new();
    if let Some(p) = mount.prefix.as_ref() {
        for part in p.parts() {
            parts.push(part.as_ref().to_string());
        }
    }
    for seg in sub.split('/').filter(|s| !s.is_empty()) {
        parts.push(seg.to_string());
    }
    for seg in path.split('/').filter(|s| !s.is_empty()) {
        parts.push(seg.to_string());
    }
    OsPath::from_iter(parts)
}

fn join_sub(sub: &str, path: &str) -> String {
    let s = sub.trim_end_matches('/');
    let p = path.trim_start_matches('/');
    if s.is_empty() {
        p.to_string()
    } else if p.is_empty() {
        s.to_string()
    } else {
        format!("{s}/{p}")
    }
}

async fn head_exists<O: ObjectStoreObserver>(store: &Arc<dyn ObjectStore>, key: &OsPath) -> bool {
    store
        .get_opts(key, GetOptions { head: true, ..Default::default() })
        .await
        .is_ok()
}

async fn has_children<O: ObjectStoreObserver>(store: &Arc<dyn ObjectStore>, prefix: &OsPath) -> bool {
    use futures::StreamExt;
    let mut list = store.list(Some(prefix));
    list.next().await.is_some()
}

fn ro_stat_regular(size: u64) -> DescriptorStat {
    DescriptorStat {
        type_: DescriptorType::RegularFile,
        link_count: 1,
        size,
        data_access_timestamp: None,
        data_modification_timestamp: None,
        status_change_timestamp: None,
    }
}

fn ro_stat_directory() -> DescriptorStat {
    DescriptorStat {
        type_: DescriptorType::Directory,
        link_count: 1,
        size: 0,
        data_access_timestamp: None,
        data_modification_timestamp: None,
        status_change_timestamp: None,
    }
}

fn ro_flags() -> DescriptorFlags {
    DescriptorFlags {
        read: true,
        write: false,
        file_integrity_sync: false,
        data_integrity_sync: false,
        requested_write_sync: false,
        mutate_directory: false,
    }
}

fn metadata_hash_for(sub: &str, size: u64) -> MetadataHashValue {
    // Deterministic hash: FxHash64-ish blend of sub + size. Doesn't need
    // cryptographic strength — wasi:filesystem's contract is stability.
    let mut h1: u64 = 0xcbf29ce484222325;
    for b in sub.as_bytes() {
        h1 ^= *b as u64;
        h1 = h1.wrapping_mul(0x100000001b3);
    }
    let h2: u64 = h1 ^ size.rotate_left(13);
    MetadataHashValue { lower: h1, upper: h2 }
}

#[wasmos_runtime_api::async_trait]
impl<O: ObjectStoreObserver + 'static> types::Host for WasiFsRoProvider<O> {
    async fn filesystem_error_code(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _err: Resource<WasiError>,
    ) -> RuntimeResult<Option<ErrorCode>> {
        Ok(None)
    }

    async fn descriptor_read_via_stream(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
        _offset: u64,
    ) -> RuntimeResult<Result<Resource<crate::wasi_fs_ro_bindings::InputStream>, ErrorCode>> {
        Ok(Err(ErrorCode::Unsupported))
    }

    async fn descriptor_write_via_stream(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
        _offset: u64,
    ) -> RuntimeResult<Result<Resource<crate::wasi_fs_ro_bindings::OutputStream>, ErrorCode>> {
        Ok(Err(ErrorCode::NotPermitted))
    }

    async fn descriptor_append_via_stream(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
    ) -> RuntimeResult<Result<Resource<crate::wasi_fs_ro_bindings::OutputStream>, ErrorCode>> {
        Ok(Err(ErrorCode::NotPermitted))
    }

    async fn descriptor_advise(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
        _offset: u64,
        _length: u64,
        _advice: Advice,
    ) -> RuntimeResult<Result<(), ErrorCode>> {
        Ok(Ok(()))
    }

    async fn descriptor_sync_data(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
    ) -> RuntimeResult<Result<(), ErrorCode>> {
        Ok(Ok(()))
    }

    async fn descriptor_get_flags(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
    ) -> RuntimeResult<Result<DescriptorFlags, ErrorCode>> {
        Ok(Ok(ro_flags()))
    }

    async fn descriptor_get_type(
        &self,
        ctx: &mut HostCallContext<'_>,
        handle: Resource<Descriptor>,
    ) -> RuntimeResult<Result<DescriptorType, ErrorCode>> {
        let st = state::<O>(ctx)?;
        let d = match st.ro_descriptors.get(&handle.handle()) {
            Some(d) => d,
            None => return Ok(Err(ErrorCode::BadDescriptor)),
        };
        Ok(Ok(if d.is_dir { DescriptorType::Directory } else { DescriptorType::RegularFile }))
    }

    async fn descriptor_set_size(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
        _size: u64,
    ) -> RuntimeResult<Result<(), ErrorCode>> {
        Ok(Err(ErrorCode::NotPermitted))
    }

    async fn descriptor_set_times(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
        _data_access_timestamp: NewTimestamp,
        _data_modification_timestamp: NewTimestamp,
    ) -> RuntimeResult<Result<(), ErrorCode>> {
        Ok(Err(ErrorCode::NotPermitted))
    }

    async fn descriptor_read(
        &self,
        ctx: &mut HostCallContext<'_>,
        handle: Resource<Descriptor>,
        length: u64,
        offset: u64,
    ) -> RuntimeResult<Result<(Vec<u8>, bool), ErrorCode>> {
        let (mount, sub) = {
            let st = state::<O>(ctx)?;
            let d = match st.ro_descriptors.get(&handle.handle()) {
                Some(d) => d,
                None => return Ok(Err(ErrorCode::BadDescriptor)),
            };
            if d.is_dir {
                return Ok(Err(ErrorCode::IsDirectory));
            }
            (d.mount.clone(), d.sub.clone())
        };
        let store: Arc<dyn ObjectStore> = mount.store.clone();
        let key = compose_key(&mount, &sub, "");
        let end = offset + length;
        let opts = GetOptions {
            range: Some(object_store::GetRange::Bounded(offset..end)),
            ..Default::default()
        };
        match store.get_opts(&key, opts).await {
            Ok(r) => {
                let bytes = r.bytes().await.map_err(|_| ErrorCode::Io);
                let bytes = match bytes {
                    Ok(b) => b,
                    Err(e) => return Ok(Err(e)),
                };
                let vec = bytes.to_vec();
                let eof = (vec.len() as u64) < length;
                Ok(Ok((vec, eof)))
            }
            Err(object_store::Error::NotFound { .. }) => Ok(Err(ErrorCode::NoEntry)),
            Err(_) => Ok(Err(ErrorCode::Io)),
        }
    }

    async fn descriptor_write(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
        _buffer: Vec<u8>,
        _offset: u64,
    ) -> RuntimeResult<Result<u64, ErrorCode>> {
        Ok(Err(ErrorCode::NotPermitted))
    }

    async fn descriptor_read_directory(
        &self,
        ctx: &mut HostCallContext<'_>,
        handle: Resource<Descriptor>,
    ) -> RuntimeResult<Result<Resource<DirectoryEntryStream>, ErrorCode>> {
        let (mount, sub) = {
            let st = state::<O>(ctx)?;
            let d = match st.ro_descriptors.get(&handle.handle()) {
                Some(d) => d,
                None => return Ok(Err(ErrorCode::BadDescriptor)),
            };
            if !d.is_dir {
                return Ok(Err(ErrorCode::NotDirectory));
            }
            (d.mount.clone(), d.sub.clone())
        };
        let store: Arc<dyn ObjectStore> = mount.store.clone();
        let dir_prefix = compose_key(&mount, &sub, "");
        let listing = match store.list_with_delimiter(Some(&dir_prefix)).await {
            Ok(l) => l,
            Err(_) => return Ok(Err(ErrorCode::Io)),
        };
        let mut entries: Vec<DirectoryEntry> = Vec::new();
        for obj in listing.objects {
            let name = obj
                .location
                .filename()
                .map(|s| s.to_string())
                .unwrap_or_default();
            entries.push(DirectoryEntry {
                type_: DescriptorType::RegularFile,
                name,
            });
        }
        for pfx in listing.common_prefixes {
            let name = pfx
                .filename()
                .map(|s| s.to_string())
                .unwrap_or_default();
            entries.push(DirectoryEntry {
                type_: DescriptorType::Directory,
                name,
            });
        }
        let st = state::<O>(ctx)?;
        let id = st.alloc_handle();
        st.ro_dir_streams.insert(id, RoDirEntryStreamState { entries, cursor: 0 });
        Ok(Ok(Resource::<DirectoryEntryStream>::from_raw(id, true)))
    }

    async fn descriptor_sync(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
    ) -> RuntimeResult<Result<(), ErrorCode>> {
        Ok(Ok(()))
    }

    async fn descriptor_create_directory_at(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
        _path: String,
    ) -> RuntimeResult<Result<(), ErrorCode>> {
        Ok(Err(ErrorCode::NotPermitted))
    }

    async fn descriptor_stat(
        &self,
        ctx: &mut HostCallContext<'_>,
        handle: Resource<Descriptor>,
    ) -> RuntimeResult<Result<DescriptorStat, ErrorCode>> {
        let (mount, sub, is_dir) = {
            let st = state::<O>(ctx)?;
            let d = match st.ro_descriptors.get(&handle.handle()) {
                Some(d) => d,
                None => return Ok(Err(ErrorCode::BadDescriptor)),
            };
            (d.mount.clone(), d.sub.clone(), d.is_dir)
        };
        if is_dir {
            Ok(Ok(ro_stat_directory()))
        } else {
            let store: Arc<dyn ObjectStore> = mount.store.clone();
            let key = compose_key(&mount, &sub, "");
            let opts = GetOptions { head: true, ..Default::default() };
            match store.get_opts(&key, opts).await {
                Ok(r) => Ok(Ok(ro_stat_regular(r.meta.size))),
                Err(object_store::Error::NotFound { .. }) => Ok(Err(ErrorCode::NoEntry)),
                Err(_) => Ok(Err(ErrorCode::Io)),
            }
        }
    }

    async fn descriptor_stat_at(
        &self,
        ctx: &mut HostCallContext<'_>,
        handle: Resource<Descriptor>,
        _path_flags: PathFlags,
        path: String,
    ) -> RuntimeResult<Result<DescriptorStat, ErrorCode>> {
        let (mount, sub) = {
            let st = state::<O>(ctx)?;
            let d = match st.ro_descriptors.get(&handle.handle()) {
                Some(d) => d,
                None => return Ok(Err(ErrorCode::BadDescriptor)),
            };
            (d.mount.clone(), d.sub.clone())
        };
        classify_and_stat::<O>(mount, &sub, &path).await
    }

    async fn descriptor_set_times_at(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
        _path_flags: PathFlags,
        _path: String,
        _data_access_timestamp: NewTimestamp,
        _data_modification_timestamp: NewTimestamp,
    ) -> RuntimeResult<Result<(), ErrorCode>> {
        Ok(Err(ErrorCode::NotPermitted))
    }

    async fn descriptor_link_at(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
        _old_path_flags: PathFlags,
        _old_path: String,
        _new_descriptor: Resource<Descriptor>,
        _new_path: String,
    ) -> RuntimeResult<Result<(), ErrorCode>> {
        Ok(Err(ErrorCode::NotPermitted))
    }

    async fn descriptor_open_at(
        &self,
        ctx: &mut HostCallContext<'_>,
        handle: Resource<Descriptor>,
        _path_flags: PathFlags,
        path: String,
        open_flags: OpenFlags,
        _flags: DescriptorFlags,
    ) -> RuntimeResult<Result<Resource<Descriptor>, ErrorCode>> {
        if open_flags.create || open_flags.exclusive || open_flags.truncate {
            return Ok(Err(ErrorCode::NotPermitted));
        }
        let (mount, sub) = {
            let st = state::<O>(ctx)?;
            let d = match st.ro_descriptors.get(&handle.handle()) {
                Some(d) => d,
                None => return Ok(Err(ErrorCode::BadDescriptor)),
            };
            (d.mount.clone(), d.sub.clone())
        };
        let target_sub = join_sub(&sub, &path);
        let store: Arc<dyn ObjectStore> = mount.store.clone();
        let key = compose_key(&mount, &target_sub, "");
        let is_file = head_exists::<O>(&store, &key).await;
        let is_dir = if is_file {
            false
        } else if has_children::<O>(&store, &key).await {
            true
        } else if target_sub.is_empty() {
            true
        } else {
            return Ok(Err(ErrorCode::NoEntry));
        };
        let st = state::<O>(ctx)?;
        let id = st.alloc_handle();
        st.ro_descriptors.insert(
            id,
            RoDescriptorState { mount, sub: target_sub, is_dir },
        );
        Ok(Ok(Resource::<Descriptor>::from_raw(id, true)))
    }

    async fn descriptor_readlink_at(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
        _path: String,
    ) -> RuntimeResult<Result<String, ErrorCode>> {
        Ok(Err(ErrorCode::Unsupported))
    }

    async fn descriptor_remove_directory_at(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
        _path: String,
    ) -> RuntimeResult<Result<(), ErrorCode>> {
        Ok(Err(ErrorCode::NotPermitted))
    }

    async fn descriptor_rename_at(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
        _old_path: String,
        _new_descriptor: Resource<Descriptor>,
        _new_path: String,
    ) -> RuntimeResult<Result<(), ErrorCode>> {
        Ok(Err(ErrorCode::NotPermitted))
    }

    async fn descriptor_symlink_at(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
        _old_path: String,
        _new_path: String,
    ) -> RuntimeResult<Result<(), ErrorCode>> {
        Ok(Err(ErrorCode::NotPermitted))
    }

    async fn descriptor_unlink_file_at(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _handle: Resource<Descriptor>,
        _path: String,
    ) -> RuntimeResult<Result<(), ErrorCode>> {
        Ok(Err(ErrorCode::NotPermitted))
    }

    async fn descriptor_is_same_object(
        &self,
        _ctx: &mut HostCallContext<'_>,
        handle: Resource<Descriptor>,
        other: Resource<Descriptor>,
    ) -> RuntimeResult<bool> {
        Ok(handle.handle() == other.handle())
    }

    async fn descriptor_metadata_hash(
        &self,
        ctx: &mut HostCallContext<'_>,
        handle: Resource<Descriptor>,
    ) -> RuntimeResult<Result<MetadataHashValue, ErrorCode>> {
        let st = state::<O>(ctx)?;
        let d = match st.ro_descriptors.get(&handle.handle()) {
            Some(d) => d,
            None => return Ok(Err(ErrorCode::BadDescriptor)),
        };
        Ok(Ok(metadata_hash_for(&d.sub, 0)))
    }

    async fn descriptor_metadata_hash_at(
        &self,
        ctx: &mut HostCallContext<'_>,
        handle: Resource<Descriptor>,
        _path_flags: PathFlags,
        path: String,
    ) -> RuntimeResult<Result<MetadataHashValue, ErrorCode>> {
        let sub = {
            let st = state::<O>(ctx)?;
            let d = match st.ro_descriptors.get(&handle.handle()) {
                Some(d) => d,
                None => return Ok(Err(ErrorCode::BadDescriptor)),
            };
            join_sub(&d.sub, &path)
        };
        Ok(Ok(metadata_hash_for(&sub, 0)))
    }

    async fn directory_entry_stream_read_directory_entry(
        &self,
        ctx: &mut HostCallContext<'_>,
        handle: Resource<DirectoryEntryStream>,
    ) -> RuntimeResult<Result<Option<DirectoryEntry>, ErrorCode>> {
        let st = state::<O>(ctx)?;
        let s = match st.ro_dir_streams.get_mut(&handle.handle()) {
            Some(s) => s,
            None => return Ok(Err(ErrorCode::BadDescriptor)),
        };
        if s.cursor >= s.entries.len() {
            Ok(Ok(None))
        } else {
            let e = s.entries[s.cursor].clone();
            s.cursor += 1;
            Ok(Ok(Some(e)))
        }
    }
}

async fn classify_and_stat<O: ObjectStoreObserver>(
    mount: Arc<RoMount>,
    sub: &str,
    path: &str,
) -> RuntimeResult<Result<DescriptorStat, ErrorCode>> {
    let store: Arc<dyn ObjectStore> = mount.store.clone();
    let target_sub = join_sub(sub, path);
    let key = compose_key(&mount, &target_sub, "");
    let opts = GetOptions { head: true, ..Default::default() };
    match store.get_opts(&key, opts).await {
        Ok(r) => Ok(Ok(ro_stat_regular(r.meta.size))),
        Err(object_store::Error::NotFound { .. }) => {
            if has_children::<O>(&store, &key).await || target_sub.is_empty() {
                Ok(Ok(ro_stat_directory()))
            } else {
                Ok(Err(ErrorCode::NoEntry))
            }
        }
        Err(_) => Ok(Err(ErrorCode::Io)),
    }
}

#[wasmos_runtime_api::async_trait]
impl<O: ObjectStoreObserver + 'static> preopens::Host for WasiFsRoProvider<O> {
    async fn get_directories(
        &self,
        ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Vec<(Resource<Descriptor>, String)>> {
        // The adapter's default WASI preopen set is silently overridden
        // by this last-wins registration; consumers wanting BOTH the
        // native host filesystem and s3ro mounts would need to combine
        // them at register time (future work).
        let st = state::<O>(ctx)?;
        let mut out = Vec::with_capacity(st.ro_fs.mounts.len());
        for mount in st.ro_fs.mounts.clone() {
            let id = st.alloc_handle();
            let mount_path = mount.mount_path.clone();
            st.ro_descriptors.insert(
                id,
                RoDescriptorState { mount, sub: String::new(), is_dir: true },
            );
            out.push((Resource::<Descriptor>::from_raw(id, true), mount_path));
        }
        Ok(out)
    }
}

/// Re-exported for HostState field type inference.
pub type RoDescriptors = HashMap<u32, RoDescriptorState>;
pub type RoDirStreams = HashMap<u32, RoDirEntryStreamState>;
