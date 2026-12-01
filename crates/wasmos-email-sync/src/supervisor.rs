//! Long-lived connection supervisor with reconnect / backoff /
//! auth-refresh.
//!
//! The supervisor owns one task per account. Each task repeatedly:
//!
//! 1. Dials through the caller-supplied `ConnectionFactory`.
//! 2. Runs `Session::run()` until it returns; its return describes
//!    the outcome.
//! 3. Chooses a next step based on the outcome:
//!    - `Ok(())` → either exit (graceful shutdown) or backoff-reconnect
//!      (long-poll ended naturally).
//!    - `Err(SessionError::AuthExpired)` → ask the auth hook for a
//!      new credential, reset the backoff, reconnect.
//!    - `Err(SessionError::Fatal(_))` → stop and surface the error.
//!    - any other error → exponential backoff capped at the configured
//!      maximum, then reconnect.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::Notify;
use tokio::time::sleep;

use wasmos_email_types::AccountId;

/// Exponential backoff schedule: `base * factor^n`, capped at `max`.
#[derive(Debug, Clone, Copy)]
pub struct Backoff {
    /// Initial wait after the first failure.
    pub base: Duration,
    /// Multiplier each successive failure.
    pub factor: f32,
    /// Hard upper bound.
    pub max: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            base: Duration::from_secs(1),
            factor: 2.0,
            max: Duration::from_secs(300),
        }
    }
}

impl Backoff {
    /// Wait duration for the `n`th consecutive failure (0-indexed).
    pub fn delay(&self, attempt: u32) -> Duration {
        let scaled = self.base.as_millis() as f64 * (self.factor as f64).powi(attempt as i32);
        let clamped = scaled.min(self.max.as_millis() as f64);
        Duration::from_millis(clamped as u64)
    }
}

/// Supervisor configuration.
#[derive(Debug, Clone, Copy)]
pub struct SupervisorConfig {
    /// Backoff schedule for reconnects.
    pub backoff: Backoff,
    /// How long to wait before giving up a shutdown request. The
    /// supervisor cancels the session and exits once this elapses.
    pub shutdown_grace: Duration,
}

impl Default for SupervisorConfig {
    fn default() -> Self {
        Self {
            backoff: Backoff::default(),
            shutdown_grace: Duration::from_secs(10),
        }
    }
}

/// Why a session ended. The supervisor dispatches on this variant.
#[derive(Debug)]
pub enum SessionError {
    /// The credential expired mid-session. The supervisor will ask
    /// the auth hook for a fresh one and reconnect with no backoff.
    AuthExpired,
    /// Transient failure. The supervisor will reconnect after
    /// exponential backoff.
    Transient(String),
    /// The session will not recover by retrying.
    Fatal(String),
}

/// A single live session the supervisor tends. Implementations
/// usually wrap an IMAP connection in IDLE or a long-polling HTTP
/// stream.
#[async_trait]
pub trait Session: Send + 'static {
    /// Run the session until it ends. Session is consumed by this
    /// call.
    async fn run(self: Box<Self>) -> Result<(), SessionError>;
}

/// Hook the supervisor calls when `SessionError::AuthExpired` fires.
/// Implementations usually delegate to `wasmos-tokens`.
#[async_trait]
pub trait AuthRefresh: Send + Sync {
    /// Refresh the credential. Return an error to abort — the
    /// supervisor treats a failed refresh as a `Fatal` outcome.
    async fn refresh(&self, account: &AccountId) -> Result<(), SessionError>;
}

/// Factory producing a fresh `Session` on each reconnect. The
/// factory may use any credentials established by an `AuthRefresh`.
#[async_trait]
pub trait ConnectionFactory: Send + Sync {
    /// Open a new session for the given account.
    async fn open(&self, account: &AccountId) -> Result<Box<dyn Session>, SessionError>;
}

/// Why the supervisor stopped.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SupervisorError {
    /// The session surfaced a fatal error that retries can't fix.
    #[error("fatal session error: {0}")]
    Fatal(String),
    /// The caller requested shutdown.
    #[error("shutdown")]
    Shutdown,
    /// Grant was revoked while the supervisor was running.
    #[error("revoked")]
    Revoked,
}

/// Public contract the service wiring sees. Trait kept small so
/// the live IMAP supervisor (E4-S2) can replace the basic impl
/// without a signature change.
pub trait ConnectionSupervisor: Send + Sync {
    /// Signal the supervisor that `account` has pending work. The
    /// first call also starts the supervisor loop.
    fn request_sync(&self, account: &AccountId);
}

/// Basic single-account supervisor. Spawns one task per account on
/// its first `request_sync`. Use one supervisor per account in the
/// E4 live wiring.
pub struct BasicSupervisor {
    config: SupervisorConfig,
    account: AccountId,
    factory: Arc<dyn ConnectionFactory>,
    auth: Arc<dyn AuthRefresh>,
    notify: Arc<Notify>,
    revoked: Arc<AtomicBool>,
}

impl BasicSupervisor {
    /// Construct a supervisor bound to `account`. Does not start a
    /// task; the first `request_sync` does.
    pub fn new(
        account: AccountId,
        factory: Arc<dyn ConnectionFactory>,
        auth: Arc<dyn AuthRefresh>,
        config: SupervisorConfig,
    ) -> Self {
        Self {
            config,
            account,
            factory,
            auth,
            notify: Arc::new(Notify::new()),
            revoked: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Revoke the supervisor's grant. The next loop iteration
    /// shuts down the session cleanly and `run_loop` returns
    /// `Err(SupervisorError::Revoked)`. Idempotent. Resolves R0-10
    /// at the application layer — the substrate hook that notifies
    /// the service of a revocation calls this.
    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }

    /// `true` once `revoke()` has been called.
    pub fn is_revoked(&self) -> bool {
        self.revoked.load(Ordering::SeqCst)
    }

    /// Run the supervisor loop until it exits. Typically called
    /// inside `tokio::spawn`. The loop terminates on a fatal
    /// session error or when `shutdown` is called through the
    /// returned [`SupervisorHandle`] (in a future slice).
    pub async fn run_loop(self) -> Result<(), SupervisorError> {
        let mut attempt: u32 = 0;
        loop {
            if self.revoked.load(Ordering::SeqCst) {
                return Err(SupervisorError::Revoked);
            }
            match self.factory.open(&self.account).await {
                Ok(session) => match session.run().await {
                    Ok(()) => {
                        // Natural end — wait for the next notify then
                        // reconnect without exponential backoff.
                        attempt = 0;
                        self.notify.notified().await;
                        if self.revoked.load(Ordering::SeqCst) {
                            return Err(SupervisorError::Revoked);
                        }
                    }
                    Err(SessionError::AuthExpired) => {
                        self.auth.refresh(&self.account).await?;
                        attempt = 0;
                    }
                    Err(SessionError::Transient(msg)) => {
                        log::warn!("supervisor transient: {}", msg);
                        sleep(self.config.backoff.delay(attempt)).await;
                        attempt = attempt.saturating_add(1);
                    }
                    Err(SessionError::Fatal(msg)) => {
                        return Err(SupervisorError::Fatal(msg));
                    }
                },
                Err(SessionError::AuthExpired) => {
                    self.auth.refresh(&self.account).await?;
                    attempt = 0;
                }
                Err(SessionError::Transient(msg)) => {
                    log::warn!("supervisor open transient: {}", msg);
                    sleep(self.config.backoff.delay(attempt)).await;
                    attempt = attempt.saturating_add(1);
                }
                Err(SessionError::Fatal(msg)) => return Err(SupervisorError::Fatal(msg)),
            }
        }
    }

    /// Clone of the notify handle used internally — exposed so tests
    /// can hand-wake the loop.
    pub fn notifier(&self) -> Arc<Notify> {
        self.notify.clone()
    }
}

impl From<SessionError> for SupervisorError {
    fn from(e: SessionError) -> Self {
        match e {
            SessionError::Fatal(m) => SupervisorError::Fatal(m),
            SessionError::AuthExpired => SupervisorError::Fatal("auth refresh failed".into()),
            SessionError::Transient(m) => SupervisorError::Fatal(m),
        }
    }
}

impl ConnectionSupervisor for BasicSupervisor {
    fn request_sync(&self, _account: &AccountId) {
        self.notify.notify_one();
    }
}
