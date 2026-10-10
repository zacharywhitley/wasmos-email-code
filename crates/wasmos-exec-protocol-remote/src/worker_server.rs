//! K-full slice 4 — worker-side HTTP server.
//!
//! Hand-rolled HTTP/1.1 responder on `tokio::net::TcpListener`
//! (same minimal-deps pattern as wasmos-exec-metrics +
//! wasmos-cargo-deps/serve). Serves two endpoints:
//!
//!   - `POST /v1/remote/jobs`              — accepts a signed
//!       `AuthEnvelope<RemoteJobRequest>`, verifies the broker
//!       signature + lease, dispatches to the `JobDispatcher`,
//!       returns the terminal event JSON.
//!   - `POST /v1/remote/leases/negotiate`  — accepts a signed
//!       `AuthEnvelope<RemoteLease>` proposal, verifies, counter-
//!       signs with the worker's key, returns the counter-signed
//!       lease wrapped in a worker-issued envelope.
//!
//! Everything else → 404.
//!
//! No TLS at this layer — operator terminates mTLS at the edge
//! (nginx/envoy) and ACLs incoming clients; or wires an outer
//! transport that uses the SPKI verifier in `spki_pin.rs`.
//!
//! Dispatcher trait keeps the server provider-agnostic: a worker
//! daemon implementing `JobDispatcher` for the local
//! `wasmos-exec-provider-mxc` instance plugs in without this crate
//! learning about MXC.

use std::net::SocketAddr;
use std::sync::Arc;

use async_trait::async_trait;
use ed25519_dalek::{SigningKey, VerifyingKey};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

use crate::{
    is_lease_expired, AuthEnvelope, RemoteJobRequest, RemoteLease, RemoteTerminalEvent,
};

/// Worker-side policy — the keys the server trusts and the limits
/// it enforces.
pub struct WorkerPolicy {
    /// The broker's public key. Only envelopes signed by this key
    /// are accepted. Operators rotate by redeploying the worker
    /// with a new key.
    pub broker_pk: VerifyingKey,
    /// Worker's own signing key for counter-signing negotiated
    /// leases + response envelopes.
    pub worker_key: Arc<SigningKey>,
    /// Worker identity — must match the envelope's audience.
    pub worker_id: String,
    /// Max POST body size; defaults to 1 MiB. Protects against
    /// slow-loris + oversized-body attacks.
    pub max_body_bytes: usize,
}

impl WorkerPolicy {
    pub fn new(
        broker_pk: VerifyingKey,
        worker_key: Arc<SigningKey>,
        worker_id: impl Into<String>,
    ) -> Self {
        Self {
            broker_pk,
            worker_key,
            worker_id: worker_id.into(),
            max_body_bytes: 1 * 1024 * 1024,
        }
    }

    pub fn with_max_body_bytes(mut self, n: usize) -> Self {
        self.max_body_bytes = n;
        self
    }
}

/// What a job dispatch returns to the caller. Mirrors the terminal
/// event shape — a provider-neutral outcome.
pub type DispatchResult = Result<RemoteTerminalEvent, String>;

/// Plug the local execution provider in via this trait. The worker
/// daemon implements it on top of its MxcProvider / FirecrackerProvider
/// / whichever.
#[async_trait]
pub trait JobDispatcher: Send + Sync + 'static {
    async fn dispatch(&self, request: RemoteJobRequest) -> DispatchResult;
}

/// Bind + spawn the worker server. Returns the bound address + a
/// shutdown-sender. Dropping the sender keeps the server running —
/// `send(())` stops it.
pub async fn bind_server<D>(
    policy: WorkerPolicy,
    dispatcher: Arc<D>,
    addr: SocketAddr,
) -> std::io::Result<(SocketAddr, oneshot::Sender<()>)>
where
    D: JobDispatcher,
{
    let listener = TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
    let policy = Arc::new(policy);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                accept = listener.accept() => {
                    match accept {
                        Ok((stream, _)) => {
                            let p = policy.clone();
                            let d = dispatcher.clone();
                            tokio::spawn(async move {
                                if let Err(e) = handle(p, d, stream).await {
                                    tracing::debug!(error = %e, "worker-server handler error");
                                }
                            });
                        }
                        Err(e) => {
                            tracing::debug!(error = %e, "worker-server accept error");
                            break;
                        }
                    }
                }
            }
        }
    });

    Ok((bound, shutdown_tx))
}

async fn handle<D: JobDispatcher>(
    policy: Arc<WorkerPolicy>,
    dispatcher: Arc<D>,
    mut stream: TcpStream,
) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if find_header_terminator(&buf).is_some() {
            break;
        }
        if buf.len() > 16 * 1024 {
            return write_response(&mut stream, "400 Bad Request", b"headers too large\n").await;
        }
    }
    let header_end = match find_header_terminator(&buf) {
        Some(i) => i + 4,
        None => return write_response(&mut stream, "400 Bad Request", b"malformed request\n").await,
    };
    let header_text = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = header_text.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let mut content_length: usize = 0;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }

    if method != "POST" {
        return write_response(&mut stream, "405 Method Not Allowed", b"method not allowed\n").await;
    }
    if content_length == 0 {
        return write_response(&mut stream, "411 Length Required", b"Content-Length required\n").await;
    }
    if content_length > policy.max_body_bytes {
        return write_response(&mut stream, "413 Payload Too Large", b"body too large\n").await;
    }

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
        if body.len() > policy.max_body_bytes {
            return write_response(&mut stream, "413 Payload Too Large", b"body overrun\n").await;
        }
    }
    body.truncate(content_length);

    match path {
        "/v1/remote/jobs" => handle_jobs(&policy, dispatcher, &body, &mut stream).await,
        "/v1/remote/leases/negotiate" => handle_negotiate(&policy, &body, &mut stream).await,
        _ => write_response(&mut stream, "404 Not Found", b"not found\n").await,
    }
}

async fn handle_jobs<D: JobDispatcher>(
    policy: &WorkerPolicy,
    dispatcher: Arc<D>,
    body: &[u8],
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    let envelope: AuthEnvelope<RemoteJobRequest> = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("malformed envelope: {e}\n");
            return write_response(stream, "400 Bad Request", msg.as_bytes()).await;
        }
    };
    if let Err(e) = envelope.verify_for_worker(&policy.broker_pk, &policy.worker_id) {
        let msg = format!("envelope verify: {e}\n");
        return write_response(stream, "401 Unauthorized", msg.as_bytes()).await;
    }

    // Lease envelope semantics: broker signs an outer envelope that
    // carries the RemoteJobRequest, which itself carries the lease.
    // The lease carries its own broker signature; verify that too so
    // a malicious outer-envelope resigner can't rebind an expired
    // lease to a new window.
    if let Err(e) = envelope.payload.lease.verify_with_key(&policy.broker_pk) {
        let msg = format!("lease signature: {e}\n");
        return write_response(stream, "401 Unauthorized", msg.as_bytes()).await;
    }
    let now_ms = unix_ms();
    if is_lease_expired(&envelope.payload.lease, now_ms) {
        let json = serde_json::to_vec(&RemoteTerminalEvent::LeaseExpired)
            .unwrap_or_else(|_| b"{}".to_vec());
        return write_json(stream, "403 Forbidden", &json).await;
    }
    if envelope.payload.lease.worker_id != policy.worker_id {
        let msg = format!(
            "lease worker_id {} != {}\n",
            envelope.payload.lease.worker_id, policy.worker_id,
        );
        return write_response(stream, "401 Unauthorized", msg.as_bytes()).await;
    }

    match dispatcher.dispatch(envelope.payload).await {
        Ok(outcome) => {
            let json =
                serde_json::to_vec(&outcome).unwrap_or_else(|_| b"{}".to_vec());
            write_json(stream, "200 OK", &json).await
        }
        Err(reason) => {
            let json = serde_json::to_vec(&RemoteTerminalEvent::Failed { reason })
                .unwrap_or_else(|_| b"{}".to_vec());
            write_json(stream, "500 Internal Server Error", &json).await
        }
    }
}

/// Lease-negotiation: broker proposes a `RemoteLease` (self-signed),
/// worker verifies the broker signature + lease shape, counter-signs
/// with its own key, returns the counter-signed lease wrapped in a
/// worker-issued envelope that the broker can verify.
async fn handle_negotiate(
    policy: &WorkerPolicy,
    body: &[u8],
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    let proposal: AuthEnvelope<RemoteLease> = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("malformed negotiate envelope: {e}\n");
            return write_response(stream, "400 Bad Request", msg.as_bytes()).await;
        }
    };
    if let Err(e) = proposal.verify_for_worker(&policy.broker_pk, &policy.worker_id) {
        let msg = format!("negotiate envelope verify: {e}\n");
        return write_response(stream, "401 Unauthorized", msg.as_bytes()).await;
    }
    // The inner lease carries the broker's signature over the lease
    // fields. Verify + check the audience matches this worker.
    if let Err(e) = proposal.payload.verify_with_key(&policy.broker_pk) {
        let msg = format!("lease signature: {e}\n");
        return write_response(stream, "401 Unauthorized", msg.as_bytes()).await;
    }
    if proposal.payload.worker_id != policy.worker_id {
        let msg = format!(
            "lease worker_id {} != {}\n",
            proposal.payload.worker_id, policy.worker_id,
        );
        return write_response(stream, "401 Unauthorized", msg.as_bytes()).await;
    }

    // Worker counter-signs by wrapping the (unchanged) broker-signed
    // lease in a new AuthEnvelope with issuer = worker, audience =
    // the broker that proposed. This mimics a mutual-signatures flow
    // without redefining the lease's canonical bytes.
    let now = unix_ms();
    let counter_signed = AuthEnvelope {
        payload: proposal.payload,
        issuer: policy.worker_id.clone(),
        audience: proposal.issuer.clone(),
        signature: String::new(),
        issued_at_ms: now,
        expires_at_ms: now + 30_000,
    }
    .sign(&policy.worker_key);
    let json = serde_json::to_vec(&counter_signed).unwrap_or_else(|_| b"{}".to_vec());
    write_json(stream, "200 OK", &json).await
}

fn find_header_terminator(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

async fn write_response(
    stream: &mut TcpStream,
    status: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    Ok(())
}

async fn write_json(stream: &mut TcpStream, status: &str, body: &[u8]) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    Ok(())
}

fn unix_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Generation, RemoteJobRequest, RemoteLease, RemoteTerminalEvent};
    use ed25519_dalek::SigningKey;
    use rand_core::OsRng;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct ReplayDispatcher {
        hits: Arc<AtomicU32>,
        reply: RemoteTerminalEvent,
    }

    #[async_trait]
    impl JobDispatcher for ReplayDispatcher {
        async fn dispatch(&self, _r: RemoteJobRequest) -> DispatchResult {
            self.hits.fetch_add(1, Ordering::SeqCst);
            Ok(self.reply.clone())
        }
    }

    fn broker_key() -> SigningKey {
        SigningKey::generate(&mut OsRng)
    }

    async fn tcp_post(addr: SocketAddr, path: &str, body: &[u8]) -> (String, String) {
        let mut s = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        s.write_all(req.as_bytes()).await.unwrap();
        s.write_all(body).await.unwrap();
        let mut buf = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut s, &mut buf)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&buf).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        (head.to_string(), body.to_string())
    }

    fn make_lease(broker: &SigningKey, worker_id: &str, ttl_ms: u64) -> RemoteLease {
        let now = unix_ms();
        RemoteLease {
            lease_id: "l-1".into(),
            worker_id: worker_id.into(),
            generation: Generation::initial(),
            issued_at_ms: now,
            expires_at_ms: now + ttl_ms,
            broker_signature: String::new(),
        }
        .sign(broker)
    }

    fn signed_job_envelope(
        broker: &SigningKey,
        worker_id: &str,
        lease: RemoteLease,
    ) -> AuthEnvelope<RemoteJobRequest> {
        let now = unix_ms();
        AuthEnvelope {
            payload: RemoteJobRequest {
                lease,
                job_id: "job-1".into(),
                requirement_bytes: "r".into(),
                invocation_bytes: "i".into(),
            },
            issuer: "broker-A".into(),
            audience: worker_id.into(),
            signature: String::new(),
            issued_at_ms: now,
            expires_at_ms: now + 30_000,
        }
        .sign(broker)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn jobs_endpoint_dispatches_signed_valid_request() {
        let broker = broker_key();
        let worker = Arc::new(SigningKey::generate(&mut OsRng));
        let hits = Arc::new(AtomicU32::new(0));
        let dispatcher = Arc::new(ReplayDispatcher {
            hits: hits.clone(),
            reply: RemoteTerminalEvent::Exited { code: Some(0) },
        });
        let policy = WorkerPolicy::new(broker.verifying_key(), worker.clone(), "worker-1");
        let (addr, shutdown) =
            bind_server(policy, dispatcher, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let lease = make_lease(&broker, "worker-1", 60_000);
        let env = signed_job_envelope(&broker, "worker-1", lease);
        let body = serde_json::to_vec(&env).unwrap();
        let (head, body) = tcp_post(addr, "/v1/remote/jobs", &body).await;
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        let ev: RemoteTerminalEvent = serde_json::from_str(&body).unwrap();
        assert_eq!(ev, RemoteTerminalEvent::Exited { code: Some(0) });
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let _ = shutdown.send(());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn jobs_endpoint_rejects_wrong_broker_signature() {
        let broker = broker_key();
        let impostor = broker_key();
        let worker = Arc::new(SigningKey::generate(&mut OsRng));
        let hits = Arc::new(AtomicU32::new(0));
        let dispatcher = Arc::new(ReplayDispatcher {
            hits,
            reply: RemoteTerminalEvent::Exited { code: Some(0) },
        });
        let policy = WorkerPolicy::new(broker.verifying_key(), worker.clone(), "worker-1");
        let (addr, shutdown) =
            bind_server(policy, dispatcher, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        // Signed by impostor but server trusts `broker`.
        let lease = make_lease(&impostor, "worker-1", 60_000);
        let env = signed_job_envelope(&impostor, "worker-1", lease);
        let body = serde_json::to_vec(&env).unwrap();
        let (head, _) = tcp_post(addr, "/v1/remote/jobs", &body).await;
        assert!(head.starts_with("HTTP/1.1 401 Unauthorized"), "{head}");
        let _ = shutdown.send(());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn jobs_endpoint_rejects_expired_lease() {
        let broker = broker_key();
        let worker = Arc::new(SigningKey::generate(&mut OsRng));
        let hits = Arc::new(AtomicU32::new(0));
        let dispatcher = Arc::new(ReplayDispatcher {
            hits,
            reply: RemoteTerminalEvent::Exited { code: Some(0) },
        });
        let policy = WorkerPolicy::new(broker.verifying_key(), worker.clone(), "worker-1");
        let (addr, shutdown) =
            bind_server(policy, dispatcher, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        // Craft an already-expired lease (negative TTL via unix_ms() - 5s).
        let now = unix_ms();
        let lease = RemoteLease {
            lease_id: "l-1".into(),
            worker_id: "worker-1".into(),
            generation: Generation::initial(),
            issued_at_ms: now - 10_000,
            expires_at_ms: now - 5_000,
            broker_signature: String::new(),
        }
        .sign(&broker);
        let env = signed_job_envelope(&broker, "worker-1", lease);
        let body = serde_json::to_vec(&env).unwrap();
        let (head, body) = tcp_post(addr, "/v1/remote/jobs", &body).await;
        assert!(head.starts_with("HTTP/1.1 403 Forbidden"), "{head}");
        let ev: RemoteTerminalEvent = serde_json::from_str(&body).unwrap();
        assert_eq!(ev, RemoteTerminalEvent::LeaseExpired);
        let _ = shutdown.send(());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn jobs_endpoint_rejects_wrong_audience() {
        let broker = broker_key();
        let worker = Arc::new(SigningKey::generate(&mut OsRng));
        let hits = Arc::new(AtomicU32::new(0));
        let dispatcher = Arc::new(ReplayDispatcher {
            hits,
            reply: RemoteTerminalEvent::Exited { code: Some(0) },
        });
        let policy = WorkerPolicy::new(broker.verifying_key(), worker.clone(), "worker-1");
        let (addr, shutdown) =
            bind_server(policy, dispatcher, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        // Lease targets a different worker.
        let lease = make_lease(&broker, "worker-2", 60_000);
        let env = signed_job_envelope(&broker, "worker-1", lease);
        let body = serde_json::to_vec(&env).unwrap();
        let (head, _) = tcp_post(addr, "/v1/remote/jobs", &body).await;
        assert!(head.starts_with("HTTP/1.1 401 Unauthorized"), "{head}");
        let _ = shutdown.send(());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn negotiate_endpoint_counter_signs_valid_proposal() {
        let broker = broker_key();
        let worker = Arc::new(SigningKey::generate(&mut OsRng));
        let worker_pk = worker.verifying_key();
        let policy = WorkerPolicy::new(broker.verifying_key(), worker.clone(), "worker-1");
        let dispatcher = Arc::new(ReplayDispatcher {
            hits: Arc::new(AtomicU32::new(0)),
            reply: RemoteTerminalEvent::Exited { code: Some(0) },
        });
        let (addr, shutdown) =
            bind_server(policy, dispatcher, "127.0.0.1:0".parse().unwrap()).await.unwrap();

        let lease = make_lease(&broker, "worker-1", 60_000);
        let now = unix_ms();
        let proposal = AuthEnvelope {
            payload: lease,
            issuer: "broker-A".into(),
            audience: "worker-1".into(),
            signature: String::new(),
            issued_at_ms: now,
            expires_at_ms: now + 30_000,
        }
        .sign(&broker);

        let body = serde_json::to_vec(&proposal).unwrap();
        let (head, body) = tcp_post(addr, "/v1/remote/leases/negotiate", &body).await;
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        let counter_signed: AuthEnvelope<RemoteLease> = serde_json::from_str(&body).unwrap();
        counter_signed
            .verify_with_key(&worker_pk)
            .expect("worker's counter-signature verifies");
        assert_eq!(counter_signed.issuer, "worker-1");
        assert_eq!(counter_signed.audience, "broker-A");
        // Inner lease still verifies under the broker key — the
        // worker didn't tamper with the lease fields.
        counter_signed
            .payload
            .verify_with_key(&broker.verifying_key())
            .expect("broker's inner-lease signature survived");
        let _ = shutdown.send(());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unknown_path_returns_404() {
        let broker = broker_key();
        let worker = Arc::new(SigningKey::generate(&mut OsRng));
        let policy = WorkerPolicy::new(broker.verifying_key(), worker, "worker-1");
        let dispatcher = Arc::new(ReplayDispatcher {
            hits: Arc::new(AtomicU32::new(0)),
            reply: RemoteTerminalEvent::Exited { code: Some(0) },
        });
        let (addr, shutdown) =
            bind_server(policy, dispatcher, "127.0.0.1:0".parse().unwrap()).await.unwrap();
        let (head, _) = tcp_post(addr, "/other", b"{}").await;
        assert!(head.starts_with("HTTP/1.1 404 Not Found"), "{head}");
        let _ = shutdown.send(());
    }
}
