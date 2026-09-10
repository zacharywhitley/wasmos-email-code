//! `TPM2_CC_GetCapability(TPM_PT_MANUFACTURER)` probe over the Nanos
//! CRB syscall transport.
//!
//! Closes the Phase N3 gap left when the initial N3 landing had to stamp
//! `manufacturer:"unknown"` on every provider row: the kernel status
//! snapshot does not carry a vendor tag, so the only way to know whether
//! the CRB device behind the syscall is swtpm or a real TPM is to ask
//! the TPM directly via a `TPM_GetCapability` on property
//! `TPM_PT_MANUFACTURER` (0x105).
//!
//! ## Wire ABI
//!
//! Command — 22 bytes, big-endian:
//!
//! ```text
//! 0x80 0x01                    // tag = TPM_ST_NO_SESSIONS
//! 0x00 0x00 0x00 0x16          // commandSize = 22
//! 0x00 0x00 0x01 0x7A          // commandCode = TPM_CC_GetCapability
//! 0x00 0x00 0x00 0x06          // capability = TPM_CAP_TPM_PROPERTIES
//! 0x00 0x00 0x01 0x05          // property = TPM_PT_MANUFACTURER
//! 0x00 0x00 0x00 0x01          // propertyCount = 1
//! ```
//!
//! Response — 27 bytes on success, big-endian:
//!
//! ```text
//! u16 tag           = 0x8001
//! u32 responseSize  = 27
//! u32 responseCode  = 0 (TPM_RC_SUCCESS; anything else is an error)
//! u8  moreData      = 0
//! u32 capability    = 0x00000006 (echoed)
//! u32 count         = 1
//! u32 property_tag  = 0x00000105 (echoed)
//! u32 value         = 4-byte ASCII vendor tag (right-padded 0x00 or 0x20)
//! ```
//!
//! ## Startup ordering
//!
//! The current Nanos-side kernel driver does not issue `TPM2_Startup`
//! after discovery — swtpm rejects every command with `TPM_RC_INITIALIZE`
//! (0x100) until it sees a Startup. So this probe issues
//! `TPM2_Startup(CLEAR)` itself before the GetCapability and tolerates
//! `TPM_RC_INITIALIZE` from the Startup call (the TPM returns that when
//! it is already initialised — safe idempotency).
//!
//! ## Failure policy
//!
//! Every parse / transport / TPM-RC failure surfaces as
//! [`TpmCapabilityError`]. Callers (see
//! [`crate::security::NanosSecurityProbe::probe`]) map the error to
//! `"unknown"` and keep the row — a failed vendor read is not a reason
//! to silence the row.

#![allow(clippy::cast_possible_truncation)]

use alloc::string::{String, ToString};
use core::time::Duration;

use crate::syscall::{self, TpmSyscallError};

/// Default read deadline for the GetCapability round-trip. 500 ms is
/// comfortably under swtpm's typical response latency (single-digit ms
/// on any modern host) while still generous enough for a real hardware
/// TPM under load. Callers wanting a different budget can call
/// [`probe_manufacturer_with_timeout`] directly.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(500);

/// Byte-exact TPM 2.0 command frames the probe issues. Kept in a `mod`
/// so the parse tests can hand-inspect the frames without touching the
/// transport.
pub mod commands {
    /// `TPM2_Startup(TPM_SU_CLEAR)` — 12 bytes, big-endian. Issued
    /// before GetCapability because the Nanos kernel does not currently
    /// send it after discovery and swtpm rejects every other command
    /// until it has seen a Startup.
    pub const STARTUP_CLEAR_COMMAND: [u8; 12] = [
        0x80, 0x01, // tag = TPM_ST_NO_SESSIONS
        0x00, 0x00, 0x00, 0x0C, // commandSize = 12
        0x00, 0x00, 0x01, 0x44, // commandCode = TPM_CC_Startup
        0x00, 0x00, // startupType = TPM_SU_CLEAR
    ];

    /// `TPM2_GetCapability(TPM_CAP_TPM_PROPERTIES, TPM_PT_MANUFACTURER, 1)`
    /// — 22 bytes, big-endian. Response layout is documented in the
    /// module header.
    pub const GET_CAPABILITY_MANUFACTURER_COMMAND: [u8; 22] = [
        0x80, 0x01, // tag = TPM_ST_NO_SESSIONS
        0x00, 0x00, 0x00, 0x16, // commandSize = 22
        0x00, 0x00, 0x01, 0x7A, // commandCode = TPM_CC_GetCapability
        0x00, 0x00, 0x00, 0x06, // capability = TPM_CAP_TPM_PROPERTIES
        0x00, 0x00, 0x01, 0x05, // property = TPM_PT_MANUFACTURER
        0x00, 0x00, 0x00, 0x01, // propertyCount = 1
    ];
}

/// Fixed on-wire constants the response parser matches against.
const RESPONSE_TAG: u16 = 0x8001;
const MIN_RESPONSE_SIZE: usize = 27;
const EXPECTED_CAPABILITY: u32 = 0x0000_0006; // TPM_CAP_TPM_PROPERTIES
const EXPECTED_PROPERTY_TAG: u32 = 0x0000_0105; // TPM_PT_MANUFACTURER
const EXPECTED_PROPERTY_COUNT: u32 = 1;
/// `TPM_RC_INITIALIZE` — returned by `TPM2_Startup` when the TPM has
/// already been initialised. Treated as a successful no-op here.
const TPM_RC_INITIALIZE: u32 = 0x0000_0100;
/// Response-buffer capacity — 128 bytes is well beyond every response
/// the probe issues (27 bytes for GetCapability, 10 for Startup) yet
/// still trivially small.
const RESPONSE_BUFFER: usize = 128;

/// Fallback value for callers that fail to read a manufacturer tag.
/// Matches [`crate::security::MANUFACTURER_UNKNOWN`] verbatim; kept
/// here as a duplicate constant so this module stays independently
/// referenceable from tests and downstream tools.
pub const MANUFACTURER_UNKNOWN: &str = "unknown";

/// Failure modes for the manufacturer probe. Every variant maps
/// cleanly onto "row survives, manufacturer flips to `unknown`" —
/// callers MUST NOT drop the provider row on a manufacturer-read
/// failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TpmCapabilityError {
    /// Underlying `tpm_command` syscall failed. Preserves the errno-class.
    Syscall(TpmSyscallError),
    /// Response was shorter than the 27-byte GetCapability layout.
    ShortResponse { got: usize, need: usize },
    /// Response tag did not match the expected `TPM_ST_NO_SESSIONS`
    /// (0x8001).
    BadTag(u16),
    /// `responseCode` was non-zero. The TPM_RC value is preserved for
    /// diagnostics; a real production trace would map the high-value
    /// error codes back to their symbolic names, but this probe only
    /// needs "not zero → skip parse".
    TpmError(u32),
    /// Response `capability` field did not echo `TPM_CAP_TPM_PROPERTIES`.
    UnexpectedCapability(u32),
    /// Response `count` was not 1 (we asked for exactly one property).
    UnexpectedCount(u32),
    /// Response `property_tag` did not echo `TPM_PT_MANUFACTURER`.
    UnexpectedProperty(u32),
    /// Every byte of the 4-byte vendor tag was 0x00 or 0x20 (space).
    EmptyManufacturer,
}

impl core::fmt::Display for TpmCapabilityError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Syscall(e) => write!(f, "TPM syscall failed: {e}"),
            Self::ShortResponse { got, need } => {
                write!(f, "response too short: got {got} bytes, need {need}")
            }
            Self::BadTag(t) => write!(f, "unexpected response tag: 0x{t:04x}"),
            Self::TpmError(rc) => write!(f, "TPM returned non-success responseCode: 0x{rc:08x}"),
            Self::UnexpectedCapability(v) => {
                write!(f, "response capability mismatch: 0x{v:08x}")
            }
            Self::UnexpectedCount(v) => write!(f, "response count != 1: {v}"),
            Self::UnexpectedProperty(v) => {
                write!(f, "response property_tag mismatch: 0x{v:08x}")
            }
            Self::EmptyManufacturer => f.write_str("manufacturer tag was empty after normalise"),
        }
    }
}

impl std::error::Error for TpmCapabilityError {}

impl From<TpmSyscallError> for TpmCapabilityError {
    fn from(e: TpmSyscallError) -> Self {
        Self::Syscall(e)
    }
}

/// Probe the CRB TPM for its manufacturer tag using
/// [`DEFAULT_TIMEOUT`].
///
/// See [`probe_manufacturer_with_timeout`] for the timeout-taking
/// variant. This is the entry point most callers want.
///
/// # Errors
///
/// Every variant of [`TpmCapabilityError`] — see the enum doc for the
/// mapping. All of them collapse to "manufacturer unknown, keep row"
/// upstream.
pub fn probe_manufacturer() -> Result<String, TpmCapabilityError> {
    probe_manufacturer_with_timeout(DEFAULT_TIMEOUT)
}

/// Timeout-parameterised variant of [`probe_manufacturer`]. The single
/// timeout is applied to each of the two round-trips (Startup +
/// GetCapability) individually — a caller passing 500 ms sees at most
/// ~1 s of wall time on a stuck TPM.
///
/// # Errors
///
/// See [`TpmCapabilityError`].
pub fn probe_manufacturer_with_timeout(timeout: Duration) -> Result<String, TpmCapabilityError> {
    // Best-effort Startup. The kernel driver currently does not issue
    // TPM2_Startup after discovery, and swtpm rejects every other
    // command with TPM_RC_INITIALIZE (0x100) until it sees one. We
    // tolerate both a clean success (TPM was fresh) and TPM_RC_INITIALIZE
    // from Startup itself (TPM was already started — a benign
    // idempotency signal). Any other error also does not abort the
    // probe: the follow-up GetCapability will surface the real problem
    // in a more actionable form (unexpected tag, TPM_RC, etc).
    let mut startup_response = [0u8; RESPONSE_BUFFER];
    let _ = send_and_check_startup(
        &commands::STARTUP_CLEAR_COMMAND,
        &mut startup_response,
        timeout,
    );

    let mut response = [0u8; RESPONSE_BUFFER];
    let written = syscall::tpm_command(
        &commands::GET_CAPABILITY_MANUFACTURER_COMMAND,
        &mut response,
        timeout,
    )?;
    parse_manufacturer_response(&response[..written])
}

/// Send a Startup command and treat `TPM_RC_INITIALIZE` (already
/// initialised) as a success. Any other error propagates.
fn send_and_check_startup(
    command: &[u8],
    response: &mut [u8],
    timeout: Duration,
) -> Result<(), TpmCapabilityError> {
    let written = syscall::tpm_command(command, response, timeout)?;
    // Startup response is 10 bytes; we only need the responseCode at
    // offset 6..10. Anything shorter is malformed but not a caller
    // problem — GetCapability will surface it.
    if written < 10 {
        return Err(TpmCapabilityError::ShortResponse {
            got: written,
            need: 10,
        });
    }
    let rc = read_u32(response, 6);
    if rc == 0 || rc == TPM_RC_INITIALIZE {
        Ok(())
    } else {
        Err(TpmCapabilityError::TpmError(rc))
    }
}

/// Pure parser: given the response bytes, return the normalised
/// manufacturer string. Split out so unit tests can exercise the
/// full parse matrix without the syscall.
///
/// Normalisation: interpret the 4-byte vendor value as ASCII, trim
/// trailing 0x00 / 0x20 bytes, replace any non-printable byte (< 0x20
/// or > 0x7E) with `.`, and return the trimmed string. An empty result
/// after trim yields [`TpmCapabilityError::EmptyManufacturer`].
///
/// # Errors
///
/// See [`TpmCapabilityError`].
pub fn parse_manufacturer_response(bytes: &[u8]) -> Result<String, TpmCapabilityError> {
    if bytes.len() < MIN_RESPONSE_SIZE {
        return Err(TpmCapabilityError::ShortResponse {
            got: bytes.len(),
            need: MIN_RESPONSE_SIZE,
        });
    }
    let tag = read_u16(bytes, 0);
    if tag != RESPONSE_TAG {
        return Err(TpmCapabilityError::BadTag(tag));
    }
    let rc = read_u32(bytes, 6);
    if rc != 0 {
        return Err(TpmCapabilityError::TpmError(rc));
    }
    // Layout after the 10-byte header + 1-byte moreData (offset 11):
    //   capability   : u32 @ 11
    //   count        : u32 @ 15
    //   property_tag : u32 @ 19
    //   value        : u32 @ 23
    let capability = read_u32(bytes, 11);
    if capability != EXPECTED_CAPABILITY {
        return Err(TpmCapabilityError::UnexpectedCapability(capability));
    }
    let count = read_u32(bytes, 15);
    if count != EXPECTED_PROPERTY_COUNT {
        return Err(TpmCapabilityError::UnexpectedCount(count));
    }
    let property_tag = read_u32(bytes, 19);
    if property_tag != EXPECTED_PROPERTY_TAG {
        return Err(TpmCapabilityError::UnexpectedProperty(property_tag));
    }
    let raw = [bytes[23], bytes[24], bytes[25], bytes[26]];
    let normalised = normalise_manufacturer(&raw);
    if normalised.is_empty() {
        return Err(TpmCapabilityError::EmptyManufacturer);
    }
    Ok(normalised)
}

/// Normalise the 4 raw manufacturer bytes into a human-readable ASCII
/// tag: replace non-printables with `.`, then trim trailing 0x00 /
/// 0x20 (post-replacement, non-printables never trim).
fn normalise_manufacturer(raw: &[u8; 4]) -> String {
    let mut chars = [0u8; 4];
    for (i, b) in raw.iter().copied().enumerate() {
        chars[i] = if (0x20..=0x7E).contains(&b) {
            b
        } else if b == 0x00 {
            0x00
        } else {
            b'.'
        };
    }
    // Trim only trailing NUL / space so a real embedded '.' from the
    // replacement above survives.
    let mut end = 4usize;
    while end > 0 {
        let c = chars[end - 1];
        if c == 0x00 || c == b' ' {
            end -= 1;
        } else {
            break;
        }
    }
    // SAFETY: post-normalisation every byte is either 0x00 (trimmed
    // above) or ASCII printable, so `chars[..end]` is valid UTF-8.
    core::str::from_utf8(&chars[..end])
        .unwrap_or("")
        .to_string()
}

fn read_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_be_bytes([buf[off], buf[off + 1]])
}

fn read_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    /// Build a byte-perfect GetCapability response with the given
    /// 4-byte manufacturer tag. Every other field is set to the
    /// expected constants so the test cases only vary the tag itself.
    fn build_success_response(tag: [u8; 4]) -> Vec<u8> {
        let mut r = Vec::with_capacity(MIN_RESPONSE_SIZE);
        r.extend_from_slice(&0x8001u16.to_be_bytes()); // tag
        r.extend_from_slice(&27u32.to_be_bytes()); // responseSize
        r.extend_from_slice(&0u32.to_be_bytes()); // responseCode
        r.push(0x00); // moreData
        r.extend_from_slice(&EXPECTED_CAPABILITY.to_be_bytes()); // capability
        r.extend_from_slice(&1u32.to_be_bytes()); // count
        r.extend_from_slice(&EXPECTED_PROPERTY_TAG.to_be_bytes()); // property_tag
        r.extend_from_slice(&tag); // value
        assert_eq!(r.len(), MIN_RESPONSE_SIZE);
        r
    }

    #[test]
    fn parse_manufacturer_response_extracts_swtpm_tag() {
        // swtpm reports "SW\0\0" — the two trailing NULs trim; the
        // human-visible tag is just "SW".
        let bytes = build_success_response([0x53, 0x57, 0x00, 0x00]);
        assert_eq!(parse_manufacturer_response(&bytes).unwrap(), "SW");
    }

    #[test]
    fn parse_manufacturer_response_extracts_stmicro_tag() {
        // STMicro reports "STM\0" — one trailing NUL trims to "STM".
        let bytes = build_success_response([0x53, 0x54, 0x4D, 0x00]);
        assert_eq!(parse_manufacturer_response(&bytes).unwrap(), "STM");
    }

    #[test]
    fn parse_manufacturer_response_extracts_space_padded() {
        // Some TPMs right-pad with 0x20 instead of 0x00 — "SW  ".
        let bytes = build_success_response([0x53, 0x57, 0x20, 0x20]);
        assert_eq!(parse_manufacturer_response(&bytes).unwrap(), "SW");
    }

    #[test]
    fn parse_manufacturer_response_extracts_ibm_tag() {
        // IBM software TPM emits "IBM\0".
        let bytes = build_success_response([0x49, 0x42, 0x4D, 0x00]);
        assert_eq!(parse_manufacturer_response(&bytes).unwrap(), "IBM");
    }

    #[test]
    fn parse_manufacturer_response_extracts_infineon_tag() {
        // Infineon = "IFX\0"; Nuvoton = "NTC\0"; both trim identically.
        let bytes = build_success_response([0x49, 0x46, 0x58, 0x00]);
        assert_eq!(parse_manufacturer_response(&bytes).unwrap(), "IFX");
    }

    #[test]
    fn parse_manufacturer_response_rejects_bad_tag() {
        let mut bytes = build_success_response([0x53, 0x57, 0x00, 0x00]);
        // Corrupt the response tag.
        bytes[0] = 0x00;
        bytes[1] = 0x00;
        let err = parse_manufacturer_response(&bytes).unwrap_err();
        assert!(matches!(err, TpmCapabilityError::BadTag(0x0000)));
    }

    #[test]
    fn parse_manufacturer_response_rejects_error_code() {
        // responseCode = 0x101 (TPM_RC_FAILURE etc.) — parse aborts
        // before touching the vendor value.
        let mut bytes = build_success_response([0x53, 0x57, 0x00, 0x00]);
        bytes[6..10].copy_from_slice(&0x0000_0101u32.to_be_bytes());
        let err = parse_manufacturer_response(&bytes).unwrap_err();
        assert!(matches!(err, TpmCapabilityError::TpmError(0x0000_0101)));
    }

    #[test]
    fn parse_manufacturer_response_rejects_short_buffer() {
        let bytes = [0u8; 20];
        let err = parse_manufacturer_response(&bytes).unwrap_err();
        assert!(matches!(
            err,
            TpmCapabilityError::ShortResponse { got: 20, need: 27 },
        ));
    }

    #[test]
    fn parse_manufacturer_response_rejects_wrong_capability() {
        let mut bytes = build_success_response([0x53, 0x57, 0x00, 0x00]);
        // Flip the capability field to some other value.
        bytes[11..15].copy_from_slice(&0x0000_0007u32.to_be_bytes());
        let err = parse_manufacturer_response(&bytes).unwrap_err();
        assert!(matches!(
            err,
            TpmCapabilityError::UnexpectedCapability(0x0000_0007)
        ));
    }

    #[test]
    fn parse_manufacturer_response_rejects_wrong_count() {
        let mut bytes = build_success_response([0x53, 0x57, 0x00, 0x00]);
        bytes[15..19].copy_from_slice(&2u32.to_be_bytes());
        let err = parse_manufacturer_response(&bytes).unwrap_err();
        assert!(matches!(err, TpmCapabilityError::UnexpectedCount(2)));
    }

    #[test]
    fn parse_manufacturer_response_rejects_wrong_property_tag() {
        let mut bytes = build_success_response([0x53, 0x57, 0x00, 0x00]);
        bytes[19..23].copy_from_slice(&0x0000_0106u32.to_be_bytes());
        let err = parse_manufacturer_response(&bytes).unwrap_err();
        assert!(matches!(
            err,
            TpmCapabilityError::UnexpectedProperty(0x0000_0106)
        ));
    }

    #[test]
    fn parse_manufacturer_response_rejects_empty_after_trim() {
        // All 0x00 → empty after trim → EmptyManufacturer error so the
        // caller never stamps a blank string.
        let bytes = build_success_response([0x00, 0x00, 0x00, 0x00]);
        let err = parse_manufacturer_response(&bytes).unwrap_err();
        assert!(matches!(err, TpmCapabilityError::EmptyManufacturer));
    }

    #[test]
    fn parse_manufacturer_response_replaces_non_printable() {
        // 0x01 is non-printable — it becomes '.'; the trailing 0x00
        // trims; the result is "SW.".
        let bytes = build_success_response([0x53, 0x57, 0x01, 0x00]);
        assert_eq!(parse_manufacturer_response(&bytes).unwrap(), "SW.");
    }

    #[test]
    fn command_frames_have_pinned_bytes() {
        // Byte-exact anchor so a rename / editor mis-touch surfaces as
        // a test break rather than a subtle wire-format regression.
        assert_eq!(commands::GET_CAPABILITY_MANUFACTURER_COMMAND.len(), 22);
        assert_eq!(
            &commands::GET_CAPABILITY_MANUFACTURER_COMMAND[0..2],
            &[0x80, 0x01]
        );
        assert_eq!(
            &commands::GET_CAPABILITY_MANUFACTURER_COMMAND[2..6],
            &22u32.to_be_bytes()
        );
        assert_eq!(
            &commands::GET_CAPABILITY_MANUFACTURER_COMMAND[6..10],
            &0x0000_017Au32.to_be_bytes()
        );
        assert_eq!(
            &commands::GET_CAPABILITY_MANUFACTURER_COMMAND[10..14],
            &0x0000_0006u32.to_be_bytes()
        );
        assert_eq!(
            &commands::GET_CAPABILITY_MANUFACTURER_COMMAND[14..18],
            &0x0000_0105u32.to_be_bytes()
        );
        assert_eq!(
            &commands::GET_CAPABILITY_MANUFACTURER_COMMAND[18..22],
            &1u32.to_be_bytes()
        );

        assert_eq!(commands::STARTUP_CLEAR_COMMAND.len(), 12);
        assert_eq!(&commands::STARTUP_CLEAR_COMMAND[0..2], &[0x80, 0x01]);
        assert_eq!(&commands::STARTUP_CLEAR_COMMAND[2..6], &12u32.to_be_bytes());
        assert_eq!(
            &commands::STARTUP_CLEAR_COMMAND[6..10],
            &0x0000_0144u32.to_be_bytes()
        );
        assert_eq!(
            &commands::STARTUP_CLEAR_COMMAND[10..12],
            &0u16.to_be_bytes()
        );
    }

    #[test]
    fn probe_on_non_nanos_host_maps_to_syscall_error() {
        // Every current CI + dev host is non-Nanos, so the syscall
        // wrapper short-circuits to NotSupported and the probe
        // surfaces that verbatim through the Syscall variant.
        let err = probe_manufacturer().unwrap_err();
        assert!(matches!(
            err,
            TpmCapabilityError::Syscall(TpmSyscallError::NotSupported)
        ));
    }

    #[test]
    fn error_display_covers_every_variant() {
        // Sanity check that Display doesn't panic and stamps a stable
        // shape — operator-visible in the JSON boot summary path.
        let cases = [
            TpmCapabilityError::Syscall(TpmSyscallError::TimedOut),
            TpmCapabilityError::ShortResponse { got: 5, need: 27 },
            TpmCapabilityError::BadTag(0x1234),
            TpmCapabilityError::TpmError(0x101),
            TpmCapabilityError::UnexpectedCapability(9),
            TpmCapabilityError::UnexpectedCount(2),
            TpmCapabilityError::UnexpectedProperty(0x106),
            TpmCapabilityError::EmptyManufacturer,
        ];
        for e in cases {
            let s = alloc::format!("{e}");
            assert!(!s.is_empty(), "Display for {e:?} produced empty string");
        }
    }
}
