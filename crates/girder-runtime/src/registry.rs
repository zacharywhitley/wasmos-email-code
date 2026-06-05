//! Actor registry: `ActorName` → current `IncarnationId` + mailbox, with
//! stale-reference detection (DESIGN.md §5.2–5.3).

use crate::mailbox::{Mailbox, Outbox};
use girder_core::{ActorName, ActorRef, IncarnationId, SendError};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

/// S12 #2a/#2b: a per-binding external-control signal the supervisor reads when
/// its mailbox closes — *what kind* of external action ended the incarnation.
pub mod signal {
    /// Natural completion (no external control).
    pub const NONE: u8 = 0;
    /// External stop ([`super::Registry::request_stop`]): terminal
    /// `SupervisorKilled`, never restarted.
    pub const STOP: u8 = 1;
    /// External restart ([`super::Registry::request_restart`]): cycle the
    /// incarnation (deliberate, not a fault — no backoff, no restart-limit hit).
    pub const RESTART: u8 = 2;
}

/// The supervisor holds a clone of its binding's signal cell so it can read the
/// external-control signal *after* its mailbox closes (a closed mailbox surfaces
/// as `Completed`, and the signal is what distinguishes stop / restart / a
/// natural completion). Re-minted on each (re)bind.
pub type ControlSignal = Arc<AtomicU8>;

/// A *forceful* per-incarnation cancel flag. `Runtime::kill_actor` sets it; the
/// component's epoch-deadline callback polls it and traps the in-flight turn,
/// so a CPU-bound actor is freed without waiting for the turn to return (unlike
/// the cooperative `request_stop`). Re-minted on each (re)bind.
pub type CancelFlag = Arc<AtomicBool>;

struct Entry {
    incarnation: IncarnationId,
    mailbox: Mailbox,
    signal: ControlSignal,
    cancel: CancelFlag,
}

#[derive(Default)]
pub struct Registry {
    inner: Mutex<HashMap<ActorName, Entry>>,
}

impl Registry {
    /// Bind (or rebind) a name to a live incarnation + mailbox. Returns a fresh
    /// control signal for *this* binding (S12 #2a/#2b): the supervisor holds it
    /// to read external stop/restart intent after its mailbox closes. A rebind
    /// mints a new signal, so a restarted actor starts clean.
    pub fn register(
        &self,
        name: ActorName,
        incarnation: IncarnationId,
        mailbox: Mailbox,
    ) -> (ControlSignal, CancelFlag) {
        let sig: ControlSignal = Arc::new(AtomicU8::new(signal::NONE));
        let cancel: CancelFlag = Arc::new(AtomicBool::new(false));
        self.inner.lock().unwrap().insert(
            name,
            Entry {
                incarnation,
                mailbox,
                signal: sig.clone(),
                cancel: cancel.clone(),
            },
        );
        (sig, cancel)
    }

    /// Remove a name binding (actor terminated for good, §8).
    pub fn unregister(&self, name: &ActorName) {
        self.inner.lock().unwrap().remove(name);
    }

    /// S12 #2a: request an external **stop** of `name`. Sets the binding's
    /// signal to `STOP` (so its supervisor reports `SupervisorKilled`, terminal)
    /// and removes the binding — dropping the mailbox sender, so an idle actor's
    /// `recv()` returns `None` and the incarnation ends. Returns whether a
    /// binding was present. Cooperative: an actor mid-turn stops after the
    /// current turn returns.
    pub fn request_stop(&self, name: &ActorName) -> bool {
        self.signal_and_close(name, signal::STOP)
    }

    /// S12 #2b: request an external **restart** of `name` — same close-the-
    /// mailbox mechanism as stop, but the supervisor *cycles* the incarnation
    /// (new `IncarnationId`, `Restarted` event) instead of terminating. A
    /// deliberate restart, not a fault: no backoff, no restart-limit charge.
    pub fn request_restart(&self, name: &ActorName) -> bool {
        self.signal_and_close(name, signal::RESTART)
    }

    /// Forceful **kill** of `name`: set the cancel flag (so an actor mid-turn
    /// traps at the next epoch tick, freeing its core) *and* the STOP signal +
    /// close the mailbox (so an idle actor ends too). The resulting trap/close
    /// is classified terminal `SupervisorKilled` — never restarted. Returns
    /// whether a binding was present.
    pub fn request_kill(&self, name: &ActorName) -> bool {
        let mut g = self.inner.lock().unwrap();
        match g.get(name) {
            Some(e) => {
                e.cancel.store(true, Ordering::SeqCst);
                e.signal.store(signal::STOP, Ordering::SeqCst);
                g.remove(name);
                true
            }
            None => false,
        }
    }

    /// Set a binding's control signal and close its mailbox (drop the sender).
    fn signal_and_close(&self, name: &ActorName, sig: u8) -> bool {
        let mut g = self.inner.lock().unwrap();
        match g.get(name) {
            Some(e) => {
                e.signal.store(sig, Ordering::SeqCst);
                g.remove(name);
                true
            }
            None => false,
        }
    }

    /// The current (live-incarnation) reference for a name (§5.2).
    pub fn current_ref(&self, name: &ActorName) -> Option<ActorRef> {
        let g = self.inner.lock().unwrap();
        g.get(name).map(|e| ActorRef {
            name: name.clone(),
            incarnation: e.incarnation,
        })
    }

    /// Resolve by name → an `Outbox` clone. The lock covers only the lookup +
    /// cheap clone; the caller sends *after* the lock is released, so the
    /// global mutex never spans a channel send.
    pub fn outbox(&self, name: &ActorName) -> Result<Outbox, SendError> {
        let g = self.inner.lock().unwrap();
        let e = g.get(name).ok_or(SendError::NoSuchActor)?;
        Ok(e.mailbox.outbox())
    }

    /// Resolve by reference: the captured incarnation must still be the bound
    /// one, else `StaleReference` — never silently retargeted (§5.3). The
    /// stale check stays under the lock; only the send happens after.
    pub fn outbox_for_ref(&self, r: &ActorRef) -> Result<Outbox, SendError> {
        let g = self.inner.lock().unwrap();
        let e = g.get(&r.name).ok_or(SendError::NoSuchActor)?;
        if e.incarnation != r.incarnation {
            return Err(SendError::StaleReference);
        }
        Ok(e.mailbox.outbox())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mailbox::Mailbox;

    /// §5.3: a reference whose incarnation no longer matches the binding is
    /// rejected as stale — never silently delivered to the new incarnation.
    #[test]
    fn outdated_reference_is_stale_not_retargeted() {
        let reg = Registry::default();
        let name = ActorName::new("w");

        let (mb, _rx) = Mailbox::new(4);
        reg.register(name.clone(), IncarnationId(1), mb);
        let live = reg.current_ref(&name).unwrap();
        assert!(reg.outbox_for_ref(&live).is_ok());

        // Simulate restart: same name rebinds to a new incarnation (§5.2).
        let (mb2, _rx2) = Mailbox::new(4);
        reg.register(name.clone(), IncarnationId(2), mb2);

        // The old ref must be rejected, not routed to the successor.
        assert_eq!(
            reg.outbox_for_ref(&live).err(),
            Some(SendError::StaleReference)
        );
        // Name-addressed messaging still resolves (to the new incarnation).
        assert!(reg.outbox(&name).is_ok());
        // And an unknown name is NoSuchActor, not stale.
        assert_eq!(
            reg.outbox(&ActorName::new("nope")).err(),
            Some(SendError::NoSuchActor)
        );
    }
}
