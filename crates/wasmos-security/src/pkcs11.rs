//! PKCS#11 presence enum, enriched details record, per-key row shape,
//! non-secret object enumeration, and the walker injection trait.
//!
//! Phase-7.2 / Phase-7.3 / Phase-7.3.next surface. Split out from
//! `lib.rs` as a mechanical grouping — every type here is a
//! wire-shape input to the discovery driver.

use alloc::string::String;
use alloc::vec::Vec;

/// Which flavour of PKCS#11 fetcher the host installed, if any.
///
/// Fortunecookie's FC-0022 pins an embedder-supplied `SignFetcher` /
/// `CertFetcher` callback pattern because the tegmentum `pkcs11-*`
/// stack pins a different wasmtime line from `FortuneCookie` itself.
/// Presence here means "the embedder installed the fetcher pair" —
/// enriched with module URL / slot index / key list via [`Pkcs11Details`]
/// when the probe knows more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pkcs11Presence {
    /// No PKCS#11 fetcher wired in.
    Absent,
    /// Embedder wired FC-0022's `SignFetcher` + `CertFetcher`.
    Available,
}

impl Default for Pkcs11Presence {
    /// Absent is the default — matching [`crate::TpmPresence::default`].
    fn default() -> Self {
        Self::Absent
    }
}

/// One key on a PKCS#11 token, as reported by the probe.
///
/// Phase-7.3 concrete flow. Fortunecookie's `fc-signer-pkcs11` today
/// does not ship an enumeration API — the embedder loads the signing
/// key's public parameters out-of-band and constructs one
/// [`fc_signer_pkcs11::Pkcs11Signer`] per URI it wants to expose. This
/// struct is the wasmos-security-side mirror of that per-key info so
/// the discovery driver can emit one [`Provider`] row per key. Every
/// field is optional so a probe that only knows the URI can still hand
/// one out; algorithm/kid land on the row's `configuration` bag under
/// [`config_keys::PKCS11_ALGORITHM`] / [`config_keys::PKCS11_KID`].
///
/// Phase-7.3.next landed the sibling enumeration path — a probe with
/// an object walker (see [`Pkcs11Walker`]) hands the driver a
/// [`Pkcs11Details::objects`] list covering every `CKO_PUBLIC_KEY` /
/// `CKO_CERTIFICATE` on the token. [`Pkcs11Key`] stays the canonical
/// signer-row shape; [`Pkcs11Object`] is the inspection-only sibling.
///
/// [`Provider`]: wasmos_capability::Provider
/// [`config_keys::PKCS11_ALGORITHM`]: crate::config_keys::PKCS11_ALGORITHM
/// [`config_keys::PKCS11_KID`]: crate::config_keys::PKCS11_KID
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pkcs11Key {
    /// The RFC 7512 URI naming the key on the token, verbatim from
    /// `fc-signer-pkcs11`'s `Pkcs11Signer::pkcs11_uri()`.
    pub pkcs11_uri: String,
    /// COSE algorithm the key implements, symbolic form (e.g.
    /// `"EdDSA"`, `"ES256"`, `"PS256"`). `None` when the probe knows
    /// only that the key exists.
    pub algorithm: Option<String>,
    /// COSE `kid` header value, ASCII-encoded. `None` to omit it from
    /// the row's configuration bag (FC-0006 leaves `kid` optional).
    pub kid: Option<String>,
}

/// Enriched PKCS#11 presence report the probe hands back.
///
/// Phase-7.2 concrete flow. Fortunecookie's `Pkcs11Signer` records the
/// full RFC 7512 URI it was constructed with; that URI's `module=` /
/// `slot-id=` path-attributes are the load-bearing pieces the probe
/// needs to disclose here so the embedder-shim can match the row it
/// resolves against a concrete signer instance.
///
/// * `module_url` — full path to the PKCS#11 shared library the
///   embedder loaded (e.g.
///   `"file:///usr/lib/x86_64-linux-gnu/pkcs11/opensc-pkcs11.so"`).
/// * `slot_index` — decimal slot id from the URI's `slot-id=` path
///   attribute; `None` if the module only ever presents one slot.
/// * `keys` — one entry per token-resident signing key the probe
///   enumerated. Empty when only presence-of-fetcher is known — the
///   discovery driver falls back to the aggregate `fc-pkcs11` row in
///   that case (see [`pkcs11_providers_from`]).
/// * `objects` — every non-secret `CKO_PUBLIC_KEY` / `CKO_CERTIFICATE`
///   the [`Pkcs11Walker`] enumerated. Inspection-only — public keys and
///   certificates never carry sensitive material — so this field feeds
///   operator UX and count-stamps on the emitted rows rather than
///   creating new signer rows. See [`Pkcs11Details::walk_with`] for
///   the population entry point.
///
/// Phase-7.2.next landed structured accessors that read `module_url`
/// and `slot_index` back out of a resolved provider's configuration
/// bag without callers having to remember the string keys — see the
/// [`pkcs11_meta`] module.
///
/// [`pkcs11_providers_from`]: crate::pkcs11_providers_from
/// [`pkcs11_meta`]: crate::pkcs11_meta
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pkcs11Details {
    /// Whether the fetcher pair is available at all.
    pub presence: Pkcs11Presence,
    /// URL / path to the PKCS#11 shared library.
    pub module_url: Option<String>,
    /// Slot id from the URI's `slot-id=` attribute.
    pub slot_index: Option<u32>,
    /// Per-key enumeration (Phase-7.3). Empty is legitimate — falls
    /// back to the aggregate row.
    pub keys: Vec<Pkcs11Key>,
    /// Every public-key / certificate object the walker enumerated
    /// (Phase-7.3.next). Inspection-only — the discovery driver stamps
    /// per-class counts onto the emitted rows and diagnostic renderers
    /// walk the list; no `Provider` row is created from an entry here.
    pub objects: Vec<Pkcs11Object>,
}

impl Pkcs11Details {
    /// Details record with only presence populated.
    #[must_use]
    pub const fn just(presence: Pkcs11Presence) -> Self {
        Self {
            presence,
            module_url: None,
            slot_index: None,
            keys: Vec::new(),
            objects: Vec::new(),
        }
    }

    /// Attach the PKCS#11 module URL (chainable).
    #[must_use]
    pub fn with_module_url(mut self, url: impl Into<String>) -> Self {
        self.module_url = Some(url.into());
        self
    }

    /// Attach the slot index (chainable).
    #[must_use]
    pub const fn with_slot_index(mut self, slot: u32) -> Self {
        self.slot_index = Some(slot);
        self
    }

    /// Push one key (chainable).
    #[must_use]
    pub fn with_key(mut self, key: Pkcs11Key) -> Self {
        self.keys.push(key);
        self
    }

    /// Push one inspection-only object (chainable).
    #[must_use]
    pub fn with_object(mut self, object: Pkcs11Object) -> Self {
        self.objects.push(object);
        self
    }

    /// Push a batch of inspection-only objects (chainable).
    #[must_use]
    pub fn with_objects<I>(mut self, objects: I) -> Self
    where
        I: IntoIterator<Item = Pkcs11Object>,
    {
        self.objects.extend(objects);
        self
    }

    /// Drive a [`Pkcs11Walker`] and stash the walk output on `objects`
    /// (chainable). The walker is the injection point real backends
    /// (fortunecookie's PKCS#11 fetcher pair driving `cryptoki`, etc.)
    /// plug into; wasmos-security itself does not link a PKCS#11 crate
    /// — the walker trait is how a real backend's enumeration flows
    /// into the presence-enum shape.
    ///
    /// Existing `objects` are preserved; the walker's output is
    /// appended. Callers that want the walker output to be
    /// authoritative should build a fresh [`Pkcs11Details`] via
    /// [`Pkcs11Details::just`] first.
    #[must_use]
    pub fn walk_with<W: Pkcs11Walker + ?Sized>(mut self, walker: &W) -> Self {
        self.objects.extend(walker.walk());
        self
    }

    /// Count of enumerated objects of a given class. Convenience for
    /// diagnostics / stamping onto the aggregate row's configuration
    /// bag under [`config_keys::PKCS11_OBJECT_COUNT_PUBLIC_KEY`] and
    /// [`config_keys::PKCS11_OBJECT_COUNT_CERTIFICATE`].
    ///
    /// [`config_keys::PKCS11_OBJECT_COUNT_PUBLIC_KEY`]: crate::config_keys::PKCS11_OBJECT_COUNT_PUBLIC_KEY
    /// [`config_keys::PKCS11_OBJECT_COUNT_CERTIFICATE`]: crate::config_keys::PKCS11_OBJECT_COUNT_CERTIFICATE
    #[must_use]
    pub fn object_count(&self, class: Pkcs11ObjectClass) -> usize {
        self.objects.iter().filter(|o| o.class == class).count()
    }
}

// ---------------------------------------------------------------------
// Phase-7.3.next — PKCS#11 object enumeration.
// ---------------------------------------------------------------------

/// Which non-secret PKCS#11 object class an enumerated entry belongs
/// to. Only the two classes real operators inspect at boot are
/// modelled: `CKO_PUBLIC_KEY` (asymmetric public halves) and
/// `CKO_CERTIFICATE` (X.509 / attribute certificates issued for the
/// token). Private keys are deliberately excluded — walking them
/// through this crate would violate the presence-enum rule that key
/// material never crosses the wasmos-security boundary.
///
/// Kept `#[non_exhaustive]` so a follow-on can add `SecretKey` /
/// `DataObject` without a breaking API change if operator UX ever
/// needs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Pkcs11ObjectClass {
    /// `CKO_PUBLIC_KEY` — the public half of an asymmetric key pair.
    PublicKey,
    /// `CKO_CERTIFICATE` — a certificate object issued for the token.
    Certificate,
}

impl Pkcs11ObjectClass {
    /// Stable snake-case tag used when stamping the class onto the
    /// object's summary row or a diagnostic renderer. Matches the
    /// suffix on [`config_keys::PKCS11_OBJECT_COUNT_PUBLIC_KEY`] /
    /// [`config_keys::PKCS11_OBJECT_COUNT_CERTIFICATE`].
    ///
    /// [`config_keys::PKCS11_OBJECT_COUNT_PUBLIC_KEY`]: crate::config_keys::PKCS11_OBJECT_COUNT_PUBLIC_KEY
    /// [`config_keys::PKCS11_OBJECT_COUNT_CERTIFICATE`]: crate::config_keys::PKCS11_OBJECT_COUNT_CERTIFICATE
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::PublicKey => "public-key",
            Self::Certificate => "certificate",
        }
    }
}

/// One inspection-only PKCS#11 object the walker enumerated.
///
/// Populated by a [`Pkcs11Walker`] and stashed on
/// [`Pkcs11Details::objects`]. Every field except `class` is optional
/// because different PKCS#11 modules populate different attribute
/// combinations — a soft-token might only expose `CKA_LABEL`, a smart
/// card only `CKA_ID`, an OpenSC-formatted certificate both plus a
/// derivable URI.
///
/// Deliberately does **not** carry any sensitive material — no private
/// exponents, no `CKA_VALUE` bytes for secret-key objects, no PIN. The
/// walker's contract is that only `CKO_PUBLIC_KEY` and
/// `CKO_CERTIFICATE` objects are surfaced, and even for those only the
/// public identifying attributes appear here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pkcs11Object {
    /// Which PKCS#11 object class the entry represents.
    pub class: Pkcs11ObjectClass,
    /// `CKA_LABEL` — printable label the token or its issuer set.
    pub label: Option<String>,
    /// `CKA_ID` — opaque identifier bytes. `None` when the module
    /// didn't expose one; empty `Vec` when the attribute was present
    /// but zero-length (surprisingly common on smart cards).
    pub id: Option<Vec<u8>>,
    /// RFC 7512 URI naming the object on the token, when the walker
    /// was able to construct one from `module=` / `slot-id=` /
    /// `object=` / `id=` attributes. `None` when the walker only had
    /// enough info to identify the object class.
    pub pkcs11_uri: Option<String>,
}

impl Default for Pkcs11ObjectClass {
    /// Chosen so `Pkcs11Object::default()` doesn't lie about what the
    /// object is — public keys are the more common enumeration target
    /// on a token that has both classes represented, and calling code
    /// that constructs a default value is almost always in a test path
    /// building a public-key row.
    fn default() -> Self {
        Self::PublicKey
    }
}

impl Pkcs11Object {
    /// Minimal constructor — chainable setters below fill in the
    /// optional identifying attributes.
    #[must_use]
    pub const fn new(class: Pkcs11ObjectClass) -> Self {
        Self {
            class,
            label: None,
            id: None,
            pkcs11_uri: None,
        }
    }

    /// Attach `CKA_LABEL` (chainable).
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Attach `CKA_ID` (chainable).
    #[must_use]
    pub fn with_id(mut self, id: impl Into<Vec<u8>>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Attach a constructed RFC 7512 URI (chainable).
    #[must_use]
    pub fn with_uri(mut self, uri: impl Into<String>) -> Self {
        self.pkcs11_uri = Some(uri.into());
        self
    }
}

/// How a real PKCS#11 backend surfaces the token's `CKO_PUBLIC_KEY` /
/// `CKO_CERTIFICATE` inventory to wasmos-security.
///
/// The trait deliberately returns an already-materialised
/// `Vec<Pkcs11Object>` rather than an iterator, so implementations can
/// be built out of eager cryptoki `find_objects` scans without needing
/// to plumb a token session's lifetime through the wasmos-security API.
/// The walk happens at probe-construction time (existing Phase-7 shape),
/// not on-demand — [`Pkcs11Details`] is a snapshot; the resolver never
/// re-walks the token.
///
/// wasmos-security itself does **not** link a PKCS#11 crate — see the
/// crate docs for the layering rule that keeps that dep off the boot
/// path. Real backends (a fortunecookie embedder-shim driving
/// `cryptoki`, a test harness enumerating a soft-token fixture) plug
/// in from their side. The always-available [`StaticPkcs11Walker`] is
/// a tiny wrapper over a pre-collected `Vec` used by tests and by
/// probes whose enumeration path is off in a separate call.
pub trait Pkcs11Walker {
    /// Enumerate every public-key / certificate object on the token,
    /// in the walker's native order. Ordering must be stable across
    /// calls on the same walker instance so [`Pkcs11Details`] stays
    /// deterministic.
    fn walk(&self) -> Vec<Pkcs11Object>;
}

/// Walker backed by a pre-collected `Vec<Pkcs11Object>`.
///
/// Ships in the main library rather than behind a `test-mock` feature
/// because it has no dependencies — a probe whose enumeration path
/// ran off in a wasmtime embedder-shim callback returns a
/// `Vec<Pkcs11Object>` and hands wasmos-security a
/// [`StaticPkcs11Walker`] wrapping it. The same shape drives tests.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StaticPkcs11Walker {
    /// The pre-collected object list handed back verbatim from
    /// [`Pkcs11Walker::walk`].
    pub objects: Vec<Pkcs11Object>,
}

impl StaticPkcs11Walker {
    /// New walker wrapping the given `Vec`.
    #[must_use]
    pub const fn new(objects: Vec<Pkcs11Object>) -> Self {
        Self { objects }
    }

    /// Push one object (chainable — convenient for test-fixture
    /// construction that mirrors the [`Pkcs11Details::with_object`]
    /// style).
    #[must_use]
    pub fn with(mut self, object: Pkcs11Object) -> Self {
        self.objects.push(object);
        self
    }
}

impl Pkcs11Walker for StaticPkcs11Walker {
    fn walk(&self) -> Vec<Pkcs11Object> {
        self.objects.clone()
    }
}
