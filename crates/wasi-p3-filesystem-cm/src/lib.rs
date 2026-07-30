//! Componentized `wasi:filesystem@0.3.0`. Wraps the `wasip2:host/primitives`
//! `fs-*` leaves into a `descriptor` resource + preopens listing. Operations
//! without a host analogue return `error-code::unsupported`.

#![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "adapter",
        path: "wit",
        generate_all,
    });

    use exports::wasi::filesystem::preopens::Guest as PreopensGuest;
    use exports::wasi::filesystem::types::{
        Advice, Descriptor as DescriptorRes, DescriptorBorrow, DescriptorFlags, DescriptorStat,
        DescriptorType, DirectoryEntry, ErrorCode, Filesize, Guest as TypesGuest, GuestDescriptor,
        MetadataHashValue, NewTimestamp, OpenFlags, PathFlags,
    };
    use wasi::clocks::system_clock::Instant;
    use wasip2::host::primitives as host;
    use wit_bindgen::rt::async_support::StreamResult;
    use wit_bindgen::{spawn_local, FutureReader, StreamReader};

    pub(super) struct Component;

    // -----------------------------------------------------------------
    // Descriptor resource — thin wrapper around a host-owned u32 fd.
    // Drop closes the fd. All async methods delegate to fs-* leaves;
    // unsupported ones fail fast.
    // -----------------------------------------------------------------

    pub(super) struct DescriptorImpl {
        fd: u32,
    }

    impl Drop for DescriptorImpl {
        fn drop(&mut self) {
            let _ = host::fs_close(self.fd);
        }
    }

    fn map_host_err(err: host::HostError) -> ErrorCode {
        match err {
            host::HostError::NotFound => ErrorCode::NoEntry,
            host::HostError::PermissionDenied => ErrorCode::Access,
            host::HostError::InvalidArgument => ErrorCode::Invalid,
            host::HostError::Io(_) => ErrorCode::Io,
            host::HostError::Internal(_) => ErrorCode::Other(None),
        }
    }

    fn map_kind(kind: host::FsKind) -> DescriptorType {
        match kind {
            host::FsKind::RegularFile => DescriptorType::RegularFile,
            host::FsKind::Directory => DescriptorType::Directory,
            host::FsKind::Symlink => DescriptorType::SymbolicLink,
            host::FsKind::Other => DescriptorType::Other(None),
        }
    }

    fn to_instant(ns: u64) -> Instant {
        Instant {
            seconds: (ns / 1_000_000_000) as i64,
            nanoseconds: (ns % 1_000_000_000) as u32,
        }
    }

    /// Lower a `new-timestamp` variant to the wire ns value.
    /// `no-change` → `u64::MAX` (UTIME_OMIT); `now` → guest-side wall
    /// clock read; `timestamp(inst)` → `seconds * 1e9 + nanoseconds`.
    fn lower_new_timestamp(ts: NewTimestamp) -> u64 {
        match ts {
            NewTimestamp::NoChange => u64::MAX,
            NewTimestamp::Now => host::clock_wall_now_ns(),
            NewTimestamp::Timestamp(i) => {
                (i.seconds as u64)
                    .saturating_mul(1_000_000_000)
                    .saturating_add(u64::from(i.nanoseconds))
            }
        }
    }

    /// Build the host's flag bitfield (bit0=read, bit1=write, bit2=create,
    /// bit3=truncate) from wasi:filesystem's descriptor-flags + open-flags.
    fn encode_flags(dflags: DescriptorFlags, oflags: OpenFlags) -> u32 {
        let mut bits: u32 = 0;
        if dflags.contains(DescriptorFlags::READ) {
            bits |= 1;
        }
        if dflags.contains(DescriptorFlags::WRITE) {
            bits |= 2;
        }
        if oflags.contains(OpenFlags::CREATE) {
            bits |= 4;
        }
        if oflags.contains(OpenFlags::TRUNCATE) {
            bits |= 8;
        }
        bits
    }

    const CHUNK: u32 = 4096;

    impl GuestDescriptor for DescriptorImpl {
        fn read_via_stream(
            &self,
            offset: Filesize,
        ) -> (StreamReader<u8>, FutureReader<Result<(), ErrorCode>>) {
            let (mut w, r) = wit_stream::new::<u8>();
            let (fw, fr) = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
            let fd = self.fd;
            // Step 2-tail: positional offset > 0 now routes through
            // fs-pread instead of refusing.  offset == 0 stays on
            // fs-read to preserve the current-position semantics
            // callers expect for stream-style reads (the
            // descriptor's position advances as chunks arrive).
            spawn_local(async move {
                let mut cursor = offset;
                loop {
                    let chunk_result = if offset == 0 {
                        host::fs_read(fd, CHUNK)
                    } else {
                        host::fs_pread(fd, cursor, CHUNK)
                    };
                    match chunk_result {
                        Ok(chunk) if chunk.is_empty() => break,
                        Ok(chunk) => {
                            let n = chunk.len() as u64;
                            let leftover = w.write_all(chunk).await;
                            if !leftover.is_empty() {
                                break;
                            }
                            if offset != 0 {
                                cursor += n;
                            }
                        }
                        Err(e) => {
                            let _ = fw.write(Err(map_host_err(e))).await;
                            return;
                        }
                    }
                }
                let _ = fw.write(Ok(())).await;
            });
            (r, fr)
        }

        fn write_via_stream(
            &self,
            data: StreamReader<u8>,
            offset: Filesize,
        ) -> FutureReader<Result<(), ErrorCode>> {
            let (fw, fr) = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
            let fd = self.fd;
            // Step 2-tail: positional offset > 0 routes through
            // fs-pwrite instead of refusing; offset == 0 stays on
            // fs-write for the descriptor's current-position path.
            spawn_local(async move {
                let mut reader = data;
                let mut buf = Vec::with_capacity(CHUNK as usize);
                let mut cursor = offset;
                loop {
                    let (status, filled) = reader.read(buf).await;
                    if !filled.is_empty() {
                        let write_result = if offset == 0 {
                            host::fs_write(fd, &filled)
                        } else {
                            host::fs_pwrite(fd, cursor, &filled)
                        };
                        if let Err(e) = write_result {
                            let _ = fw.write(Err(map_host_err(e))).await;
                            return;
                        }
                        if offset != 0 {
                            cursor += filled.len() as u64;
                        }
                    }
                    match status {
                        StreamResult::Complete(_) => {
                            buf = filled;
                            buf.clear();
                        }
                        StreamResult::Dropped | StreamResult::Cancelled => break,
                    }
                }
                let _ = fw.write(Ok(())).await;
            });
            fr
        }

        fn append_via_stream(
            &self,
            data: StreamReader<u8>,
        ) -> FutureReader<Result<(), ErrorCode>> {
            let (fw, fr) = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
            let fd = self.fd;
            spawn_local(async move {
                let mut reader = data;
                let mut buf = Vec::with_capacity(CHUNK as usize);
                loop {
                    let (status, filled) = reader.read(buf).await;
                    if !filled.is_empty() {
                        if let Err(e) = host::fs_write(fd, &filled) {
                            let _ = fw.write(Err(map_host_err(e))).await;
                            return;
                        }
                    }
                    match status {
                        StreamResult::Complete(_) => {
                            buf = filled;
                            buf.clear();
                        }
                        StreamResult::Dropped | StreamResult::Cancelled => break,
                    }
                }
                let _ = fw.write(Ok(())).await;
            });
            fr
        }

        async fn advise(
            &self,
            _offset: Filesize,
            _length: Filesize,
            _advice: Advice,
        ) -> Result<(), ErrorCode> {
            Ok(())
        }

        async fn sync_data(&self) -> Result<(), ErrorCode> {
            // Real primitive from step 1 of the fs rollout — replaces
            // the earlier no-op that returned Ok(()) regardless.
            host::fs_sync_data(self.fd).map_err(map_host_err)
        }

        async fn get_flags(&self) -> Result<DescriptorFlags, ErrorCode> {
            Ok(DescriptorFlags::READ | DescriptorFlags::WRITE)
        }

        async fn get_type(&self) -> Result<DescriptorType, ErrorCode> {
            let s = host::fs_stat(self.fd).map_err(map_host_err)?;
            Ok(map_kind(s.kind))
        }

        async fn set_size(&self, size: Filesize) -> Result<(), ErrorCode> {
            // Wired via step-1 `fs-truncate` primitive.
            host::fs_truncate(self.fd, size).map_err(map_host_err)
        }

        async fn set_times(
            &self,
            data_access_timestamp: NewTimestamp,
            data_modification_timestamp: NewTimestamp,
        ) -> Result<(), ErrorCode> {
            // Wired via step-3 `fs-set-times` primitive.  Sentinel
            // `u64::MAX` on either field preserves the current value
            // (matches host's UTIME_OMIT convention).
            let atime = lower_new_timestamp(data_access_timestamp);
            let mtime = lower_new_timestamp(data_modification_timestamp);
            host::fs_set_times(self.fd, atime, mtime).map_err(map_host_err)
        }

        fn read_directory(
            &self,
        ) -> (
            StreamReader<DirectoryEntry>,
            FutureReader<Result<(), ErrorCode>>,
        ) {
            let (_w, r) = wit_stream::new::<DirectoryEntry>();
            let (fw, fr) = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
            let _ = fw.write(Err(ErrorCode::Unsupported));
            (r, fr)
        }

        async fn sync(&self) -> Result<(), ErrorCode> {
            // Wired via step-1 `fs-sync` primitive — full sync (data
            // + metadata), mirrors POSIX `fsync`.  `sync_data` above
            // uses `fs-sync-data` for the data-only variant.
            host::fs_sync(self.fd).map_err(map_host_err)
        }

        async fn create_directory_at(&self, path: String) -> Result<(), ErrorCode> {
            // Wired via step-1 `fs-mkdir-at` primitive.  `self.fd` is
            // the parent-directory descriptor.
            host::fs_mkdir_at(self.fd, &path).map_err(map_host_err)
        }

        async fn stat(&self) -> Result<DescriptorStat, ErrorCode> {
            let s = host::fs_stat(self.fd).map_err(map_host_err)?;
            Ok(DescriptorStat {
                type_: map_kind(s.kind),
                link_count: 1,
                size: s.size_bytes,
                data_access_timestamp: Some(to_instant(s.mtime_ns)),
                data_modification_timestamp: Some(to_instant(s.mtime_ns)),
                status_change_timestamp: Some(to_instant(s.mtime_ns)),
            })
        }

        async fn stat_at(
            &self,
            path_flags: PathFlags,
            path: String,
        ) -> Result<DescriptorStat, ErrorCode> {
            let follow = path_flags.contains(PathFlags::SYMLINK_FOLLOW);
            let s = host::fs_stat_at(self.fd, &path, follow).map_err(map_host_err)?;
            Ok(DescriptorStat {
                type_: map_kind(s.kind),
                link_count: 1,
                size: s.size_bytes,
                data_access_timestamp: Some(to_instant(s.mtime_ns)),
                data_modification_timestamp: Some(to_instant(s.mtime_ns)),
                status_change_timestamp: Some(to_instant(s.mtime_ns)),
            })
        }

        async fn set_times_at(
            &self,
            path_flags: PathFlags,
            path: String,
            data_access_timestamp: NewTimestamp,
            data_modification_timestamp: NewTimestamp,
        ) -> Result<(), ErrorCode> {
            // Wired via step-3 `fs-set-times-at` primitive.  The
            // `SYMLINK_FOLLOW` bit maps directly onto the host's
            // `follow-symlinks` bool.
            let follow = path_flags.contains(PathFlags::SYMLINK_FOLLOW);
            let atime = lower_new_timestamp(data_access_timestamp);
            let mtime = lower_new_timestamp(data_modification_timestamp);
            host::fs_set_times_at(self.fd, &path, atime, mtime, follow).map_err(map_host_err)
        }

        async fn link_at(
            &self,
            _old_path_flags: PathFlags,
            _old_path: String,
            _new_descriptor: DescriptorBorrow<'_>,
            _new_path: String,
        ) -> Result<(), ErrorCode> {
            // Same cross-descriptor plumbing gap as `rename_at`
            // below — `fs-link-at` primitive (step 2-tail) exists
            // but takes a peer `to-dir` fd, which the wit-bindgen-
            // generated `DescriptorBorrow` API doesn't expose to a
            // sibling impl body.  Same-descriptor hardlink (from =
            // to = self.fd) is possible via
            // `wasi_p2_filesystem::link_at(self.fd, old_path,
            // self.fd, new_path)`; extend this arm when the
            // cross-descriptor accessor pattern is resolved.
            Err(ErrorCode::Unsupported)
        }

        async fn open_at(
            &self,
            _path_flags: PathFlags,
            path: String,
            open_flags: OpenFlags,
            flags: DescriptorFlags,
        ) -> Result<DescriptorRes, ErrorCode> {
            let bits = encode_flags(flags, open_flags);
            let fd = host::fs_open(self.fd, &path, bits).map_err(map_host_err)?;
            Ok(DescriptorRes::new(DescriptorImpl { fd }))
        }

        async fn readlink_at(&self, path: String) -> Result<String, ErrorCode> {
            // Wired via step-3 `fs-readlink-at` primitive. Target is
            // returned exactly as stored — no resolution / no
            // canonicalization.
            host::fs_readlink_at(self.fd, &path).map_err(map_host_err)
        }

        async fn remove_directory_at(&self, path: String) -> Result<(), ErrorCode> {
            // Wired via step-1 `fs-rmdir-at` primitive.  Fails when
            // the directory isn't empty or `path` isn't a directory
            // (host's POSIX-shaped rmdir semantics).
            host::fs_rmdir_at(self.fd, &path).map_err(map_host_err)
        }

        async fn rename_at(
            &self,
            _old_path: String,
            _new_descriptor: DescriptorBorrow<'_>,
            _new_path: String,
        ) -> Result<(), ErrorCode> {
            // Deferred: cross-directory rename needs the peer
            // `DescriptorBorrow`'s underlying u32 fd, and the
            // wit-bindgen-generated `DescriptorBorrow` API doesn't
            // expose the inner impl handle to a sibling impl body.
            // Same-directory rename (from = to = self.fd) via the
            // `fs-rename-at` primitive is possible in principle;
            // callers with a same-directory rename should use
            // `unlink_file_at + open_at + write` for now.  Track as
            // a §4 step-3-tail item until the descriptor-borrow
            // accessor pattern is resolved.
            Err(ErrorCode::Unsupported)
        }

        async fn symlink_at(&self, old_path: String, new_path: String) -> Result<(), ErrorCode> {
            // Wired via step 2-tail `fs-symlink-at` primitive.  Note
            // wasi:filesystem's arg naming vs the primitive's naming:
            //   * `old_path` (wasi) = target path (verbatim, stored
            //     as the symlink's contents) → `target-path` (primitive).
            //   * `new_path` (wasi) = the link path being created →
            //     `link-path` (primitive).
            // Fails on backends without symlink support with
            // `ErrorCode::Io` (host-error's `internal` arm — no
            // `unsupported` on host-error yet).
            host::fs_symlink_at(self.fd, &old_path, &new_path).map_err(map_host_err)
        }

        async fn unlink_file_at(&self, path: String) -> Result<(), ErrorCode> {
            // Wired via step-1 `fs-unlink-at` primitive.  Fails when
            // `path` is a directory (use `remove_directory_at`) or
            // doesn't exist.
            host::fs_unlink_at(self.fd, &path).map_err(map_host_err)
        }

        async fn is_same_object(&self, _other: DescriptorBorrow<'_>) -> bool {
            false
        }

        async fn metadata_hash(&self) -> Result<MetadataHashValue, ErrorCode> {
            Err(ErrorCode::Unsupported)
        }

        async fn metadata_hash_at(
            &self,
            _path_flags: PathFlags,
            _path: String,
        ) -> Result<MetadataHashValue, ErrorCode> {
            Err(ErrorCode::Unsupported)
        }
    }

    impl TypesGuest for Component {
        type Descriptor = DescriptorImpl;
    }

    impl PreopensGuest for Component {
        fn get_directories() -> Vec<(DescriptorRes, String)> {
            let count = host::fs_preopen_count();
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count {
                let name = host::fs_preopen_name(i);
                // The host uses preopen ids in [0, count) as directory fds
                // for fs-open's `dir` argument. Surface each as a descriptor.
                out.push((DescriptorRes::new(DescriptorImpl { fd: i }), name));
            }
            out
        }
    }

    export!(Component);
}
