//! Componentized `wasi:filesystem/types@0.2` and
//! `wasi:filesystem/preopens@0.2` implemented on top of
//! `wasip2:host/primitives`.
//!
//! Compiles to a core cdylib that, once run through
//! `wasm-tools component new`, becomes a real Component Model
//! component satisfying an application component's
//! `import wasi:filesystem/types@0.2.x` +
//! `import wasi:filesystem/preopens@0.2.x`.
//!
//! ## What works
//!
//! The subset naturally expressible over the current
//! `wasip2:host/primitives` filesystem leaves (see
//! `wit/host-primitives.wit`):
//!
//! * `preopens.get-directories`
//! * `descriptor.open-at` (open-flags::create / truncate, and
//!   descriptor-flags::read / write, honoured)
//! * `descriptor.read` at any offset (routed through `fs-pread` for
//!   all offsets including 0 — WIT-positional semantics, fd position
//!   NEVER touched; see the fn body for why the `offset == 0 →
//!   fs-read` shortcut was silently wrong for repeated pread callers
//!   like ExecuTorch's `FileDataLoader`)
//! * `descriptor.write` at any offset (routed through `fs-pwrite`
//!   for all offsets including 0 — mirror of read)
//! * `descriptor.read-via-stream` / `descriptor.write-via-stream` at
//!   any offset — the fd-backed stream honours the initial offset
//!   via `fs-pread` / `fs-pwrite` and advances its own cursor; the
//!   fd's host-side position is untouched
//! * `descriptor.stat` (kind / size / mtime; access + change
//!   timestamps come back as `none`, and link-count is always 1)
//! * `descriptor.get-type`
//! * `descriptor.is-same-object` (compared by descriptor handle)
//! * `descriptor.metadata-hash` / `descriptor.metadata-hash-at`
//!   (FNV-1a-style 128-bit hash over `(size, mtime, kind)`, spec-
//!   legal — the wasi-libc preview1 adapter calls these on every
//!   `fd_filestat_get` to synthesise `st_ino`, so returning an
//!   error breaks every `std::fs::read` path in the guest)
//! * `types.filesystem-error-code` (always returns `none`; the
//!   primitive surface does not correlate `wasi:io/error` handles
//!   back to filesystem errors)
//!
//! ## What is intentionally `unimplemented!()`
//!
//! Everything that requires a `wasip2:host/primitives` leaf we do
//! not have (`readdir`, `mkdir`, `unlink`, `rename`, `link`,
//! `symlink`, `readlink`, `stat-at`, `set-times*`, `set-size`,
//! `advise`) or that would need to construct a `wasi:io/streams`
//! resource whose backing primitive isn't wired (`read-directory`)
//! traps with a clear message so the failure mode is loud rather
//! than silent-wrong.
//!
//! Positional `read` / `write` used to trap at non-zero offsets and
//! silently mis-route at offset == 0 (through `fs-read` /
//! `fs-write`, which advance the fd's host-side position — see the
//! `Descriptor::read` fn body for the ExecuTorch loader case the
//! shortcut broke). They now route through the `fs-pread` /
//! `fs-pwrite` host primitives for EVERY offset (step-2-tail of the
//! fs primitive rollout — see `docs/host-primitives-fs-sockets.md`
//! §3.1). The stream-shaped `read-via-stream(offset)` /
//! `write-via-stream(offset)` calls honour non-zero offsets by way
//! of the file-stream-factory's `FileAt` mode (see
//! `wasi-p2-io-cm`).

// See wasi-p2-random-cm/src/lib.rs for the rationale on this
// crate-level allow set — it silences noise from wit-bindgen's
// generated tree without weakening lints on the manual impl below.
#![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]

// See wasi-p2-random-cm/src/lib.rs for the rationale on the
// wasm-only cfg gate.
#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "filesystem",
        path: "wit",
        generate_all,
    });

    use core::cell::Cell;

    use exports::wasi::filesystem::preopens::Guest as PreopensGuest;
    use exports::wasi::filesystem::types::{
        Advice, Descriptor, DescriptorFlags, DescriptorStat, DescriptorType, DirectoryEntry,
        DirectoryEntryStream, Error, ErrorCode, Filesize, Guest as TypesGuest, GuestDescriptor,
        GuestDirectoryEntryStream, MetadataHashValue, NewTimestamp, OpenFlags, PathFlags,
    };
    use exports::wasi::filesystem::types::{InputStream, OutputStream};
    use tegmentum::wasi_p2_io_cm::file_stream_factory as io_factory;
    use wasi::clocks::wall_clock::Datetime;
    use wasip2::host::primitives as host;
    use wasip2::host::primitives::HostError;

    pub(super) struct Component;

    // -------------------------------------------------------------
    // Descriptor resource.
    //
    // Two shapes:
    //   * Preopen — a directory handle whose "fd" is the preopen
    //     index. wasip2:host/primitives does not open a preopen with
    //     fs-open; the index is the descriptor.
    //   * File — a real open descriptor obtained from a prior
    //     open-at call, remembered along with the preopen index it
    //     was opened under so nested open-at works.
    //
    // Kept behind a Cell so &self methods can flip the closed bit.
    // -------------------------------------------------------------

    enum Kind {
        Preopen { index: u32 },
        File { fd: u32, root: u32 },
    }

    pub struct DescriptorImpl {
        kind: Kind,
        // Descriptor-flags remembered so get-type / stat can honour
        // the caller's read/write intent, and drop closes iff the
        // handle actually names a file.
        flags: DescriptorFlags,
        closed: Cell<bool>,
    }

    impl DescriptorImpl {
        fn preopen(index: u32) -> Self {
            // A preopen is a directory; grant read + mutate-directory
            // so downstream open-at succeeds for write-capable opens.
            Self {
                kind: Kind::Preopen { index },
                flags: DescriptorFlags::READ | DescriptorFlags::MUTATE_DIRECTORY,
                closed: Cell::new(false),
            }
        }

        fn file(fd: u32, root: u32, flags: DescriptorFlags) -> Self {
            Self {
                kind: Kind::File { fd, root },
                flags,
                closed: Cell::new(false),
            }
        }

        fn root(&self) -> u32 {
            match self.kind {
                Kind::Preopen { index } => index,
                Kind::File { root, .. } => root,
            }
        }
    }

    impl Drop for DescriptorImpl {
        fn drop(&mut self) {
            if let Kind::File { fd, .. } = self.kind {
                if !self.closed.replace(true) {
                    // Best-effort close; ignore errors on drop.
                    let _ = host::fs_close(fd);
                }
            }
        }
    }

    // -------------------------------------------------------------
    // Error translation.
    // -------------------------------------------------------------

    fn host_to_wasi(err: &HostError) -> ErrorCode {
        match err {
            HostError::NotFound => ErrorCode::NoEntry,
            HostError::PermissionDenied => ErrorCode::Access,
            HostError::InvalidArgument => ErrorCode::Invalid,
            HostError::Io(_) => ErrorCode::Io,
            HostError::Internal(_) => ErrorCode::Io,
        }
    }

    fn map_host_res<T>(r: Result<T, HostError>) -> Result<T, ErrorCode> {
        r.map_err(|e| host_to_wasi(&e))
    }

    // -------------------------------------------------------------
    // metadata-hash synthesis. See metadata_hash / metadata_hash_at
    // for the rationale — the wasi-preview1 adapter calls these on
    // every stat, so returning an error breaks every std::fs::read
    // path.
    //
    // The hash needs to be stable across calls that reference the
    // same underlying entry, but the host primitive surface does
    // not expose device/inode numbers, so we mix the file's stat
    // metadata (size, mtime, kind) into a 128-bit FNV-1a digest.
    // For the preopen (directory) case we return zeros — the p1
    // adapter never uses metadata-hash on the preopen fd itself.
    // -------------------------------------------------------------

    fn host_kind_to_u8(k: host::FsKind) -> u8 {
        match k {
            host::FsKind::RegularFile => 0,
            host::FsKind::Directory => 1,
            host::FsKind::Symlink => 2,
            host::FsKind::Other => 3,
        }
    }

    fn fnv1a_stat_hash(size: u64, mtime_ns: u64, kind: u8) -> MetadataHashValue {
        // Two independent FNV-1a-64 streams so the upper / lower u64
        // pair is not just two views of the same input.
        const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
        const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
        let mut lo = FNV_OFFSET;
        for byte in size.to_le_bytes().iter().chain(mtime_ns.to_le_bytes().iter()).chain(core::iter::once(&kind)) {
            lo ^= u64::from(*byte);
            lo = lo.wrapping_mul(FNV_PRIME);
        }
        // Rotate the input order for the upper half so the two words
        // decorrelate.
        let mut up = FNV_OFFSET.wrapping_add(0x9e37_79b9_7f4a_7c15);
        for byte in mtime_ns.to_le_bytes().iter().chain(size.to_le_bytes().iter()).chain(core::iter::once(&kind)) {
            up ^= u64::from(*byte);
            up = up.wrapping_mul(FNV_PRIME);
        }
        MetadataHashValue { lower: lo, upper: up }
    }

    fn hash_from_stat(kind: &Kind) -> Result<MetadataHashValue, ErrorCode> {
        match *kind {
            Kind::Preopen { .. } => {
                // Preopens have no stat primitive; return a stable
                // zero pair — the wasi-libc adapter does not stat the
                // preopen fd itself, only children of it.
                Ok(MetadataHashValue { lower: 0, upper: 0 })
            }
            Kind::File { fd, .. } => {
                let s = map_host_res(host::fs_stat(fd))?;
                Ok(fnv1a_stat_hash(s.size_bytes, s.mtime_ns, host_kind_to_u8(s.kind)))
            }
        }
    }

    // -------------------------------------------------------------
    // open-flags / descriptor-flags → host bitmask.
    //
    // Host contract (see wit/host-primitives.wit):
    //   bit 0 = read
    //   bit 1 = write
    //   bit 2 = create
    //   bit 3 = truncate
    // -------------------------------------------------------------

    const HOST_READ: u32 = 1 << 0;
    const HOST_WRITE: u32 = 1 << 1;
    const HOST_CREATE: u32 = 1 << 2;
    const HOST_TRUNCATE: u32 = 1 << 3;

    fn lower_flags(open: OpenFlags, dflags: DescriptorFlags) -> u32 {
        let mut out: u32 = 0;
        if dflags.contains(DescriptorFlags::READ) {
            out |= HOST_READ;
        }
        if dflags.contains(DescriptorFlags::WRITE) {
            out |= HOST_WRITE;
        }
        if open.contains(OpenFlags::CREATE) {
            out |= HOST_CREATE;
        }
        if open.contains(OpenFlags::TRUNCATE) {
            out |= HOST_TRUNCATE;
        }
        out
    }

    // Host fs-kind → WASI descriptor-type.
    //
    // Both the ordering in the host WIT enum (fs-kind: regular-file,
    // directory, symlink, other) and the fact that
    // wit-bindgen models it as a Rust enum are compile-time facts.
    fn host_kind_to_descriptor_type(k: host::FsKind) -> DescriptorType {
        match k {
            host::FsKind::RegularFile => DescriptorType::RegularFile,
            host::FsKind::Directory => DescriptorType::Directory,
            host::FsKind::Symlink => DescriptorType::SymbolicLink,
            host::FsKind::Other => DescriptorType::Unknown,
        }
    }

    // -------------------------------------------------------------
    // directory-entry-stream — required by the export interface, but
    // read-directory itself is unimplemented!() because the host has
    // no readdir primitive. We define the resource so the world
    // compiles.
    // -------------------------------------------------------------

    pub struct DirectoryEntryStreamImpl;

    impl GuestDirectoryEntryStream for DirectoryEntryStreamImpl {
        fn read_directory_entry(&self) -> Result<Option<DirectoryEntry>, ErrorCode> {
            unimplemented!(
                "wasi-p2-filesystem-cm: directory-entry-stream.read-directory-entry \
                 has no host-primitive counterpart; grow wasip2:host/primitives with \
                 a readdir leaf, then plumb it here"
            );
        }
    }

    // -------------------------------------------------------------
    // types interface.
    // -------------------------------------------------------------

    impl TypesGuest for Component {
        type Descriptor = DescriptorImpl;
        type DirectoryEntryStream = DirectoryEntryStreamImpl;

        fn filesystem_error_code(_err: &Error) -> Option<ErrorCode> {
            // The host does not carry a correlation between a
            // wasi:io/error handle and a filesystem error-code, so
            // there's nothing meaningful to return. None is spec-legal
            // ("not all stream-related errors are filesystem-related").
            None
        }
    }

    impl GuestDescriptor for DescriptorImpl {
        // ---- streams: constructing input-stream / output-stream ----
        //
        // These require materialising a wasi:io/streams resource we
        // import; the sandwich has no stream runtime yet, so trap.

        fn read_via_stream(&self, offset: Filesize) -> Result<InputStream, ErrorCode> {
            // Wall 18: bounce to wasi-p2-io-cm's file-stream-factory,
            // which mints an owning input-stream backed by the host
            // `fs-read` / `fs-pread` primitives against the fd we
            // opened here.
            //
            // offset == 0 → factory mints a `File` stream that reads
            //               at the fd's current position via `fs-read`
            //               (position advances per read).
            // offset  > 0 → factory mints a `FileAt` stream that reads
            //               via `fs-pread` starting at `offset` and
            //               tracks its own cursor; the fd's position
            //               is NOT touched (POSIX pread semantics).
            let fd = match self.kind {
                Kind::File { fd, .. } => fd,
                Kind::Preopen { .. } => return Err(ErrorCode::IsDirectory),
            };
            Ok(io_factory::file_input(fd, offset))
        }

        fn write_via_stream(&self, offset: Filesize) -> Result<OutputStream, ErrorCode> {
            // Wall 18: mirror of `read_via_stream`. offset == 0 uses
            // `fs-write` at the fd's current position; offset > 0
            // uses `fs-pwrite` with an internal cursor and does not
            // touch the fd position (POSIX pwrite semantics).
            let fd = match self.kind {
                Kind::File { fd, .. } => fd,
                Kind::Preopen { .. } => return Err(ErrorCode::IsDirectory),
            };
            Ok(io_factory::file_output(fd, offset))
        }

        fn append_via_stream(&self) -> Result<OutputStream, ErrorCode> {
            // Wall 18: the host `fs-write` primitive appends at the
            // fd's current position; opening with `O_APPEND` (which
            // maps to the host `open` layer) makes each write land at
            // end-of-file. This bounce inherits that semantics — the
            // shim relied on the fd having been opened with the
            // matching mode.
            let fd = match self.kind {
                Kind::File { fd, .. } => fd,
                Kind::Preopen { .. } => return Err(ErrorCode::IsDirectory),
            };
            Ok(io_factory::file_output(fd, 0))
        }

        // ---- advisory / sync / set-* : no host primitive ----

        fn advise(
            &self,
            _offset: Filesize,
            _length: Filesize,
            _advice: Advice,
        ) -> Result<(), ErrorCode> {
            // Silently succeed — the WASI note explicitly permits
            // treating advise as a hint the implementation may ignore.
            Ok(())
        }

        fn sync_data(&self) -> Result<(), ErrorCode> {
            // No fsync/fdatasync primitive; succeed rather than trap
            // so writers do not spuriously fail.
            Ok(())
        }

        fn get_flags(&self) -> Result<DescriptorFlags, ErrorCode> {
            // Report the flags we recorded on open; the host has no
            // primitive to query them back.
            Ok(self.flags)
        }

        fn get_type(&self) -> Result<DescriptorType, ErrorCode> {
            match self.kind {
                Kind::Preopen { .. } => Ok(DescriptorType::Directory),
                Kind::File { fd, .. } => {
                    let s = map_host_res(host::fs_stat(fd))?;
                    Ok(host_kind_to_descriptor_type(s.kind))
                }
            }
        }

        fn set_size(&self, _size: Filesize) -> Result<(), ErrorCode> {
            unimplemented!("wasi-p2-filesystem-cm: set-size has no host-primitive counterpart");
        }

        fn set_times(&self, _dat: NewTimestamp, _dmt: NewTimestamp) -> Result<(), ErrorCode> {
            unimplemented!("wasi-p2-filesystem-cm: set-times has no host-primitive counterpart");
        }

        // ---- positional read / write ----

        fn read(&self, length: Filesize, offset: Filesize) -> Result<(Vec<u8>, bool), ErrorCode> {
            let fd = match self.kind {
                Kind::File { fd, .. } => fd,
                Kind::Preopen { .. } => return Err(ErrorCode::IsDirectory),
            };
            // Clamp to u32 — the host primitive is width-limited.
            let cap = length.min(u64::from(u32::MAX)) as u32;
            // `descriptor.read(length, offset)` is POSITIONAL per the
            // wasi:filesystem/types WIT ("Note: This is similar to
            // `pread` in POSIX."). It reads `length` bytes starting
            // at absolute `offset` WITHOUT touching the fd's host-side
            // position — every offset (including 0) must therefore
            // route through `fs-pread`.
            //
            // The prior implementation shortcut `offset == 0` through
            // `fs-read` on the theory that sequential-scan callers
            // would prefer to keep the pre-fs-pread behaviour. That
            // was silently wrong: two consecutive `pread(fd, _, _, 0)`
            // calls would return DIFFERENT bytes because `fs-read`
            // advances the fd's host-side position. ExecuTorch's
            // `FileDataLoader::load_into` (extension/data_loader/
            // file_data_loader.cpp) fires this pattern to read the
            // extended header (offset=0, 64 bytes) then the flat-
            // buffer schema (offset=0, program_size bytes) — the
            // second call was returning bytes 64..N instead of
            // 0..N-1, producing `Error::InvalidProgram` at load.
            // Callers that truly want sequential-scan semantics use
            // `descriptor.read-via-stream(0)` which mints a
            // `File`-kind stream and calls `fs-read` under the hood.
            let bytes = map_host_res(host::fs_pread(fd, offset, cap))?;
            let eof = bytes.is_empty();
            Ok((bytes, eof))
        }

        fn write(&self, buffer: Vec<u8>, offset: Filesize) -> Result<Filesize, ErrorCode> {
            let fd = match self.kind {
                Kind::File { fd, .. } => fd,
                Kind::Preopen { .. } => return Err(ErrorCode::IsDirectory),
            };
            // Mirror of `read` above: `descriptor.write(buffer, offset)`
            // is POSITIONAL per the WIT ("Note: This is similar to
            // `pwrite` in POSIX."), so every offset (including 0)
            // routes through `fs-pwrite` — writes MUST NOT touch the
            // fd's host-side position. Sequential-scan writers use
            // `descriptor.write-via-stream(0)` which mints a
            // `File`-kind stream backed by `fs-write`.
            let accepted = map_host_res(host::fs_pwrite(fd, offset, &buffer))?;
            Ok(Filesize::from(accepted))
        }

        fn read_directory(&self) -> Result<DirectoryEntryStream, ErrorCode> {
            unimplemented!(
                "wasi-p2-filesystem-cm: read-directory has no host-primitive \
                 counterpart; grow wasip2:host/primitives with a readdir leaf, \
                 then plumb it here"
            );
        }

        fn sync(&self) -> Result<(), ErrorCode> {
            // Same rationale as sync-data.
            Ok(())
        }

        fn create_directory_at(&self, _path: String) -> Result<(), ErrorCode> {
            unimplemented!(
                "wasi-p2-filesystem-cm: create-directory-at has no host-primitive \
                 counterpart"
            );
        }

        fn stat(&self) -> Result<DescriptorStat, ErrorCode> {
            match self.kind {
                Kind::Preopen { .. } => Ok(DescriptorStat {
                    type_: DescriptorType::Directory,
                    link_count: 1,
                    size: 0,
                    data_access_timestamp: None,
                    data_modification_timestamp: None,
                    status_change_timestamp: None,
                }),
                Kind::File { fd, .. } => {
                    let s = map_host_res(host::fs_stat(fd))?;
                    let mtime = Datetime {
                        seconds: s.mtime_ns / 1_000_000_000,
                        nanoseconds: (s.mtime_ns % 1_000_000_000) as u32,
                    };
                    Ok(DescriptorStat {
                        type_: host_kind_to_descriptor_type(s.kind),
                        link_count: 1,
                        size: s.size_bytes,
                        // Host reports only mtime; access + change
                        // timestamps are `none`, which is spec-legal.
                        data_access_timestamp: None,
                        data_modification_timestamp: Some(mtime),
                        status_change_timestamp: None,
                    })
                }
            }
        }

        fn stat_at(
            &self,
            path_flags: PathFlags,
            path: String,
        ) -> Result<DescriptorStat, ErrorCode> {
            // Route through the fs-stat-at host primitive (added in
            // commit 3e54552's step-3 primitives pass). Prior to that
            // this method was `unimplemented!()`; wasi-libc's `stat()` /
            // `fstatat()` route directly to `path_filestat_get` →
            // `stat-at`, so any adopt-mode guest calling stat() was
            // trapping opaque. Now services the call.
            //
            // `follow-symlinks` honoured — SYMLINK_FOLLOW arm of
            // path-flags translates directly.
            let follow = path_flags.contains(PathFlags::SYMLINK_FOLLOW);
            let root = self.root();
            let s = map_host_res(host::fs_stat_at(root, &path, follow))?;
            let mtime = Datetime {
                seconds: s.mtime_ns / 1_000_000_000,
                nanoseconds: (s.mtime_ns % 1_000_000_000) as u32,
            };
            Ok(DescriptorStat {
                type_: host_kind_to_descriptor_type(s.kind),
                link_count: 1,
                size: s.size_bytes,
                data_access_timestamp: None,
                data_modification_timestamp: Some(mtime),
                status_change_timestamp: None,
            })
        }

        fn set_times_at(
            &self,
            _path_flags: PathFlags,
            _path: String,
            _dat: NewTimestamp,
            _dmt: NewTimestamp,
        ) -> Result<(), ErrorCode> {
            unimplemented!("wasi-p2-filesystem-cm: set-times-at has no host-primitive counterpart");
        }

        fn link_at(
            &self,
            _old_path_flags: PathFlags,
            _old_path: String,
            _new_desc: DescriptorBorrow<'_>,
            _new_path: String,
        ) -> Result<(), ErrorCode> {
            unimplemented!("wasi-p2-filesystem-cm: link-at has no host-primitive counterpart");
        }

        fn open_at(
            &self,
            _path_flags: PathFlags,
            path: String,
            open_flags: OpenFlags,
            flags: DescriptorFlags,
        ) -> Result<Descriptor, ErrorCode> {
            // Fold the caller's descriptor-flags with the open-flags
            // into the host bitmask.
            let mask = lower_flags(open_flags, flags);
            let root = self.root();
            let fd = map_host_res(host::fs_open(root, &path, mask))?;
            Ok(Descriptor::new(DescriptorImpl::file(fd, root, flags)))
        }

        fn readlink_at(&self, _path: String) -> Result<String, ErrorCode> {
            unimplemented!("wasi-p2-filesystem-cm: readlink-at has no host-primitive counterpart");
        }

        fn remove_directory_at(&self, _path: String) -> Result<(), ErrorCode> {
            unimplemented!(
                "wasi-p2-filesystem-cm: remove-directory-at has no host-primitive counterpart"
            );
        }

        fn rename_at(
            &self,
            _old_path: String,
            _new_desc: DescriptorBorrow<'_>,
            _new_path: String,
        ) -> Result<(), ErrorCode> {
            unimplemented!("wasi-p2-filesystem-cm: rename-at has no host-primitive counterpart");
        }

        fn symlink_at(&self, _old_path: String, _new_path: String) -> Result<(), ErrorCode> {
            unimplemented!("wasi-p2-filesystem-cm: symlink-at has no host-primitive counterpart");
        }

        fn unlink_file_at(&self, _path: String) -> Result<(), ErrorCode> {
            unimplemented!(
                "wasi-p2-filesystem-cm: unlink-file-at has no host-primitive counterpart"
            );
        }

        fn is_same_object(&self, other: DescriptorBorrow<'_>) -> bool {
            // The host does not expose device/inode numbers, so
            // approximate by comparing what we know: identical
            // preopen indices are the same object, and identical open
            // fds under the same root are the same object. Two
            // separate open() calls to the same path get separate
            // fds and so read as different — that is spec-legal
            // ("this function may be used instead") and matches the
            // conservative reading of the WIT.
            let other = other.get::<DescriptorImpl>();
            match (&self.kind, &other.kind) {
                (Kind::Preopen { index: a }, Kind::Preopen { index: b }) => a == b,
                (Kind::File { fd: a, root: ra }, Kind::File { fd: b, root: rb }) => {
                    a == b && ra == rb
                }
                _ => false,
            }
        }

        fn metadata_hash(&self) -> Result<MetadataHashValue, ErrorCode> {
            // The WASI preview1 → preview2 adapter (which wasi-libc
            // uses to translate `fd_filestat_get` into
            // `descriptor.stat` + `descriptor.metadata-hash`) calls
            // this on every stat so it can synthesise a stable
            // `st_ino`. Returning an error there kills every
            // `std::fs::read` path in the guest.
            //
            // The host primitive surface does not expose device/inode
            // numbers, so we synthesise a hash from what stat DOES
            // give us. The spec is permissive: the two 64-bit words
            // are opaque, need only be stable while the underlying
            // data does not change, and the algorithm is free choice.
            // FNV-1a-style mixing over (size, mtime, kind) meets that
            // bar and gives a good spread for the p1 adapter's
            // `st_ino = hash & u32::MAX` truncation.
            hash_from_stat(&self.kind)
        }

        fn metadata_hash_at(
            &self,
            _path_flags: PathFlags,
            path: String,
        ) -> Result<MetadataHashValue, ErrorCode> {
            // Same rationale as `metadata_hash` above. There is no
            // `fs-stat-at` primitive, so we open the entry read-only
            // (just to get an fd), stat it, then close.
            let root = self.root();
            let fd = map_host_res(host::fs_open(root, &path, HOST_READ))?;
            let stat_res = host::fs_stat(fd);
            let _ = host::fs_close(fd);
            let s = map_host_res(stat_res)?;
            Ok(fnv1a_stat_hash(s.size_bytes, s.mtime_ns, host_kind_to_u8(s.kind)))
        }
    }

    // -------------------------------------------------------------
    // preopens interface.
    // -------------------------------------------------------------

    impl PreopensGuest for Component {
        fn get_directories() -> Vec<(Descriptor, String)> {
            let n = host::fs_preopen_count();
            let mut out: Vec<(Descriptor, String)> = Vec::with_capacity(n as usize);
            for i in 0..n {
                let name = host::fs_preopen_name(i);
                out.push((Descriptor::new(DescriptorImpl::preopen(i)), name));
            }
            out
        }
    }

    // Alias used above in the borrow signatures. wit-bindgen 0.36
    // generates a `Descriptor` resource type plus a lifetime-carrying
    // borrow helper; the alias keeps the impl bodies readable.
    type DescriptorBorrow<'a> = exports::wasi::filesystem::types::DescriptorBorrow<'a>;

    export!(Component);
}
