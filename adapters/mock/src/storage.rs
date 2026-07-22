//! Vec-backed storage for mock memories, tables, and globals.
//!
//! Each type is a thin wrapper around a byte / value vector with the
//! type descriptor recorded alongside it. Operations model the WIT
//! semantics literally — no engine features (mprotect, virtual pages,
//! sparse allocation) are simulated. Growth is best-effort: the mock
//! caps at the declared `max` if set, otherwise at `u32::MAX` pages
//! (memory) or elements (tables), whichever is smaller than the
//! platform allocator can serve.

use wasmcm_host_api::error::{Error, TrapCode};
use wasmcm_host_api::value::{GlobalType, MemoryType, TableType, ValType, Value};

/// Wasm linear-memory page size in bytes.
pub const PAGE_SIZE: u64 = 64 * 1024;

/// Core-Wasm 32-bit memory maximum, in pages. A `MemoryType` with
/// `is64 == false` cannot exceed this — the mock enforces the cap
/// regardless of what the caller declared as `max_pages`.
pub const MAX_PAGES_32: u64 = 65_536;

/// In-memory backing for a mock `memory` resource.
#[derive(Debug)]
pub struct MemoryStore {
    ty: MemoryType,
    bytes: Vec<u8>,
}

impl MemoryStore {
    /// Allocate a memory whose initial size matches `ty.min_pages`.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when the declared `min_pages` exceeds the
    /// spec-defined maximum for the address-width flag (65 536 pages
    /// for `is64 == false`, unlimited otherwise) or when the resulting
    /// byte count does not fit in the host's `usize`.
    pub fn new(ty: MemoryType) -> Result<Self, Error> {
        // Enforce the core-Wasm 32-bit cap before touching the
        // allocator so a bogus declaration fails deterministically.
        if !ty.is64 && ty.min_pages > MAX_PAGES_32 {
            return Err(Error::Invalid(format!(
                "mock memory new: is64=false min_pages {} exceeds core-Wasm 65536-page cap",
                ty.min_pages,
            )));
        }
        let bytes_len =
            usize::try_from(ty.min_pages.saturating_mul(PAGE_SIZE)).map_err(|_| {
                Error::Invalid("mock memory new: byte length overflows usize".into())
            })?;
        Ok(Self {
            ty,
            bytes: vec![0u8; bytes_len],
        })
    }

    /// Declared type.
    #[must_use]
    pub const fn ty(&self) -> MemoryType {
        self.ty
    }

    /// Current size in Wasm pages.
    #[must_use]
    pub fn size_pages(&self) -> u64 {
        // The buffer length is always a multiple of PAGE_SIZE because
        // grow() only extends by whole pages.
        (self.bytes.len() as u64) / PAGE_SIZE
    }

    /// Grow by `delta_pages` pages. Returns the previous page count.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when growth would exceed the declared maximum or
    /// when the resulting size would not fit in the host's `usize`.
    pub fn grow(&mut self, delta_pages: u64) -> Result<u64, Error> {
        let prev_pages = self.size_pages();
        let new_pages = prev_pages
            .checked_add(delta_pages)
            .ok_or_else(|| Error::Io("mock memory grow: page count overflow".into()))?;
        if !self.ty.is64 && new_pages > MAX_PAGES_32 {
            return Err(Error::Io(format!(
                "mock memory grow: is64=false result {new_pages} exceeds core-Wasm 65536-page cap",
            )));
        }
        if let Some(max) = self.ty.max_pages {
            if new_pages > max {
                return Err(Error::Io(
                    "mock memory grow: exceeds declared maximum".into(),
                ));
            }
        }
        let new_len = new_pages
            .checked_mul(PAGE_SIZE)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| Error::Io("mock memory grow: byte length overflow".into()))?;
        self.bytes.resize(new_len, 0);
        Ok(prev_pages)
    }

    /// Range-check a `[offset, offset + length)` byte window and
    /// return the equivalent `usize` bounds.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on arithmetic overflow, [`Error::Trap`] with
    /// [`TrapCode::MemoryOutOfBounds`] on a window beyond the allocation.
    pub fn range_ok(&self, offset: u64, length: u64) -> Result<(usize, usize), Error> {
        let end = offset
            .checked_add(length)
            .ok_or_else(|| Error::Io("mock memory range: offset+length overflow".into()))?;
        let start = usize::try_from(offset)
            .map_err(|_| Error::Io("mock memory range: offset > usize".into()))?;
        let end_us =
            usize::try_from(end).map_err(|_| Error::Io("mock memory range: end > usize".into()))?;
        if end_us > self.bytes.len() {
            return Err(Error::Trap(TrapCode::MemoryOutOfBounds));
        }
        Ok((start, end_us))
    }

    /// Copy `length` bytes out of memory starting at `offset`.
    ///
    /// # Errors
    ///
    /// See [`MemoryStore::range_ok`].
    pub fn read(&self, offset: u64, length: u64) -> Result<Vec<u8>, Error> {
        let (s, e) = self.range_ok(offset, length)?;
        Ok(self.bytes[s..e].to_vec())
    }

    /// Copy `bytes.len()` bytes into memory at `offset`.
    ///
    /// # Errors
    ///
    /// See [`MemoryStore::range_ok`].
    pub fn write(&mut self, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        let (s, e) = self.range_ok(offset, bytes.len() as u64)?;
        self.bytes[s..e].copy_from_slice(bytes);
        Ok(())
    }

    /// Read a single byte.
    ///
    /// # Errors
    ///
    /// See [`MemoryStore::range_ok`].
    pub fn read_u8(&self, offset: u64) -> Result<u8, Error> {
        let (s, _) = self.range_ok(offset, 1)?;
        Ok(self.bytes[s])
    }

    /// Write a single byte.
    ///
    /// # Errors
    ///
    /// See [`MemoryStore::range_ok`].
    pub fn write_u8(&mut self, offset: u64, v: u8) -> Result<(), Error> {
        let (s, _) = self.range_ok(offset, 1)?;
        self.bytes[s] = v;
        Ok(())
    }
}

/// Macro-generated typed read/write helpers for little-endian
/// integer / float values. Every helper is a range check + a
/// `<T>::from_le_bytes` / `to_le_bytes`.
macro_rules! typed_mem_ops {
    ($( $ty:ty, $read:ident, $write:ident, $size:expr );* $(;)?) => {
        impl MemoryStore {
            $(
                #[doc = concat!("Read a little-endian `", stringify!($ty), "`.")]
                ///
                /// # Errors
                ///
                /// See [`MemoryStore::range_ok`].
                pub fn $read(&self, offset: u64) -> Result<$ty, Error> {
                    let (s, e) = self.range_ok(offset, $size)?;
                    let mut buf = [0u8; $size];
                    buf.copy_from_slice(&self.bytes[s..e]);
                    Ok(<$ty>::from_le_bytes(buf))
                }

                #[doc = concat!("Write a little-endian `", stringify!($ty), "`.")]
                ///
                /// # Errors
                ///
                /// See [`MemoryStore::range_ok`].
                pub fn $write(&mut self, offset: u64, v: $ty) -> Result<(), Error> {
                    let (s, e) = self.range_ok(offset, $size)?;
                    self.bytes[s..e].copy_from_slice(&v.to_le_bytes());
                    Ok(())
                }
            )*
        }
    };
}

typed_mem_ops! {
    u16, read_u16, write_u16, 2;
    u32, read_u32, write_u32, 4;
    u64, read_u64, write_u64, 8;
    f32, read_f32, write_f32, 4;
    f64, read_f64, write_f64, 8;
}

/// In-memory backing for a mock `table` resource.
#[derive(Debug)]
pub struct TableStore {
    ty: TableType,
    elements: Vec<Value>,
}

impl TableStore {
    /// Allocate a table pre-filled with `init` up to `ty.min`.
    ///
    /// # Panics
    ///
    /// Panics if `init.ty() != ty.element` — the mock is strict.
    #[must_use]
    pub fn new(ty: TableType, init: Value) -> Self {
        assert_eq!(
            init.ty(),
            ty.element,
            "mock table init value type must match element type",
        );
        let len = usize::try_from(ty.min).expect("mock table len fits in usize");
        Self {
            ty,
            elements: vec![init; len],
        }
    }

    /// Declared type.
    #[must_use]
    pub const fn ty(&self) -> TableType {
        self.ty
    }

    /// Current element count.
    ///
    /// # Panics
    ///
    /// Panics on the platforms where a `usize` cannot be narrowed to a
    /// `u32` — the mock tests never build a table that large.
    #[must_use]
    pub fn size(&self) -> u32 {
        u32::try_from(self.elements.len()).expect("mock table size fits in u32")
    }

    /// Grow by `delta` slots, filled with `init`. Returns previous size.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] on maximum-exceeded or `init` type mismatch.
    ///
    /// # Panics
    ///
    /// Panics on platforms where the resulting element count does not
    /// fit into a `usize` (would require a >4-billion-slot table on
    /// 32-bit hosts — well past what a mock exercises).
    pub fn grow(&mut self, delta: u32, init: Value) -> Result<u32, Error> {
        if init.ty() != self.ty.element {
            return Err(Error::Io(
                "mock table grow: init value type mismatch".into(),
            ));
        }
        let prev = self.size();
        let new = prev
            .checked_add(delta)
            .ok_or_else(|| Error::Io("mock table grow: size overflow".into()))?;
        if let Some(max) = self.ty.max {
            if new > max {
                return Err(Error::Io(
                    "mock table grow: exceeds declared maximum".into(),
                ));
            }
        }
        self.elements.resize(
            usize::try_from(new).expect("mock table len fits in usize"),
            init,
        );
        Ok(prev)
    }

    /// Read the element at `index`.
    ///
    /// # Errors
    ///
    /// [`Error::Trap`] with [`TrapCode::TableOutOfBounds`] if out of range.
    ///
    /// # Panics
    ///
    /// Panics on the platforms where a `u32` cannot widen to a `usize`
    /// — none the mock supports in practice.
    pub fn get(&self, index: u32) -> Result<Value, Error> {
        let i = usize::try_from(index).expect("index fits in usize");
        self.elements
            .get(i)
            .copied()
            .ok_or(Error::Trap(TrapCode::TableOutOfBounds))
    }

    /// Write `v` at `index`.
    ///
    /// # Errors
    ///
    /// [`Error::Trap`] with [`TrapCode::TableOutOfBounds`] on out-of-range;
    /// [`Error::Io`] on element-type mismatch.
    ///
    /// # Panics
    ///
    /// Panics on the platforms where a `u32` cannot widen to a `usize`
    /// — none the mock supports in practice.
    pub fn set(&mut self, index: u32, v: Value) -> Result<(), Error> {
        if v.ty() != self.ty.element {
            return Err(Error::Io("mock table set: value type mismatch".into()));
        }
        let i = usize::try_from(index).expect("index fits in usize");
        let slot = self
            .elements
            .get_mut(i)
            .ok_or(Error::Trap(TrapCode::TableOutOfBounds))?;
        *slot = v;
        Ok(())
    }
}

/// In-memory backing for a mock `global` resource.
#[derive(Debug)]
pub struct GlobalStore {
    ty: GlobalType,
    value: Value,
}

impl GlobalStore {
    /// Construct with `initial` as the starting value.
    ///
    /// # Panics
    ///
    /// Panics if `initial.ty() != ty.content` — the mock is strict.
    #[must_use]
    pub fn new(ty: GlobalType, initial: Value) -> Self {
        assert_eq!(
            initial.ty(),
            ty.content,
            "mock global initial value type must match content type",
        );
        Self { ty, value: initial }
    }

    /// Declared type.
    #[must_use]
    pub const fn ty(&self) -> GlobalType {
        self.ty
    }

    /// Current value.
    #[must_use]
    pub const fn get(&self) -> Value {
        self.value
    }

    /// Assign `v`. Enforces `mutable` and value-type matching.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] on write to an immutable global or on
    /// value-type mismatch.
    pub fn set(&mut self, v: Value) -> Result<(), Error> {
        if !self.ty.mutable {
            return Err(Error::Invalid("write to immutable global".into()));
        }
        if v.ty() != self.ty.content {
            return Err(Error::Invalid("global set: value type mismatch".into()));
        }
        self.value = v;
        Ok(())
    }
}

/// Return the zero-initialised [`Value`] appropriate for `t`. Used
/// when a mock module exports a memory / table / global whose spec
/// does not name an explicit initial value.
#[must_use]
pub const fn default_value(t: ValType) -> Value {
    match t {
        ValType::I32 => Value::I32(0),
        ValType::I64 => Value::I64(0),
        ValType::F32 => Value::F32(0.0),
        ValType::F64 => Value::F64(0.0),
        ValType::V128 => Value::V128(0),
        ValType::FuncRef => Value::FuncRef(None),
        ValType::ExternRef => Value::ExternRef(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_grow_and_typed_read_write_round_trip() {
        let ty = MemoryType {
            min_pages: 1,
            max_pages: Some(2),
            shared: false,
            is64: false,
        };
        let mut m = MemoryStore::new(ty).unwrap();
        assert_eq!(m.size_pages(), 1);
        assert_eq!(m.grow(1).unwrap(), 1);
        assert_eq!(m.size_pages(), 2);
        assert!(m.grow(1).is_err(), "must reject growth past max");

        m.write_u32(16, 0xdead_beef).unwrap();
        assert_eq!(m.read_u32(16).unwrap(), 0xdead_beef);
        m.write_f64(64, 1.5).unwrap();
        assert!((m.read_f64(64).unwrap() - 1.5).abs() < f64::EPSILON);
    }

    #[test]
    fn memory_range_check_traps() {
        let ty = MemoryType {
            min_pages: 1,
            max_pages: None,
            shared: false,
            is64: false,
        };
        let m = MemoryStore::new(ty).unwrap();
        let err = m.read(PAGE_SIZE - 1, 4).unwrap_err();
        match err {
            Error::Trap(TrapCode::MemoryOutOfBounds) => {}
            other => panic!("expected MemoryOutOfBounds trap, got {other:?}"),
        }
    }

    #[test]
    fn table_grow_and_get_set() {
        let ty = TableType {
            element: ValType::FuncRef,
            min: 2,
            max: Some(4),
        };
        let mut t = TableStore::new(ty, Value::FuncRef(None));
        assert_eq!(t.size(), 2);
        assert_eq!(t.grow(2, Value::FuncRef(None)).unwrap(), 2);
        assert!(t.grow(1, Value::FuncRef(None)).is_err());
        t.set(3, Value::FuncRef(None)).unwrap();
        assert_eq!(t.get(3).unwrap(), Value::FuncRef(None));
        assert!(matches!(
            t.get(99),
            Err(Error::Trap(TrapCode::TableOutOfBounds))
        ));
    }

    #[test]
    fn global_immutable_write_rejected() {
        let ty = GlobalType {
            content: ValType::I32,
            mutable: false,
        };
        let mut g = GlobalStore::new(ty, Value::I32(7));
        assert_eq!(g.get(), Value::I32(7));
        assert!(matches!(g.set(Value::I32(9)), Err(Error::Invalid(_))));
    }

    /// Regression test for mock-review finding #3 (part a).
    /// A `MemoryType` with `is64 == false` must not be allowed to
    /// declare more than 65 536 initial pages — that is the core-Wasm
    /// 32-bit memory ceiling. Attempting it at construction time
    /// must fail with [`Error::Invalid`].
    #[test]
    fn memory_new_rejects_min_pages_over_32bit_cap() {
        let ty = MemoryType {
            min_pages: MAX_PAGES_32 + 1,
            max_pages: None,
            shared: false,
            is64: false,
        };
        let err = MemoryStore::new(ty).unwrap_err();
        match err {
            Error::Invalid(msg) => assert!(
                msg.contains("exceeds core-Wasm 65536-page cap"),
                "unexpected error text: {msg}",
            ),
            other => panic!("expected Error::Invalid, got {other:?}"),
        }
    }

    /// Companion to the above: a `MemoryType` with `is64 == true` is
    /// permitted to declare a page count above the 32-bit cap.
    #[test]
    fn memory_new_permits_over_32bit_cap_when_is64_true() {
        // A 65_537-page 64-bit memory is a 4-GiB+ allocation; skip on
        // 32-bit hosts where byte length overflows `usize`.
        let bytes = (MAX_PAGES_32 + 1).saturating_mul(PAGE_SIZE);
        if usize::try_from(bytes).is_err() {
            return;
        }
        let ty = MemoryType {
            min_pages: MAX_PAGES_32 + 1,
            max_pages: None,
            shared: false,
            is64: true,
        };
        // Not every host actually has 4 GiB of address space to spare
        // for a mock test — accept either "constructs" or "usize
        // overflow", but reject the 32-bit-cap error path.
        match MemoryStore::new(ty) {
            Ok(_) => {}
            Err(Error::Invalid(msg)) => {
                assert!(
                    !msg.contains("exceeds core-Wasm 65536-page cap"),
                    "is64=true must not trip the 32-bit cap: {msg}",
                );
            }
            Err(other) => panic!("unexpected error: {other:?}"),
        }
    }

    /// Regression test for mock-review finding #3 (part b).
    /// Growing an `is64 == false` memory past the 65 536-page cap
    /// must fail even when no explicit `max_pages` was declared.
    #[test]
    fn memory_grow_rejects_over_32bit_cap_without_declared_max() {
        let ty = MemoryType {
            min_pages: 1,
            max_pages: None,
            shared: false,
            is64: false,
        };
        let mut m = MemoryStore::new(ty).unwrap();
        let err = m.grow(MAX_PAGES_32).unwrap_err();
        match err {
            Error::Io(msg) => assert!(
                msg.contains("exceeds core-Wasm 65536-page cap"),
                "unexpected error text: {msg}",
            ),
            other => panic!("expected Error::Io, got {other:?}"),
        }
        assert_eq!(m.size_pages(), 1, "failed grow must not mutate size");
    }
}
