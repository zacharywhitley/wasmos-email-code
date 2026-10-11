//! Stateful sessions — spec §31 Phase 5.
//!
//! A [`Session`] is an object-safe handle a stateful adapter
//! returns from [`crate::cognition::Cognition`]-style methods that
//! need mutable per-caller state.  Multi-turn chat, video tracking
//! that reuses tracklet state, retrieval that pre-warms an ANN
//! index — all flow through this surface.
//!
//! The Cognition trait's stateless methods stay the default
//! surface.  Sessions are opt-in: callers that want the stateful
//! shape ask for one explicitly.

use crate::{
    invoke::{InvocationOptions, NamedInputs, NamedOutputs},
    stream::Stream,
    Result,
};

/// Object-safe stateful session.
///
/// # Contract
///
/// * `invoke` — synchronously run one input pair through the
///   session; returns a full [`NamedOutputs`] snapshot.
/// * `invoke_streaming` — same call, but returns a [`Stream`] the
///   caller drains at its own pace.  Sessions whose adapter can't
///   stream MAY return a buffered stream (see
///   [`crate::stream::BufferedStream`]).
/// * `reset` — reset any accumulated state.  For chat sessions
///   this clears history; for trackers it resets tracklet IDs.
/// * `close` — release adapter resources.  The default impl is a
///   no-op; adapters holding native handles override it.
pub trait Session: Send {
    /// Advance the session synchronously.
    fn invoke(&mut self, inputs: NamedInputs, options: InvocationOptions) -> Result<NamedOutputs>;

    /// Advance the session streaming.  Default implementation
    /// buffers `invoke`'s single result into a one-event stream —
    /// adapters that natively stream override this.
    fn invoke_streaming(
        &mut self,
        inputs: NamedInputs,
        options: InvocationOptions,
    ) -> Result<Box<dyn Stream + Send>> {
        let outputs = self.invoke(inputs, options)?;
        Ok(Box::new(crate::stream::BufferedStream::new(vec![
            crate::stream::OutputEvent::Final(outputs),
        ])))
    }

    /// Reset accumulated state.
    fn reset(&mut self) -> Result<()> {
        Ok(())
    }

    /// Release adapter resources.  Called by consumers when the
    /// session is no longer needed.  The default impl is a no-op;
    /// adapters override to release native handles.
    fn close(&mut self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::OutputEvent;

    struct EchoSession {
        turns: u32,
    }

    impl Session for EchoSession {
        fn invoke(
            &mut self,
            _inputs: NamedInputs,
            _options: InvocationOptions,
        ) -> Result<NamedOutputs> {
            self.turns += 1;
            Ok(NamedOutputs::default())
        }

        fn reset(&mut self) -> Result<()> {
            self.turns = 0;
            Ok(())
        }
    }

    #[test]
    fn session_invoke_advances_state() {
        let mut s = EchoSession { turns: 0 };
        let _ = s
            .invoke(NamedInputs::default(), InvocationOptions::default())
            .unwrap();
        let _ = s
            .invoke(NamedInputs::default(), InvocationOptions::default())
            .unwrap();
        assert_eq!(s.turns, 2);
    }

    #[test]
    fn session_reset_returns_state_to_initial() {
        let mut s = EchoSession { turns: 0 };
        let _ = s
            .invoke(NamedInputs::default(), InvocationOptions::default())
            .unwrap();
        s.reset().unwrap();
        assert_eq!(s.turns, 0);
    }

    #[test]
    fn session_default_streaming_wraps_invoke_in_one_final_event() {
        let mut s = EchoSession { turns: 0 };
        let mut stream = s
            .invoke_streaming(NamedInputs::default(), InvocationOptions::default())
            .unwrap();
        assert!(matches!(stream.next(), Some(Ok(OutputEvent::Final(_)))));
        assert!(stream.next().is_none());
    }
}
