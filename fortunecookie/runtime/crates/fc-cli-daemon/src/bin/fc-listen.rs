//! `fc-listen` — the FortuneCookie CLI listener binary.
//!
//! Thin wrapper around [`fc_cli_daemon::CliDaemon`]. Wires the
//! in-process shape the FC-0030 MVP calls for: a
//! [`MemoryAuthorizationStore`], a [`HumanResolver`] backed by an
//! in-memory [`MemoryContactRegistry`] pointing at the same socket
//! this daemon binds, a [`HumanResponseService`], and a
//! [`WakingManager`] on top for the FC-0029 §22 async surface.
//!
//! In a production deployment the daemon and the caller-side manager
//! live in DIFFERENT processes and talk over an IPC transport; this
//! MVP compresses them into one process so the reference stack works
//! end-to-end without an out-of-tree pipe. Real operators drive
//! their in-process caller through the [`fc_cli_daemon`] library API.
//!
//! The binary intentionally does NOT drive an authorize() call on
//! its own — nothing would be there to authorize. The loop just
//! listens; an operator's own code (or a test) is expected to call
//! authorize() against the manager it wires alongside.

#[cfg(unix)]
mod unix_main {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::Arc;

    use fc_authz_manager::AuthorizationRequestManager;
    use fc_authz_store::{AuthorizationStore, MemoryAuthorizationStore};
    use fc_authz_wasi::{WakeRegistry, WakingManager};
    use fc_cli_daemon::{bind_socket, CliDaemon, Decision};
    use fc_contact_adapter_cli::{CliContactEndpoint, CliTransport};
    use fc_contact_registry::{
        ContactEndpointRef, ContactRegistry, MemoryContactRegistry,
    };
    use fc_delivery_strategy::DeliveryStrategy;
    use fc_human_contact::ContactEndpoint;
    use fc_human_response::HumanResponseService;
    use fc_resolver::{Resolver, ResolverRegistry};
    use fc_resolver_human::{EndpointFactory, HumanResolver};

    /// Simple `--socket <path>` + `--caller <name>` argv parser.
    /// No clap dep — the daemon is a small last-mile tool.
    struct Args {
        socket_path: PathBuf,
        caller: String,
    }

    impl Args {
        fn parse() -> Result<Self, String> {
            let mut args = std::env::args().skip(1);
            let mut socket_path: Option<PathBuf> = None;
            let mut caller: Option<String> = None;
            while let Some(a) = args.next() {
                match a.as_str() {
                    "--socket" => {
                        socket_path = Some(PathBuf::from(
                            args.next().ok_or("--socket requires a path")?,
                        ));
                    }
                    "--caller" => {
                        caller = Some(args.next().ok_or("--caller requires a name")?);
                    }
                    "-h" | "--help" => {
                        return Err(usage());
                    }
                    other => return Err(format!("unknown arg {other:?}\n{}", usage())),
                }
            }
            Ok(Args {
                socket_path: socket_path.unwrap_or_else(default_socket_path),
                caller: caller.unwrap_or_else(|| "operator".into()),
            })
        }
    }

    fn usage() -> String {
        "usage: fc-listen [--socket <path>] [--caller <name>]\n\
             \n\
             Listens on a Unix domain socket for FC-0030 §7.1 CLI\n\
             deliveries and prompts the operator to allow / deny each.\n"
            .into()
    }

    fn default_socket_path() -> PathBuf {
        // Prefer $XDG_RUNTIME_DIR/fc-listen.sock when set — that's
        // per-user, tmpfs, and cleaned up on logout. Fall back to
        // /tmp/fc-listen.sock, which is fine for a demo but shared
        // across users on some hosts.
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
            return PathBuf::from(dir).join("fc-listen.sock");
        }
        PathBuf::from("/tmp/fc-listen.sock")
    }

    /// Real POSIX-epoch clock — the demo binary does not need a
    /// ticking counter, so a monotonic-ish stamp based on the
    /// process's tick counter is enough for audit event ordering.
    fn wall_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
        let c = Arc::new(AtomicI64::new(1));
        Arc::new(move || c.fetch_add(1, Ordering::SeqCst))
    }

    pub async fn run() -> Result<(), String> {
        let args = Args::parse().map_err(|e| e)?;

        // ─── Wire the in-process stack ───
        let store: Arc<dyn AuthorizationStore> = Arc::new(MemoryAuthorizationStore::new());
        let mut cr = MemoryContactRegistry::new();
        cr.register_endpoint(
            &args.caller,
            ContactEndpointRef {
                transport: "cli".into(),
                address: args.socket_path.display().to_string().into_bytes(),
                label: Some("workstation-cli".into()),
            },
        );
        let registry: Arc<dyn ContactRegistry> = Arc::new(cr);

        let response_service = HumanResponseService::new(Arc::clone(&registry));

        // Endpoint factory produces a `CliTransport::Local` adapter
        // pointing at THIS daemon's socket path. Every eligible
        // principal shares the same socket in this in-process demo.
        let socket_for_factory = args.socket_path.clone();
        let factory: EndpointFactory = Arc::new(move |transport, _principal| {
            if transport == "cli" {
                Some(Box::new(CliContactEndpoint::with_transport(
                    CliTransport::local(socket_for_factory.clone()),
                    "workstation-cli",
                )) as Box<dyn ContactEndpoint>)
            } else {
                None
            }
        });

        let resolver = Arc::new(
            HumanResolver::new(
                Arc::clone(&registry),
                factory,
                DeliveryStrategy::PrimaryOnly,
                response_service.clone(),
                wall_clock(),
            )
            .with_challenge_ttl(i64::MAX),
        );
        let mut resolvers = ResolverRegistry::new();
        resolvers.register(resolver as Arc<dyn Resolver>);

        let manager = Arc::new(AuthorizationRequestManager::new(
            store,
            resolvers,
            wall_clock(),
        ));
        response_service.attach_manager(Arc::clone(&manager));

        // WakingManager on top per FC-0029 §22 — the daemon does not
        // await through it in MVP, but wiring it here keeps the demo
        // stack shape identical to what a Phase-2 async caller uses.
        let _waking = WakingManager::new(Arc::clone(&manager), WakeRegistry::new());

        let daemon = CliDaemon::new(response_service, Arc::clone(&manager), args.caller.clone())
            .with_clock(wall_clock());

        let listener = bind_socket(&args.socket_path)
            .map_err(|e| format!("bind {}: {e}", args.socket_path.display()))?;
        eprintln!(
            "fc-listen: listening on {} for caller {:?}",
            args.socket_path.display(),
            args.caller,
        );

        loop {
            match daemon
                .serve_once(&listener, tokio::io::stdin(), tokio::io::stdout())
                .await
            {
                Ok(Some(Decision::Quit)) => break,
                Ok(_) => continue,
                Err(e) => {
                    eprintln!("fc-listen: {e}");
                    continue;
                }
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(e) = unix_main::run().await {
        eprintln!("fc-listen: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(unix))]
fn main() {
    eprintln!(
        "fc-listen: this platform is not supported. FortuneCookie's CLI listener \
         binary needs Unix domain sockets; use the sink-mode CLI adapter in tests \
         instead.",
    );
    std::process::exit(2);
}
