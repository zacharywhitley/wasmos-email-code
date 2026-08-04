//! Pure conversion helpers between `wasi:filesystem/types` (wt) and
//! `mux:fs/backend-types` (bt). Kept in its own module (not gated on
//! `target_arch = "wasm32"`) so native tests can exercise the collapse
//! rules without wit-bindgen's abi-side generated code running.
//!
//! Direction convention (adapter side):
//!   - arguments arrive from the mux in `bt`, get converted to `wt`
//!     before being passed to the imported wasi:filesystem method
//!   - returns from wasi are in `wt`, get converted to `bt` before
//!     being handed back through our `mux:fs/backend-b` export
//!
//! The mux (`crates/fs-mux/src/lib.rs`) does the exact mirror.

// These helpers are consumed by `wasm_impl` (gated on wasm32); on native
// builds they only get exercised by the tests below, so the "unused"
// warnings would be noise. Keep native cargo check clean.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

use crate::bindings::mux::fs::backend_types as bt;
use crate::bindings::wasi::filesystem::types as wt;

/// wasi -> mux-backend. wasi's error-code is a superset; anything not in
/// the mux subset collapses to `Io`, matching the mux's own "conservative
/// fallback" convention for the reverse direction.
pub(crate) fn ec_wt_to_bt(e: wt::ErrorCode) -> bt::ErrorCode {
    use bt::ErrorCode as B;
    use wt::ErrorCode as W;
    match e {
        W::Access => B::Access,
        W::WouldBlock => B::WouldBlock,
        W::Already => B::Already,
        W::BadDescriptor => B::BadDescriptor,
        W::Busy => B::Busy,
        W::Exist => B::Exist,
        W::Invalid => B::Invalid,
        W::Io => B::Io,
        W::IsDirectory => B::IsDirectory,
        W::Loop => B::Loop,
        W::NameTooLong => B::NameTooLong,
        W::NoEntry => B::NoEntry,
        W::InsufficientSpace => B::InsufficientSpace,
        W::NotDirectory => B::NotDirectory,
        W::NotEmpty => B::NotEmpty,
        W::NotPermitted => B::NotPermitted,
        W::NotRecoverable => B::NotRecoverable,
        W::Overflow => B::Overflow,
        W::Pipe => B::Pipe,
        W::ReadOnly => B::ReadOnly,
        W::Unsupported => B::Unsupported,
        // TODO(mirror-full): expose the remaining wasi codes in backend-types
        // and route them through instead of collapsing to Io.
        _ => B::Io,
    }
}

pub(crate) fn dt_wt_to_bt(t: wt::DescriptorType) -> bt::DescriptorType {
    use bt::DescriptorType as B;
    use wt::DescriptorType as W;
    match t {
        W::Unknown => B::Unknown,
        W::BlockDevice => B::BlockDevice,
        W::CharacterDevice => B::CharacterDevice,
        W::Directory => B::Directory,
        W::Fifo => B::Fifo,
        W::SymbolicLink => B::SymbolicLink,
        W::RegularFile => B::RegularFile,
        W::Socket => B::Socket,
    }
}

pub(crate) fn df_wt_to_bt(f: wt::DescriptorFlags) -> bt::DescriptorFlags {
    let mut out = bt::DescriptorFlags::empty();
    if f.contains(wt::DescriptorFlags::READ) {
        out |= bt::DescriptorFlags::READ;
    }
    if f.contains(wt::DescriptorFlags::WRITE) {
        out |= bt::DescriptorFlags::WRITE;
    }
    if f.contains(wt::DescriptorFlags::FILE_INTEGRITY_SYNC) {
        out |= bt::DescriptorFlags::FILE_INTEGRITY_SYNC;
    }
    if f.contains(wt::DescriptorFlags::DATA_INTEGRITY_SYNC) {
        out |= bt::DescriptorFlags::DATA_INTEGRITY_SYNC;
    }
    if f.contains(wt::DescriptorFlags::REQUESTED_WRITE_SYNC) {
        out |= bt::DescriptorFlags::REQUESTED_WRITE_SYNC;
    }
    if f.contains(wt::DescriptorFlags::MUTATE_DIRECTORY) {
        out |= bt::DescriptorFlags::MUTATE_DIRECTORY;
    }
    out
}

pub(crate) fn df_bt_to_wt(f: bt::DescriptorFlags) -> wt::DescriptorFlags {
    let mut out = wt::DescriptorFlags::empty();
    if f.contains(bt::DescriptorFlags::READ) {
        out |= wt::DescriptorFlags::READ;
    }
    if f.contains(bt::DescriptorFlags::WRITE) {
        out |= wt::DescriptorFlags::WRITE;
    }
    if f.contains(bt::DescriptorFlags::FILE_INTEGRITY_SYNC) {
        out |= wt::DescriptorFlags::FILE_INTEGRITY_SYNC;
    }
    if f.contains(bt::DescriptorFlags::DATA_INTEGRITY_SYNC) {
        out |= wt::DescriptorFlags::DATA_INTEGRITY_SYNC;
    }
    if f.contains(bt::DescriptorFlags::REQUESTED_WRITE_SYNC) {
        out |= wt::DescriptorFlags::REQUESTED_WRITE_SYNC;
    }
    if f.contains(bt::DescriptorFlags::MUTATE_DIRECTORY) {
        out |= wt::DescriptorFlags::MUTATE_DIRECTORY;
    }
    out
}

pub(crate) fn pf_bt_to_wt(f: bt::PathFlags) -> wt::PathFlags {
    let mut out = wt::PathFlags::empty();
    if f.contains(bt::PathFlags::SYMLINK_FOLLOW) {
        out |= wt::PathFlags::SYMLINK_FOLLOW;
    }
    out
}

pub(crate) fn of_bt_to_wt(f: bt::OpenFlags) -> wt::OpenFlags {
    let mut out = wt::OpenFlags::empty();
    if f.contains(bt::OpenFlags::CREATE) {
        out |= wt::OpenFlags::CREATE;
    }
    if f.contains(bt::OpenFlags::DIRECTORY) {
        out |= wt::OpenFlags::DIRECTORY;
    }
    if f.contains(bt::OpenFlags::EXCLUSIVE) {
        out |= wt::OpenFlags::EXCLUSIVE;
    }
    if f.contains(bt::OpenFlags::TRUNCATE) {
        out |= wt::OpenFlags::TRUNCATE;
    }
    out
}

// Datetime is a shared record aliased to the same underlying
// wasi:clocks/wall-clock/datetime on both sides, so what looks like a
// "conversion" is really a field copy. Kept as a helper so the mirror-
// of-the-mux structure stays visible.
pub(crate) fn stat_wt_to_bt(s: wt::DescriptorStat) -> bt::DescriptorStat {
    bt::DescriptorStat {
        type_: dt_wt_to_bt(s.type_),
        link_count: s.link_count,
        size: s.size,
        data_access_timestamp: s.data_access_timestamp,
        data_modification_timestamp: s.data_modification_timestamp,
        status_change_timestamp: s.status_change_timestamp,
    }
}

pub(crate) fn nts_bt_to_wt(t: bt::NewTimestamp) -> wt::NewTimestamp {
    match t {
        bt::NewTimestamp::NoChange => wt::NewTimestamp::NoChange,
        bt::NewTimestamp::Now => wt::NewTimestamp::Now,
        bt::NewTimestamp::Timestamp(d) => wt::NewTimestamp::Timestamp(d),
    }
}

pub(crate) fn mhv_wt_to_bt(v: wt::MetadataHashValue) -> bt::MetadataHashValue {
    bt::MetadataHashValue {
        lower: v.lower,
        upper: v.upper,
    }
}

pub(crate) fn de_wt_to_bt(e: wt::DirectoryEntry) -> bt::DirectoryEntry {
    bt::DirectoryEntry {
        type_: dt_wt_to_bt(e.type_),
        name: e.name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ec_maps_mux_subset_faithfully() {
        // Sample the round-trippable codes to catch mis-wired enum arms.
        assert_eq!(ec_wt_to_bt(wt::ErrorCode::Access), bt::ErrorCode::Access);
        assert_eq!(ec_wt_to_bt(wt::ErrorCode::NoEntry), bt::ErrorCode::NoEntry);
        assert_eq!(
            ec_wt_to_bt(wt::ErrorCode::Unsupported),
            bt::ErrorCode::Unsupported
        );
        assert_eq!(
            ec_wt_to_bt(wt::ErrorCode::ReadOnly),
            bt::ErrorCode::ReadOnly
        );
    }

    #[test]
    fn ec_collapses_wasi_only_codes_to_io() {
        // wasi has ~20 codes not in the mux subset. Sample a few to
        // confirm the catch-all matches instead of panicking.
        // TODO(mirror-full): once backend-types.error-code grows to full
        // coverage, these should map faithfully and this test flips.
        assert_eq!(ec_wt_to_bt(wt::ErrorCode::CrossDevice), bt::ErrorCode::Io);
        assert_eq!(ec_wt_to_bt(wt::ErrorCode::Deadlock), bt::ErrorCode::Io);
        assert_eq!(ec_wt_to_bt(wt::ErrorCode::InvalidSeek), bt::ErrorCode::Io);
        assert_eq!(
            ec_wt_to_bt(wt::ErrorCode::TooManyLinks),
            bt::ErrorCode::Io
        );
    }

    #[test]
    fn descriptor_type_round_trip() {
        // Every wt variant maps to a distinct bt variant.
        let all = [
            wt::DescriptorType::Unknown,
            wt::DescriptorType::BlockDevice,
            wt::DescriptorType::CharacterDevice,
            wt::DescriptorType::Directory,
            wt::DescriptorType::Fifo,
            wt::DescriptorType::SymbolicLink,
            wt::DescriptorType::RegularFile,
            wt::DescriptorType::Socket,
        ];
        // Same order in bt; enum discriminants line up.
        let mapped: Vec<bt::DescriptorType> = all.iter().map(|t| dt_wt_to_bt(*t)).collect();
        // Sanity: no accidental duplicates.
        for i in 0..mapped.len() {
            for j in (i + 1)..mapped.len() {
                assert_ne!(mapped[i], mapped[j], "dt map collision at {i},{j}");
            }
        }
    }

    #[test]
    fn descriptor_flags_round_trip_bt_to_wt_to_bt() {
        // All-set case: every bt flag survives a bt -> wt -> bt round trip.
        let full = bt::DescriptorFlags::READ
            | bt::DescriptorFlags::WRITE
            | bt::DescriptorFlags::FILE_INTEGRITY_SYNC
            | bt::DescriptorFlags::DATA_INTEGRITY_SYNC
            | bt::DescriptorFlags::REQUESTED_WRITE_SYNC
            | bt::DescriptorFlags::MUTATE_DIRECTORY;
        assert_eq!(df_wt_to_bt(df_bt_to_wt(full)), full);
    }

    #[test]
    fn path_and_open_flags_translate() {
        assert_eq!(
            pf_bt_to_wt(bt::PathFlags::SYMLINK_FOLLOW),
            wt::PathFlags::SYMLINK_FOLLOW
        );
        let of = bt::OpenFlags::CREATE
            | bt::OpenFlags::DIRECTORY
            | bt::OpenFlags::EXCLUSIVE
            | bt::OpenFlags::TRUNCATE;
        let want = wt::OpenFlags::CREATE
            | wt::OpenFlags::DIRECTORY
            | wt::OpenFlags::EXCLUSIVE
            | wt::OpenFlags::TRUNCATE;
        assert_eq!(of_bt_to_wt(of), want);
    }

    #[test]
    fn stat_preserves_shared_fields() {
        // Datetimes are the same underlying wasi:clocks type on both sides,
        // so a stat conversion is a field copy. Verify no fields are
        // dropped or reordered.
        let s = wt::DescriptorStat {
            type_: wt::DescriptorType::RegularFile,
            link_count: 3,
            size: 1234,
            data_access_timestamp: None,
            data_modification_timestamp: None,
            status_change_timestamp: None,
        };
        let out = stat_wt_to_bt(s);
        assert_eq!(out.type_, bt::DescriptorType::RegularFile);
        assert_eq!(out.link_count, 3);
        assert_eq!(out.size, 1234);
    }

    #[test]
    fn new_timestamp_variants() {
        match nts_bt_to_wt(bt::NewTimestamp::NoChange) {
            wt::NewTimestamp::NoChange => (),
            _ => panic!("no-change lost"),
        }
        match nts_bt_to_wt(bt::NewTimestamp::Now) {
            wt::NewTimestamp::Now => (),
            _ => panic!("now lost"),
        }
    }

    #[test]
    fn metadata_hash_pass_through() {
        let v = wt::MetadataHashValue {
            lower: 0xdead_beef,
            upper: 0xcafe_babe,
        };
        let out = mhv_wt_to_bt(v);
        assert_eq!(out.lower, 0xdead_beef);
        assert_eq!(out.upper, 0xcafe_babe);
    }

    #[test]
    fn directory_entry_pass_through() {
        let e = wt::DirectoryEntry {
            type_: wt::DescriptorType::Directory,
            name: "foo".to_string(),
        };
        let out = de_wt_to_bt(e);
        assert_eq!(out.type_, bt::DescriptorType::Directory);
        assert_eq!(out.name, "foo");
    }
}
