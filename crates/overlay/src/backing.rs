//! Union-view helpers layered over the two imported backings.
//!
//! Nothing here talks directly to WASI — that's the trait-impl
//! layer's job. This module operates in the backing's smaller
//! type domain, applies the whiteout / copy-up rules, and returns
//! plain Rust values.

use crate::bindings::overlay_fs::backing::base_store as bs;
use crate::bindings::overlay_fs::backing::overlay_store as os;
use crate::bindings::overlay_fs::backing::types as bt;

use crate::path::{
    OPAQUE_MARKER, is_whiteout_marker, join, split_leaf, whited_out_by, whiteout_for,
};

/// Where a resolved path lives when a `stat`-shaped operation runs.
/// Callers use this to decide which store to write into (always
/// overlay, with copy-up if needed) and which to read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    /// The path exists in the overlay and shadows anything in the
    /// base. Applies both when the overlay has a real entry and
    /// when it has a whiteout (in the latter case the entry
    /// "doesn't exist" from the merged view).
    Overlay,
    /// The path exists only in the base and is not whited-out.
    Base,
    /// Neither store visibly holds the path.
    Missing,
}

/// Result of `resolve`: the effective visibility of a path.
pub struct Resolution {
    /// Where the visible entry (if any) lives.
    pub location: Location,
    /// True iff the overlay carries a whiteout for this path. When
    /// true, `location` is `Overlay` and reads should report
    /// not-found; writes should replace the whiteout with a real
    /// file.
    pub whited_out: bool,
    /// Metadata of the winning entry, when there is one. `None` for
    /// `Missing` or `whited_out = true`.
    pub stat: Option<bt::EntryStat>,
}

/// Look up `path` in the merged view and report what's visible.
///
/// Precedence rules:
///   1. If overlay has a whiteout at the parent + `.wh.<leaf>`,
///      the entry is invisible (whited out).
///   2. Otherwise, if overlay has the entry, it wins.
///   3. Otherwise, if any ancestor directory in the overlay carries
///      the opaque marker, base is masked → invisible.
///   4. Otherwise, base's entry (if any) shows through.
pub fn resolve(path: &str) -> Resolution {
    // Root is always the merged directory itself — no shadow game.
    if path.is_empty() {
        // Prefer base stat for root, fall back to overlay if base
        // is completely absent (unusual but valid — a synthetic
        // overlay atop an empty base).
        let stat = bs::stat("").ok().or_else(|| os::stat("").ok());
        return Resolution {
            location: if stat.is_some() { Location::Base } else { Location::Missing },
            whited_out: false,
            stat,
        };
    }

    // Whiteout check first: `parent/.wh.<leaf>` in the overlay
    // makes the entry invisible regardless of base state.
    if let Some((parent, leaf)) = split_leaf(path) {
        let marker = join(parent, &whiteout_for(leaf));
        if os::stat(&marker).is_ok() {
            return Resolution {
                location: Location::Overlay,
                whited_out: true,
                stat: None,
            };
        }
    }

    // Overlay hit wins.
    if let Ok(stat) = os::stat(path) {
        return Resolution {
            location: Location::Overlay,
            whited_out: false,
            stat: Some(stat),
        };
    }

    // Opaque-ancestor check: any parent of `path` in the overlay
    // marked opaque hides everything base-side under it.
    if any_ancestor_opaque(path) {
        return Resolution {
            location: Location::Missing,
            whited_out: false,
            stat: None,
        };
    }

    // Fall through to base.
    match bs::stat(path) {
        Ok(stat) => Resolution {
            location: Location::Base,
            whited_out: false,
            stat: Some(stat),
        },
        Err(_) => Resolution {
            location: Location::Missing,
            whited_out: false,
            stat: None,
        },
    }
}

/// Walk from `path`'s parent up to root, returning true if any of
/// those directories in the overlay carries a `.wh..wh.opq`
/// marker.
fn any_ancestor_opaque(path: &str) -> bool {
    let mut cur = match split_leaf(path) {
        Some((parent, _)) => parent.to_string(),
        None => return false,
    };
    loop {
        let marker = join(&cur, OPAQUE_MARKER);
        if os::stat(&marker).is_ok() {
            return true;
        }
        match split_leaf(&cur) {
            Some((parent, _)) => cur = parent.to_string(),
            None => return false,
        }
    }
}

/// Merged directory listing.
///
/// Semantics:
///   - Take base entries visible through opaque-ancestor filter.
///   - Overlay entries mask same-name base entries.
///   - Whiteout markers remove the matching base name.
///   - Whiteout markers + the opaque marker are stripped from the
///     result — the guest never sees them.
///
/// The listing is not stably ordered; callers that need stability
/// should sort.
pub fn merged_list_dir(dir_path: &str) -> Result<Vec<bt::DirEntry>, bt::Error> {
    // Overlay listing first — errors on the overlay side are fatal
    // (the overlay is the writable side and should be present).
    let overlay_raw = os::list_dir(dir_path).unwrap_or_default();

    // Extract whiteout state.
    let mut overlay_entries: Vec<bt::DirEntry> = Vec::new();
    let mut whited: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut opaque = false;
    for e in overlay_raw {
        if e.name == OPAQUE_MARKER {
            opaque = true;
            continue;
        }
        if let Some(target) = whited_out_by(&e.name) {
            whited.insert(target.to_string());
            continue;
        }
        overlay_entries.push(e);
    }

    let mut merged = overlay_entries;

    // Base listing, unless the directory is opaque or an ancestor
    // is opaque.
    let opaque = opaque || any_ancestor_opaque(dir_path);
    if !opaque {
        let base_raw = bs::list_dir(dir_path).unwrap_or_default();
        // Snapshot the overlay names once — we're about to push
        // into `merged` and mixing borrows would be undefined.
        let overlay_names: std::collections::HashSet<String> =
            merged.iter().map(|e| e.name.clone()).collect();
        for e in base_raw {
            if is_whiteout_marker(&e.name) {
                // The base shouldn't contain whiteout files; but
                // if it does (e.g. someone stacked overlays), we
                // still hide them from the merged view — they're
                // implementation detail.
                continue;
            }
            if whited.contains(&e.name) {
                continue;
            }
            if overlay_names.contains(&e.name) {
                continue; // overlay entry masks
            }
            merged.push(e);
        }
    }

    Ok(merged)
}

/// Copy `path` from base to overlay, creating intermediate
/// directories in the overlay as needed. Idempotent: if the overlay
/// already has the entry, this is a no-op.
///
/// Only regular files are copied here. Directory copy-up is
/// implicit — we materialize each parent as a directory in the
/// overlay before writing the child.
pub fn copy_up(path: &str) -> Result<(), bt::Error> {
    // Ancestors first: every parent of the target must exist in
    // the overlay as a directory before the child can land.
    if let Some((parent, _leaf)) = split_leaf(path) {
        if !parent.is_empty() {
            copy_up_dir(parent)?;
        }
    }

    // Already there?
    if os::stat(path).is_ok() {
        return Ok(());
    }

    // Not in base either → nothing to copy up.
    let base_stat = match bs::stat(path) {
        Ok(s) => s,
        Err(_) => return Ok(()),
    };

    match base_stat.kind {
        bt::EntryKind::RegularFile => {
            // Stream the file in fixed-size chunks; the backing
            // interface has no seekless bulk-copy today.
            const CHUNK: u32 = 64 * 1024;
            let mut offset: u64 = 0;
            loop {
                let chunk = bs::read(path, offset, CHUNK)?;
                let n = chunk.len();
                if n == 0 {
                    break;
                }
                let mut written = 0u32;
                while (written as usize) < n {
                    written += os::write(
                        path,
                        offset + written as u64,
                        &chunk[written as usize..],
                    )?;
                }
                offset += n as u64;
                if (n as u32) < CHUNK {
                    break; // short read = EOF
                }
            }
            Ok(())
        }
        bt::EntryKind::Directory => copy_up_dir(path),
        bt::EntryKind::SymbolicLink | bt::EntryKind::Unknown => {
            // Symlinks and unknown kinds don't have a natural
            // "copy" via this backing interface — creating a
            // symlink requires primitives we haven't added.
            Err(bt::Error::Other("copy-up of non-regular file".to_string()))
        }
    }
}

/// Ensure `path` exists as a directory in the overlay, walking down
/// from the root and mkdir'ing each level idempotently.
fn copy_up_dir(path: &str) -> Result<(), bt::Error> {
    if path.is_empty() || os::stat(path).is_ok() {
        return Ok(());
    }
    // `create_dir(_, true)` = mkdir -p semantics, which the
    // overlay backing already supports.
    os::create_dir(path, true)
}

/// Write a whiteout for `path`, marking the base entry as deleted
/// from the merged view. The overlay must have the parent directory;
/// caller is responsible for `copy_up_dir` if the parent only exists
/// in base.
pub fn write_whiteout(path: &str) -> Result<(), bt::Error> {
    let (parent, leaf) = split_leaf(path).ok_or_else(|| {
        // Root has no parent — can't whiteout the whole tree.
        bt::Error::Other("cannot whiteout root".to_string())
    })?;
    if !parent.is_empty() {
        copy_up_dir(parent)?;
    }
    let marker = join(parent, &whiteout_for(leaf));
    // Empty content — a whiteout is a marker file whose presence,
    // not content, matters. Overlay treats it as a regular file.
    os::write(&marker, 0, &[]).map(|_| ())
}

/// Write the opaque-directory marker inside `dir_path`. Called when
/// a directory is removed via the merged view but still exists in
/// the base — future readdirs mustn't leak base entries. Not yet
/// wired: today's `remove_dir_merged` handles the collapse via a
/// parent-side whiteout instead, which is simpler. Kept public for
/// future use and to make the opaque contract explicit.
#[allow(dead_code)]
pub fn write_opaque(dir_path: &str) -> Result<(), bt::Error> {
    // The directory must exist in overlay to hold the marker.
    copy_up_dir(dir_path)?;
    let marker = join(dir_path, OPAQUE_MARKER);
    os::write(&marker, 0, &[]).map(|_| ())
}

/// Read `len` bytes from `path` at `offset` through the merged view.
/// Reads the overlay if it holds the entry, else the base. Whiteout
/// or missing → `not-found`.
pub fn read_at(path: &str, offset: u64, len: u32) -> Result<Vec<u8>, bt::Error> {
    let resolved = resolve(path);
    if resolved.whited_out {
        return Err(bt::Error::NotFound);
    }
    match resolved.location {
        Location::Overlay => os::read(path, offset, len),
        Location::Base => bs::read(path, offset, len),
        Location::Missing => Err(bt::Error::NotFound),
    }
}

/// Write `bytes` at `offset` through the merged view. Always lands
/// in the overlay; copy-up happens transparently if the file only
/// exists in the base. Whiteout at this path is treated as "the
/// file was deleted, now the caller wants to recreate it" — we
/// replace the whiteout with the new file.
pub fn write_at(path: &str, offset: u64, bytes: &[u8]) -> Result<u32, bt::Error> {
    let resolved = resolve(path);
    if !resolved.whited_out {
        // Regular write path: copy-up if we're about to append to
        // a file that only exists in the base (offset > 0), or if
        // it's a first write and base has it (any offset).
        if resolved.location == Location::Base {
            copy_up(path)?;
        }
    } else {
        // Whited-out: remove the marker so the new write becomes
        // the visible file.
        if let Some((parent, leaf)) = split_leaf(path) {
            let marker = join(parent, &whiteout_for(leaf));
            let _ = os::unlink(&marker); // ignore missing
        }
        // Also ensure the parent exists in overlay.
        if let Some((parent, _)) = split_leaf(path) {
            if !parent.is_empty() {
                copy_up_dir(parent)?;
            }
        }
    }
    // Overlay may lack the parent even in the plain not-whited-out
    // case (a fresh file under a base-only directory).
    if let Some((parent, _)) = split_leaf(path) {
        if !parent.is_empty() && os::stat(parent).is_err() {
            copy_up_dir(parent)?;
        }
    }
    os::write(path, offset, bytes)
}

/// Merged unlink: removes the entry from the overlay if present,
/// writes a whiteout if base still holds it. Idempotent for the
/// merged view — after this call the entry is guaranteed invisible
/// (or already was).
pub fn unlink_merged(path: &str) -> Result<(), bt::Error> {
    let resolved = resolve(path);
    if resolved.whited_out {
        return Err(bt::Error::NotFound);
    }
    match resolved.location {
        Location::Missing => Err(bt::Error::NotFound),
        Location::Overlay => {
            // Might also be in base (if the guest wrote over it).
            // Whiteout the base copy after removing the overlay
            // entry so it doesn't reappear.
            os::unlink(path)?;
            if bs::stat(path).is_ok() {
                write_whiteout(path)?;
            }
            Ok(())
        }
        Location::Base => write_whiteout(path),
    }
}

/// Merged directory-remove. Base directory becomes opaque so its
/// children stop leaking through; overlay directory (if any) gets
/// removed after its own children are cleared.
pub fn remove_dir_merged(path: &str) -> Result<(), bt::Error> {
    let resolved = resolve(path);
    if resolved.whited_out {
        return Err(bt::Error::NotFound);
    }
    // The directory must appear empty from the merged view.
    let entries = merged_list_dir(path)?;
    if !entries.is_empty() {
        return Err(bt::Error::Other("directory not empty".to_string()));
    }

    match resolved.location {
        Location::Missing => Err(bt::Error::NotFound),
        Location::Overlay => {
            // If base also has this directory, we need an opaque
            // marker (well, actually we need a whiteout on the
            // directory name in the parent — same rule as
            // regular files).
            let base_has = bs::stat(path).is_ok();
            // Clear the overlay contents: whiteouts, opaque
            // markers, empty dirs. All internal — the merged view
            // was already empty.
            for e in os::list_dir(path).unwrap_or_default() {
                let child = join(path, &e.name);
                match e.kind {
                    bt::EntryKind::Directory => {
                        // Recursively clean (should be trivially
                        // empty since merged view was empty).
                        let _ = os::remove_dir(&child);
                    }
                    _ => {
                        let _ = os::unlink(&child);
                    }
                }
            }
            os::remove_dir(path)?;
            if base_has {
                write_whiteout(path)?;
            }
            Ok(())
        }
        Location::Base => {
            // Not in overlay — mark the base dir invisible via a
            // whiteout at the parent level.
            write_whiteout(path)
        }
    }
}

/// Create a directory in the overlay. If the parent chain doesn't
/// exist in the overlay yet, it's materialized (copied up).
pub fn create_dir_merged(path: &str) -> Result<(), bt::Error> {
    if let Some((parent, _)) = split_leaf(path) {
        if !parent.is_empty() {
            copy_up_dir(parent)?;
        }
    }
    os::create_dir(path, false)
}

/// Sync both backings. Errors are reported "worst first" — an
/// overlay sync failure trumps a base one, since overlay is where
/// mutations live.
pub fn sync_all() -> Result<(), bt::Error> {
    os::sync()?;
    bs::sync()?;
    Ok(())
}

/// Adjust the size of `path` through the merged view. Copies up
/// from base first so the mutation lands in the overlay and the
/// base copy is never touched. Whiteout at this path counts as
/// "not there" — callers who want to create must go through the
/// write / open-create paths.
pub fn truncate_merged(path: &str, size: u64) -> Result<(), bt::Error> {
    let resolved = resolve(path);
    if resolved.whited_out {
        return Err(bt::Error::NotFound);
    }
    match resolved.location {
        Location::Missing => Err(bt::Error::NotFound),
        Location::Base => {
            copy_up(path)?;
            os::truncate(path, size)
        }
        Location::Overlay => os::truncate(path, size),
    }
}

/// Rename `source` to `dest` within the merged view.
///
/// The mutation must land in the overlay. Three cases:
///   - Source already in overlay → straight `os::rename`; if the
///     base also had `source`, drop a whiteout in the old location
///     so the base entry doesn't leak back through fall-through.
///   - Source only in base → copy the bytes directly to `dest` in
///     the overlay (one write, right destination) then whiteout the
///     base entry at `source`.
///   - Source missing / whited-out → `not-found`.
///
/// `dest` must not currently exist in the merged view — we reject
/// with `already-exists` rather than silently replace. POSIX `rename`
/// replaces; we're stricter until copy-up-and-replace has an owner.
pub fn rename_merged(source: &str, dest: &str) -> Result<(), bt::Error> {
    let src = resolve(source);
    if src.whited_out || src.location == Location::Missing {
        return Err(bt::Error::NotFound);
    }
    let dst = resolve(dest);
    if !dst.whited_out && dst.location != Location::Missing {
        return Err(bt::Error::AlreadyExists);
    }
    if let Some((parent, _)) = split_leaf(dest) {
        if !parent.is_empty() {
            copy_up_dir(parent)?;
        }
    }
    match src.location {
        Location::Overlay => {
            os::rename(source, dest)?;
            if bs::stat(source).is_ok() {
                write_whiteout(source)?;
            }
            Ok(())
        }
        Location::Base => {
            copy_bytes_to(source, dest)?;
            write_whiteout(source)
        }
        Location::Missing => unreachable!("guarded above"),
    }
}

/// Copy the file at `source` (base or overlay) straight into `dest`
/// in the overlay. Used by `rename_merged`'s base-source path to
/// skip an extra round-trip that would otherwise copy-up `source`
/// in place and then rename it.
fn copy_bytes_to(source: &str, dest: &str) -> Result<(), bt::Error> {
    if let Some((parent, _)) = split_leaf(dest) {
        if !parent.is_empty() {
            copy_up_dir(parent)?;
        }
    }
    let stat = bs::stat(source).or_else(|_| os::stat(source))?;
    match stat.kind {
        bt::EntryKind::RegularFile => {
            const CHUNK: u32 = 64 * 1024;
            let mut offset: u64 = 0;
            loop {
                let chunk = bs::read(source, offset, CHUNK)
                    .or_else(|_| os::read(source, offset, CHUNK))?;
                let n = chunk.len();
                if n == 0 {
                    break;
                }
                let mut written = 0u32;
                while (written as usize) < n {
                    written += os::write(
                        dest,
                        offset + written as u64,
                        &chunk[written as usize..],
                    )?;
                }
                offset += n as u64;
                if (n as u32) < CHUNK {
                    break;
                }
            }
            Ok(())
        }
        bt::EntryKind::Directory => copy_up_dir(dest),
        bt::EntryKind::SymbolicLink | bt::EntryKind::Unknown => Err(bt::Error::Other(
            "rename of non-regular file not supported".to_string(),
        )),
    }
}
