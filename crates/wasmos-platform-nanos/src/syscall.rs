//! Thin wrappers over the two Nanos TPM syscalls introduced by Phase N2
//! of ADR-0019 (`docs/design/nanos-tpm-crb-transport.md` §5).
//!
//! Two safe entry points:
//!
//! * [`tpm_command`] — submit a TPM 2.0 command byte stream, receive
//!   the response into a caller-owned buffer. Wraps
//!   `nanos_sys_tpm_command`.
//! * [`tpm_status`] — read the driver's health snapshot without
//!   submitting a command. Wraps `nanos_sys_tpm_status`.
//!
//! Both convert the errno-style negative returns documented in §5.2
//! into the [`TpmSyscallError`] enum below so callers never have to
//! think about raw `long` values.
//!
//! ## Syscall numbers
//!
//! **The syscall numbers are placeholders.** The Nanos-side kernel
//! integration (Phase N2) has not landed yet, so the numbers baked in
//! below are chosen from the 400+ range which is empty in Linux's
//! syscall table (Nanos uses the Linux ABI where it can). When the
//! tegmentum/nanos PR lands and pins concrete numbers, this file must
//! be updated to match — see the `SYSCALL_TPM_COMMAND` /
//! `SYSCALL_TPM_STATUS` constants and the companion
//! `deploy/nanos/patches/README.md`.
//!
//! ## Non-Nanos targets
//!
//! Every current host in this repo (Linux / macOS CI, developer
//! laptops) is not Nanos, so the syscalls do not exist. On any target
//! other than `target_os = "nanos"` both entry points return
//! [`TpmSyscallError::NotSupported`] unconditionally without invoking
//! any FFI — the crate stays link-clean and `cargo check` on the host
//! succeeds. This is deliberate: `wasmos-platform-nanos` is a Nanos
//! platform adapter, not a portable TPM library.

#![allow(clippy::cast_possible_truncation)]
#![allow(clippy::cast_sign_loss)]

use core::time::Duration;

/// Placeholder syscall number for `nanos_sys_tpm_command`. Chosen from
/// the 400+ range which is currently empty in Linux's syscall table
/// (Nanos re-uses the Linux numbering where it can, so keeping clear of
/// occupied slots minimises collision risk against the eventual
/// integration).
///
/// **MUST be updated once the Nanos-side PR lands** — see the
/// companion `deploy/nanos/patches/README.md`.
#[cfg(target_os = "nanos")]
const SYSCALL_TPM_COMMAND: libc::c_long = 450;

/// Placeholder syscall number for `nanos_sys_tpm_status`. Same
/// placeholder-until-nanos-lands caveat as [`SYSCALL_TPM_COMMAND`].
#[cfg(target_os = "nanos")]
const SYSCALL_TPM_STATUS: libc::c_long = 451;

// ---------------------------------------------------------------------
// Public error type
// ---------------------------------------------------------------------

/// Every syscall failure mode enumerated in `nanos-tpm-crb-transport`
/// §5.2, mapped from raw errno-style returns into a typed variant.
///
/// The `Unknown(i64)` catch-all preserves the raw errno for
/// diagnostics; a well-behaved kernel MUST only return the errno codes
/// listed in §5.2, so hitting `Unknown` in production is a signal that
/// either the syscall ABI drifted from the design doc or the kernel is
/// misbehaving. `wasmos-platform-nanos` reports it faithfully rather
/// than silently mapping it into one of the named variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TpmSyscallError {
    /// `-EINVAL` per §5.2 — malformed buffers, oversized command,
    /// oversized response capacity request.
    InvalidArgument,
    /// `-ENOTSUP` per §5.2 — the TPM is not initialised. Also emitted
    /// on every non-Nanos target since the syscalls do not exist there.
    NotSupported,
    /// `-ETIMEDOUT` per §5.2 — deadline exceeded.
    TimedOut,
    /// `-EIO` per §5.2 — transport / hardware failure.
    Io,
    /// `-EAGAIN` per §5.2 — driver-busy (single-in-flight enforcement
    /// rejected a simultaneous caller).
    Again,
    /// Kernel returned an errno the ABI does not name. Raw value
    /// preserved.
    Unknown(i64),
}

impl core::fmt::Display for TpmSyscallError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidArgument => f.write_str("malformed argument (EINVAL)"),
            Self::NotSupported => f.write_str("TPM not initialised or syscall unavailable (ENOTSUP)"),
            Self::TimedOut => f.write_str("TPM command deadline exceeded (ETIMEDOUT)"),
            Self::Io => f.write_str("TPM transport / hardware failure (EIO)"),
            Self::Again => f.write_str("TPM driver busy (EAGAIN)"),
            Self::Unknown(errno) => write!(f, "unrecognised TPM syscall errno: {errno}"),
        }
    }
}

impl std::error::Error for TpmSyscallError {}

/// Health snapshot mirroring the `struct nanos_tpm_status_abi` from
/// `docs/design/nanos-tpm-crb-transport.md` §5.3.
///
/// Reproduced as `#[repr(C)]` so a raw-pointer read from the kernel
/// lands directly into this Rust struct with no serialisation step.
///
/// The leading `abi_version` field is an addition on top of §5.3's
/// documented shape — a two-byte version prefix keeps the wire ABI
/// self-describing across future extensions (adding a field, changing
/// the state enum, etc.), so `wasmos-platform-nanos` can refuse a
/// mismatched kernel loudly rather than reading garbage. The
/// Nanos-side integration MUST expose a matching field at offset zero.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NanosTpmStatusAbi {
    /// ABI version — see [`NanosTpmStatusAbi::CURRENT_ABI_VERSION`].
    pub abi_version: u32,
    /// TPM driver state, encoded per the `tpm_state` enum from §4.1.
    pub state: u32,
    /// Interface transport type — 1 = CRB, 2 = TIS (future).
    pub interface_type: u32,
    /// Monotonic timestamp of the last successful command in
    /// nanoseconds since driver init.
    pub last_success_ns: u64,
    /// Kernel-side error classification of the most recent failure.
    /// Interpretation is Nanos-specific; wasmos-side code carries it
    /// through opaquely for diagnostics.
    pub last_error_class: u32,
    /// Maximum command size the driver accepts, read from CRB
    /// capabilities at discovery time.
    pub max_command_size: u32,
    /// Maximum response size the driver returns, ditto.
    pub max_response_size: u32,
    /// Manufacturer identifier bytes (typically ASCII, right-padded).
    /// The Nanos-side design doc §6 notes that the deployment
    /// distinguishes swtpm-backed dev (SoftwareFallback provenance)
    /// from real hardware by inspecting this field. Only the low four
    /// bytes are inspected today; the full 16 are reserved so future
    /// TPM firmware/vendor tags can be surfaced without an ABI break.
    pub manufacturer: [u8; 16],
}

impl NanosTpmStatusAbi {
    /// Current wire-ABI version. Bumped when the layout of this struct
    /// changes; wasmos-side code refuses to interpret an unfamiliar
    /// version rather than reading garbage.
    pub const CURRENT_ABI_VERSION: u32 = 1;
}

/// Kernel-reported driver state, per the `tpm_state` enum from §4.1
/// of `docs/design/nanos-tpm-crb-transport.md`.
///
/// The `Unknown(u32)` catch-all mirrors [`TpmSyscallError::Unknown`] —
/// state values outside the design-doc enum are preserved verbatim so a
/// future kernel can add states without wasmos-side silently coercing
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TpmState {
    /// `TPM_STATE_UNINITIALIZED` (0)
    Uninitialized,
    /// `TPM_STATE_DISCOVERED` (1)
    Discovered,
    /// `TPM_STATE_STARTING` (2)
    Starting,
    /// `TPM_STATE_READY` (3)
    Ready,
    /// `TPM_STATE_BUSY` (4)
    Busy,
    /// `TPM_STATE_FAILED` (5)
    Failed,
    /// `TPM_STATE_SHUTDOWN` (6)
    Shutdown,
    /// State value not covered by §4.1.
    Unknown(u32),
}

impl TpmState {
    /// Decode a raw `u32` from the kernel status snapshot into the
    /// typed enum. Total: unknown values land in [`TpmState::Unknown`].
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        match raw {
            0 => Self::Uninitialized,
            1 => Self::Discovered,
            2 => Self::Starting,
            3 => Self::Ready,
            4 => Self::Busy,
            5 => Self::Failed,
            6 => Self::Shutdown,
            other => Self::Unknown(other),
        }
    }

    /// True iff the TPM is ready to accept commands — the state Phase
    /// N3 conditions its provider-row emission on.
    #[must_use]
    pub const fn is_ready(self) -> bool {
        matches!(self, Self::Ready)
    }
}

/// Typed interface transport per §5.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterfaceType {
    /// TPM 2.0 CRB (§3 — the initial target).
    Crb,
    /// TPM 2.0 TIS (§3 — deferred).
    Tis,
    /// Kernel reported an interface value the ABI does not name.
    Unknown(u32),
}

impl InterfaceType {
    /// Decode a raw `u32` interface tag into the typed enum.
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        match raw {
            1 => Self::Crb,
            2 => Self::Tis,
            other => Self::Unknown(other),
        }
    }
}

/// Rust-friendly projection of [`NanosTpmStatusAbi`] with the raw
/// fields decoded into the typed [`TpmState`] / [`InterfaceType`]
/// enums. This is what [`tpm_status`] hands callers back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NanosTpmStatus {
    /// Decoded driver state.
    pub state: TpmState,
    /// Decoded interface transport.
    pub interface: InterfaceType,
    /// Monotonic timestamp of the last successful command, forwarded
    /// verbatim from the kernel.
    pub last_success: Duration,
    /// Kernel-side error classification of the most recent failure.
    /// Left opaque — wasmos-side callers surface it in diagnostics.
    pub last_error_class: u32,
    /// Maximum command size the driver accepts.
    pub max_command_size: u32,
    /// Maximum response size the driver returns.
    pub max_response_size: u32,
    /// Manufacturer identifier bytes verbatim from the kernel — the
    /// deployment discriminator between hardware and swtpm-backed
    /// per `nanos-tpm-crb-transport.md` §6.
    pub manufacturer: [u8; 16],
}

impl NanosTpmStatus {
    /// Construct from the raw C ABI struct. Kept public so the test
    /// module can synthesise fixtures without invoking the real
    /// syscall. Returns an error if the ABI version does not match
    /// what this crate was built against.
    ///
    /// # Errors
    ///
    /// [`TpmSyscallError::Unknown`] wrapping the observed ABI version
    /// if it does not match [`NanosTpmStatusAbi::CURRENT_ABI_VERSION`]
    /// — wasmos-side code refuses to reinterpret a mismatched wire
    /// struct rather than reading garbage into `state` /
    /// `interface_type` / etc.
    pub fn from_abi(raw: NanosTpmStatusAbi) -> Result<Self, TpmSyscallError> {
        if raw.abi_version != NanosTpmStatusAbi::CURRENT_ABI_VERSION {
            return Err(TpmSyscallError::Unknown(i64::from(raw.abi_version)));
        }
        Ok(Self {
            state: TpmState::from_raw(raw.state),
            interface: InterfaceType::from_raw(raw.interface_type),
            last_success: Duration::from_nanos(raw.last_success_ns),
            last_error_class: raw.last_error_class,
            max_command_size: raw.max_command_size,
            max_response_size: raw.max_response_size,
            manufacturer: raw.manufacturer,
        })
    }

    /// Manufacturer bytes rendered as an ASCII string with trailing
    /// zeros / non-printables stripped. Used for the swtpm-vs-hardware
    /// discrimination per `nanos-tpm-crb-transport.md` §6 — swtpm
    /// stamps a recognisable tag (`"SWTPM"`, `"IBM SWTPM"`) that lets
    /// the SecurityProbe downgrade provenance from `HardwareBacked` to
    /// `SoftwareFallback`.
    #[must_use]
    pub fn manufacturer_str(&self) -> &str {
        let end = self
            .manufacturer
            .iter()
            .position(|b| !b.is_ascii_graphic() && *b != b' ')
            .unwrap_or(self.manufacturer.len());
        // SAFETY: bytes 0..end are ASCII graphic / space by the check
        // above, so the slice is valid UTF-8.
        core::str::from_utf8(&self.manufacturer[..end]).unwrap_or("")
    }
}

// ---------------------------------------------------------------------
// errno decoding — kept in one place so the two syscalls share it
// ---------------------------------------------------------------------

/// Map a `long` returned by the Nanos TPM syscall onto the typed error
/// enum. Positive returns are not errors and never reach this fn.
///
/// Marked `#[allow(dead_code)]` because on non-Nanos hosts the syscall
/// wrappers short-circuit to `NotSupported` without ever invoking the
/// real FFI, so no errno arrives to map. The Nanos-target compile
/// path calls this from `imp::tpm_command_raw` / `imp::tpm_status_raw`.
#[allow(dead_code)]
fn errno_to_error(raw: libc::c_long) -> TpmSyscallError {
    // The Nanos ABI returns a negative errno on failure. Widen to
    // i64 first — c_long is i32 on some 32-bit platforms but i64 on
    // every 64-bit target Nanos actually runs on. The identity
    // conversion on 64-bit is intentional future-proofing; the
    // `#[allow]` on the widening line silences clippy's warning
    // that today's Nanos targets don't need it.
    #[allow(clippy::useless_conversion)]
    let raw_i64: i64 = raw.into();
    let errno: i64 = if raw_i64 < 0 { raw_i64.wrapping_neg() } else { raw_i64 };
    #[allow(clippy::cast_possible_truncation)]
    match errno as libc::c_int {
        libc::EINVAL => TpmSyscallError::InvalidArgument,
        libc::ENOTSUP => TpmSyscallError::NotSupported,
        libc::ETIMEDOUT => TpmSyscallError::TimedOut,
        libc::EIO => TpmSyscallError::Io,
        libc::EAGAIN => TpmSyscallError::Again,
        _ => TpmSyscallError::Unknown(errno),
    }
}

// ---------------------------------------------------------------------
// Nanos-only extern declaration + syscall glue
// ---------------------------------------------------------------------

#[cfg(target_os = "nanos")]
mod imp {
    use super::{
        errno_to_error, NanosTpmStatusAbi, TpmSyscallError, SYSCALL_TPM_COMMAND,
        SYSCALL_TPM_STATUS,
    };
    use core::time::Duration;

    // The Nanos kernel exposes its TPM syscalls under two dedicated
    // numbers (see the placeholder constants above). We invoke them
    // via a direct wrapper here rather than a `syscall!()` macro
    // because the crate is deliberately minimal-dep: no `syscalls`
    // crate is pulled in.
    //
    // The extern block matches the C prototypes from
    // `docs/design/nanos-tpm-crb-transport.md` §5.2 and §5.3.
    unsafe extern "C" {
        fn nanos_sys_tpm_command(
            command: *const u8,
            command_length: usize,
            response: *mut u8,
            response_capacity: usize,
            response_length: *mut usize,
            timeout_ns: u64,
        ) -> libc::c_long;

        fn nanos_sys_tpm_status(out: *mut NanosTpmStatusAbi) -> libc::c_long;

        // Keep the syscall numbers "used" from the compiler's PoV so
        // they show up in the ELF's symbol table for the linker — the
        // Nanos-side integration is what pins the actual dispatch.
        // Referenced through a static so a future switch to a
        // `syscall(nr, ...)` shape has an obvious insertion point.
    }

    // Silence the "constant is never used" warning on hosts where
    // the syscall-number constants are set but the fn does not
    // invoke `syscall(nr, ...)`. When the integration lands, the
    // wrapper below switches to invoking the two syscalls by number
    // through a shared `syscall!` and these `_ = ...` bindings go
    // away.
    #[allow(dead_code)]
    const _COMMAND_NR_HANDLE: libc::c_long = SYSCALL_TPM_COMMAND;
    #[allow(dead_code)]
    const _STATUS_NR_HANDLE: libc::c_long = SYSCALL_TPM_STATUS;

    pub(super) fn tpm_command_raw(
        command: &[u8],
        response: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TpmSyscallError> {
        let mut response_length: usize = 0;
        // SAFETY: we hand the kernel valid pointer / length pairs and
        // a valid `&mut usize`; the kernel is contracted (per §5.2) to
        // clamp response writes to `response_capacity`, so no OOB
        // write into `response` is possible.
        let raw = unsafe {
            nanos_sys_tpm_command(
                command.as_ptr(),
                command.len(),
                response.as_mut_ptr(),
                response.len(),
                &mut response_length,
                timeout.as_nanos().min(u64::MAX as u128) as u64,
            )
        };
        if raw < 0 {
            Err(errno_to_error(raw))
        } else {
            Ok(response_length)
        }
    }

    pub(super) fn tpm_status_raw() -> Result<NanosTpmStatusAbi, TpmSyscallError> {
        let mut out = NanosTpmStatusAbi::default();
        // SAFETY: `out` is a valid `&mut` local; the kernel writes
        // exactly one `NanosTpmStatusAbi` and returns.
        let raw = unsafe { nanos_sys_tpm_status(&mut out) };
        if raw < 0 {
            Err(errno_to_error(raw))
        } else {
            Ok(out)
        }
    }
}

#[cfg(not(target_os = "nanos"))]
mod imp {
    //! Non-Nanos fallback. Every syscall reports NotSupported so the
    //! caller (typically `security::NanosSecurityProbe::probe`) emits
    //! an empty provider list and the resolver picks another
    //! `crypto.*` row — see `security.rs` for the fallthrough.

    use super::{NanosTpmStatusAbi, TpmSyscallError};
    use core::time::Duration;

    pub(super) fn tpm_command_raw(
        _command: &[u8],
        _response: &mut [u8],
        _timeout: Duration,
    ) -> Result<usize, TpmSyscallError> {
        Err(TpmSyscallError::NotSupported)
    }

    pub(super) fn tpm_status_raw() -> Result<NanosTpmStatusAbi, TpmSyscallError> {
        Err(TpmSyscallError::NotSupported)
    }
}

// ---------------------------------------------------------------------
// Public safe entry points
// ---------------------------------------------------------------------

/// Submit a TPM 2.0 command byte stream. On success returns the actual
/// response length written into `response`.
///
/// The kernel enforces `response.len() >= max_response_size` and
/// clamps writes accordingly (§4.3); shorter response buffers than the
/// driver's `max_response_size` reject with
/// [`TpmSyscallError::InvalidArgument`].
///
/// # Errors
///
/// Every variant of [`TpmSyscallError`] except [`TpmSyscallError::Unknown`]
/// corresponds to a named §5.2 errno; `Unknown` preserves any other
/// errno the kernel might return so wasmos-side callers can surface
/// it in diagnostics.
pub fn tpm_command(
    command: &[u8],
    response: &mut [u8],
    timeout: Duration,
) -> Result<usize, TpmSyscallError> {
    imp::tpm_command_raw(command, response, timeout)
}

/// Read the driver's health snapshot without submitting a command.
/// This is the primitive [`crate::security::NanosSecurityProbe`] polls
/// to decide whether to emit its provider row (§5.3).
///
/// # Errors
///
/// Any variant of [`TpmSyscallError`]. Notably [`TpmSyscallError::NotSupported`]
/// on every non-Nanos host — the calling probe treats that as
/// "TPM absent" and emits an empty row set.
pub fn tpm_status() -> Result<NanosTpmStatus, TpmSyscallError> {
    let raw = imp::tpm_status_raw()?;
    NanosTpmStatus::from_abi(raw)
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_decoder_covers_every_documented_variant() {
        assert_eq!(TpmState::from_raw(0), TpmState::Uninitialized);
        assert_eq!(TpmState::from_raw(1), TpmState::Discovered);
        assert_eq!(TpmState::from_raw(2), TpmState::Starting);
        assert_eq!(TpmState::from_raw(3), TpmState::Ready);
        assert_eq!(TpmState::from_raw(4), TpmState::Busy);
        assert_eq!(TpmState::from_raw(5), TpmState::Failed);
        assert_eq!(TpmState::from_raw(6), TpmState::Shutdown);
        assert_eq!(TpmState::from_raw(99), TpmState::Unknown(99));
    }

    #[test]
    fn is_ready_matches_only_ready() {
        for raw in 0u32..=6 {
            let expected = raw == 3;
            assert_eq!(
                TpmState::from_raw(raw).is_ready(),
                expected,
                "raw={raw} expected={expected}",
            );
        }
        assert!(!TpmState::from_raw(255).is_ready());
    }

    #[test]
    fn interface_decoder_covers_crb_tis_and_unknown() {
        assert_eq!(InterfaceType::from_raw(1), InterfaceType::Crb);
        assert_eq!(InterfaceType::from_raw(2), InterfaceType::Tis);
        assert_eq!(InterfaceType::from_raw(7), InterfaceType::Unknown(7));
    }

    #[test]
    fn errno_map_covers_every_named_variant_from_5_2() {
        assert_eq!(errno_to_error(-libc::c_long::from(libc::EINVAL)), TpmSyscallError::InvalidArgument);
        assert_eq!(errno_to_error(-libc::c_long::from(libc::ENOTSUP)), TpmSyscallError::NotSupported);
        assert_eq!(errno_to_error(-libc::c_long::from(libc::ETIMEDOUT)), TpmSyscallError::TimedOut);
        assert_eq!(errno_to_error(-libc::c_long::from(libc::EIO)), TpmSyscallError::Io);
        assert_eq!(errno_to_error(-libc::c_long::from(libc::EAGAIN)), TpmSyscallError::Again);
        // Any other errno lands in Unknown with the raw value preserved.
        let mystery = -12345_i64;
        match errno_to_error(mystery as libc::c_long) {
            TpmSyscallError::Unknown(v) => assert_eq!(v, 12345),
            other => panic!("expected Unknown, got {other:?}"),
        }
    }

    #[test]
    fn from_abi_rejects_mismatched_version() {
        // A wire snapshot carrying an ABI version this build does not
        // recognise must NOT be silently reinterpreted — the wire
        // fields would otherwise be read at whatever offsets a future
        // struct layout picked.
        let raw = NanosTpmStatusAbi {
            abi_version: NanosTpmStatusAbi::CURRENT_ABI_VERSION + 1,
            state: 3, // would decode to Ready if reinterpreted
            ..NanosTpmStatusAbi::default()
        };
        let err = NanosTpmStatus::from_abi(raw).expect_err("mismatched version must error");
        match err {
            TpmSyscallError::Unknown(v) => {
                assert_eq!(v, i64::from(NanosTpmStatusAbi::CURRENT_ABI_VERSION + 1));
            }
            other => panic!("expected Unknown(version), got {other:?}"),
        }
    }

    #[test]
    fn from_abi_decodes_current_version_fields() {
        let mut manufacturer = [0u8; 16];
        manufacturer[..5].copy_from_slice(b"SWTPM");
        let raw = NanosTpmStatusAbi {
            abi_version: NanosTpmStatusAbi::CURRENT_ABI_VERSION,
            state: 3,
            interface_type: 1,
            last_success_ns: 42_000,
            last_error_class: 7,
            max_command_size: 4096,
            max_response_size: 4096,
            manufacturer,
        };

        let s = NanosTpmStatus::from_abi(raw).expect("current version decodes");
        assert_eq!(s.state, TpmState::Ready);
        assert_eq!(s.interface, InterfaceType::Crb);
        assert_eq!(s.last_success, Duration::from_micros(42));
        assert_eq!(s.last_error_class, 7);
        assert_eq!(s.max_command_size, 4096);
        assert_eq!(s.max_response_size, 4096);
        assert_eq!(s.manufacturer_str(), "SWTPM");
    }

    #[test]
    fn manufacturer_str_stops_at_first_non_printable() {
        // "IBM" followed by garbage bytes — the accessor must NOT
        // leak the garbage.
        let mut manufacturer = [0u8; 16];
        manufacturer[..3].copy_from_slice(b"IBM");
        manufacturer[3] = 0x00;
        manufacturer[4] = 0xff;
        let raw = NanosTpmStatusAbi {
            abi_version: NanosTpmStatusAbi::CURRENT_ABI_VERSION,
            manufacturer,
            ..NanosTpmStatusAbi::default()
        };
        let s = NanosTpmStatus::from_abi(raw).unwrap();
        assert_eq!(s.manufacturer_str(), "IBM");
    }

    #[test]
    fn non_nanos_target_returns_not_supported() {
        // On this repo's CI + developer hosts, `target_os = "nanos"`
        // is never set, so both syscalls must report NotSupported
        // rather than link-failing or panicking.
        let cmd = [0u8; 12];
        let mut resp = [0u8; 64];
        let err = tpm_command(&cmd, &mut resp, Duration::from_millis(10)).expect_err(
            "non-nanos target must reject tpm_command",
        );
        assert_eq!(err, TpmSyscallError::NotSupported);
        let err = tpm_status().expect_err("non-nanos target must reject tpm_status");
        assert_eq!(err, TpmSyscallError::NotSupported);
    }
}
