//! Opaque strongly-typed identifiers for the canonical model.
//!
//! Each identifier is a `String` newtype so the compiler prevents
//! mixing, say, a `MailboxId` with a `MessageId`. The directive §6.3
//! insists the RFC `Message-ID:` header MUST NOT serve as a primary
//! key — the four identity types encoded here enforce that at the
//! type level.

use std::fmt;

/// Blake3 digest of a specific byte representation. One message
/// MAY have multiple content versions (provider re-rendering,
/// client reconstruction); each version has a distinct
/// `ContentDigest`. The `ContentDigest` is **not** a message id.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(transparent)
)]
pub struct ContentDigest(pub [u8; 32]);

impl ContentDigest {
    /// Compute a digest over an in-memory buffer.
    ///
    /// For streaming computations (the common case for raw-message
    /// blobs), use the `blake3::Hasher` directly and construct this
    /// from the finalized 32-byte output.
    pub fn of(bytes: &[u8]) -> Self {
        Self(blake3::hash(bytes).into())
    }

    /// Hex-encoded form, used for blob filenames and audit records.
    pub fn to_hex(&self) -> String {
        let mut s = String::with_capacity(64);
        for b in self.0 {
            use std::fmt::Write as _;
            let _ = write!(s, "{:02x}", b);
        }
        s
    }
}

impl fmt::Debug for ContentDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ContentDigest({})", self.to_hex())
    }
}

impl fmt::Display for ContentDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

macro_rules! id_newtype {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        #[cfg_attr(
            feature = "serde",
            derive(serde::Serialize, serde::Deserialize),
            serde(transparent)
        )]
        pub struct $name(pub String);

        impl $name {
            /// Borrow the underlying string.
            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// Consume the newtype and return the inner string.
            pub fn into_inner(self) -> String {
                self.0
            }
        }

        impl From<String> for $name {
            fn from(s: String) -> Self {
                Self(s)
            }
        }

        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                Self(s.to_owned())
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

id_newtype! {
    /// Locally-stable identifier for a registered email account. The
    /// value is opaque to callers and host-generated; nothing in the
    /// id is required to resemble the user-facing display name or an
    /// RFC 5321 localpart.
    AccountId
}

id_newtype! {
    /// Locally-stable identifier for a canonical message. The
    /// directive §6.3 identity that is **always** safe to use as a
    /// primary key.
    MessageId
}

id_newtype! {
    /// Provider's own identifier for a message. Scope is per-provider
    /// per-account; a Gmail message id and a Microsoft Graph message
    /// id are not comparable across providers, and a post-UIDVALIDITY
    /// IMAP UID is not comparable against a pre-reset UID (directive
    /// §6.3, §9.2).
    ProviderMessageId
}

id_newtype! {
    /// The RFC 5322 `Message-ID:` header value, without angle brackets.
    /// MAY be duplicated across messages. MAY be missing. MUST NOT be
    /// used as a primary key (directive §6.3) — it is kept as search
    /// evidence and threading input.
    RfcMessageId
}

id_newtype! {
    /// Locally-stable identifier for a mailbox / label / provider
    /// folder. Scope is per account.
    MailboxId
}

id_newtype! {
    /// Locally-stable identifier for a draft resource.
    DraftId
}

id_newtype! {
    /// Locally-stable identifier for an outbound submission record.
    /// Stable across retries and reconciliation.
    SubmissionId
}

id_newtype! {
    /// Locally-stable identifier for a conversation / thread (directive
    /// §6.7). Threading is derived locally from RFC 2822 References /
    /// In-Reply-To + subject normalization (ADR-010 local-first);
    /// providers that expose their own thread id contribute hints to
    /// the derivation but never own the identity.
    ThreadId
}

id_newtype! {
    /// Locally-stable identifier for an attachment. Scoped to its
    /// containing [`crate::MessageContent`] version — attachment ids
    /// do not survive a content re-render.
    AttachmentId
}
