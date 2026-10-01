//! B2 (honest-limits): Firecracker API-socket request bodies.
//!
//! Firecracker exposes a small REST API over a Unix-domain socket;
//! starting a VM is a short series of PUTs that configure boot
//! source, drives, machine, vsock, and (optionally) network
//! interfaces, followed by one more PUT that issues the
//! `InstanceStart` action. See firecracker/docs/getting-started.md.
//!
//! This module ships the request builder: pure functions that
//! produce `ApiPut { path, body }` values from the provider's
//! config + per-VM parameters. The builder is cross-platform and
//! unit-tested on macOS. The actual UDS connect + send loop lives
//! behind `cfg(target_os = "linux")` and is invoked by `lib.rs`'s
//! `launch_vm`.

use std::path::{Path, PathBuf};

use serde::Serialize;
use thiserror::Error;

/// One PUT in a boot-sequence. The provider sends each in the
/// order returned by [`plan_boot_requests`] and stops on the first
/// error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiPut {
    pub path: String,
    pub body: Vec<u8>,
}

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("firecracker API: JSON encode failed: {0}")]
    Encode(#[from] serde_json::Error),
    #[error("firecracker API: {path} returned HTTP {status}: {reason}")]
    HttpStatus {
        path: String,
        status: u16,
        reason: String,
    },
    #[error("firecracker API: io on {path}: {reason}")]
    Io { path: String, reason: String },
    #[error("firecracker API: {0}")]
    Other(String),
}

#[derive(Debug, Clone, Serialize)]
pub struct BootSource<'a> {
    pub kernel_image_path: &'a str,
    /// Standard console on x86_64; `console=hvc0` on aarch64. The
    /// provider picks appropriately.
    pub boot_args: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Drive<'a> {
    pub drive_id: &'a str,
    pub path_on_host: &'a str,
    pub is_root_device: bool,
    pub is_read_only: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct MachineConfig {
    pub vcpu_count: u32,
    pub mem_size_mib: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub smt: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VsockConfig<'a> {
    pub guest_cid: u32,
    pub uds_path: &'a str,
    /// Firecracker's /vsock endpoint ignores this but prefers it
    /// present for forward-compat.
    pub vsock_id: &'a str,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetworkInterface<'a> {
    pub iface_id: &'a str,
    pub host_dev_name: &'a str,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstanceAction<'a> {
    pub action_type: &'a str,
}

/// B6 (honest-limits): `PATCH /vm` to a `Paused` state before
/// snapshotting. Firecracker refuses `PUT /snapshot/create` on a
/// running VM.
#[derive(Debug, Clone, Serialize)]
pub struct VmState<'a> {
    pub state: &'a str,
}

/// B6: body for `PUT /snapshot/create`.
#[derive(Debug, Clone, Serialize)]
pub struct SnapshotCreate<'a> {
    pub snapshot_path: &'a str,
    pub mem_file_path: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_type: Option<&'a str>,
}

/// B6: body for `PUT /snapshot/load`.
#[derive(Debug, Clone, Serialize)]
pub struct SnapshotLoad<'a> {
    pub snapshot_path: &'a str,
    pub mem_backend: SnapshotMemBackend<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_vm: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SnapshotMemBackend<'a> {
    pub backend_path: &'a str,
    pub backend_type: &'a str,
}

/// B6: plan the three-PUT sequence for creating a snapshot
/// (pause → create → optionally resume).
pub fn plan_snapshot_create(
    snapshot_path: &str,
    mem_file_path: &str,
    resume_after: bool,
) -> Result<Vec<ApiPut>, ApiError> {
    let mut out = Vec::with_capacity(3);
    out.push(ApiPut {
        path: "/vm".into(),
        body: serde_json::to_vec(&VmState { state: "Paused" })?,
    });
    out.push(ApiPut {
        path: "/snapshot/create".into(),
        body: serde_json::to_vec(&SnapshotCreate {
            snapshot_path,
            mem_file_path,
            snapshot_type: None,
        })?,
    });
    if resume_after {
        out.push(ApiPut {
            path: "/vm".into(),
            body: serde_json::to_vec(&VmState { state: "Resumed" })?,
        });
    }
    Ok(out)
}

/// B6: plan the two-PUT sequence for loading a snapshot into a
/// fresh Firecracker instance.
pub fn plan_snapshot_load(
    snapshot_path: &str,
    mem_file_path: &str,
    resume: bool,
) -> Result<Vec<ApiPut>, ApiError> {
    Ok(vec![ApiPut {
        path: "/snapshot/load".into(),
        body: serde_json::to_vec(&SnapshotLoad {
            snapshot_path,
            mem_backend: SnapshotMemBackend {
                backend_path: mem_file_path,
                backend_type: "File",
            },
            resume_vm: Some(resume),
        })?,
    }])
}

/// Static boot-plan input the provider has at `launch_vm` time.
#[derive(Debug, Clone)]
pub struct BootPlan {
    pub kernel_image: PathBuf,
    pub rootfs_overlay: PathBuf,
    pub vcpu_count: u32,
    pub memory_mib: u64,
    pub vsock_cid: u32,
    pub vsock_uds: PathBuf,
    /// Optional additional kernel boot args. The default includes
    /// `console=…` and `reboot=k panic=1 pci=off`.
    pub extra_boot_args: Option<String>,
    /// Optional tap device for policy-enforced networking. When
    /// None, the VM has no network interface (lo only).
    pub tap_device: Option<String>,
    /// Target CPU architecture — picks the console the kernel
    /// expects. Default: whatever the host happens to be.
    pub arch: TargetArch,
    /// B5: hex-encoded capability token the build-agent must
    /// present on handshake. Baked into kernel cmdline so the
    /// agent reads it from `/proc/cmdline`.
    pub capability_token_hex: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetArch {
    X86_64,
    Aarch64,
}

impl TargetArch {
    pub const HOST: TargetArch = {
        #[cfg(target_arch = "x86_64")]
        {
            TargetArch::X86_64
        }
        #[cfg(target_arch = "aarch64")]
        {
            TargetArch::Aarch64
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            TargetArch::X86_64
        }
    };

    fn console_arg(&self) -> &'static str {
        match self {
            TargetArch::X86_64 => "console=ttyS0",
            TargetArch::Aarch64 => "console=hvc0",
        }
    }
}

/// Build the ordered list of PUTs that configure + start a VM.
/// The provider sends them in sequence and stops on the first
/// error. Order follows Firecracker's documented startup sequence:
/// boot-source → drives → machine-config → (optional) network →
/// vsock → actions.
pub fn plan_boot_requests(plan: &BootPlan) -> Result<Vec<ApiPut>, ApiError> {
    let mut out = Vec::with_capacity(8);

    // 1) /boot-source
    let boot_args = {
        let mut s = String::new();
        s.push_str(plan.arch.console_arg());
        s.push_str(" reboot=k panic=1 pci=off");
        // Pass the capability token as a kernel cmdline token the
        // build-agent reads from /proc/cmdline.
        s.push_str(" wasmos.cap=");
        s.push_str(&plan.capability_token_hex);
        if let Some(extra) = &plan.extra_boot_args {
            if !extra.is_empty() {
                s.push(' ');
                s.push_str(extra);
            }
        }
        s
    };
    let kernel_s = path_to_str(&plan.kernel_image)?;
    out.push(ApiPut {
        path: "/boot-source".into(),
        body: serde_json::to_vec(&BootSource {
            kernel_image_path: kernel_s,
            boot_args,
        })?,
    });

    // 2) /drives/rootfs (RW; capabilities for workspace-dir mounts
    //    arrive on later slices).
    let rootfs_s = path_to_str(&plan.rootfs_overlay)?;
    out.push(ApiPut {
        path: "/drives/rootfs".into(),
        body: serde_json::to_vec(&Drive {
            drive_id: "rootfs",
            path_on_host: rootfs_s,
            is_root_device: true,
            is_read_only: false,
        })?,
    });

    // 3) /machine-config
    out.push(ApiPut {
        path: "/machine-config".into(),
        body: serde_json::to_vec(&MachineConfig {
            vcpu_count: plan.vcpu_count,
            mem_size_mib: plan.memory_mib,
            smt: None,
        })?,
    });

    // 4) optional /network-interfaces/eth0
    if let Some(tap) = &plan.tap_device {
        out.push(ApiPut {
            path: "/network-interfaces/eth0".into(),
            body: serde_json::to_vec(&NetworkInterface {
                iface_id: "eth0",
                host_dev_name: tap,
            })?,
        });
    }

    // 5) /vsock
    let uds_s = path_to_str(&plan.vsock_uds)?;
    out.push(ApiPut {
        path: "/vsock".into(),
        body: serde_json::to_vec(&VsockConfig {
            guest_cid: plan.vsock_cid,
            uds_path: uds_s,
            vsock_id: "root",
        })?,
    });

    // 6) /actions InstanceStart
    out.push(ApiPut {
        path: "/actions".into(),
        body: serde_json::to_vec(&InstanceAction {
            action_type: "InstanceStart",
        })?,
    });

    Ok(out)
}

fn path_to_str(p: &Path) -> Result<&str, ApiError> {
    p.to_str().ok_or_else(|| {
        ApiError::Other(format!("non-UTF8 path: {}", p.display()))
    })
}

/// Linux-only: send the planned PUT sequence against the given
/// Firecracker API socket. Each PUT must return 2xx; the first
/// non-2xx aborts and bubbles up as `ApiError::HttpStatus`.
///
/// On non-Linux, this errors immediately — the UDS connection
/// path uses `hyperlocal`-style libc sockets that are not
/// portable to macOS's launch workflow.
#[cfg(target_os = "linux")]
pub async fn send_boot_sequence(
    api_socket: &Path,
    puts: &[ApiPut],
) -> Result<(), ApiError> {
    use http::{Method, Request};
    use http_body_util::Full;
    use hyper::body::Bytes;
    use tokio::net::UnixStream;

    for put in puts {
        let stream = UnixStream::connect(api_socket).await.map_err(|e| {
            ApiError::Io {
                path: put.path.clone(),
                reason: format!("connect {}: {e}", api_socket.display()),
            }
        })?;
        let io = hyper_util::rt::TokioIo::new(stream);
        let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
            .await
            .map_err(|e| ApiError::Io {
                path: put.path.clone(),
                reason: format!("handshake: {e}"),
            })?;
        tokio::spawn(async move {
            if let Err(e) = conn.await {
                tracing::debug!("firecracker UDS connection ended: {e}");
            }
        });

        let req = Request::builder()
            .method(Method::PUT)
            .uri(&put.path)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .header("Host", "firecracker")
            .body(Full::new(Bytes::from(put.body.clone())))
            .map_err(|e| ApiError::Other(format!("request build: {e}")))?;

        let resp = sender.send_request(req).await.map_err(|e| ApiError::Io {
            path: put.path.clone(),
            reason: format!("send: {e}"),
        })?;

        let status = resp.status();
        if !status.is_success() {
            use http_body_util::BodyExt;
            let body = resp
                .into_body()
                .collect()
                .await
                .map(|c| c.to_bytes())
                .unwrap_or_default();
            let reason = String::from_utf8_lossy(&body).to_string();
            return Err(ApiError::HttpStatus {
                path: put.path.clone(),
                status: status.as_u16(),
                reason,
            });
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub async fn send_boot_sequence(
    _api_socket: &Path,
    _puts: &[ApiPut],
) -> Result<(), ApiError> {
    Err(ApiError::Other(
        "Firecracker API socket connect requires Linux; this platform has no VM to configure".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn plan() -> BootPlan {
        BootPlan {
            kernel_image: PathBuf::from("/var/lib/wasmos-fc/vmlinux"),
            rootfs_overlay: PathBuf::from("/var/lib/wasmos-fc/rootfs-7.ext4"),
            vcpu_count: 8,
            memory_mib: 16 * 1024,
            vsock_cid: 7,
            vsock_uds: PathBuf::from("/run/wasmos-fc/vsock-7.sock"),
            extra_boot_args: None,
            tap_device: None,
            arch: TargetArch::X86_64,
            capability_token_hex: "deadbeef".into(),
        }
    }

    fn body_as_json(put: &ApiPut) -> serde_json::Value {
        serde_json::from_slice(&put.body).unwrap()
    }

    #[test]
    fn plan_default_order() {
        let puts = plan_boot_requests(&plan()).unwrap();
        let paths: Vec<_> = puts.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "/boot-source",
                "/drives/rootfs",
                "/machine-config",
                "/vsock",
                "/actions",
            ]
        );
    }

    #[test]
    fn plan_with_tap_includes_eth0_before_vsock() {
        let mut p = plan();
        p.tap_device = Some("tap0".into());
        let puts = plan_boot_requests(&p).unwrap();
        let paths: Vec<_> = puts.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "/boot-source",
                "/drives/rootfs",
                "/machine-config",
                "/network-interfaces/eth0",
                "/vsock",
                "/actions",
            ]
        );
    }

    #[test]
    fn boot_source_carries_capability_token_in_cmdline() {
        let puts = plan_boot_requests(&plan()).unwrap();
        let body = body_as_json(&puts[0]);
        let args = body.get("boot_args").unwrap().as_str().unwrap();
        assert!(
            args.contains("wasmos.cap=deadbeef"),
            "cmdline should carry capability token: {args}"
        );
    }

    #[test]
    fn boot_source_console_matches_arch() {
        let mut p = plan();
        p.arch = TargetArch::Aarch64;
        let puts = plan_boot_requests(&p).unwrap();
        let body = body_as_json(&puts[0]);
        let args = body.get("boot_args").unwrap().as_str().unwrap();
        assert!(args.contains("console=hvc0"), "aarch64 should use hvc0: {args}");

        p.arch = TargetArch::X86_64;
        let puts = plan_boot_requests(&p).unwrap();
        let body = body_as_json(&puts[0]);
        let args = body.get("boot_args").unwrap().as_str().unwrap();
        assert!(args.contains("console=ttyS0"), "x86_64 should use ttyS0: {args}");
    }

    #[test]
    fn drive_body_fields() {
        let puts = plan_boot_requests(&plan()).unwrap();
        let drive = body_as_json(&puts[1]);
        assert_eq!(drive["drive_id"], "rootfs");
        assert_eq!(drive["is_root_device"], true);
        assert_eq!(drive["is_read_only"], false);
        assert!(drive["path_on_host"].as_str().unwrap().ends_with(".ext4"));
    }

    #[test]
    fn machine_config_resources() {
        let puts = plan_boot_requests(&plan()).unwrap();
        let machine = body_as_json(&puts[2]);
        assert_eq!(machine["vcpu_count"], 8);
        assert_eq!(machine["mem_size_mib"], 16 * 1024);
    }

    #[test]
    fn vsock_cid_matches_plan() {
        let puts = plan_boot_requests(&plan()).unwrap();
        // vsock is index 3 in default plan (no tap).
        let vsock = body_as_json(&puts[3]);
        assert_eq!(vsock["guest_cid"], 7);
        assert_eq!(vsock["uds_path"], "/run/wasmos-fc/vsock-7.sock");
    }

    #[test]
    fn actions_is_instance_start() {
        let puts = plan_boot_requests(&plan()).unwrap();
        let last = puts.last().unwrap();
        assert_eq!(last.path, "/actions");
        let body = body_as_json(last);
        assert_eq!(body["action_type"], "InstanceStart");
    }

    #[test]
    fn extra_boot_args_appended() {
        let mut p = plan();
        p.extra_boot_args = Some("quiet loglevel=1".into());
        let puts = plan_boot_requests(&p).unwrap();
        let body = body_as_json(&puts[0]);
        let args = body.get("boot_args").unwrap().as_str().unwrap();
        assert!(
            args.contains("quiet loglevel=1"),
            "extra args should land in cmdline: {args}"
        );
    }

    #[test]
    fn snapshot_create_plan_pauses_then_creates() {
        let puts =
            plan_snapshot_create("/snap/vm.state", "/snap/vm.mem", false).unwrap();
        let paths: Vec<_> = puts.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(paths, vec!["/vm", "/snapshot/create"]);
        let pause: serde_json::Value =
            serde_json::from_slice(&puts[0].body).unwrap();
        assert_eq!(pause["state"], "Paused");
        let create: serde_json::Value =
            serde_json::from_slice(&puts[1].body).unwrap();
        assert_eq!(create["snapshot_path"], "/snap/vm.state");
        assert_eq!(create["mem_file_path"], "/snap/vm.mem");
    }

    #[test]
    fn snapshot_create_plan_with_resume() {
        let puts =
            plan_snapshot_create("/snap/vm.state", "/snap/vm.mem", true).unwrap();
        let paths: Vec<_> = puts.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(paths, vec!["/vm", "/snapshot/create", "/vm"]);
        let resume: serde_json::Value =
            serde_json::from_slice(&puts[2].body).unwrap();
        assert_eq!(resume["state"], "Resumed");
    }

    #[test]
    fn snapshot_load_plan_targets_file_backend() {
        let puts = plan_snapshot_load("/snap/vm.state", "/snap/vm.mem", true).unwrap();
        assert_eq!(puts.len(), 1);
        assert_eq!(puts[0].path, "/snapshot/load");
        let body: serde_json::Value = serde_json::from_slice(&puts[0].body).unwrap();
        assert_eq!(body["snapshot_path"], "/snap/vm.state");
        assert_eq!(body["mem_backend"]["backend_type"], "File");
        assert_eq!(body["mem_backend"]["backend_path"], "/snap/vm.mem");
        assert_eq!(body["resume_vm"], true);
    }

    #[tokio::test]
    #[cfg(not(target_os = "linux"))]
    async fn send_boot_sequence_fails_on_non_linux() {
        let puts = plan_boot_requests(&plan()).unwrap();
        let err = send_boot_sequence(Path::new("/dev/null"), &puts)
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.to_lowercase().contains("linux"),
            "non-linux diagnostic should mention Linux: {msg}"
        );
    }
}
