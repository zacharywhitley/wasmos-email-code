//! Diagnostics helpers — human-readable renderers used by
//! `wasmos-bootstrap-log` and operator UX. Not stable, not
//! machine-parseable.

use alloc::string::String;

use wasmos_capability::Provider;

use crate::Pkcs11Object;

/// Render a discovered provider set as a human-readable summary. Not
/// stable, not machine-parseable — for `wasmos-bootstrap-log`
/// consumption and operator UX only.
#[must_use]
pub fn render_discovery(rows: &[Provider]) -> String {
    use core::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(s, "wasmos-security discovered {} providers:", rows.len());
    for r in rows {
        let _ = writeln!(
            s,
            "  {} -> {} (provenance={}, trust=0x{:08x})",
            r.id,
            r.capability,
            r.provenance,
            r.trust.bits()
        );
    }
    s
}

/// Render the enumerated PKCS#11 object inventory as a human-readable
/// summary (Phase-7.3.next). Sibling of [`render_discovery`] — not
/// stable, not machine-parseable, feeds `wasmos-bootstrap-log`
/// consumption and operator UX only.
///
/// Order matches the walker's — no sorting, since deterministic
/// walkers already emit in a stable order and re-sorting here would
/// destroy that signal for operators inspecting a real token.
#[must_use]
pub fn render_pkcs11_objects(objects: &[Pkcs11Object]) -> String {
    use core::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(s, "wasmos-security pkcs11 objects: {}", objects.len());
    for o in objects {
        let label = o.label.as_deref().unwrap_or("<unlabeled>");
        let uri = o.pkcs11_uri.as_deref().unwrap_or("<no-uri>");
        // Render CKA_ID as lowercase hex when present — that's the
        // conventional operator-UX form (RFC 7512 percent-encoding is
        // for URIs, not diagnostics).
        let mut id_str = String::new();
        if let Some(bytes) = o.id.as_ref() {
            id_str.push_str(" id=");
            if bytes.is_empty() {
                id_str.push_str("<empty>");
            } else {
                for b in bytes {
                    let _ = write!(id_str, "{b:02x}");
                }
            }
        }
        let _ = writeln!(s, "  [{}] {label}{id_str} uri={uri}", o.class.tag());
    }
    s
}
