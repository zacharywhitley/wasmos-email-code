//! `wasi:filesystem → overlay-fs:backing/base-store` adapter.
//!
//! One component instance holds one wasi:filesystem root descriptor
//! (the first preopen). Every backing method routes through that
//! descriptor.
//!
//! Read-only surface: `stat`, `read`, `list-dir`, `sync`. See the
//! sibling `adapter-overlay` crate for the writable variant.

#[allow(warnings)]
mod bindings;

use std::cell::OnceCell;

use bindings::exports::overlay_fs::backing::base_store::Guest;
use bindings::overlay_fs::backing::types as bt;
use bindings::wasi::filesystem::preopens as wp;
use bindings::wasi::filesystem::types as wt;

// Cached root descriptor. Owned for the lifetime of the component
// instance — WASI descriptors are resources; dropping this would
// close the preopen.
//
// `thread_local!` because component-model wasm is single-threaded
// and `wt::Descriptor` isn't `Sync`. `OnceCell` because we resolve
// lazily on first use.
thread_local! {
    static ROOT: OnceCell<wt::Descriptor> = const { OnceCell::new() };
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
        with_root(|root| {
            // Open read-only, then chunked read. wasi:filesystem's
            // descriptor.read returns (bytes, eof) — we ignore eof
            // because the caller can compare bytes.len() vs len.
            let fh = root
                .open_at(
                    wt::PathFlags::empty(),
                    &path,
                    wt::OpenFlags::empty(),
                    wt::DescriptorFlags::READ,
                )
                .map_err(map_err)?;
            let (data, _eof) = fh.read(len as u64, offset).map_err(map_err)?;
            // fh drops here → wasi:filesystem closes the underlying
            // handle. Every backing.read spawns a fresh open — cheap
            // for a first pass; a future optimization can cache
            // recent opens.
            Ok(data)
        })
    }

    fn list_dir(path: String) -> Result<Vec<bt::DirEntry>, bt::Error> {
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
