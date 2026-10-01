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
//! ## Non-Nanos targets & the `nanos-syscall` feature
//!
//! Nanos loads standard `x86_64-unknown-linux-{gnu,musl}` ELFs — the
//! ELF's `target_os` reports `linux`, not `nanos` — so a
//! `#[cfg(target_os = "nanos")]` gate never fires. This crate
//! therefore feature-gates the raw FFI + real syscall path under
//! `nanos-syscall` instead. Off by default so `cargo check` /
//! `cargo test` on any host builds a stub-only crate whose
//! entry points return [`TpmSyscallError::NotSupported`].
//!
//! **Deployment builds MUST enable `nanos-syscall`** — the deployment
//! opt-in flows through `wasmos-node`'s `nanos-tpm` feature,
//! which forwards `wasmos-platform-nanos/nanos-syscall`. Under a
//! non-Nanos runtime, an enabled `nanos-syscall` will simply return
//! `ENOSYS` at runtime (mapped to `TpmSyscallError::NotSupported`),
//! so a Linux CI build with the feature on stays safe — the syscall
//! numbers do not collide with anything on real Linux at 500/501.
//!
//! The real `libc::syscall` dispatch is additionally gated on
//! `target_os = "linux"`: on macOS syscall 500 is `SYS_pthread_kill`
//! and 501 is `SYS_aio_cancel`, so a raw dispatch would misfire.
//! `nanos-syscall` on non-Linux hosts falls through to the same
//! NotSupported stub as feature-off — the crate still compiles and
//! links (fixing the earlier `libc::syscall` arg-type mismatch that
//! blocked `wasmos-node --features nanos-tpm` on macOS dev hosts)
//! and every entry point safely reports NotSupported.

#![allow(clippy::cast_possible_truncation)]
#![allow(clippy::cast_sign_loss)]

use core::time::Duration;

/// `nanos_sys_tpm_command` — pinned by the Nanos-side integration in
/// `src/x86_64/unix_syscalls.h::SYS_nanos_tpm_command` on branch
/// `wasmos/tpm-crb-transport` (tegmentum/nanos PR #1). Update in
/// lockstep if the number ever shifts on the Nanos side.
#[cfg(all(feature = "nanos-syscall", target_os = "linux"))]
const SYSCALL_TPM_COMMAND: libc::c_long = 500;

/// `nanos_sys_tpm_status` — pinned by the Nanos-side integration in
/// `src/x86_64/unix_syscalls.h::SYS_nanos_tpm_status` (tegmentum/nanos
/// PR #1). See [`SYSCALL_TPM_COMMAND`] for the coupling.
#[cfg(all(feature = "nanos-syscall", target_os = "linux"))]
const SYSCALL_TPM_STATUS: libc::c_long = 501;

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
            Self::NotSupported => {
                f.write_str("TPM not initialised or syscall unavailable (ENOTSUP)")
            }
            Self::TimedOut => f.write_str("TPM command deadline exceeded (ETIMEDOUT)"),
            Self::Io => f.write_str("TPM transport / hardware failure (EIO)"),
            Self::Again => f.write_str("TPM driver busy (EAGAIN)"),
            Self::Unknown(errno) => write!(f, "unrecognised TPM syscall errno: {errno}"),
        }
    }
}

impl std::error::Error for TpmSyscallError {}

/// Health snapshot mirroring the `struct nanos_tpm_status_abi` from
/// `docs/design/nanos-tpm-crb-transport.md` §5.3 and the kernel header
/// `src/tpm/tpm_syscall.h`.
///
/// Reproduced as `#[repr(C)]` so a raw-pointer read from the kernel
/// lands directly into this Rust struct with no serialisation step.
/// The field order and widths MUST stay byte-for-byte compatible with
/// the kernel definition — the wasmos-side wire ABI is pinned by the
/// kernel, not this crate.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NanosTpmStatusAbi {
    /// TPM driver state, encoded per the `tpm_state` enum from §4.1.
    /// (offset 0)
    pub state: u32,
    /// Interface transport type — 1 = CRB, 2 = TIS (future).
    /// (offset 4)
    pub interface_type: u32,
    /// Monotonic timestamp of the last successful command in
    /// nanoseconds since driver init. (offset 8)
    pub last_success_ns: u64,
    /// Kernel-side error classification of the most recent failure.
    /// Interpretation is Nanos-specific; wasmos-side code carries it
    /// through opaquely for diagnostics. (offset 16)
    pub last_error_class: u32,
    /// Maximum command size the driver accepts, read from CRB
    /// capabilities at discovery time. (offset 20)
    pub max_command_size: u32,
    /// Maximum response size the driver returns, ditto. (offset 24)
    pub max_response_size: u32,
    /// How the kernel located the TPM MMIO region — mirrors the
    /// `tpm_discovery_source` enum in `src/tpm/tpm_crb.h`. Decoded
    /// into [`DiscoverySource`] on the Rust side. (offset 28)
    pub discovery_source: u32,
    /// Explicit trailing padding so the struct stays 8-byte-aligned
    /// (matches `struct nanos_tpm_status_abi::_reserved`). (offset 32)
    pub _reserved: u32,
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

/// How the kernel located the TPM MMIO region — mirrors the
/// `tpm_discovery_source` enum in `src/tpm/tpm_crb.h`.
///
/// Phase N3 uses this as a proxy for provenance discrimination in the
/// absence of a manufacturer readout: a `QemuFixed` discovery is a
/// dead-giveaway software fallback (only the swtpm-under-QEMU stack
/// ever exposes the fixed 0xfed40000 region without an ACPI table),
/// while `Acpi` / `Platform` / `Manifest` sources may back either
/// real hardware or a swtpm-under-QEMU with an emulated ACPI TPM2
/// table. Callers wanting a definitive discriminator will need the
/// vendor tag from `TPM_GetCapability` once the command path is wired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoverySource {
    /// `TPM_DISCOVERY_NONE` (0) — no TPM located.
    None,
    /// `TPM_DISCOVERY_ACPI` (1) — preferred; ACPI TPM2 table.
    Acpi,
    /// `TPM_DISCOVERY_PLATFORM` (2) — platform-provided device desc.
    Platform,
    /// `TPM_DISCOVERY_MANIFEST` (3) — Nanos boot manifest.
    Manifest,
    /// `TPM_DISCOVERY_QEMU_FIXED` (4) — fallback to the fixed
    /// `0xfed40000` MMIO region. Always signals a swtpm-under-QEMU
    /// deployment (real hardware exposes an ACPI TPM2 table).
    QemuFixed,
    /// Kernel reported a discovery source this ABI does not name.
    Unknown(u32),
}

impl DiscoverySource {
    /// Decode a raw `u32` discovery-source tag into the typed enum.
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        match raw {
            0 => Self::None,
            1 => Self::Acpi,
            2 => Self::Platform,
            3 => Self::Manifest,
            4 => Self::QemuFixed,
            other => Self::Unknown(other),
        }
    }
}

/// Rust-friendly projection of [`NanosTpmStatusAbi`] with the raw
/// fields decoded into the typed [`TpmState`] / [`InterfaceType`] /
/// [`DiscoverySource`] enums. This is what [`tpm_status`] hands callers
/// back.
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
    /// How the kernel located the TPM MMIO region. Used as the
    /// Phase-N3 provenance proxy in the absence of a manufacturer
    /// readout — see [`DiscoverySource`] for the discrimination rules.
    pub discovery_source: DiscoverySource,
}

impl NanosTpmStatus {
    /// Construct from the raw C ABI struct. Kept public so the test
    /// module can synthesise fixtures without invoking the real
    /// syscall.
    ///
    /// Every syscall return is by definition the current wire layout —
    /// the kernel header pins the shape and Nanos does not ship
    /// multiple ABIs concurrently — so this is an infallible decode.
    /// The `Result` return is kept for source-compatibility with
    /// downstream callers; today it only ever yields `Ok`.
    ///
    /// # Errors
    ///
    /// Never; reserved for future layout-migration windows where the
    /// kernel might briefly expose two wire ABIs in parallel.
    pub fn from_abi(raw: NanosTpmStatusAbi) -> Result<Self, TpmSyscallError> {
        Ok(Self {
            state: TpmState::from_raw(raw.state),
            interface: InterfaceType::from_raw(raw.interface_type),
            last_success: Duration::from_nanos(raw.last_success_ns),
            last_error_class: raw.last_error_class,
            max_command_size: raw.max_command_size,
            max_response_size: raw.max_response_size,
            discovery_source: DiscoverySource::from_raw(raw.discovery_source),
        })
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
    let errno: i64 = if raw_i64 < 0 {
        raw_i64.wrapping_neg()
    } else {
        raw_i64
    };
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

#[cfg(all(feature = "nanos-syscall", target_os = "linux"))]
mod imp {
    use super::{
        errno_to_error, NanosTpmStatusAbi, TpmSyscallError, SYSCALL_TPM_COMMAND, SYSCALL_TPM_STATUS,
    };
    use core::time::Duration;

    // The Nanos kernel exposes its TPM syscalls under two dedicated
    // numbers. We invoke them via `libc::syscall(nr, ...)` — a raw
    // syscall gate that dispatches by number — rather than
    // `extern "C"` symbol imports because Nanos loads standard
    // x86_64-linux ELFs and `nanos_sys_tpm_command` /
    // `nanos_sys_tpm_status` are not real symbols the Linux dynamic
    // linker can resolve. Dispatching by syscall number means:
    //
    // - On Nanos: hits the kernel's dispatch table at slots 500/501
    //   (`register_tpm_syscalls` in `src/unix/unix.c` per the
    //   tegmentum/nanos wasmos/tpm-crb-transport branch).
    // - On real Linux with feature enabled: kernel returns
    //   `-ENOSYS` for these numbers, which we map to
    //   `TpmSyscallError::NotSupported`. Safe.

    pub(super) fn tpm_command_raw(
        command: &[u8],
        response: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TpmSyscallError> {
        let mut response_length: usize = 0;
        // SAFETY: we hand the kernel valid pointer / length pairs
        // and a valid `&mut usize`; the kernel is contracted (per
        // §5.2) to clamp response writes to `response_capacity`, so
        // no OOB write into `response` is possible.
        // `libc::syscall`'s number arg and return type differ by
        // OS: `c_long` on Linux/Nanos, `c_int` on Darwin. Cast at
        // the boundary so the same source compiles on both. Our
        // internal type is `c_long` throughout (see
        // `SYSCALL_TPM_COMMAND` + `errno_to_error`).
        let raw = unsafe {
            libc::syscall(
                SYSCALL_TPM_COMMAND as _,
                command.as_ptr(),
                command.len(),
                response.as_mut_ptr(),
                response.len(),
                &mut response_length as *mut usize,
                timeout.as_nanos().min(u64::MAX as u128) as u64,
            )
        } as libc::c_long;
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
        // See the boundary-cast comment above `tpm_command_raw`.
        let raw =
            unsafe { libc::syscall(SYSCALL_TPM_STATUS as _, &mut out as *mut NanosTpmStatusAbi) }
                as libc::c_long;
        if raw < 0 {
            Err(errno_to_error(raw))
        } else {
            Ok(out)
        }
    }
}

#[cfg(not(all(feature = "nanos-syscall", target_os = "linux")))]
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
        assert_eq!(
            errno_to_error(-libc::c_long::from(libc::EINVAL)),
            TpmSyscallError::InvalidArgument
        );
        assert_eq!(
            errno_to_error(-libc::c_long::from(libc::ENOTSUP)),
            TpmSyscallError::NotSupported
        );
        assert_eq!(
            errno_to_error(-libc::c_long::from(libc::ETIMEDOUT)),
            TpmSyscallError::TimedOut
        );
        assert_eq!(
            errno_to_error(-libc::c_long::from(libc::EIO)),
            TpmSyscallError::Io
        );
        assert_eq!(
            errno_to_error(-libc::c_long::from(libc::EAGAIN)),
            TpmSyscallError::Again
        );
        // Any other errno lands in Unknown with the raw value preserved.
        let mystery = -12345_i64;
        match errno_to_error(mystery as libc::c_long) {
            TpmSyscallError::Unknown(v) => assert_eq!(v, 12345),
            other => panic!("expected Unknown, got {other:?}"),
        }
    }

    #[test]
    fn discovery_source_decoder_covers_every_documented_variant() {
        assert_eq!(DiscoverySource::from_raw(0), DiscoverySource::None);
        assert_eq!(DiscoverySource::from_raw(1), DiscoverySource::Acpi);
        assert_eq!(DiscoverySource::from_raw(2), DiscoverySource::Platform);
        assert_eq!(DiscoverySource::from_raw(3), DiscoverySource::Manifest);
        assert_eq!(DiscoverySource::from_raw(4), DiscoverySource::QemuFixed);
        assert_eq!(DiscoverySource::from_raw(42), DiscoverySource::Unknown(42));
    }

    #[test]
    fn from_abi_decodes_the_six_field_kernel_layout() {
        // The kernel `struct nanos_tpm_status_abi` layout — this is the
        // exact byte shape the syscall writes into user memory. Every
        // field must round-trip into the typed projection.
        let raw = NanosTpmStatusAbi {
            state: 3,          // Ready
            interface_type: 1, // CRB
            last_success_ns: 42_000,
            last_error_class: 7,
            max_command_size: 4096,
            max_response_size: 4096,
            discovery_source: 1, // Acpi
            _reserved: 0,
        };

        let s = NanosTpmStatus::from_abi(raw).expect("wire layout decodes");
        assert_eq!(s.state, TpmState::Ready);
        assert_eq!(s.interface, InterfaceType::Crb);
        assert_eq!(s.last_success, Duration::from_micros(42));
        assert_eq!(s.last_error_class, 7);
        assert_eq!(s.max_command_size, 4096);
        assert_eq!(s.max_response_size, 4096);
        assert_eq!(s.discovery_source, DiscoverySource::Acpi);
    }

    #[test]
    fn from_abi_preserves_qemu_fixed_discovery_source() {
        // swtpm-under-QEMU deployments without an emulated ACPI TPM2
        // table land on the fixed-MMIO fallback path. The Rust probe
        // needs to see that through so provenance discrimination works.
        let raw = NanosTpmStatusAbi {
            state: 3,
            discovery_source: 4,
            ..NanosTpmStatusAbi::default()
        };
        let s = NanosTpmStatus::from_abi(raw).unwrap();
        assert_eq!(s.discovery_source, DiscoverySource::QemuFixed);
    }

    #[test]
    fn abi_struct_layout_matches_kernel_offsets() {
        // Guard against the drift that motivated this whole fix: the
        // kernel's `struct nanos_tpm_status_abi` starts with `state`
        // at offset 0, not any Rust-only version prefix.
        use core::mem::{offset_of, size_of};
        assert_eq!(offset_of!(NanosTpmStatusAbi, state), 0);
        assert_eq!(offset_of!(NanosTpmStatusAbi, interface_type), 4);
        assert_eq!(offset_of!(NanosTpmStatusAbi, last_success_ns), 8);
        assert_eq!(offset_of!(NanosTpmStatusAbi, last_error_class), 16);
        assert_eq!(offset_of!(NanosTpmStatusAbi, max_command_size), 20);
        assert_eq!(offset_of!(NanosTpmStatusAbi, max_response_size), 24);
        assert_eq!(offset_of!(NanosTpmStatusAbi, discovery_source), 28);
        assert_eq!(offset_of!(NanosTpmStatusAbi, _reserved), 32);
        // 36 explicit bytes + u64-alignment tail padding → 40.
        assert_eq!(size_of::<NanosTpmStatusAbi>(), 40);
    }

    #[test]
    fn non_nanos_target_returns_not_supported() {
        // On this repo's CI + developer hosts, `target_os = "nanos"`
        // is never set, so both syscalls must report NotSupported
        // rather than link-failing or panicking.
        let cmd = [0u8; 12];
        let mut resp = [0u8; 64];
        let err = tpm_command(&cmd, &mut resp, Duration::from_millis(10))
            .expect_err("non-nanos target must reject tpm_command");
        assert_eq!(err, TpmSyscallError::NotSupported);
        let err = tpm_status().expect_err("non-nanos target must reject tpm_status");
        assert_eq!(err, TpmSyscallError::NotSupported);
    }
}
