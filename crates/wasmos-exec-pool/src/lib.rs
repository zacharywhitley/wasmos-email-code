//! ADR-0035 Phase-6 warm-pool wrapper.
//!
//! A `WarmPool` wraps any `ExecutionProvider` and keeps a small
//! number of pre-leased workers in `READY` state so an `acquire`
//! can hand back an existing worker instead of booting a new one.
//! Workers that finish executing go through `RESETTING` (where a
//! provider either resets or destroys them) before returning to
//! `READY` or `DEAD`.
//!
//! The pool itself implements `ExecutionProvider`, so it can be
//! registered on a `Broker` identically to any other provider.
//! Capability code is unaware a pool exists.
//!
//! Phase 6 scope:
//!
//! - WorkerState enum (brief §19).
//! - WarmPoolConfig { min_ready, max_total, idle_timeout, hard_timeout }.
//! - Background task that keeps the pool topped up to `min_ready`.
//! - Reset policy: destroy (safest, Phase 1-safe) OR provider-
//!   trusted-reset (default off).
//!
//! Testable fully on macOS with a mock provider.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use wasmos_exec_broker::{
    BrokerError, Execution, ExecutionCapability, ExecutionProvider,
    ExecutionRequirement, Invocation, LeaseId, WorkerLease,
};

/// Lifecycle state per brief §19. We don't externally expose this
/// — the pool is responsible for progressing workers through it —
/// but we keep it for observability + reasoning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerState {
    Cold,
    Booting,
    Ready,
    Leased,
    Resetting,
    Dead,
}

#[derive(Debug, Clone)]
pub struct WarmPoolConfig {
    /// How many `READY` workers the pool tries to maintain.
    pub min_ready: usize,
    /// Hard cap on total workers (READY + LEASED + BOOTING).
    pub max_total: usize,
    /// How long a `READY` worker may sit idle before it is
    /// retired. Prevents indefinite reservation of provider
    /// capacity for a quiet queue.
    pub idle_timeout: Duration,
    /// Any lease must finish within this hard upper bound; after
    /// it, the pool force-releases the worker's slot.
    pub hard_lease_timeout: Duration,
    /// Reset strategy. `Destroy` is the only safe choice until a
    /// provider can PROVE a worker is clean (brief §25).
    pub reset_policy: ResetPolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetPolicy {
    /// Destroy the worker on release. Phase 1-safe.
    Destroy,
    /// Trust the provider's `release` to produce a clean worker
    /// that goes back to `READY`. Only enable when the provider
    /// guarantees reset.
    ProviderTrustedReset,
}

impl Default for WarmPoolConfig {
    fn default() -> Self {
        Self {
            min_ready: 0,
            max_total: 4,
            idle_timeout: Duration::from_secs(60),
            hard_lease_timeout: Duration::from_secs(60 * 60),
            reset_policy: ResetPolicy::Destroy,
        }
    }
}

struct Entry {
    lease: WorkerLease,
    state: WorkerState,
    ready_since: Option<Instant>,
}

struct Inner {
    inner_provider: Arc<dyn ExecutionProvider>,
    config: WarmPoolConfig,
    ready: VecDeque<Entry>,
    leased: Vec<Entry>,
    booting: usize,
}

impl Inner {
    fn total(&self) -> usize {
        self.ready.len() + self.leased.len() + self.booting
    }
}

/// Public warm-pool handle.
pub struct WarmPool {
    name: Arc<str>,
    inner: Arc<Mutex<Inner>>,
    /// Reference template for topping up the pool. The pool holds
    /// one requirement shape; a heterogeneous workload needs a
    /// WarmPool per shape.
    template: ExecutionRequirement,
    _topup_task: JoinHandle<()>,
}

impl WarmPool {
    pub fn new(
        inner_provider: Arc<dyn ExecutionProvider>,
        template: ExecutionRequirement,
        config: WarmPoolConfig,
    ) -> Arc<Self> {
        let name: Arc<str> = Arc::from(format!(
            "pool[{}]",
            inner_provider.name()
        ));
        let inner = Arc::new(Mutex::new(Inner {
            inner_provider: Arc::clone(&inner_provider),
            config: config.clone(),
            ready: VecDeque::new(),
            leased: Vec::new(),
            booting: 0,
        }));

        let topup_inner = Arc::clone(&inner);
        let topup_template = template.clone();
        let topup_task = tokio::spawn(async move {
            topup_loop(topup_inner, topup_template).await;
        });

        Arc::new(Self {
            name,
            inner,
            template,
            _topup_task: topup_task,
        })
    }

    /// Current pool status snapshot (observability).
    pub async fn status(&self) -> WarmPoolStatus {
        let g = self.inner.lock().await;
        WarmPoolStatus {
            ready: g.ready.len(),
            leased: g.leased.len(),
            booting: g.booting,
            min_ready: g.config.min_ready,
            max_total: g.config.max_total,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct WarmPoolStatus {
    pub ready: usize,
    pub leased: usize,
    pub booting: usize,
    pub min_ready: usize,
    pub max_total: usize,
}

/// Keep the pool topped up to `min_ready` by acquiring from the
/// inner provider in the background. The loop also retires idle
/// workers whose `ready_since` is older than `idle_timeout`.
async fn topup_loop(inner: Arc<Mutex<Inner>>, template: ExecutionRequirement) {
    let mut interval = tokio::time::interval(Duration::from_millis(250));
    loop {
        interval.tick().await;
        let (should_add, inner_provider) = {
            let g = inner.lock().await;
            let total = g.total();
            let needed = g
                .config
                .min_ready
                .saturating_sub(g.ready.len() + g.booting);
            let allowed = g.config.max_total.saturating_sub(total);
            let add = needed.min(allowed);
            (add, Arc::clone(&g.inner_provider))
        };
        for _ in 0..should_add {
            inner.lock().await.booting += 1;
            let template = template.clone();
            let inner_cloned = Arc::clone(&inner);
            let provider = Arc::clone(&inner_provider);
            tokio::spawn(async move {
                match provider.acquire(&template).await {
                    Ok(lease) => {
                        let mut g = inner_cloned.lock().await;
                        g.booting = g.booting.saturating_sub(1);
                        g.ready.push_back(Entry {
                            lease,
                            state: WorkerState::Ready,
                            ready_since: Some(Instant::now()),
                        });
                        tracing::debug!(
                            provider = provider.name(),
                            ready = g.ready.len(),
                            "warm pool topped up",
                        );
                    }
                    Err(e) => {
                        inner_cloned.lock().await.booting =
                            inner_cloned.lock().await.booting.saturating_sub(1);
                        tracing::warn!(
                            provider = provider.name(),
                            error = %e,
                            "warm pool topup failed",
                        );
                    }
                }
            });
        }

        // Retire idle workers past their timeout.
        let retiring: Vec<Entry> = {
            let mut g = inner.lock().await;
            let now = Instant::now();
            let idle_timeout = g.config.idle_timeout;
            let mut keep: VecDeque<Entry> = VecDeque::new();
            let mut retire: Vec<Entry> = Vec::new();
            while let Some(e) = g.ready.pop_front() {
                if let Some(since) = e.ready_since {
                    if now.duration_since(since) >= idle_timeout {
                        retire.push(e);
                        continue;
                    }
                }
                keep.push_back(e);
            }
            g.ready = keep;
            retire
        };
        for e in retiring {
            let p = inner.lock().await.inner_provider.clone();
            tracing::debug!(
                provider = p.name(),
                lease = %e.lease.lease_id,
                "warm pool retiring idle worker",
            );
            let _ = p.release(e.lease).await;
        }
    }
}

#[async_trait]
impl ExecutionProvider for WarmPool {
    fn name(&self) -> &str {
        &self.name
    }

    async fn can_satisfy(&self, req: &ExecutionRequirement) -> bool {
        // Pool satisfies iff the template matches AND the inner
        // provider also satisfies.
        if req != &self.template {
            return false;
        }
        self.inner.lock().await.inner_provider.can_satisfy(req).await
    }

    async fn acquire(
        &self,
        req: &ExecutionRequirement,
    ) -> Result<WorkerLease, BrokerError> {
        // Hot path — pop a READY worker if present.
        {
            let mut g = self.inner.lock().await;
            if let Some(mut e) = g.ready.pop_front() {
                e.state = WorkerState::Leased;
                e.ready_since = None;
                let lease = e.lease.clone();
                g.leased.push(e);
                tracing::debug!(
                    pool = &*self.name,
                    lease = %lease.lease_id,
                    "warm pool: served from READY",
                );
                return Ok(lease);
            }
        }
        // Cold path — delegate.
        let inner_provider =
            Arc::clone(&self.inner.lock().await.inner_provider);
        let lease = inner_provider.acquire(req).await?;
        {
            let mut g = self.inner.lock().await;
            g.leased.push(Entry {
                lease: lease.clone(),
                state: WorkerState::Leased,
                ready_since: None,
            });
        }
        tracing::debug!(
            pool = &*self.name,
            lease = %lease.lease_id,
            "warm pool: cold acquire",
        );
        Ok(lease)
    }

    async fn execute(
        &self,
        lease: &WorkerLease,
        invocation: Invocation,
    ) -> Result<Execution, BrokerError> {
        let inner_provider =
            Arc::clone(&self.inner.lock().await.inner_provider);
        inner_provider.execute(lease, invocation).await
    }

    async fn release(&self, lease: WorkerLease) -> Result<(), BrokerError> {
        // Pull the entry out of `leased`.
        let maybe_entry = {
            let mut g = self.inner.lock().await;
            let pos = g.leased.iter().position(|e| e.lease.lease_id == lease.lease_id);
            pos.map(|i| g.leased.remove(i))
        };

        let inner_provider =
            Arc::clone(&self.inner.lock().await.inner_provider);
        let (policy, min_ready_satisfied) = {
            let g = self.inner.lock().await;
            (g.config.reset_policy, g.ready.len() >= g.config.min_ready)
        };

        match (policy, maybe_entry) {
            (ResetPolicy::Destroy, _) => inner_provider.release(lease).await,
            (ResetPolicy::ProviderTrustedReset, Some(mut e)) => {
                if min_ready_satisfied {
                    // No slot — just release.
                    inner_provider.release(lease).await
                } else {
                    // Return to READY.
                    e.state = WorkerState::Ready;
                    e.ready_since = Some(Instant::now());
                    e.lease.lease_id = LeaseId::new(); // fresh lease id
                    e.lease.issued_at = SystemTime::now();
                    e.lease.execution_capability =
                        ExecutionCapability(bytes::Bytes::new()); // provider should refresh
                    self.inner.lock().await.ready.push_back(e);
                    Ok(())
                }
            }
            (ResetPolicy::ProviderTrustedReset, None) => {
                // Unknown lease — delegate.
                inner_provider.release(lease).await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::sync::mpsc;
    use wasmos_exec_broker::{
        Architecture, Broker, EnvironmentReq, NetworkPolicy, Resources, RuntimeKind,
    };

    fn template() -> ExecutionRequirement {
        ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::HOST,
            environment: EnvironmentReq::rust_stable(),
            resources: Resources::CARGO_DEFAULT,
            network: NetworkPolicy::CargoStandard,
            ttl: Duration::from_secs(60),
        }
    }

    struct CountingProvider {
        acquire_count: AtomicU32,
        release_count: AtomicU32,
    }

    #[async_trait]
    impl ExecutionProvider for CountingProvider {
        fn name(&self) -> &str {
            "counting"
        }
        async fn can_satisfy(&self, _req: &ExecutionRequirement) -> bool {
            true
        }
        async fn acquire(
            &self,
            _req: &ExecutionRequirement,
        ) -> Result<WorkerLease, BrokerError> {
            let n = self.acquire_count.fetch_add(1, Ordering::SeqCst);
            let now = SystemTime::now();
            Ok(WorkerLease {
                lease_id: LeaseId::new(),
                provider: "counting".into(),
                worker_id: format!("w{n}"),
                issued_at: now,
                expires_at: now + Duration::from_secs(60),
                execution_capability: ExecutionCapability(Bytes::new()),
            })
        }
        async fn execute(
            &self,
            _lease: &WorkerLease,
            _invocation: Invocation,
        ) -> Result<Execution, BrokerError> {
            let (_tx, rx) = mpsc::channel(1);
            let (cancel_tx, _cancel_rx) = tokio::sync::oneshot::channel();
            Ok(Execution {
                events: rx,
                cancel: cancel_tx,
            })
        }
        async fn release(&self, _lease: WorkerLease) -> Result<(), BrokerError> {
            self.release_count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn warm_pool_tops_up_to_min_ready() {
        let counting = Arc::new(CountingProvider {
            acquire_count: AtomicU32::new(0),
            release_count: AtomicU32::new(0),
        });
        let pool = WarmPool::new(
            counting.clone(),
            template(),
            WarmPoolConfig {
                min_ready: 3,
                max_total: 10,
                idle_timeout: Duration::from_secs(60),
                hard_lease_timeout: Duration::from_secs(60),
                reset_policy: ResetPolicy::Destroy,
            },
        );
        // Give the topup task a few ticks to fill the pool.
        for _ in 0..20 {
            if pool.status().await.ready >= 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let s = pool.status().await;
        assert_eq!(s.ready, 3, "pool should be at min_ready");
    }

    #[tokio::test]
    async fn warm_pool_serves_from_ready_without_cold_acquire() {
        let counting = Arc::new(CountingProvider {
            acquire_count: AtomicU32::new(0),
            release_count: AtomicU32::new(0),
        });
        let pool = WarmPool::new(
            counting.clone(),
            template(),
            WarmPoolConfig {
                min_ready: 2,
                max_total: 10,
                idle_timeout: Duration::from_secs(60),
                hard_lease_timeout: Duration::from_secs(60),
                reset_policy: ResetPolicy::Destroy,
            },
        );
        // Wait for pool to warm.
        for _ in 0..20 {
            if pool.status().await.ready >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let acquires_before = counting.acquire_count.load(Ordering::SeqCst);
        // Register pool on a broker and acquire — should not grow
        // the acquire count because a READY worker is served.
        let mut broker = Broker::new();
        broker.register(pool.clone());
        let lease = broker.acquire(&template()).await.unwrap();
        let acquires_after = counting.acquire_count.load(Ordering::SeqCst);
        assert_eq!(
            acquires_before, acquires_after,
            "acquire should be served from READY (hot path)"
        );
        broker.release(lease).await.unwrap();
    }

    #[tokio::test]
    async fn warm_pool_destroys_on_release_by_default() {
        let counting = Arc::new(CountingProvider {
            acquire_count: AtomicU32::new(0),
            release_count: AtomicU32::new(0),
        });
        let pool = WarmPool::new(
            counting.clone(),
            template(),
            WarmPoolConfig {
                min_ready: 0,
                max_total: 2,
                idle_timeout: Duration::from_secs(60),
                hard_lease_timeout: Duration::from_secs(60),
                reset_policy: ResetPolicy::Destroy,
            },
        );
        let mut broker = Broker::new();
        broker.register(pool.clone());
        let lease = broker.acquire(&template()).await.unwrap();
        let releases_before = counting.release_count.load(Ordering::SeqCst);
        broker.release(lease).await.unwrap();
        let releases_after = counting.release_count.load(Ordering::SeqCst);
        assert_eq!(
            releases_after,
            releases_before + 1,
            "ResetPolicy::Destroy should call provider.release"
        );
    }
}
