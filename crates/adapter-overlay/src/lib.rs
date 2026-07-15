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

#[allow(warnings)]
mod bindings;

use std::cell::OnceCell;

use bindings::exports::overlay_fs::backing::overlay_store::Guest;
use bindings::overlay_fs::backing::types as bt;
use bindings::wasi::filesystem::preopens as wp;
use bindings::wasi::filesystem::types as wt;

// Same one-preopen-per-instance model as adapter-base; see that
// crate's docs for the reasoning.
thread_local! {
    static ROOT: OnceCell<wt::Descriptor> = const { OnceCell::new() };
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
            let fh = root
                .open_at(
                    wt::PathFlags::empty(),
                    &path,
                    wt::OpenFlags::empty(),
                    wt::DescriptorFlags::READ,
                )
                .map_err(map_err)?;
            let (data, _eof) = fh.read(len as u64, offset).map_err(map_err)?;
            Ok(data)
        })
    }

    fn write(path: String, offset: u64, bytes: Vec<u8>) -> Result<u32, bt::Error> {
        with_root(|root| {
            // Open with CREATE (create if missing) + WRITE flag.
            // WASI's descriptor.write extends the file if `offset
            // + bytes.len()` exceeds current size, so no explicit
            // truncate/set_size needed here.
            let fh = root
                .open_at(
                    wt::PathFlags::empty(),
                    &path,
                    wt::OpenFlags::CREATE,
                    wt::DescriptorFlags::WRITE,
                )
                .map_err(map_err)?;
            let n = fh.write(&bytes, offset).map_err(map_err)?;
            Ok(n as u32)
        })
    }

    fn truncate(path: String, size: u64) -> Result<(), bt::Error> {
        with_root(|root| {
            let fh = root
                .open_at(
                    wt::PathFlags::empty(),
                    &path,
                    wt::OpenFlags::empty(),
                    wt::DescriptorFlags::WRITE,
                )
                .map_err(map_err)?;
            fh.set_size(size).map_err(map_err)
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

    fn create_dir(path: String, parents: bool) -> Result<(), bt::Error> {
        with_root(|root| {
            if !parents {
                return root.create_directory_at(&path).map_err(map_err);
            }
            // mkdir -p: walk each component, ignoring "already exists"
            // at each level. Root itself is a no-op — no path.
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
        })
    }

    fn unlink(path: String) -> Result<(), bt::Error> {
        with_root(|root| root.unlink_file_at(&path).map_err(map_err))
    }

    fn remove_dir(path: String) -> Result<(), bt::Error> {
        with_root(|root| root.remove_directory_at(&path).map_err(map_err))
    }

    fn rename(source: String, dest: String) -> Result<(), bt::Error> {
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
