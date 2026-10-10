//! M-Slice 3 — integration test: when `wasmos-exec-provider-mxc`
//! and `wasmos-exec-provider-local` are both registered on a broker,
//! the MXC provider wins for `NetworkPolicy::Offline` requests on
//! hosts where Bubblewrap is available.
//!
//! Skip-with-reason behavior:
//! - On non-Linux hosts: `MxcProvider::can_satisfy` returns false, so
//!   the broker falls through to `LocalProvider`, which also returns
//!   false for Offline on non-Linux. Test asserts the broker returns
//!   `NoProvider`.
//! - On Linux without Bubblewrap: `MxcProvider::can_satisfy` returns
//!   false (via `available_backends()`); `LocalProvider` picks up.
//! - On Linux with Bubblewrap available: MxcProvider wins.

use std::sync::Arc;
use std::time::Duration;

use wasmos_exec_broker::{
    Architecture, Broker, BrokerError, EnvironmentReq, ExecutionRequirement, NetworkPolicy,
    Resources, RuntimeKind,
};
use wasmos_exec_provider_local::LocalProvider;
use wasmos_exec_provider_mxc::MxcProvider;

fn offline_cargo_req() -> ExecutionRequirement {
    ExecutionRequirement {
        runtime: RuntimeKind::Native,
        architecture: Architecture::HOST,
        environment: EnvironmentReq::rust_stable(),
        resources: Resources::CARGO_DEFAULT,
        network: NetworkPolicy::Offline,
        ttl: Duration::from_secs(300),
    }
}

#[tokio::test]
async fn mxc_registers_before_local_and_wins_offline_when_available() {
    let mut broker = Broker::new();
    broker.register(Arc::new(MxcProvider::new()));
    broker.register(Arc::new(LocalProvider::new()));

    let req = offline_cargo_req();
    let result = broker.acquire(&req).await;

    let bwrap = MxcProvider::bubblewrap_available();
    let is_linux = cfg!(target_os = "linux");

    match (is_linux, bwrap, result) {
        (true, true, Ok(lease)) => {
            // Linux + bubblewrap → mxc wins.
            assert_eq!(lease.provider, "mxc-bubblewrap", "mxc should be preferred");
            // Clean up so the policies map stays small — doesn't
            // matter functionally but is tidy.
            let _ = broker.release(lease).await;
        }
        (true, false, Ok(lease)) => {
            // Linux without bubblewrap → local picks up.
            assert_eq!(lease.provider, "local", "local should pick up when bwrap unavailable");
            let _ = broker.release(lease).await;
        }
        (false, _, Err(BrokerError::NoProvider { .. })) => {
            // Non-Linux: both providers refuse Offline (mxc because
            // Bubblewrap is Linux-only, local because it only enforces
            // Offline on Linux). Broker gives NoProvider.
            eprintln!("SKIP: non-Linux host; both providers rejected Offline (expected)");
        }
        (platform, bwrap, other) => {
            panic!(
                "unexpected combination: linux={platform}, bwrap_available={bwrap}, result={other:?}"
            );
        }
    }
}

#[tokio::test]
async fn mxc_bubblewrap_available_is_a_cheap_probe() {
    // Just verifies the probe doesn't panic or hang.
    let _ = MxcProvider::bubblewrap_available();
}
