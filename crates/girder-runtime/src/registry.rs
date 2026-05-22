//! Actor registry: `ActorName` → current `IncarnationId` + mailbox, with
//! stale-reference detection (DESIGN.md §5.2–5.3).

use crate::mailbox::{Mailbox, Outbox};
use girder_core::{ActorName, ActorRef, IncarnationId, SendError};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

struct Entry {
    incarnation: IncarnationId,
    mailbox: Mailbox,
    /// S12 #2a: set by [`Registry::request_stop`] to mark an external stop
    /// (`Runtime::stop_actor`). The supervisor holds a clone of this flag (from
    /// [`Registry::register`]) so it can still read it *after* its mailbox is
    /// closed — a closed mailbox surfaces as `Completed`, and the flag is what
    /// distinguishes a stop (`SupervisorKilled`) from a natural completion.
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Registry {
    inner: Mutex<HashMap<ActorName, Entry>>,
}

impl Registry {
    /// Bind (or rebind) a name to a live incarnation + mailbox. Returns a fresh
    /// stop flag for *this* binding (S12 #2a): the supervisor holds it to read
    /// the stop intent after its mailbox closes. A rebind (restart) mints a new
    /// flag, so a restarted actor starts un-stopped.
    pub fn register(
        &self,
        name: ActorName,
        incarnation: IncarnationId,
        mailbox: Mailbox,
    ) -> Arc<AtomicBool> {
        let stop = Arc::new(AtomicBool::new(false));
        self.inner.lock().unwrap().insert(
            name,
            Entry {
                incarnation,
                mailbox,
                stop: stop.clone(),
            },
        );
        stop
    }

    /// Remove a name binding (actor terminated for good, §8).
    pub fn unregister(&self, name: &ActorName) {
        self.inner.lock().unwrap().remove(name);
    }

    /// S12 #2a: request an external stop of `name`. Sets the binding's stop flag
    /// (so its supervisor reports `SupervisorKilled`) and removes the binding —
    /// dropping the mailbox sender, so an idle actor's `recv()` returns `None`
    /// and the incarnation ends. Returns whether a binding was present.
    /// Cooperative: an actor mid-turn stops after the current turn returns.
    pub fn request_stop(&self, name: &ActorName) -> bool {
        let mut g = self.inner.lock().unwrap();
        match g.get(name) {
            Some(e) => {
                e.stop.store(true, Ordering::SeqCst);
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
