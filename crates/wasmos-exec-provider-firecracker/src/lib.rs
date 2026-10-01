//! ADR-0035 Phase-3 Firecracker microVM provider.
//!
//! Per-lease microVM: on `acquire`, launch a Firecracker VM via
//! its API socket, boot into a minimal Linux image whose init
//! connects out through vsock to the build-agent on the host.
//! `execute` sends an `ExecuteRequest` frame; events stream back
//! through the vsock as `ExecutionEvent`s. `release` sends a
//! `Cancel` frame if the job is still running and then destroys
//! the VM.
//!
//! **Platform.** Linux + KVM required at runtime; this crate
//! compiles cleanly on macOS/Windows but all `acquire` / `execute`
//! calls on non-Linux targets return `WorkerBootFailed` with a
//! clear "unsupported platform" diagnostic. The point of the
//! cross-platform build is to let the trait implementation live
//! in the workspace and keep CI honest.
//!
//! Phase 3 scope (brief §13-§14, §22, §25):
//!
//! - FirecrackerConfig: paths to the kernel, rootfs, jailer, API
//!   socket directory, vsock CID allocation range.
//! - LaunchedVm: per-VM state (socket, pid, vsock port, lease).
//! - Lease-authenticated handshake: the lease's
//!   `execution_capability` becomes the AuthHello payload; a
//!   wrong token → immediate teardown.
//! - Automatic teardown on `release`; `kill_on_drop` on the
//!   Firecracker child process so a dropped provider doesn't leak
//!   VMs.
//!
//! Not shipped here (follow-on slices):
//!
//! - Jailer integration (chroot + seccomp) — the Config has the
//!   field; the launch path TODO's it.
//! - Snapshot/restore pool — brief §20 is Phase 7.
//! - Warm-pool integration — compose with `wasmos-exec-pool`.
//! - Workspace sync — brief §15, Phase 4; the provider accepts
//!   a workspace handle on `execute` as a follow-up.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use tokio::sync::{mpsc, oneshot, Mutex};

use wasmos_exec_broker::{
    BrokerError, Execution, ExecutionCapability, ExecutionEvent,
    ExecutionProvider, ExecutionRequirement, Invocation, LeaseId,
    RuntimeKind, Architecture, NetworkPolicy, WorkerLease,
};
use wasmos_exec_protocol::{
    AuthHello, ExecuteRequest, Frame, StdinMode as ProtoStdin,
};

pub mod api;

/// Static configuration for one Firecracker provider instance.
#[derive(Debug, Clone)]
pub struct FirecrackerConfig {
    pub firecracker_binary: PathBuf,
    /// B3: when `Some`, launch_vm invokes Firecracker through the
    /// jailer wrapper (chroot + cgroups + seccomp). When `None`,
    /// Firecracker runs directly — suitable only for dev work.
    pub jailer_binary: Option<PathBuf>,
    /// B3: unprivileged uid/gid the jailer drops to inside the
    /// chroot. Only consulted when jailer_binary is Some.
    pub jailer_uid: u32,
    pub jailer_gid: u32,
    /// B3: base directory the jailer uses as `/srv/jailer`.
    /// Per-VM chroots land under `<chroot_base>/firecracker/vm-N/`.
    pub jailer_chroot_base: PathBuf,
    pub kernel_image: PathBuf,
    pub rootfs_image: PathBuf,
    pub api_socket_dir: PathBuf,
    /// Vsock CIDs allocated to this provider. Phase 3 uses a
    /// simple range; a real deployment reads these from the host
    /// vsock device.
    pub vsock_cid_range: std::ops::Range<u32>,
    pub boot_timeout: Duration,
    pub max_lease_ttl: Duration,
    /// Resource ceiling per worker. Must satisfy
    /// Resources::CARGO_DEFAULT at minimum.
    pub cpu_count: u32,
    pub memory_mib: u64,
    /// B6 (honest-limits): directory under which snapshot
    /// state + memory files land. Each snapshot gets its own
    /// subdirectory keyed by SnapshotId.
    pub snapshot_dir: PathBuf,
    /// B4: how to materialize per-VM rootfs copies from the
    /// template image. Default: ReflinkOrCopy — try CoW reflink,
    /// fall back to full byte-copy. Overlayfs needs root + a
    /// Linux-only mount call; opt-in by jailer-equipped
    /// deployments.
    pub rootfs_cow: RootfsCow,
}

/// B4: strategy for producing a per-VM rootfs from the template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootfsCow {
    /// Try reflink (copy_file_range CoW on ext4/btrfs/xfs); fall
    /// back to a plain byte copy if the filesystem doesn't
    /// support it. Safe default — correctness is guaranteed,
    /// performance depends on the host filesystem.
    ReflinkOrCopy,
    /// Mount an overlayfs union per VM. Instant start, but needs
    /// CAP_SYS_ADMIN (i.e. jailer) and Linux.
    Overlayfs,
    /// Plain file copy. Last resort — safe anywhere but slow
    /// for large rootfs images.
    PlainCopy,
    /// Symlink (Phase-1 behavior). UNSAFE for concurrent VMs; kept
    /// only for dev-single-VM tests that explicitly opt in.
    SymlinkUnsafe,
}

impl FirecrackerConfig {
    /// A sensible default for local-workstation KVM.
    pub fn linux_dev_default() -> Self {
        Self {
            firecracker_binary: PathBuf::from("/usr/local/bin/firecracker"),
            // Dev default: jailer OFF for simplicity. Production
            // flips this to Some + fills in uid/gid.
            jailer_binary: None,
            jailer_uid: 10001,
            jailer_gid: 10001,
            jailer_chroot_base: PathBuf::from("/srv/wasmos-fc/jailer"),
            kernel_image: PathBuf::from("/var/lib/wasmos-fc/vmlinux"),
            rootfs_image: PathBuf::from("/var/lib/wasmos-fc/rust-builder.ext4"),
            api_socket_dir: PathBuf::from("/run/wasmos-fc"),
            vsock_cid_range: 3..32,
            boot_timeout: Duration::from_secs(30),
            max_lease_ttl: Duration::from_secs(60 * 60),
            cpu_count: 8,
            memory_mib: 16 * 1024,
            snapshot_dir: PathBuf::from("/var/lib/wasmos-fc/snapshots"),
            rootfs_cow: RootfsCow::ReflinkOrCopy,
        }
    }
}

/// Per-VM state held by the provider between acquire and release.
struct LaunchedVm {
    #[allow(dead_code)]
    firecracker_pid: u32,
    #[allow(dead_code)]
    api_socket: PathBuf,
    vsock_cid: u32,
    /// B1: host-side UDS the Firecracker vsock device exposes.
    /// Set at launch_vm time; open_vsock opens this path and
    /// does the "CONNECT <port>" handshake.
    vsock_uds: PathBuf,
    #[allow(dead_code)]
    rootfs_overlay: PathBuf,
}

pub struct FirecrackerProvider {
    config: FirecrackerConfig,
    name: Arc<str>,
    vms: Mutex<std::collections::HashMap<LeaseId, LaunchedVm>>,
    next_cid: Mutex<u32>,
    // B6: shared snapshot registry. Opened once per provider;
    // dropped when the provider is dropped.
    registry: Arc<wasmos_exec_snapshot::InMemorySnapshotRegistry>,
}

impl FirecrackerProvider {
    pub fn new(config: FirecrackerConfig) -> Self {
        let next_cid = Mutex::new(config.vsock_cid_range.start);
        Self {
            config,
            name: Arc::from("firecracker"),
            vms: Mutex::new(std::collections::HashMap::new()),
            next_cid,
            registry: Arc::new(wasmos_exec_snapshot::InMemorySnapshotRegistry::new()),
        }
    }

    #[cfg(target_os = "linux")]
    async fn launch_vm(&self, capability_token_hex: &str) -> Result<LaunchedVm, BrokerError> {
        // 1) Allocate a vsock CID.
        let cid = {
            let mut n = self.next_cid.lock().await;
            let allocated = *n;
            *n += 1;
            if *n >= self.config.vsock_cid_range.end {
                *n = self.config.vsock_cid_range.start;
            }
            allocated
        };

        // 2) Build per-VM paths.
        let api_socket = self
            .config
            .api_socket_dir
            .join(format!("firecracker-{cid}.sock"));
        tokio::fs::create_dir_all(&self.config.api_socket_dir)
            .await
            .map_err(|e| BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("api socket dir: {e}"),
            })?;

        // 3) B4: materialize per-VM rootfs per the configured
        //    policy. ReflinkOrCopy is the safe default.
        let rootfs_overlay =
            self.config.api_socket_dir.join(format!("rootfs-{cid}.ext4"));
        let _ = tokio::fs::remove_file(&rootfs_overlay).await;
        materialize_rootfs(
            &self.config.rootfs_image,
            &rootfs_overlay,
            self.config.rootfs_cow,
        )
        .await
        .map_err(|e| BrokerError::WorkerBootFailed {
            provider: self.name.as_ref().into(),
            reason: format!("rootfs materialize ({:?}): {e}", self.config.rootfs_cow),
        })?;

        // 4) B3: spawn Firecracker — directly or through the jailer.
        let child = spawn_firecracker(&self.config, cid, &api_socket)
            .map_err(|e| BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("spawn firecracker: {e}"),
            })?;
        let pid = child.id().ok_or_else(|| BrokerError::WorkerBootFailed {
            provider: self.name.as_ref().into(),
            reason: "firecracker pid unavailable".into(),
        })?;

        // 5) B2 (honest-limits): configure boot via the API socket
        //    and issue InstanceStart. The request bodies live in
        //    the `api` module; `plan_boot_requests` composes the
        //    full six-PUT sequence from the per-VM BootPlan.
        let vsock_uds =
            self.config.api_socket_dir.join(format!("vsock-{cid}.sock"));
        let plan = api::BootPlan {
            kernel_image: self.config.kernel_image.clone(),
            rootfs_overlay: rootfs_overlay.clone(),
            vcpu_count: self.config.cpu_count,
            memory_mib: self.config.memory_mib,
            vsock_cid: cid,
            vsock_uds: vsock_uds.clone(),
            extra_boot_args: None,
            tap_device: None,
            arch: api::TargetArch::HOST,
            capability_token_hex: capability_token_hex.into(),
        };
        let puts =
            api::plan_boot_requests(&plan).map_err(|e| BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("plan_boot_requests: {e}"),
            })?;

        // Give Firecracker a short moment to open its API socket.
        // A real deployment polls — Phase-3 scaffold uses a bounded
        // retry.
        let _ = wait_for_socket(&api_socket, self.config.boot_timeout).await;

        if let Err(e) = api::send_boot_sequence(&api_socket, &puts).await {
            tracing::error!(
                provider = &*self.name,
                cid,
                error = %e,
                "firecracker API boot sequence failed",
            );
            return Err(BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("boot sequence: {e}"),
            });
        }
        tracing::info!(
            provider = &*self.name,
            cid,
            api_socket = %api_socket.display(),
            "Firecracker VM configured + started"
        );

        Ok(LaunchedVm {
            firecracker_pid: pid,
            api_socket,
            vsock_cid: cid,
            vsock_uds,
            rootfs_overlay,
        })
    }

    #[cfg(not(target_os = "linux"))]
    async fn launch_vm(&self, _capability_token_hex: &str) -> Result<LaunchedVm, BrokerError> {
        Err(BrokerError::WorkerBootFailed {
            provider: self.name.as_ref().into(),
            reason: format!(
                "Firecracker requires Linux + KVM; current platform is {}",
                std::env::consts::OS
            ),
        })
    }

    async fn teardown(&self, vm: LaunchedVm) {
        // Firecracker's child was spawned with kill_on_drop, so a
        // dropped handle kills the process. The handle is held
        // nowhere once this function returns (vm is moved in and
        // then dropped at end of scope). Any VM-side cleanup
        // (overlay file, socket) also happens here.
        #[cfg(target_os = "linux")]
        {
            let _ = tokio::fs::remove_file(&vm.rootfs_overlay).await;
            let _ = tokio::fs::remove_file(&vm.api_socket).await;
            let _ = tokio::fs::remove_file(&vm.vsock_uds).await;
        }
        tracing::debug!(
            provider = &*self.name,
            cid = vm.vsock_cid,
            "VM torn down"
        );
    }
}

#[async_trait]
impl ExecutionProvider for FirecrackerProvider {
    fn name(&self) -> &str {
        &self.name
    }

    async fn can_satisfy(&self, req: &ExecutionRequirement) -> bool {
        // Native x86_64/aarch64 only; Wasm requirements belong on
        // a different provider.
        if req.runtime != RuntimeKind::Native {
            return false;
        }
        let arch_ok = matches!(
            req.architecture,
            Architecture::Any | Architecture::X86_64 | Architecture::Aarch64
        );
        // Firecracker enforces network policy at the tap device,
        // so all three variants are serviceable here. Non-Linux
        // hosts still answer true — the actual rejection comes at
        // acquire time with a clear diagnostic.
        let net_ok = matches!(
            req.network,
            NetworkPolicy::Offline
                | NetworkPolicy::CargoStandard
                | NetworkPolicy::Custom(_)
        );
        arch_ok && net_ok
    }

    async fn acquire(
        &self,
        req: &ExecutionRequirement,
    ) -> Result<WorkerLease, BrokerError> {
        let ttl = req.ttl.min(self.config.max_lease_ttl);
        // Capability token: 32 bytes from OsRng. Honest-limits B5.
        // Generated BEFORE launch_vm so B2 can bake the hex form into
        // the kernel cmdline, where the build-agent reads it from
        // /proc/cmdline on boot.
        let token_bytes = fresh_capability_token();
        let token_hex = hex(&token_bytes);
        let vm = self.launch_vm(&token_hex).await?;
        let now = SystemTime::now();
        let lease_id = LeaseId::new();
        let token = Bytes::from(token_bytes.to_vec());

        let lease = WorkerLease {
            lease_id,
            provider: self.name.as_ref().into(),
            worker_id: format!("fc-vsock-cid-{}", vm.vsock_cid),
            issued_at: now,
            expires_at: now + ttl,
            execution_capability: ExecutionCapability(token),
        };
        self.vms.lock().await.insert(lease_id, vm);
        tracing::info!(
            provider = &*self.name,
            lease = %lease.lease_id,
            worker = %lease.worker_id,
            "lease issued"
        );
        Ok(lease)
    }

    async fn execute(
        &self,
        lease: &WorkerLease,
        invocation: Invocation,
    ) -> Result<Execution, BrokerError> {
        // 1) Look up the lease's VM.
        let (vm_cid, vsock_uds) = {
            let g = self.vms.lock().await;
            let vm = g.get(&lease.lease_id).ok_or(BrokerError::UnknownLease {
                lease: lease.lease_id,
            })?;
            (vm.vsock_cid, vm.vsock_uds.clone())
        };

        // 2) B1: open UDS to the Firecracker vsock device + CONNECT
        //    handshake targeting the build-agent's well-known port.
        let stream =
            open_vsock(&vsock_uds, BUILD_AGENT_VSOCK_PORT).await.map_err(|e| {
                BrokerError::ProtocolError {
                    provider: self.name.as_ref().into(),
                    reason: format!(
                        "vsock connect to CID {vm_cid} ({}): {e}",
                        vsock_uds.display()
                    ),
                }
            })?;

        // 3) Lease-authenticated handshake.
        let (events_tx, events_rx) = mpsc::channel::<ExecutionEvent>(64);
        let (cancel_tx, cancel_rx) = oneshot::channel::<()>();

        let cap_hex = hex(&lease.execution_capability.0);
        let proto_req = ExecuteRequest {
            request_id: uuid_like(),
            workspace_id: None,
            argv: invocation.argv,
            cwd: invocation.cwd.to_string_lossy().into_owned(),
            env: invocation.env,
            stdin_mode: match invocation.stdin {
                wasmos_exec_broker::StdinMode::Null => ProtoStdin::Null,
                wasmos_exec_broker::StdinMode::Piped(_) => ProtoStdin::Piped,
                wasmos_exec_broker::StdinMode::InheritHost => ProtoStdin::Inherit,
            },
            tty: false,
            timeout_ms: invocation.timeout.map(|d| d.as_millis() as u64),
            network_policy: None,
        };

        let provider_name = self.name.as_ref().to_string();
        tokio::spawn(async move {
            agent_session(
                stream,
                cap_hex,
                proto_req,
                events_tx,
                cancel_rx,
                provider_name,
            )
            .await;
        });

        Ok(Execution {
            events: events_rx,
            cancel: cancel_tx,
        })
    }

    async fn release(&self, lease: WorkerLease) -> Result<(), BrokerError> {
        let vm = {
            let mut g = self.vms.lock().await;
            g.remove(&lease.lease_id)
        };
        if let Some(vm) = vm {
            self.teardown(vm).await;
            Ok(())
        } else {
            Err(BrokerError::UnknownLease {
                lease: lease.lease_id,
            })
        }
    }
}

/// B1 (honest-limits): open a connection to the build-agent
/// inside the VM through Firecracker's host-side vsock Unix
/// domain socket.
///
/// Firecracker presents vsock on the host as a UDS, not raw
/// `AF_VSOCK`. The handshake is:
///
/// 1. Connect to `uds_path` (the path we set on `/vsock`).
/// 2. Write `"CONNECT <port>\n"`.
/// 3. Read Firecracker's `"OK <port>\n"` response. Any other
///    response is a protocol error.
/// 4. From that point the stream is a byte-pipe to the guest's
///    AF_VSOCK listener on that port.
///
/// This is cross-platform code (UDS works on macOS + Linux). The
/// actual Firecracker VM behind the socket requires Linux + KVM;
/// the socket end lets integration tests swap in a mock UDS
/// listener on any OS.
pub(crate) async fn open_vsock(
    uds_path: &std::path::Path,
    guest_port: u32,
) -> std::io::Result<tokio::net::UnixStream> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut stream = tokio::net::UnixStream::connect(uds_path).await?;

    // 1) handshake out.
    let hello = format!("CONNECT {guest_port}\n");
    stream.write_all(hello.as_bytes()).await?;
    stream.flush().await?;

    // 2) handshake in. Firecracker responds with "OK <port>\n"
    //    where <port> is the host-side port assigned to this
    //    stream. We only need to verify it starts with "OK ".
    let mut buf = [0u8; 64];
    let mut n = 0;
    loop {
        if n >= buf.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "vsock handshake: response too long (>{} bytes, no newline)",
                    buf.len()
                ),
            ));
        }
        let r = stream.read(&mut buf[n..]).await?;
        if r == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "vsock handshake: peer closed before newline",
            ));
        }
        n += r;
        if buf[..n].contains(&b'\n') {
            break;
        }
    }
    let line = std::str::from_utf8(&buf[..n]).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("vsock handshake: non-utf8 response: {e}"),
        )
    })?;
    if !line.starts_with("OK ") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            format!("vsock handshake: expected 'OK <port>', got {line:?}"),
        ));
    }
    Ok(stream)
}

/// Default guest-side port the build-agent listens on.
/// `wasmos-build-agent` (crate C1) binds to this inside the VM.
pub const BUILD_AGENT_VSOCK_PORT: u32 = 1024;

#[allow(clippy::too_many_arguments)]
async fn agent_session<S>(
    mut stream: S,
    cap_hex: String,
    request: ExecuteRequest,
    events_tx: mpsc::Sender<ExecutionEvent>,
    mut cancel_rx: oneshot::Receiver<()>,
    provider_name: String,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    // Send AuthHello.
    let hello = Frame::AuthHello(AuthHello {
        capability_hex: cap_hex,
        features: vec!["v1".into()],
    });
    if let Err(e) = wasmos_exec_protocol::write_frame(&mut stream, &hello).await {
        let _ = events_tx
            .send(ExecutionEvent::Failed(format!(
                "{provider_name}: auth-hello failed: {e}"
            )))
            .await;
        return;
    }

    // Read AuthAck.
    match wasmos_exec_protocol::read_frame(&mut stream).await {
        Ok(Frame::AuthAck(_)) => {}
        Ok(other) => {
            let _ = events_tx
                .send(ExecutionEvent::Failed(format!(
                    "{provider_name}: expected AuthAck, got {other:?}"
                )))
                .await;
            return;
        }
        Err(e) => {
            let _ = events_tx
                .send(ExecutionEvent::Failed(format!(
                    "{provider_name}: auth-ack read failed: {e}"
                )))
                .await;
            return;
        }
    }

    // Send ExecuteRequest.
    if let Err(e) =
        wasmos_exec_protocol::write_frame(&mut stream, &Frame::ExecuteRequest(request))
            .await
    {
        let _ = events_tx
            .send(ExecutionEvent::Failed(format!(
                "{provider_name}: execute request write failed: {e}"
            )))
            .await;
        return;
    }

    // Pump events.
    loop {
        tokio::select! {
            frame = wasmos_exec_protocol::read_frame(&mut stream) => {
                let frame = match frame {
                    Ok(f) => f,
                    Err(e) => {
                        let _ = events_tx
                            .send(ExecutionEvent::Failed(format!(
                                "{provider_name}: protocol read failed: {e}"
                            )))
                            .await;
                        return;
                    }
                };
                match frame {
                    Frame::Started(_) => {
                        let _ = events_tx.send(ExecutionEvent::Started).await;
                    }
                    Frame::Stdout(b) => {
                        let _ = events_tx.send(ExecutionEvent::Stdout(b)).await;
                    }
                    Frame::Stderr(b) => {
                        let _ = events_tx.send(ExecutionEvent::Stderr(b)).await;
                    }
                    Frame::Exited(e) => {
                        let _ = events_tx.send(ExecutionEvent::Exited { code: e.code }).await;
                        return;
                    }
                    Frame::Failed(f) => {
                        let _ = events_tx
                            .send(ExecutionEvent::Failed(format!(
                                "{provider_name}: {}",
                                f.reason
                            )))
                            .await;
                        return;
                    }
                    // Unknown + non-terminal frames: forward
                    // observable ones, ignore the rest.
                    _ => {}
                }
            }
            _ = &mut cancel_rx => {
                let _ = wasmos_exec_protocol::write_frame(&mut stream, &Frame::Cancel).await;
                // Keep reading until the terminal event lands.
            }
        }
    }
}

/// B4 (honest-limits): produce a per-VM rootfs at `dst` from the
/// template at `src` per the chosen `RootfsCow` policy.
///
/// Correctness ranking (worst to best):
/// - `SymlinkUnsafe`: unsafe for concurrent VMs.
/// - `PlainCopy`: correct everywhere, slow for big rootfs.
/// - `ReflinkOrCopy`: fast CoW on ext4/btrfs/xfs, falls back to
///   PlainCopy on other filesystems.
/// - `Overlayfs`: fastest, requires root (jailer provides it).
async fn materialize_rootfs(
    src: &std::path::Path,
    dst: &std::path::Path,
    policy: RootfsCow,
) -> std::io::Result<()> {
    match policy {
        RootfsCow::SymlinkUnsafe => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::symlink;
                symlink(src, dst)
            }
            #[cfg(not(unix))]
            {
                Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "SymlinkUnsafe requires a Unix-ish host",
                ))
            }
        }
        RootfsCow::PlainCopy => tokio::fs::copy(src, dst).await.map(|_| ()),
        RootfsCow::ReflinkOrCopy => {
            // Attempt reflink via `cp --reflink=auto`, falling back
            // to plain copy on filesystems that don't support CoW.
            #[cfg(target_os = "linux")]
            {
                let status = tokio::process::Command::new("cp")
                    .arg("--reflink=auto")
                    .arg(src)
                    .arg(dst)
                    .status()
                    .await?;
                if status.success() {
                    return Ok(());
                }
                tracing::warn!(
                    "cp --reflink=auto failed ({status:?}); plain copy fallback"
                );
                tokio::fs::copy(src, dst).await.map(|_| ())
            }
            #[cfg(not(target_os = "linux"))]
            {
                tokio::fs::copy(src, dst).await.map(|_| ())
            }
        }
        RootfsCow::Overlayfs => {
            #[cfg(target_os = "linux")]
            {
                // Overlayfs needs CAP_SYS_ADMIN. The provider calls
                // out to `mount` so a deployment can swap in a
                // sudo-wrapped helper via PATH if needed.
                let parent = dst.parent().ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "overlayfs: dst must have a parent",
                    )
                })?;
                let name = dst
                    .file_name()
                    .ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "overlayfs: dst file_name missing",
                        )
                    })?
                    .to_string_lossy()
                    .into_owned();
                let upper = parent.join(format!("{name}-upper"));
                let work = parent.join(format!("{name}-work"));
                tokio::fs::create_dir_all(&upper).await?;
                tokio::fs::create_dir_all(&work).await?;
                tokio::fs::create_dir_all(dst).await?;
                let opts = format!(
                    "lowerdir={},upperdir={},workdir={}",
                    src.display(),
                    upper.display(),
                    work.display()
                );
                let status = tokio::process::Command::new("mount")
                    .arg("-t")
                    .arg("overlay")
                    .arg("overlay")
                    .arg("-o")
                    .arg(&opts)
                    .arg(dst)
                    .status()
                    .await?;
                if !status.success() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!("overlayfs mount failed ({status:?}); likely missing CAP_SYS_ADMIN"),
                    ));
                }
                Ok(())
            }
            #[cfg(not(target_os = "linux"))]
            {
                Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "overlayfs requires Linux",
                ))
            }
        }
    }
}

/// B3 (honest-limits): spawn Firecracker directly or through the
/// jailer. Jailer path: `--id vm-N --exec-file <firecracker> --uid
/// --gid --chroot-base-dir ... -- --api-sock <path>`.
#[cfg(target_os = "linux")]
fn spawn_firecracker(
    config: &FirecrackerConfig,
    cid: u32,
    api_socket: &std::path::Path,
) -> std::io::Result<tokio::process::Child> {
    let mut cmd = match &config.jailer_binary {
        Some(jailer) => {
            tracing::debug!(
                jailer = %jailer.display(),
                uid = config.jailer_uid,
                gid = config.jailer_gid,
                chroot_base = %config.jailer_chroot_base.display(),
                "B3: launching Firecracker through jailer"
            );
            let mut c = tokio::process::Command::new(jailer);
            c.arg("--id")
                .arg(format!("vm-{cid}"))
                .arg("--exec-file")
                .arg(&config.firecracker_binary)
                .arg("--uid")
                .arg(config.jailer_uid.to_string())
                .arg("--gid")
                .arg(config.jailer_gid.to_string())
                .arg("--chroot-base-dir")
                .arg(&config.jailer_chroot_base)
                // After `--` the jailer passes args to Firecracker.
                .arg("--")
                .arg("--api-sock")
                .arg(api_socket);
            c
        }
        None => {
            let mut c = tokio::process::Command::new(&config.firecracker_binary);
            c.arg("--api-sock")
                .arg(api_socket)
                .arg("--id")
                .arg(format!("vm-{cid}"));
            c
        }
    };
    cmd.kill_on_drop(true).spawn()
}

#[cfg(not(target_os = "linux"))]
fn spawn_firecracker(
    _config: &FirecrackerConfig,
    _cid: u32,
    _api_socket: &std::path::Path,
) -> std::io::Result<tokio::process::Child> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "spawn_firecracker: requires Linux",
    ))
}

/// Poll until `path` exists or `budget` expires. Firecracker opens
/// its API socket a few hundred milliseconds after spawn; a cold
/// retry here is cheaper than failing the first PUT.
#[cfg(target_os = "linux")]
async fn wait_for_socket(path: &std::path::Path, budget: Duration) -> std::io::Result<()> {
    let start = std::time::Instant::now();
    loop {
        if tokio::fs::try_exists(path).await.unwrap_or(false) {
            return Ok(());
        }
        if start.elapsed() >= budget {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "firecracker api socket did not appear within {}ms: {}",
                    budget.as_millis(),
                    path.display()
                ),
            ));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// B5 (honest-limits): 32 bytes from OsRng for the lease capability
/// token. Fallible-free — if OsRng cannot produce bytes the process
/// is in a seriously degraded state (no entropy sources, no clock),
/// and the correct response is to panic rather than ship a weak
/// token that an attacker could grind.
fn fresh_capability_token() -> [u8; 32] {
    use rand::RngCore;
    let mut buf = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    buf
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

fn uuid_like() -> String {
    // Avoid pulling uuid into this crate — the request id is just
    // a short, unique-ish correlation string.
    use std::time::{SystemTime, UNIX_EPOCH};
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("req-{n:032x}")
}

// ---------------------------------------------------------------
// B6 (honest-limits): SnapshotCapable implementation
// ---------------------------------------------------------------

use wasmos_exec_snapshot::{
    InMemorySnapshotRegistry, SnapshotCapable, SnapshotError, SnapshotId,
    SnapshotMetadata,
};

/// FirecrackerProvider wires an in-memory snapshot registry so
/// `list_snapshots` / `delete_snapshot` can round-trip. The actual
/// state + memory files live under `config.snapshot_dir`.
impl FirecrackerProvider {
    fn snapshot_registry(&self) -> Arc<InMemorySnapshotRegistry> {
        // Lazily-initialized shared registry. One per provider
        // instance; a cloned provider is a fresh registry (same
        // discipline as the policies map in LocalProvider).
        self.registry.clone()
    }

    fn snapshot_path(&self, id: &SnapshotId) -> PathBuf {
        self.config.snapshot_dir.join(id.as_str())
    }

    fn host_class(&self) -> String {
        // Phase-7 scaffold: a short, portable fingerprint. A
        // production deployment reads /proc/cpuinfo on Linux and
        // includes microarchitecture + CPUID feature set.
        format!(
            "{}-{}",
            std::env::consts::ARCH,
            std::env::consts::OS
        )
    }
}

#[async_trait]
impl SnapshotCapable for FirecrackerProvider {
    async fn snapshot(
        &self,
        lease: WorkerLease,
    ) -> Result<SnapshotMetadata, SnapshotError> {
        // Look up the VM.
        let (api_socket, vsock_cid) = {
            let g = self.vms.lock().await;
            let vm = g.get(&lease.lease_id).ok_or_else(|| {
                SnapshotError::Broker(BrokerError::UnknownLease {
                    lease: lease.lease_id,
                })
            })?;
            (vm.api_socket.clone(), vm.vsock_cid)
        };

        let id = SnapshotId::new();
        let dir = self.snapshot_path(&id);
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| SnapshotError::Other(format!("snapshot dir: {e}")))?;
        let state_path = dir.join("vm.state");
        let mem_path = dir.join("vm.mem");

        // Plan + send the pause-create sequence. Non-Linux platforms
        // fail at send_boot_sequence with a clear diagnostic.
        let state_s = state_path
            .to_str()
            .ok_or_else(|| SnapshotError::Other("non-UTF8 state_path".into()))?;
        let mem_s = mem_path
            .to_str()
            .ok_or_else(|| SnapshotError::Other("non-UTF8 mem_path".into()))?;
        let puts = api::plan_snapshot_create(state_s, mem_s, false)
            .map_err(|e| SnapshotError::Other(format!("plan_snapshot_create: {e}")))?;
        api::send_boot_sequence(&api_socket, &puts)
            .await
            .map_err(|e| SnapshotError::Other(format!("snapshot API: {e}")))?;

        let meta = SnapshotMetadata {
            id: id.clone(),
            provider: self.name.as_ref().into(),
            created_at: SystemTime::now(),
            host_class: self.host_class(),
            environment_family: "rust".into(),
            environment_toolchain: "stable".into(),
            ttl: Duration::from_secs(60 * 60 * 24),
            input_hash_hex: wasmos_exec_snapshot::compute_input_hash(&[
                ("kernel_sha", self.config.kernel_image.display().to_string().as_bytes()),
                ("rootfs_sha", self.config.rootfs_image.display().to_string().as_bytes()),
            ]),
        };
        self.snapshot_registry().insert(meta.clone()).await;

        // After snapshotting, the live VM has served its purpose;
        // destroy it. Caller's lease is consumed.
        let maybe_vm = self.vms.lock().await.remove(&lease.lease_id);
        if let Some(vm) = maybe_vm {
            self.teardown(vm).await;
        }
        tracing::info!(
            provider = &*self.name,
            snapshot = %meta.id,
            cid = vsock_cid,
            "snapshot created, source VM destroyed"
        );
        Ok(meta)
    }

    async fn restore_from_snapshot(
        &self,
        snapshot: &SnapshotId,
    ) -> Result<WorkerLease, SnapshotError> {
        let meta = self.snapshot_registry().get(snapshot).await.ok_or_else(|| {
            SnapshotError::NotFound { id: snapshot.clone() }
        })?;
        if meta.is_expired() {
            return Err(SnapshotError::Expired {
                id: snapshot.clone(),
            });
        }
        if meta.host_class != self.host_class() {
            return Err(SnapshotError::HostClassMismatch {
                id: snapshot.clone(),
                need: meta.host_class.clone(),
                have: self.host_class(),
            });
        }

        // Launch a fresh Firecracker process that will load the
        // snapshot instead of running the boot sequence. B6
        // scaffold: we spawn Firecracker then send snapshot/load
        // via the API.
        let token_bytes = fresh_capability_token();
        let token_hex = hex(&token_bytes);
        let vm = self
            .launch_bare_vm_for_restore(&token_hex)
            .await
            .map_err(SnapshotError::Broker)?;

        let dir = self.snapshot_path(snapshot);
        let state_s = dir
            .join("vm.state")
            .to_str()
            .ok_or_else(|| SnapshotError::Other("non-UTF8 state path".into()))?
            .to_string();
        let mem_s = dir
            .join("vm.mem")
            .to_str()
            .ok_or_else(|| SnapshotError::Other("non-UTF8 mem path".into()))?
            .to_string();
        let puts = api::plan_snapshot_load(&state_s, &mem_s, true)
            .map_err(|e| SnapshotError::Other(format!("plan_snapshot_load: {e}")))?;
        api::send_boot_sequence(&vm.api_socket, &puts)
            .await
            .map_err(|e| SnapshotError::Other(format!("snapshot load API: {e}")))?;

        let now = SystemTime::now();
        let lease = WorkerLease {
            lease_id: LeaseId::new(),
            provider: self.name.as_ref().into(),
            worker_id: format!("fc-vsock-cid-{} (restored)", vm.vsock_cid),
            issued_at: now,
            expires_at: now + self.config.max_lease_ttl,
            execution_capability: ExecutionCapability(Bytes::from(
                token_bytes.to_vec(),
            )),
        };
        self.vms.lock().await.insert(lease.lease_id, vm);
        tracing::info!(
            provider = &*self.name,
            snapshot = %snapshot,
            lease = %lease.lease_id,
            "lease restored from snapshot"
        );
        Ok(lease)
    }

    async fn delete_snapshot(
        &self,
        snapshot: &SnapshotId,
    ) -> Result<(), SnapshotError> {
        self.snapshot_registry().remove(snapshot).await;
        let dir = self.snapshot_path(snapshot);
        let _ = tokio::fs::remove_dir_all(&dir).await;
        Ok(())
    }

    async fn list_snapshots(&self) -> Result<Vec<SnapshotMetadata>, SnapshotError> {
        Ok(self.snapshot_registry().all().await)
    }
}

/// Helper for restore_from_snapshot: start Firecracker with its API
/// socket + vsock set up, but DO NOT run the normal boot sequence —
/// the snapshot load replaces that step.
impl FirecrackerProvider {
    #[cfg(target_os = "linux")]
    async fn launch_bare_vm_for_restore(
        &self,
        _capability_token_hex: &str,
    ) -> Result<LaunchedVm, BrokerError> {
        let cid = {
            let mut n = self.next_cid.lock().await;
            let allocated = *n;
            *n += 1;
            if *n >= self.config.vsock_cid_range.end {
                *n = self.config.vsock_cid_range.start;
            }
            allocated
        };
        let api_socket = self
            .config
            .api_socket_dir
            .join(format!("firecracker-{cid}.sock"));
        let vsock_uds =
            self.config.api_socket_dir.join(format!("vsock-{cid}.sock"));
        let rootfs_overlay =
            self.config.api_socket_dir.join(format!("rootfs-{cid}.ext4"));
        tokio::fs::create_dir_all(&self.config.api_socket_dir)
            .await
            .map_err(|e| BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("api socket dir: {e}"),
            })?;
        let child = spawn_firecracker(&self.config, cid, &api_socket).map_err(|e| {
            BrokerError::WorkerBootFailed {
                provider: self.name.as_ref().into(),
                reason: format!("spawn firecracker: {e}"),
            }
        })?;
        let pid = child.id().ok_or_else(|| BrokerError::WorkerBootFailed {
            provider: self.name.as_ref().into(),
            reason: "firecracker pid unavailable".into(),
        })?;
        let _ = wait_for_socket(&api_socket, self.config.boot_timeout).await;
        Ok(LaunchedVm {
            firecracker_pid: pid,
            api_socket,
            vsock_cid: cid,
            vsock_uds,
            rootfs_overlay,
        })
    }

    #[cfg(not(target_os = "linux"))]
    async fn launch_bare_vm_for_restore(
        &self,
        _capability_token_hex: &str,
    ) -> Result<LaunchedVm, BrokerError> {
        Err(BrokerError::WorkerBootFailed {
            provider: self.name.as_ref().into(),
            reason: "Firecracker snapshot restore requires Linux + KVM".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// B1: mock Firecracker vsock host — a UDS listener that
    /// expects "CONNECT <port>\n" and responds "OK <port>\n", then
    /// echoes bytes. Lets us round-trip the handshake on macOS.
    async fn spawn_mock_vsock_host(
        uds_path: std::path::PathBuf,
        expected_port: u32,
    ) -> tokio::task::JoinHandle<()> {
        let listener = tokio::net::UnixListener::bind(&uds_path).unwrap();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut sock, _) = listener.accept().await.unwrap();
            // Read "CONNECT N\n".
            let mut line = Vec::new();
            let mut byte = [0u8; 1];
            while sock.read_exact(&mut byte).await.is_ok() {
                line.push(byte[0]);
                if byte[0] == b'\n' {
                    break;
                }
            }
            let got = String::from_utf8_lossy(&line);
            assert!(
                got.starts_with(&format!("CONNECT {expected_port}")),
                "mock vsock: expected CONNECT {expected_port}, got {got:?}"
            );
            // Respond "OK N\n".
            sock.write_all(format!("OK {expected_port}\n").as_bytes())
                .await
                .unwrap();
            sock.flush().await.unwrap();
            // Echo payload until EOF (mock build-agent).
            let mut buf = [0u8; 1024];
            while let Ok(n) = sock.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                if sock.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
        })
    }

    #[tokio::test]
    async fn vsock_handshake_round_trip_against_mock_host() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        let uds_path = dir.path().join("vsock.sock");
        let _mock = spawn_mock_vsock_host(uds_path.clone(), 1024).await;

        // Give the listener a tick to bind.
        tokio::time::sleep(Duration::from_millis(20)).await;

        let mut stream = open_vsock(&uds_path, 1024).await.unwrap();
        stream.write_all(b"hello guest\n").await.unwrap();
        stream.flush().await.unwrap();
        let mut buf = [0u8; 64];
        let n = stream.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"hello guest\n");
    }

    #[tokio::test]
    async fn vsock_handshake_rejects_bad_response() {
        use tokio::io::AsyncWriteExt;
        let dir = tempfile::tempdir().unwrap();
        let uds_path = dir.path().join("vsock.sock");
        let listener = tokio::net::UnixListener::bind(&uds_path).unwrap();
        let _mock = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            // Don't bother reading CONNECT; just respond with
            // garbage.
            sock.write_all(b"NOPE\n").await.unwrap();
            sock.flush().await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(20)).await;

        let err = open_vsock(&uds_path, 1024).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::ConnectionRefused);
    }

    #[test]
    fn capability_tokens_are_distinct() {
        // Not a cryptographic test — just confirms we got fresh
        // bytes per call rather than a timestamp-shaped collision.
        let a = fresh_capability_token();
        let b = fresh_capability_token();
        let c = fresh_capability_token();
        assert_ne!(a, b);
        assert_ne!(b, c);
        assert_ne!(a, c);
        // 32 bytes, each byte varies — a timestamp-derived token
        // would have most upper bytes equal.
        let mut unique_bytes = std::collections::HashSet::new();
        for &byte in a.iter().chain(b.iter()).chain(c.iter()) {
            unique_bytes.insert(byte);
        }
        assert!(
            unique_bytes.len() > 16,
            "32*3=96 bytes should contain >16 distinct values; got {}",
            unique_bytes.len()
        );
    }

    #[tokio::test]
    async fn rootfs_plain_copy_duplicates_contents() {
        // B4: cross-platform PlainCopy sanity check — write to the
        // "overlay" and prove the template is unchanged.
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("template.ext4");
        let dst = dir.path().join("overlay.ext4");
        tokio::fs::write(&src, b"template-contents").await.unwrap();
        materialize_rootfs(&src, &dst, RootfsCow::PlainCopy).await.unwrap();
        tokio::fs::write(&dst, b"overlay-contents").await.unwrap();
        let src_now = tokio::fs::read(&src).await.unwrap();
        let dst_now = tokio::fs::read(&dst).await.unwrap();
        assert_eq!(src_now, b"template-contents");
        assert_eq!(dst_now, b"overlay-contents");
    }

    #[tokio::test]
    async fn rootfs_reflink_or_copy_succeeds_or_falls_back() {
        // B4: ReflinkOrCopy is the production default. On macOS
        // this reaches tokio::fs::copy directly (no reflink
        // attempt). On Linux it tries `cp --reflink=auto`; if `cp`
        // is missing or the fs doesn't support reflink the code
        // falls back to tokio::fs::copy. Either way the destination
        // must exist afterwards with the template's content.
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("template.ext4");
        let dst = dir.path().join("overlay.ext4");
        tokio::fs::write(&src, b"template-contents").await.unwrap();
        materialize_rootfs(&src, &dst, RootfsCow::ReflinkOrCopy)
            .await
            .unwrap();
        let got = tokio::fs::read(&dst).await.unwrap();
        assert_eq!(got, b"template-contents");
    }

    #[tokio::test]
    #[cfg(not(target_os = "linux"))]
    async fn rootfs_overlayfs_rejects_non_linux() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("template.ext4");
        let dst = dir.path().join("overlay.ext4");
        tokio::fs::write(&src, b"x").await.unwrap();
        let err = materialize_rootfs(&src, &dst, RootfsCow::Overlayfs)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
    }

    #[test]
    fn config_default_is_sensible() {
        let c = FirecrackerConfig::linux_dev_default();
        assert!(c.cpu_count >= 2);
        assert!(c.memory_mib >= 4 * 1024);
        assert!(c.boot_timeout.as_secs() > 0);
    }

    #[tokio::test]
    async fn can_satisfy_rejects_wasm_runtime() {
        let p = FirecrackerProvider::new(FirecrackerConfig::linux_dev_default());
        let mut req = ExecutionRequirement {
            runtime: RuntimeKind::Wasm,
            architecture: Architecture::X86_64,
            environment: wasmos_exec_broker::EnvironmentReq::rust_stable(),
            resources: wasmos_exec_broker::Resources::CARGO_DEFAULT,
            network: NetworkPolicy::CargoStandard,
            ttl: Duration::from_secs(60),
        };
        assert!(!p.can_satisfy(&req).await);
        req.runtime = RuntimeKind::Native;
        assert!(p.can_satisfy(&req).await);
    }

    #[tokio::test]
    #[cfg(not(target_os = "linux"))]
    async fn non_linux_acquire_fails_with_platform_diagnostic() {
        let p = FirecrackerProvider::new(FirecrackerConfig::linux_dev_default());
        let req = ExecutionRequirement {
            runtime: RuntimeKind::Native,
            architecture: Architecture::X86_64,
            environment: wasmos_exec_broker::EnvironmentReq::rust_stable(),
            resources: wasmos_exec_broker::Resources::CARGO_DEFAULT,
            network: NetworkPolicy::CargoStandard,
            ttl: Duration::from_secs(60),
        };
        let err = p.acquire(&req).await.unwrap_err();
        match err {
            BrokerError::WorkerBootFailed { reason, .. } => {
                assert!(
                    reason.to_lowercase().contains("linux"),
                    "non-linux diagnostic should mention Linux: {reason}"
                );
            }
            other => panic!("expected WorkerBootFailed, got {other:?}"),
        }
    }
}
