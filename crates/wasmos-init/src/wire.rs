// ---------------------------------------------------------------------
// Minimal TLV wire format for InitConfig
// ---------------------------------------------------------------------

// The wire format is intentionally the simplest thing that lets Phase
// 1 round-trip a config. The invariant is: it must not tie Phase 1 to
// any external serde dependency, must be legible in a hex dump, and
// must be extensible without breaking earlier consumers.
//
// Frame:
//   [u32 magic = 0x494E4954 "INIT"] [u32 version = 1] [u32 field_count]
//   { u32 field_id | u32 payload_len | payload_len bytes } × field_count
//
// Field ids used in Phase 1:
//   0x0100  runtime.provider           (utf-8)
//   0x0101  runtime.features_wanted    (utf-8, comma-separated)
//   0x0102  runtime.allow_provisioning (u8: 0/1)
//   0x0200  desired_system.required    (utf-8, comma-separated)
//   0x0201  desired_system.preferred   (utf-8, comma-separated)
//   0x0202  desired_system.optional    (utf-8, comma-separated)
//   0x0203  desired_system.forbidden   (utf-8, comma-separated)
//   0x0900  control_plane              (utf-8)
//
// Unknown field ids are silently skipped so future extensions don't
// break older decoders. Kept small because Phase 1 has a modest
// audience; a real serde format lands when the Component-Model
// introspection surface arrives in Phase 10.

use alloc::string::String;

use wasmos_capability::{CapabilityId, Requirement};

// `init_msg!` reaches this file through the parent module's textual
// macro scope (macro_rules! defined in `lib.rs` are visible to sibling
// modules declared afterwards). No `use` is required.
use crate::{InitConfig, InitError, InitErrorCause, InitState, RuntimeIntent};

pub(crate) const CONFIG_MAGIC: u32 = 0x4954_494E; // little-endian "INIT"
pub(crate) const CONFIG_VERSION: u32 = 1;

/// Decode an `InitConfig` from the Phase-1 TLV wire format.
///
/// # Errors
///
/// Returns [`InitError`] with `cause = ConfigDecode` on any parse
/// failure. The `explanation` names the offset and reason.
pub fn decode_config(bytes: &[u8]) -> Result<InitConfig, InitError> {
    let mut cur = 0usize;
    let magic = read_u32(bytes, &mut cur, "magic")?;
    if magic != CONFIG_MAGIC {
        return Err(config_decode_err("wrong magic (want 'INIT')"));
    }
    let version = read_u32(bytes, &mut cur, "version")?;
    if version != CONFIG_VERSION {
        return Err(config_decode_err("unsupported config version"));
    }
    let field_count = read_u32(bytes, &mut cur, "field_count")?;
    let mut cfg = InitConfig::default();
    for _ in 0..field_count {
        let field_id = read_u32(bytes, &mut cur, "field_id")?;
        let payload_len = read_u32(bytes, &mut cur, "payload_len")? as usize;
        if cur + payload_len > bytes.len() {
            return Err(config_decode_err("payload extends past buffer"));
        }
        let payload = &bytes[cur..cur + payload_len];
        cur += payload_len;
        apply_field(&mut cfg, field_id, payload)?;
    }
    Ok(cfg)
}

fn apply_field(cfg: &mut InitConfig, field_id: u32, payload: &[u8]) -> Result<(), InitError> {
    use wasmos_capability::RequirementClass;

    match field_id {
        0x0100 => {
            cfg.runtime.get_or_insert(RuntimeIntent::default()).provider =
                Some(read_utf8(payload, "runtime.provider")?);
        }
        0x0101 => {
            let s = read_utf8(payload, "runtime.features_wanted")?;
            let rt = cfg.runtime.get_or_insert(RuntimeIntent::default());
            for part in s.split(',').filter(|p| !p.is_empty()) {
                rt.features_wanted.push(String::from(part));
            }
        }
        0x0102 => {
            if payload.len() != 1 {
                return Err(config_decode_err(
                    "runtime.allow_provisioning must be 1 byte",
                ));
            }
            cfg.runtime
                .get_or_insert(RuntimeIntent::default())
                .allow_provisioning = payload[0] != 0;
        }
        0x0200..=0x0203 => {
            let class = match field_id {
                0x0200 => RequirementClass::Required,
                0x0201 => RequirementClass::Preferred,
                0x0202 => RequirementClass::Optional,
                _ => RequirementClass::Forbidden,
            };
            let s = read_utf8(payload, "desired_system")?;
            for part in s.split(',').filter(|p| !p.is_empty()) {
                let cap = CapabilityId::new(part).map_err(|e| {
                    config_decode_err(init_msg!(
                        "invalid capability id",
                        "invalid capability id '{part}': {e:?}",
                    ))
                })?;
                cfg.desired_system.push(Requirement {
                    capability: cap,
                    class,
                    policy: alloc::collections::BTreeMap::new(),
                });
            }
        }
        0x0900 => {
            cfg.control_plane = Some(read_utf8(payload, "control_plane")?);
        }
        _ => {
            // Unknown field — silently ignore for forward compat.
        }
    }
    Ok(())
}

fn read_u32(bytes: &[u8], cur: &mut usize, what: &'static str) -> Result<u32, InitError> {
    if *cur + 4 > bytes.len() {
        return Err(config_decode_err(init_msg!(
            "short read",
            "short read at {what}",
        )));
    }
    let val = u32::from_le_bytes([
        bytes[*cur],
        bytes[*cur + 1],
        bytes[*cur + 2],
        bytes[*cur + 3],
    ]);
    *cur += 4;
    Ok(val)
}

fn read_utf8(bytes: &[u8], what: &'static str) -> Result<String, InitError> {
    core::str::from_utf8(bytes)
        .map(String::from)
        .map_err(|_| config_decode_err(init_msg!("invalid utf-8", "invalid utf-8 in {what}",)))
}

fn config_decode_err(msg: impl Into<String>) -> InitError {
    InitError::new(InitState::Uninitialized, InitErrorCause::ConfigDecode, msg)
}
