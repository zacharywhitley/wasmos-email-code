//! Email address types.
//!
//! The canonical model preserves two views of each address:
//!
//! - [`EmailAddress`] — normalized local-part + domain (lowercased
//!   domain, IDN-decoded where applicable). Suitable for equality
//!   comparisons and as a search key.
//! - [`Address`] — a display-name + `EmailAddress` pair, which is
//!   the shape the WIT `types.address` record carries. The original
//!   raw header bytes live separately in the message's preserved
//!   header list (directive §6.5).
//!
//! ## Parsing policy
//!
//! Full RFC 5322 header parsing (display-name, comments, group
//! syntax, quoted-string localparts, RFC 2047 encoded-words,
//! IDNA-decoded domains) lives in `wasmos-email-mime`, which can
//! depend on `mail-parser` and `idna`. What this crate provides is
//! the **canonical normalization rule** — [`EmailAddress::parse`] —
//! that both the MIME parser and any non-header input (user-typed
//! "To:" field, draft submission policy, config file) pass through
//! so every `EmailAddress` in memory satisfies the same invariants:
//!
//! 1. Exactly one `@`, with both halves non-empty.
//! 2. No CR, LF, NUL, or ASCII control characters anywhere.
//! 3. Domain is lowercased ASCII. Pre-encoded A-labels (`xn--...`)
//!    pass through unchanged; U-labels are rejected here and must
//!    be IDNA-encoded in `wasmos-email-mime` before reaching this
//!    constructor (so the canonical representation is deterministic
//!    and never depends on which ICU table is linked).
//! 4. Local-part case is preserved per RFC 5321 §2.4.
//!
//! The policy is intentionally stricter than the raw RFC grammar —
//! it is the **storage** shape, not the **wire** shape.

/// Normalized addr-spec (`local-part@domain`). The `domain` portion
/// is stored lowercased; IDNA-labeled domains are decoded to their
/// Unicode form during parsing.
///
/// The `local-part` is preserved case-sensitively per RFC 5321 §2.4,
/// which reserves equality judgement to the receiving system.
/// Callers comparing for authorization MUST use
/// [`Self::case_insensitive_eq`] when they intend to treat the
/// localpart as case-insensitive (the common pragmatic choice for
/// humans but incorrect per RFC).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EmailAddress {
    /// The addr-spec part before the `@`.
    pub local_part: String,
    /// Lowercased, IDNA-decoded domain.
    pub domain: String,
}

impl EmailAddress {
    /// Pragmatic case-insensitive equality (ignores localpart case,
    /// which RFC 5321 reserves to the receiving system). Use this
    /// for dedup / recipient-rule matching where strict RFC behaviour
    /// is not required.
    pub fn case_insensitive_eq(&self, other: &EmailAddress) -> bool {
        self.local_part.eq_ignore_ascii_case(&other.local_part)
            && self.domain.eq_ignore_ascii_case(&other.domain)
    }

    /// Render as `local@domain`.
    pub fn display(&self) -> String {
        format!("{}@{}", self.local_part, self.domain)
    }

    /// Parse the canonical `local@domain` storage form.
    ///
    /// Not a full RFC 5322 parser — see the module doc for scope.
    /// The input must already be the normalized storage form:
    /// one `@`, both halves non-empty, no control characters, no
    /// surrounding whitespace, no quoting, no comments, no U-label
    /// domain. ASCII upper-case in the domain is lower-cased on the
    /// way through; every other code point is preserved verbatim.
    pub fn parse(input: &str) -> Result<Self, AddressParseError> {
        if input.is_empty() {
            return Err(AddressParseError::Empty);
        }
        if let Some(c) = input
            .chars()
            .find(|c| matches!(*c, '\0' | '\r' | '\n') || c.is_ascii_control())
        {
            return Err(AddressParseError::ControlCharacter(c as u32));
        }
        if input.chars().any(char::is_whitespace) {
            return Err(AddressParseError::Whitespace);
        }

        let at_count = input.matches('@').count();
        if at_count == 0 {
            return Err(AddressParseError::MissingAt);
        }
        if at_count > 1 {
            // One '@' only in the storage form. Quoted-string
            // localparts that may contain '@' are a header-parser
            // responsibility; they must be unquoted before reaching
            // this constructor.
            return Err(AddressParseError::MultipleAt);
        }

        // Safe: exactly one '@' confirmed.
        let (local, domain_at) = input.split_once('@').unwrap();
        if local.is_empty() {
            return Err(AddressParseError::EmptyLocalPart);
        }
        if domain_at.is_empty() {
            return Err(AddressParseError::EmptyDomain);
        }

        // Reject U-labels: any non-ASCII byte in the domain position
        // must be IDNA-encoded before reaching the canonical form.
        if !domain_at.is_ascii() {
            return Err(AddressParseError::UnencodedDomain);
        }

        Ok(EmailAddress {
            local_part: local.to_owned(),
            domain: domain_at.to_ascii_lowercase(),
        })
    }
}

/// Why canonical-form address parsing rejected an input. The
/// returned `EmailAddress` guarantees the inverse invariants hold.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum AddressParseError {
    /// Input string was empty.
    Empty,
    /// Input contained an ASCII control character (code point in
    /// payload). CR, LF, NUL are specifically forbidden to foreclose
    /// SEC-11 header injection via a stored address field.
    ControlCharacter(u32),
    /// Input contained whitespace (storage form is never quoted or
    /// padded).
    Whitespace,
    /// No `@` separator.
    MissingAt,
    /// More than one `@`; quoted-string localparts must be unquoted
    /// before this constructor.
    MultipleAt,
    /// Local-part was empty.
    EmptyLocalPart,
    /// Domain was empty.
    EmptyDomain,
    /// Domain contained non-ASCII code points. U-labels must be
    /// IDNA-encoded in `wasmos-email-mime` first.
    UnencodedDomain,
}

impl std::fmt::Display for AddressParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AddressParseError::Empty => f.write_str("empty address"),
            AddressParseError::ControlCharacter(cp) => {
                write!(f, "control character U+{:04X} in address", cp)
            }
            AddressParseError::Whitespace => f.write_str("whitespace in address"),
            AddressParseError::MissingAt => f.write_str("missing '@' separator"),
            AddressParseError::MultipleAt => f.write_str("multiple '@' in address"),
            AddressParseError::EmptyLocalPart => f.write_str("empty local-part"),
            AddressParseError::EmptyDomain => f.write_str("empty domain"),
            AddressParseError::UnencodedDomain => {
                f.write_str("non-ASCII domain (needs IDNA encoding before this stage)")
            }
        }
    }
}

impl std::error::Error for AddressParseError {}

/// Display-name + normalized address pair. Shape of the WIT
/// `types.address` record.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Address {
    /// Human-readable display name, if present on the message.
    pub display_name: Option<String>,
    /// Normalized addr-spec.
    pub email: EmailAddress,
}

/// Convenience alias for an ordered list of addresses — the shape
/// of `To:`, `Cc:`, and `Reply-To:` after parsing.
pub type AddressList = Vec<Address>;
