//! wasmos-audit provider — satisfies the
//! `wasmos:audit@0.1.0/provider` WIT world.
//!
//! Guest calls to `audit.append(event)` land here. The provider:
//!
//! 1. Fabricates the runtime-injected envelope fields
//!    (`producer` / `invocation-id` / `capability-id` /
//!    `stream-id`) — v0.1 uses documented placeholders (see the
//!    [`TODO(runtime-injected-fields)`](self) block below).
//! 2. Canonically CBOR-encodes the envelope per ADR-0016
//!    ([`encoding::encode_payload`]) with the
//!    [`encoding::PAYLOAD_ENCODING_TAG`] tag.
//! 3. Maps `event.outcome` to a [`secure-log` severity] per the
//!    ADR-0016 default (`success→info`, `failure→error`,
//!    `denied→warning`).
//! 4. Forwards to `secure-log:log/log.append` and returns the
//!    resulting `entry-hash` as the guest-visible `audit-id`.
//! 5. **Fail-closed**: any error from `secure-log:log/log.append`
//!    panics per ADR-0016 §Load-bearing invariants #4. `append`'s
//!    return type is `audit-id` unconditionally; a panic in
//!    wasm-guest is a trap that surfaces to the caller. Silent
//!    fallback would defeat the entire evidentiary posture.
//!
//! [`secure-log` severity]: crate::component::secure_log::log::encoder::Severity
//!
//! # `TODO(runtime-injected-fields)`
//!
//! The provider component doesn't have access to the *calling*
//! wasm-guest's identity today. Real runtime-attested
//! `producer` / `invocation-id` / `capability-id` injection needs
//! a companion `wasmos:host/invocation-context` (or equivalent)
//! WIT interface that the runtime satisfies and the provider
//! imports — that interface doesn't exist. For v0.1 the provider
//! uses placeholders:
//!
//! | field          | v0.1 placeholder                              | v0.2 direction                                          |
//! |----------------|-----------------------------------------------|---------------------------------------------------------|
//! | `producer`     | `"wasmos-audit-provider"`                     | calling guest's component-id via companion import       |
//! | `invocation-id`| v4 UUID over `wasi:random/random`             | runtime-issued monotonic id via companion import        |
//! | `capability-id`| `None` (elided)                               | present iff invocation reached through a scoped grant   |
//! | `stream-id`    | `"default:audit:wasm-guest"`                  | tenant/stream binding derived by runtime `audit_boot`   |
//!
//! Every placeholder swaps for a real value **without changing
//! the CBOR envelope shape** — the wire tag stays
//! `wasmos-audit-cbor-v1` and existing sealed records remain
//! decodable under it.
//!
//! # Native vs. wasm builds
//!
//! The crate is a `cdylib` whose sole output is the wasm32
//! component. On native (`cargo check --manifest-path
//! crates/wasmos-audit-provider/Cargo.toml`) the
//! `wit_bindgen::generate!` macro would expand against WIT
//! signatures whose ABI only makes sense on wasm-guest. Gating
//! the whole implementation under `#[cfg(target_family = "wasm")]`
//! produces a native cdylib that compiles cleanly and does
//! nothing — same shape as `tests/e2e-wasm32/guest/src/lib.rs`
//! and the workspace's `guest-*` example crates. This also lets
//! the [`encoding`] module carry native unit tests (golden-hex
//! parity with `wasmos-audit`'s canonical encoder) via
//! `cargo test --manifest-path crates/wasmos-audit-provider/Cargo.toml`.

#![deny(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

pub mod encoding;

// Wasm-only glue — wit-bindgen expansion and the guest impl.
#[cfg(target_family = "wasm")]
mod component {
    // The `provider-impl` wrapper world (see `wit/world.wit`)
    // `include`s the upstream `wasmos:audit@0.1.0/provider` world
    // and adds a `wasi:random/random@0.2.0` import for
    // invocation-id UUID material. `generate_all` pulls the
    // secure-log interfaces referenced by the upstream provider
    // world without a manual `additional_derives` list.
    wit_bindgen::generate!({
        path: "wit",
        world: "provider-impl",
        generate_all,
    });

    // `Event` / `AuditId` come from the exported `audit` interface;
    // `Field` / `Outcome` from the shared `types` interface `audit`
    // uses. wit-bindgen re-exports the latter in the imported-types
    // module tree even though the guest exports `audit`.
    use exports::wasmos::audit::audit::{AuditId, Event as WitEvent, Guest as AuditGuest};
    use wasmos::audit::types::{Field as WitField, Outcome as WitOutcome};

    use secure_log::log::log as sl_log;
    use secure_log::log::encoder::Severity as SlSeverity;
    use wasi::random::random as wasi_random;

    use crate::encoding::{
        encode_payload, AuditEvent, Field, Outcome, PAYLOAD_ENCODING_TAG,
    };

    // --- v0.1 placeholders (see crate-level TODO) --------------

    /// Producer identity stamped into every `secure-log:log/log.append`
    /// call. v0.1 placeholder — the calling guest's identity would
    /// require a companion `wasmos:host/invocation-context` import
    /// that does not exist yet.
    const PRODUCER_V0_1: &str = "wasmos-audit-provider";

    /// Stream identifier every append targets. v0.1 placeholder —
    /// the tenant / stream binding lives in the runtime's
    /// `audit_boot` module for native consumers, and no wasm-guest
    /// equivalent exists today.
    const STREAM_ID_V0_1: &str = "default:audit:wasm-guest";

    // -----------------------------------------------------------

    struct Component;

    impl AuditGuest for Component {
        fn append(event: WitEvent) -> AuditId {
            // 1. Convert wit-generated event → the encoding module's
            //    portable mirror. Trivial owned copies; the wasm-guest
            //    call boundary already gave us owned `String`s.
            let event = from_wit(&event);

            // 2. Fabricate runtime-injected fields.
            //    TODO(runtime-injected-fields): swap the two consts
            //    below and `capability_id`/`invocation_id` for values
            //    read from a companion runtime import once one lands.
            let invocation_id = mint_invocation_id();
            let capability_id: Option<&str> = None; // elided at v0.1

            // 3. Canonical CBOR of the envelope. Byte-identical to
            //    what wasmos-audit's native SecureLogSink produces
            //    for the same inputs — see the golden-hex tests in
            //    encoding.rs.
            let payload =
                encode_payload(&event, &invocation_id, capability_id);

            // 4. Map outcome → severity per ADR-0016 default.
            let severity = severity_for(event.outcome);

            // 5. Forward to secure-log. `event_type` is the guest's
            //    `event.kind` per the wit's Runtime-injected-fields
            //    doc. `payload_encoding` is the ADR-0016 v1 tag.
            //
            //    Note: `sl_log::open` is intentionally NOT called from
            //    the provider — a `secure-log:log` runtime component
            //    is expected to have been opened by whichever
            //    composition instantiates it (native adapter, sqlite
            //    backend, etc). Calling `open` here would need a
            //    tenant-specific config string the provider does not
            //    have, and would trample callers that already opened
            //    a store. See the README for the composition recipe.
            match sl_log::append(
                STREAM_ID_V0_1,
                &event.kind,
                severity,
                PRODUCER_V0_1,
                &payload,
            ) {
                Ok(result) => result.entry_hash,
                Err(err) => {
                    // ADR-0016 §Load-bearing invariants #4 — a failed
                    // audit is a failed invocation. Silent fallback
                    // (fabricating a zero audit-id) would defeat the
                    // evidentiary posture. Panic traps the calling
                    // guest cleanly under wasi-preview2's abort-on-
                    // panic; the runtime surfaces the trap upstream.
                    //
                    // We deliberately include the event `kind` (a
                    // guest-supplied string that consumers filter on
                    // and that is safe to log) and NOT the payload
                    // bytes (which may contain application secrets
                    // beyond what the guest expected the audit
                    // record to disclose to trap-diagnostic sinks).
                    panic!(
                        "wasmos-audit-provider: secure-log append failed \
                         (kind={:?}, action={:?}, payload_encoding={:?}): {}. \
                         Fail-closed per ADR-0016 §Load-bearing invariants #4.",
                        event.kind, event.action, PAYLOAD_ENCODING_TAG, err
                    );
                }
            }
        }
    }

    export!(Component);

    // ---------------------------------------------------------------
    // Type conversion — wit-generated → portable encoding types.
    // ---------------------------------------------------------------

    fn from_wit(e: &WitEvent) -> AuditEvent {
        AuditEvent {
            kind: e.kind.clone(),
            action: e.action.clone(),
            outcome: match e.outcome {
                WitOutcome::Success => Outcome::Success,
                WitOutcome::Failure => Outcome::Failure,
                WitOutcome::Denied => Outcome::Denied,
            },
            subject: e.subject.clone(),
            resource: e.resource.clone(),
            fields: e.fields.iter().map(from_wit_field).collect(),
        }
    }

    fn from_wit_field(f: &WitField) -> Field {
        Field {
            key: f.key.clone(),
            value: f.value.clone(),
        }
    }

    /// ADR-0016 default outcome → severity mapping (see
    /// `wit/deps/wasmos-audit/audit.wit` §Runtime-injected fields).
    /// Overridable per tenant in v0.2; hard-coded at v0.1.
    const fn severity_for(o: Outcome) -> SlSeverity {
        match o {
            Outcome::Success => SlSeverity::Info,
            Outcome::Failure => SlSeverity::Error,
            Outcome::Denied => SlSeverity::Warning,
        }
    }

    // ---------------------------------------------------------------
    // v4 UUID minting over wasi:random.
    //
    // Hand-formatted to avoid pulling the `uuid` crate into the
    // cdylib. Format follows RFC 4122 §4.4 (random-based UUID):
    //   - 16 bytes of CSPRNG output
    //   - byte 6 upper nibble = 0x4  (version 4)
    //   - byte 8 upper two bits = 10 (RFC 4122 variant)
    //   - render as canonical 8-4-4-4-12 lowercase hex.
    // ---------------------------------------------------------------

    fn mint_invocation_id() -> String {
        let mut bytes = wasi_random::get_random_bytes(16);
        // Guard rail: WASI random is spec'd to return exactly `len`
        // bytes. If a runtime returns short, pad zero rather than
        // panic — the invocation-id is a v0.1 placeholder anyway
        // and every attested-context companion import will replace
        // this whole code path.
        if bytes.len() < 16 {
            bytes.resize(16, 0);
        }
        // Version 4.
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        // Variant 10xx (RFC 4122).
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        format_uuid_v4(&bytes[..16])
    }

    /// Render 16 raw bytes as an 8-4-4-4-12 lowercase-hex UUID
    /// string. Bytes are assumed to already have the version /
    /// variant bits stamped in place.
    fn format_uuid_v4(bytes: &[u8]) -> String {
        // Length is fixed at 36: 32 hex chars + 4 dashes.
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(36);
        for (i, byte) in bytes.iter().enumerate() {
            if i == 4 || i == 6 || i == 8 || i == 10 {
                out.push('-');
            }
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
        out
    }

    // ---------------------------------------------------------------
    // Compile-time asserts guarding the ADR-0016 encoding contract.
    // ---------------------------------------------------------------

    // The runtime injects payload_encoding when it forwards to
    // secure-log:log/log.append — but for the wasm-guest path, we
    // pass the wasmos-audit-cbor-v1 tag ourselves (via
    // `PAYLOAD_ENCODING_TAG`). If this ever gets out of sync with
    // the native canonical.rs, the encoding module's golden-hex
    // tests trip in CI. Nothing to assert here at compile time
    // beyond keeping the constant importable.
    #[allow(dead_code)]
    const _TAG_LIVENESS_CHECK: &str = PAYLOAD_ENCODING_TAG;
}
