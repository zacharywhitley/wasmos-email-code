//! `wasi:filesystem → overlay-fs:backing/base-store` adapter.
//!
//! One component instance holds one wasi:filesystem root descriptor
//! (the first preopen). Every backing method routes through that
//! descriptor.
//!
//! Read-only surface: `stat`, `read`, `list-dir`, `sync`. See the
//! sibling `adapter-overlay` crate for the writable variant.
//!
//! A small path→descriptor cache (see `cache.rs`) sits between the
//! backing calls and wasi:filesystem so that repeated `read` calls on
//! the same path — the overlay's chunked copy-up hits this hard —
//! don't churn a fresh `open_at` per chunk.

#[allow(warnings)]
mod bindings;
mod cache;

use std::cell::OnceCell;

use bindings::exports::overlay_fs::backing::base_store::Guest;
use bindings::overlay_fs::backing::types as bt;
use bindings::wasi::filesystem::preopens as wp;
use bindings::wasi::filesystem::types as wt;

use cache::DescriptorCache;

// Cached root descriptor. Owned for the lifetime of the component
// instance — WASI descriptors are resources; dropping this would
// close the preopen.
//
// `thread_local!` because component-model wasm is single-threaded
// and `wt::Descriptor` isn't `Sync`. `OnceCell` because we resolve
// lazily on first use.
thread_local! {
    static ROOT: OnceCell<wt::Descriptor> = const { OnceCell::new() };

    // File-descriptor cache. Capacity 32 is small enough that a wide
    // directory walk can't pin a huge working set open, and large
    // enough to absorb the "same-path chunked read" pattern the
    // copy-up loop generates. Lives beside ROOT so both share the
    // component instance's lifetime.
    static FD_CACHE: DescriptorCache<wt::Descriptor> = DescriptorCache::new(32);
}

fn with_root<R>(f: impl FnOnce(&wt::Descriptor) -> R) -> R {
    ROOT.with(|cell| {
        let root = cell.get_or_init(|| {
            let dirs = wp::get_directories();
            // Empty preopen list is a fatal configuration bug —
            // there's nothing to adapt. Panicking is louder than
            // silently returning `not-found` for every path.
            dirs.into_iter()
                .next()
                .expect("adapter-base: wasi:filesystem/preopens returned no directories")
                .0
        });
        f(root)
    })
}

/// Look up (or open) a cached file descriptor at `path` and hand it
/// to `use_it`. Opens read-only — this crate is the read-only side.
fn with_cached_file<R>(
    path: &str,
    use_it: impl FnOnce(&wt::Descriptor) -> Result<R, wt::ErrorCode>,
) -> Result<R, bt::Error> {
    with_root(|root| {
        FD_CACHE.with(|cache| {
            cache
                .with(
                    path,
                    || {
                        root.open_at(
                            wt::PathFlags::empty(),
                            path,
                            wt::OpenFlags::empty(),
                            wt::DescriptorFlags::READ,
                        )
                    },
                    use_it,
                )
                .map_err(map_err)?
                .map_err(map_err)
        })
    })
}

/// Turn a wasi:filesystem `error-code` into our backing `error`.
/// The taxonomies overlap; anything we don't have a dedicated
/// variant for lands in `Other(name)` — that becomes an opaque
/// "backend error" from the overlay's point of view.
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

/// wasi `datetime` → nanoseconds since epoch. Overflow → clamp to
/// u64::MAX; realistic filesystems won't hit that this side of
/// wildly-post-heat-death.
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
        // Chunked-read hot path: the cache turns N chunk reads on the
        // same path into 1 open + N reads instead of N opens + N
        // reads + N closes. `_eof` is intentionally ignored — callers
        // compare bytes.len() vs `len`.
        with_cached_file(&path, |fh| {
            let (data, _eof) = fh.read(len as u64, offset)?;
            Ok(data)
        })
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

    fn sync() -> Result<(), bt::Error> {
        with_root(|root| root.sync().map_err(map_err))
    }
}

bindings::export!(Component with_types_in bindings);
