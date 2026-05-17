//! Full Managed capability model fixture (§9.2/§9.3). The payload is a small
//! text command; the guest drives the capability host imports and reports the
//! outcome. The host enforces ownership/revocation — the guest cannot forge
//! authority by knowing a handle's integer.
//!
//!   whoami                    → space-joined ids from `my-caps`
//!   call <cap> <target>       → `call-cap` → "OK:<reply>" | "ERR:<e>"
//!   delegate <parent> <to>    → `delegate` → "CAP:<childid>" | "ERR:<e>"
//!   revoke <cap>              → `revoke`   → "REVOKED" | "ERR:<e>"
#[allow(warnings)]
mod bindings;

use bindings::girder::actor::host;
use bindings::girder::actor::types::{ActorError, Message};
use bindings::Guest;

struct Component;

fn num(s: Option<&str>) -> Result<u64, ActorError> {
    s.and_then(|s| s.parse().ok())
        .ok_or_else(|| ActorError::InvalidMessage("expected a capability id".into()))
}

impl Guest for Component {
    fn init(_args: Vec<u8>) -> Result<(), ActorError> {
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        let cmd = String::from_utf8(msg.payload)
            .map_err(|_| ActorError::InvalidMessage("payload must be UTF-8".into()))?;
        let mut it = cmd.split_whitespace();
        match it.next() {
            // Deliberate trap → fatal → supervised restart (new incarnation).
            // Used to prove capabilities are incarnation-scoped (A2).
            Some("trap") => panic!("caps-actor: deliberate trap"),
            Some("whoami") => {
                let ids = host::my_caps()
                    .iter()
                    .map(|c| c.to_string())
                    .collect::<Vec<_>>()
                    .join(" ");
                Ok(ids.into_bytes())
            }
            Some("call") => {
                let cap = num(it.next())?;
                let target = it.next().unwrap_or("");
                Ok(match host::call_cap(cap, target, "ping", b"ping") {
                    Ok(r) => [b"OK:".as_slice(), &r].concat(),
                    Err(e) => format!("ERR:{e:?}").into_bytes(),
                })
            }
            Some("delegate") => {
                let parent = num(it.next())?;
                let to = it.next().unwrap_or("");
                Ok(match host::delegate(parent, to) {
                    Ok(child) => format!("CAP:{child}").into_bytes(),
                    Err(e) => format!("ERR:{e:?}").into_bytes(),
                })
            }
            Some("revoke") => {
                let cap = num(it.next())?;
                Ok(match host::revoke(cap) {
                    Ok(()) => b"REVOKED".to_vec(),
                    Err(e) => format!("ERR:{e:?}").into_bytes(),
                })
            }
            _ => Err(ActorError::InvalidMessage("unknown command".into())),
        }
    }
}

bindings::export!(Component with_types_in bindings);
