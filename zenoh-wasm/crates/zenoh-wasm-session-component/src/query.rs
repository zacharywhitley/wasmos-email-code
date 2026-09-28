// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 73 — Query resource split.
//
// Extracted from lib.rs during the M73 per-resource split. Holds the
// upstream `Query`. `reply` / `reply-error` forward to the upstream
// Query and are permitted more than once (multi-reply queryables).
// `finish` and Drop are both fire-and-forget — upstream `Query::Drop`
// is a no-op when no replies were sent.

use std::sync::Mutex;

use zenoh::query::Query as ZenohQuery;

use crate::bindings::exports::zenoh::runtime::session::{
    GuestQuery, SessionError, Timestamp as WitTimestamp,
};
use crate::drive;

/// The Rust type wrapped by the WIT `resource query`. Holds the
/// upstream `Query`. `reply` / `reply-error` forward to the upstream
/// Query and are permitted more than once (multi-reply queryables).
/// `finish` and Drop are both fire-and-forget — upstream `Query::Drop`
/// is a no-op when no replies were sent, which is a legitimate "no
/// answer" outcome per the P4 doc's precedent for sub-resource drops.
///
/// The Mutex<Option<...>> mirrors the other resources' close story:
/// after `finish` (or an explicit drop), the query handle is None and
/// subsequent reply / reply-error calls surface `already-closed`. This
/// is stricter than upstream (upstream lets you call `.reply(...)`
/// after `.finish()` — Drop just marks the query as consumed) but the
/// WIT contract is clearer with a monotonic close.
pub(crate) struct QueryResource {
    pub(crate) inner: Mutex<Option<ZenohQuery>>,
}

// ---------------------------------------------------------------------------
// Guest impl for the `query` resource (Milestone 7).
// ---------------------------------------------------------------------------

impl GuestQuery for QueryResource {
    fn key_expr(&self) -> String {
        // Return the CONCRETE key expression the querier addressed. See
        // the wit/session.wit `resource query` doc — it may differ from
        // the queryable's own glob.
        match self.inner.lock().unwrap().as_ref() {
            Some(q) => q.key_expr().as_str().to_string(),
            // Post-close/finish: return empty rather than panic.
            // Reflects "no query addressable" without complicating the
            // WIT ABI with an error variant on a pure getter.
            None => String::new(),
        }
    }

    fn parameters(&self) -> String {
        // Upstream `Parameters<'static>` Display impl produces the
        // URL-querystring form ("k=v&k2=v2"). Match that shape.
        match self.inner.lock().unwrap().as_ref() {
            Some(q) => q.parameters().to_string(),
            None => String::new(),
        }
    }

    fn payload(&self) -> Option<Vec<u8>> {
        let inner = self.inner.lock().unwrap();
        let q = inner.as_ref()?;
        q.payload().map(|zb| zb.to_bytes().into_owned())
    }

    fn encoding(&self) -> Option<String> {
        let inner = self.inner.lock().unwrap();
        let q = inner.as_ref()?;
        q.encoding().map(|e| e.to_string())
    }

    fn reply(
        &self,
        key_expr: String,
        payload: Vec<u8>,
        encoding: String,
    ) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let query = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        // Upstream `Query::reply(key_expr, payload)` yields a
        // ReplyBuilder. Its `.encoding(...)` inherent method is emitted
        // by `#[zenoh_macros::internal_trait]` on the
        // `EncodingBuilderTrait` impl in
        // upstream/zenoh/zenoh/src/api/builders/reply.rs, so no trait
        // import is needed at the call site. Empty encoding string ⇒
        // upstream default (the initial `Encoding::default()` value
        // ReplyBuilder starts with).
        drive(async {
            let mut builder = query.reply(key_expr.as_str(), payload);
            if !encoding.is_empty() {
                builder = builder.encoding(encoding.as_str());
            }
            builder
                .await
                .map_err(|e| SessionError::Other(format!("query.reply failed: {e}")))
        })
    }

    /// Milestone 52 — reply with builder options.
    /// Milestone 68 — priority + cc removed (upstream deprecated,
    /// replies always inherit query's values). Timestamp now wired.
    fn reply_with_options(
        &self,
        key_expr: String,
        payload: Vec<u8>,
        encoding: Option<String>,
        attachment: Option<Vec<u8>>,
        express: Option<bool>,
        timestamp: Option<WitTimestamp>,
    ) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let query = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        // Reconstruct Timestamp from (ntp64, zid-hex) if supplied.
        // zenoh re-exports uhlc::Timestamp + NTP64 + TimestampId (=ID)
        // via `zenoh::time::*`. TimestampId::from_str parses the hex
        // form Display produced in M53's new_timestamp accessor.
        let ts = match timestamp {
            Some(t) => {
                use std::str::FromStr;
                use zenoh::time::{Timestamp as ZTimestamp, TimestampId, NTP64};
                let id = TimestampId::from_str(t.zid.as_str())
                    .map_err(|e| SessionError::Other(format!("reply.timestamp zid parse: {e:?}")))?;
                Some(ZTimestamp::new(NTP64(t.ntp64), id))
            }
            None => None,
        };
        drive(async {
            let mut builder = query.reply(key_expr.as_str(), payload);
            if let Some(enc) = encoding {
                if !enc.is_empty() {
                    builder = builder.encoding(enc.as_str());
                }
            }
            if let Some(att) = attachment {
                builder = builder.attachment(att);
            }
            if let Some(x) = express {
                builder = builder.express(x);
            }
            if let Some(t) = ts {
                builder = builder.timestamp(Some(t));
            }
            builder
                .await
                .map_err(|e| SessionError::Other(format!("query.reply failed: {e}")))
        })
    }

    /// Milestone 52 — reply with a Delete sample.
    fn reply_del(
        &self,
        key_expr: String,
        attachment: Option<Vec<u8>>,
    ) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let query = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            let mut builder = query.reply_del(key_expr.as_str());
            if let Some(att) = attachment {
                builder = builder.attachment(att);
            }
            builder
                .await
                .map_err(|e| SessionError::Other(format!("query.reply_del failed: {e}")))
        })
    }

    fn reply_error(&self, message: String) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let query = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            query
                .reply_err(message.into_bytes())
                .await
                .map_err(|e| SessionError::Other(format!("query.reply_err failed: {e}")))
        })
    }

    /// Milestone 52 — reply-error with explicit encoding.
    fn reply_error_with_encoding(
        &self,
        message: String,
        encoding: Option<String>,
    ) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let query = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            let mut builder = query.reply_err(message.into_bytes());
            if let Some(enc) = encoding {
                if !enc.is_empty() {
                    builder = builder.encoding(enc.as_str());
                }
            }
            builder
                .await
                .map_err(|e| SessionError::Other(format!("query.reply_err failed: {e}")))
        })
    }

    fn finish(&self) {
        // Take the query out so subsequent reply / reply-error calls
        // report `already-closed`. Upstream `Query::Drop` is a no-op
        // in the "no replies sent" case; we don't need a separate
        // signalling call for finish. Documented on the WIT method.
        if let Some(q) = self.inner.lock().unwrap().take() {
            drop(q);
        }
    }
}
