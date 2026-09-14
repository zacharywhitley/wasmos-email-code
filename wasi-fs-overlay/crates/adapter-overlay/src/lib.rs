//! `wasi:filesystem → overlay-fs:backing/overlay-store` adapter.
//!
//! One component instance holds one wasi:filesystem root descriptor
//! (the first preopen). Every backing method routes through that
//! descriptor.
//!
//! Full writable surface: `stat`, `read`, `write`, `truncate`,
//! `list-dir`, `create-dir`, `unlink`, `remove-dir`, `rename`,
//! `sync`. Sibling of `adapter-base` which exports the read-only
//! subset.
//!
//! A small path→descriptor cache (see `cache.rs`) sits between the
//! backing calls and wasi:filesystem so that repeated read/write
//! calls on the same path — the overlay's chunked copy-up hits this
//! hard — don't churn a fresh `open_at` per chunk. Cached
//! descriptors are opened with both READ and WRITE flags so a read
//! after a write (or vice versa) on the same path shares the same
//! handle. Mutating ops (unlink, remove_dir, rename, create_dir)
//! invalidate the cache on the affected paths before touching the
//! filesystem.

#[allow(warnings)]
mod bindings;
mod cache;

use std::cell::OnceCell;

use bindings::exports::overlay_fs::backing::overlay_store::Guest;
use bindings::overlay_fs::backing::types as bt;
use bindings::wasi::filesystem::preopens as wp;
use bindings::wasi::filesystem::types as wt;

use cache::DescriptorCache;

// Same one-preopen-per-instance model as adapter-base; see that
// crate's docs for the reasoning.
thread_local! {
    static ROOT: OnceCell<wt::Descriptor> = const { OnceCell::new() };

    // File-descriptor cache. Capacity 32 is small enough that a wide
    // directory walk can't pin a huge working set open, and large
    // enough to absorb the "same-path chunked write" pattern the
    // copy-up loop generates. Only file descriptors go here —
    // directory descriptors used for `read-directory` are not cached
    // (see `list_dir` for the reasoning).
    static FD_CACHE: DescriptorCache<wt::Descriptor> = DescriptorCache::new(32);
}

fn with_root<R>(f: impl FnOnce(&wt::Descriptor) -> R) -> R {
    ROOT.with(|cell| {
        let root = cell.get_or_init(|| {
            let dirs = wp::get_directories();
            dirs.into_iter()
                .next()
                .expect("adapter-overlay: wasi:filesystem/preopens returned no directories")
                .0
        });
        f(root)
    })
}

/// Look up (or open) a cached file descriptor at `path` and hand it
/// to `use_it`. Opens with READ|WRITE so a subsequent read of a
/// just-written file (or vice versa) can reuse the same cached
/// handle. `create` toggles `OpenFlags::CREATE` — the write path
/// wants create-if-missing; the read/truncate paths don't.
fn with_cached_file<R>(
    path: &str,
    create: bool,
    use_it: impl FnOnce(&wt::Descriptor) -> Result<R, wt::ErrorCode>,
) -> Result<R, bt::Error> {
    with_root(|root| {
        FD_CACHE.with(|cache| {
            cache
                .with(
                    path,
                    || {
                        let oflags = if create {
                            wt::OpenFlags::CREATE
                        } else {
                            wt::OpenFlags::empty()
                        };
                        // READ|WRITE deliberately: adapter-overlay
                        // fronts the *writable* overlay store, so
                        // every file it reads is also writable, and
                        // caching with both flags means one cached
                        // handle serves both read and write paths.
                        root.open_at(
                            wt::PathFlags::empty(),
                            path,
                            oflags,
                            wt::DescriptorFlags::READ | wt::DescriptorFlags::WRITE,
                        )
                    },
                    use_it,
                )
                .map_err(map_err)?
                .map_err(map_err)
        })
    })
}

fn map_err(e: wt::ErrorCode) -> bt::Error {
    match e {
        wt::ErrorCode::NoEntry => bt::Error::NotFound,
        wt::ErrorCode::Access | wt::ErrorCode::NotPermitted => bt::Error::AccessDenied,
        wt::ErrorCode::IsDirectory => bt::Error::IsADirectory,
        wt::ErrorCode::NotDirectory => bt::Error::NotADirectory,
        wt::ErrorCode::Exist => bt::Error::AlreadyExists,
        other => bt::Error::Other(format!("{other:?}")),
    }
}

fn kind_from(t: wt::DescriptorType) -> bt::EntryKind {
    match t {
        wt::DescriptorType::RegularFile => bt::EntryKind::RegularFile,
        wt::DescriptorType::Directory => bt::EntryKind::Directory,
        wt::DescriptorType::SymbolicLink => bt::EntryKind::SymbolicLink,
        _ => bt::EntryKind::Unknown,
    }
}

fn mtime_ns(dt: Option<wt::Datetime>) -> u64 {
    match dt {
        Some(d) => d
            .seconds
            .saturating_mul(1_000_000_000)
            .saturating_add(d.nanoseconds as u64),
        None => 0,
    }
}

struct Component;

impl Guest for Component {
    fn stat(path: String) -> Result<bt::EntryStat, bt::Error> {
        // `stat_at` doesn't require an open descriptor — cheaper than
        // routing through the cache. Left uncached deliberately.
        with_root(|root| {
            let s = root
                .stat_at(wt::PathFlags::empty(), &path)
                .map_err(map_err)?;
            Ok(bt::EntryStat {
                kind: kind_from(s.type_),
                size: s.size,
                mtime_ns: mtime_ns(s.data_modification_timestamp),
            })
        })
    }

    fn read(path: String, offset: u64, len: u32) -> Result<Vec<u8>, bt::Error> {
        // Chunked-read hot path. `_eof` intentionally ignored —
        // callers compare bytes.len() vs `len`.
        with_cached_file(&path, false, |fh| {
            let (data, _eof) = fh.read(len as u64, offset)?;
            Ok(data)
        })
    }

    fn write(path: String, offset: u64, bytes: Vec<u8>) -> Result<u32, bt::Error> {
        // WASI's descriptor.write extends the file if `offset +
        // bytes.len()` exceeds current size, so no explicit truncate
        // is needed. `create = true` handles the "first write to a
        // file that didn't exist" case; subsequent writes hit the
        // cache and skip the CREATE flag (harmless — the file
        // exists now).
        with_cached_file(&path, true, |fh| {
            let n = fh.write(&bytes, offset)?;
            Ok(n as u32)
        })
    }

    fn truncate(path: String, size: u64) -> Result<(), bt::Error> {
        // `set_size` on the cached descriptor. Do NOT invalidate —
        // the descriptor is still valid after resize.
        with_cached_file(&path, false, |fh| fh.set_size(size))
    }

    fn list_dir(path: String) -> Result<Vec<bt::DirEntry>, bt::Error> {
        // Directory descriptors are deliberately NOT cached. The
        // `read-directory` stream fully drains at read time; holding
        // the parent descriptor open past that buys nothing and
        // would need separate cache-key semantics from file
        // descriptors (different flags, different lifecycle).
        with_root(|root| {
            let dir = if path.is_empty() {
                None
            } else {
                Some(
                    root.open_at(
                        wt::PathFlags::empty(),
                        &path,
                        wt::OpenFlags::DIRECTORY,
                        wt::DescriptorFlags::READ,
                    )
                    .map_err(map_err)?,
                )
            };
            let stream = match &dir {
                Some(d) => d.read_directory().map_err(map_err)?,
                None => root.read_directory().map_err(map_err)?,
            };
            let mut out = Vec::new();
            loop {
                match stream.read_directory_entry().map_err(map_err)? {
                    Some(entry) => out.push(bt::DirEntry {
                        name: entry.name,
                        kind: kind_from(entry.type_),
                    }),
                    None => break,
                }
            }
            Ok(out)
        })
    }

    fn create_dir(path: String, parents: bool) -> Result<(), bt::Error> {
        with_root(|root| {
            let r = if !parents {
                root.create_directory_at(&path).map_err(map_err)
            } else {
                // mkdir -p: walk each component, ignoring "already
                // exists" at each level. Root itself is a no-op —
                // no path.
                let mut cur = String::new();
                for comp in path.split('/').filter(|c| !c.is_empty()) {
                    if !cur.is_empty() {
                        cur.push('/');
                    }
                    cur.push_str(comp);
                    match root.create_directory_at(&cur) {
                        Ok(()) => {}
                        Err(wt::ErrorCode::Exist) => {}
                        Err(e) => return Err(map_err(e)),
                    }
                }
                Ok(())
            };
            if r.is_ok() {
                // Paranoia: a cached file descriptor at this path
                // is now stale (the path became a directory). In
                // practice create_directory_at would have failed
                // with Exist if there was already a file, but drop
                // the entry so a bug can't linger silently.
                FD_CACHE.with(|c| c.invalidate(&path));
            }
            r
        })
    }

    fn unlink(path: String) -> Result<(), bt::Error> {
        // Invalidate FIRST so the cached handle is closed before
        // `unlink_file_at` runs. On POSIX an unlink of an open file
        // just decrements the link count and the file lives until
        // the last handle closes — that's not what the caller
        // expects from a backing.unlink.
        FD_CACHE.with(|c| c.invalidate(&path));
        with_root(|root| root.unlink_file_at(&path).map_err(map_err))
    }

    fn remove_dir(path: String) -> Result<(), bt::Error> {
        // Any cached handle at `path` itself is stale (paranoia —
        // we don't cache directory handles today), and any handle
        // under `path/` is definitely stale. Trailing "/" matters:
        // `remove_dir("a")` must not sweep entries under `"ab"`.
        FD_CACHE.with(|c| {
            c.invalidate(&path);
            let mut prefix = path.clone();
            prefix.push('/');
            c.invalidate_prefix(&prefix);
        });
        with_root(|root| root.remove_directory_at(&path).map_err(map_err))
    }

    fn rename(source: String, dest: String) -> Result<(), bt::Error> {
        // Both endpoints of a rename may have cached handles, and
        // anything below either subtree is stale too. Do this
        // BEFORE the rename so a cached descriptor never points at
        // the moved-away inode.
        FD_CACHE.with(|c| {
            c.invalidate(&source);
            c.invalidate(&dest);
            let mut sp = source.clone();
            sp.push('/');
            c.invalidate_prefix(&sp);
            let mut dp = dest.clone();
            dp.push('/');
            c.invalidate_prefix(&dp);
        });
        // wasi:filesystem's rename_at takes a target descriptor and
        // path; renaming within one preopen means source and target
        // are the same descriptor.
        with_root(|root| root.rename_at(&source, root, &dest).map_err(map_err))
    }

    fn sync() -> Result<(), bt::Error> {
        with_root(|root| root.sync().map_err(map_err))
    }
}

bindings::export!(Component with_types_in bindings);
