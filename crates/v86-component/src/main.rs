#[allow(dead_code, unused_imports)]
mod boot;
#[allow(dead_code, unused_imports)]
mod control;
#[allow(dead_code, unused_imports)]
mod device;
mod initramfs;
#[allow(dead_code, unused_imports)]
mod profile;
#[allow(dead_code, unused_imports)]
mod state;
#[allow(dead_code, unused_imports)]
mod storage;
#[allow(dead_code, unused_imports)]
mod substrate;
#[allow(dead_code, unused_imports)]
mod trust;
mod substrate_bridge;
mod substrate_dispatch;
mod activation_analysis;
mod cli;
mod block_restore;
mod capture_contract;
mod hotset_policy;
mod kernel_config;
mod lazy_memory;
mod restore_surface;
mod restore_telemetry;
mod registry_client;
mod snapshot_artifact;
mod snapshot_provenance;
mod snapshot_registry;
mod snapshot_transport;
mod restore_timing;
#[allow(dead_code)]
mod v86_core_backend;

use v86_core::cpu::{cpu as v86cpu, global_pointers, memory};
use v86_devices::io as devio;

const GUEST_MEMORY_SIZE: u32 = 64 * 1024 * 1024;

const LINUX_CMDLINE: &str = "console=ttyS0 earlyprintk=serial,ttyS0,115200 panic=-1 devtmpfs.mount=1 maxcpus=1 nohz=off rcupdate.rcu_normal=1 rcupdate.rcu_cpu_stall_suppress=1";

// File paths (inside the guest's WASI preopen namespace).  Set via
// V86_* env vars; defaults assume the component is run with something
// like `wasmtime --dir=.::/` from the workspace root, so that
// `/assets/...` and `/vendor/...` both resolve.
const DEFAULT_BZIMAGE_PATH: &str = "/assets/p04-bzimage.bin";
const DEFAULT_BUSYBOX_PATH: &str = "/assets/busybox";
const DEFAULT_SEABIOS_PATH: &str = "/vendor/v86/bios/seabios.bin";
const DEFAULT_VGABIOS_PATH: &str = "/vendor/v86/bios/vgabios.bin";
const DEFAULT_OVMF_PATH: &str = "/assets/OVMF_CODE_IA32.fd";
const DEFAULT_UEFI_DISK_PATH: &str = "/assets/uefi_disk.img";
const DEFAULT_IPXE_SCRIPT_PATH: &str = "/assets/boot.ipxe";

/// Hand-assembled 512-byte MBR used as the default seabios-mode disk
/// when V86_DISK isn't set.  Prints "Booted from disk!\n" via QEMU
/// debug port 0xE9 and triggers a CF9 reset.  Real-mode, loaded by
/// SeaBIOS at 0x0000:0x7C00.
#[rustfmt::skip]
const DEFAULT_BOOT_SECTOR: &[u8] = &[
    0xBE, 0x15, 0x7C,         // mov si, 0x7C15
    0xAC,                      // lodsb
    0x84, 0xC0,               // test al, al
    0x74, 0x04,               // jz .done
    0xE6, 0xE9,               // out 0xE9, al
    0xEB, 0xF7,               // jmp .loop
    0xBA, 0xF9, 0x0C,         // mov dx, 0x0CF9
    0xB0, 0x06,               // mov al, 6
    0xEE,                      // out dx, al
    0xF4,                      // hlt
    0xEB, 0xFD,               // jmp $
];
const DEFAULT_BOOT_MSG: &[u8] = b"Booted from disk!\n";

/// 16-bit real-mode payload loaded at the reset vector (linear 0xFFFF0)
/// when `V86_MODE=test`. Writes "Hi\n" to QEMU debug port 0xE9 and then
/// triggers a hard reset via port 0xCF9 so the component exits cleanly.
/// Proves the interpreter + I/O loop can run user-authored guest code
/// without a BIOS in the way.
#[rustfmt::skip]
const TEST_PAYLOAD: &[u8] = &[
    0xB0, b'H',       // mov al, 'H'
    0xE6, 0xE9,       // out 0xE9, al
    0xB0, b'i',       // mov al, 'i'
    0xE6, 0xE9,       // out 0xE9, al
    0xB0, b'\n',      // mov al, '\n'
    0xE6, 0xE9,       // out 0xE9, al
    0xBA, 0xF9, 0x0C, // mov dx, 0x0CF9
    0xB0, 0x06,       // mov al, 0x06
    0xEE,             // out dx, al   → sets RESET_REQUESTED and in_hlt
];
const TEST_PAYLOAD_ADDR: u32 = 0xF_FFF0;

/// 16-bit real-mode PCI verification payload used by `V86_MODE=pcitest`.
/// Doesn't fit at the reset vector (44 bytes), so it lives at 0xF8000
/// and a 5-byte far jump at the reset vector hands control to it.
///
/// What it does:
///   * Sets CONFIG_ADDRESS to 0x80000000 (bus 0, dev 0, fn 0, reg 0).
///   * Reads CONFIG_DATA as a 32-bit dword.
///   * Streams the 4 bytes (LSB first) to port 0xE9, then a newline,
///     then triggers a CF9 reset.
///
/// pcitest mode registers a test PCI device whose first dword of config
/// space is the ASCII bytes "PCI!" (vendor 0x4350 = "PC", device 0x2149
/// = "I!"), so a successful run prints exactly:
///
///     PCI!
///
/// at the host stderr in well under a second.
#[rustfmt::skip]
const PCITEST_PAYLOAD: &[u8] = &[
    // Set CONFIG_ADDRESS = 0x80000000
    0xBA, 0xF8, 0x0C,                   // mov dx, 0x0CF8
    0x66, 0xB8, 0x00, 0x00, 0x00, 0x80, // mov eax, 0x80000000
    0x66, 0xEF,                         // out dx, eax    (32-bit)

    // Read 32-bit CONFIG_DATA
    0xBA, 0xFC, 0x0C,                   // mov dx, 0x0CFC
    0x66, 0xED,                         // in  eax, dx    (32-bit)

    // Print eax byte by byte to port 0xE9
    0xBA, 0xE9, 0x00,                   // mov dx, 0xE9
    0xEE,                                // out dx, al
    0x66, 0xC1, 0xE8, 0x08,             // shr eax, 8
    0xEE,                                // out dx, al
    0x66, 0xC1, 0xE8, 0x08,             // shr eax, 8
    0xEE,                                // out dx, al
    0x66, 0xC1, 0xE8, 0x08,             // shr eax, 8
    0xEE,                                // out dx, al
    0xB0, 0x0A,                         // mov al, '\n'
    0xEE,                                // out dx, al

    // Reset via port 0xCF9
    0xBA, 0xF9, 0x0C,                   // mov dx, 0x0CF9
    0xB0, 0x06,                         // mov al, 6
    0xEE,                                // out dx, al
];

/// 5-byte far jump installed at the reset vector for pcitest mode:
/// `jmp 0xF000:0x8000` → linear 0xF8000 (where PCITEST_PAYLOAD lives).
/// The payload load address is hardcoded inside the pcitest provider.
#[rustfmt::skip]
const PCITEST_RESET_JUMP: &[u8] = &[
    0xEA, 0x00, 0x80, 0x00, 0xF0,
];

/// Cap how long we let the guest run before giving up, so runaway execution
/// can't lock the whole component up. Each main_loop call is ~100k
/// instructions of interpreter work.  V86_MAX_CYCLES overrides this.
fn max_main_loop_cycles() -> u32 {
    std::env::var("V86_MAX_CYCLES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(200_000)
}

/// If the guest EIP doesn't advance for this many consecutive cycles we
/// treat it as truly wedged (not just running a long memset or waiting
/// on the PIT). PIT rollover is ~55 ms virtual; main_loop iterations are
/// short, so the guest can easily wait 100+ cycles between IRQs.
const STUCK_CYCLE_LIMIT: u32 = 2_000;

// ---- Experimental wasip3 async-lifted entry point ------------------
//
// Rust std's default `fn main` lowers to a synchronous
// `wasi:cli/run@0.2.6#run` export — a sync-lifted task that's
// forbidden from blocking on async imports (the canonical ABI
// rule that our `forward_udp_p3` hits).  To be able to
// `.await` `wasip3::sockets::types::UdpSocket::{send, receive}`,
// we need an *async-lifted* export.
//
// The `wasip3::cli::command::Guest` trait with
// `async fn run() -> Result<(), ()>` is exactly that — wit-bindgen
// wraps it in `start_task` at the entry point so the task runs as
// an async-lifted subtask, and the whole call chain below has the
// `waitable-set.wait` permission.
//
// This probe adds the async export *alongside* rust std's sync
// `main` to see (a) that the component still builds, (b) what
// export set wasmtime sees, and (c) whether `wasmtime run` picks
// the async one when `-S p3` is enabled.  The body intentionally
// does almost nothing — just calls an async wasi import to prove
// it works from this context — and then returns.
#[cfg(target_env = "p3")]
struct V86AsyncRun;

#[cfg(target_env = "p3")]
impl wasip3::exports::cli::run::Guest for V86AsyncRun {
    async fn run() -> Result<(), ()> {
        eprintln!("v86 wasip3: async-lifted run() entered — delegating to run_v86()");
        // Key bet: the canonical-ABI "cannot block a synchronous
        // task" rule is about the *task's* lift mode, not about
        // which function on the call stack is holding the
        // waitable-set.wait.  If that's right, a sync helper
        // called from an async-lifted task can still call
        // `block_on` / `waitable-set.wait` via the wasip3 crate
        // deep inside a synchronous port-I/O handler — because
        // the containing task is async-lifted.
        run_v86();
        Ok(())
    }
}

#[cfg(target_env = "p3")]
wasip3::cli::command::export!(V86AsyncRun);

fn main() {
    // Fallback sync entry point.  On the wasip3 branch,
    // wasmtime's `-S p3 -W component-model-async` picks the
    // async-lifted `wasi:cli/run@0.3` export above in preference
    // to this one, so this body normally doesn't run.  It's
    // kept so a wasip3-unaware wasmtime (or a plain
    // `wasmtime run` without `-S p3`) can still invoke the
    // component via the legacy sync `wasi:cli/run@0.2.6#run`.
    run_v86();
}

/// Per-profile-id device declarations for the Machine Profile
/// Component validator.  The control plane owns this table
/// because it's the layer that actually assembles the machine
/// — each `V86_MODE` arm decides which v86 devices get wired up
/// (PCI host bridge, NE2000, etc.) and therefore knows which
/// abstract [`profile::DeviceClass`]es that assembly satisfies.
fn devices_for_mode(mode: &str) -> Vec<profile::DeviceDecl> {
    use profile::{DeviceClass, DeviceDecl};

    // Every v86 machine has these core classes — the substrate
    // provides them regardless of mode.
    let mut out = vec![
        DeviceDecl::new("cpu", "v86-i686", vec![DeviceClass::CpuCore]),
        DeviceDecl::new("ram", "linear-mem", vec![DeviceClass::Memory]),
        DeviceDecl::new(
            "pic",
            "i8259-pair",
            vec![DeviceClass::InterruptController],
        ),
        DeviceDecl::new("pit", "i8253", vec![DeviceClass::Timer]),
        DeviceDecl::new("rtc", "mc146818", vec![DeviceClass::Rtc]),
    ];

    match mode {
        "test" => {
            // The smallest possible machine — test-payload-v1
            // only requires CpuCore + Memory; the core extras
            // above are silently ignored by the validator.
        }
        "pcitest" => {
            out.push(DeviceDecl::new(
                "pci-root",
                "pci-host",
                vec![DeviceClass::PciRoot],
            ));
        }
        "linux" => {
            out.push(DeviceDecl::new(
                "uart-com1",
                "uart-16550",
                vec![DeviceClass::Console],
            ));
            out.push(DeviceDecl::new(
                "ide0",
                "ide-piix3",
                vec![DeviceClass::BlockDevice],
            ));
            out.push(DeviceDecl::new(
                "pci-root",
                "pci-host",
                vec![DeviceClass::PciRoot],
            ));
            out.push(DeviceDecl::new(
                "ne2k",
                "ne2k-pci",
                vec![DeviceClass::NetworkDevice],
            ));
        }
        "seabios" => {
            out.push(DeviceDecl::new(
                "uart-com1",
                "uart-16550",
                vec![DeviceClass::Console],
            ));
            out.push(DeviceDecl::new(
                "ide0",
                "ide-piix3",
                vec![DeviceClass::BlockDevice],
            ));
            out.push(DeviceDecl::new("kbd", "i8042", vec![DeviceClass::Input]));
        }
        "ovmf" => {
            out.push(DeviceDecl::new(
                "uart-com1",
                "uart-16550",
                vec![DeviceClass::Console],
            ));
            out.push(DeviceDecl::new(
                "ide0",
                "ide-piix3",
                vec![DeviceClass::BlockDevice],
            ));
            out.push(DeviceDecl::new(
                "pci-root",
                "pci-host",
                vec![DeviceClass::PciRoot],
            ));
            out.push(DeviceDecl::new(
                "nvram",
                "ovmf-varstore",
                vec![DeviceClass::FirmwareVars],
            ));
            // Display + Input are deliberately omitted: our OVMF
            // path runs headless UEFI shell over serial and
            // uefi-pc-v1 has DegradedModeRules for both.
        }
        "netboot" => {
            out.push(DeviceDecl::new(
                "uart-com1",
                "uart-16550",
                vec![DeviceClass::Console],
            ));
            out.push(DeviceDecl::new(
                "ide0",
                "ide-piix3",
                vec![DeviceClass::BlockDevice],
            ));
            out.push(DeviceDecl::new(
                "pci-root",
                "pci-host",
                vec![DeviceClass::PciRoot],
            ));
            out.push(DeviceDecl::new(
                "ne2k",
                "ne2k-pci",
                vec![DeviceClass::NetworkDevice],
            ));
        }
        _ => {
            // Unknown mode — the BootRequest builder will fall
            // through to the default match arm and exit.
        }
    }

    out
}

/// Translate the mode's per-arm data into a declarative
/// [`control::MachineSpecification`] for the Phase 2–4 control
/// plane pipeline.
///
/// Every mode maps to a static `(profile_id, provider_id)` pair
/// that matches what the existing `BootRequest` builders for each
/// mode arm already use.  The device list is pulled from the same
/// `devices_for_mode` helper the boot manager's profile validator
/// consumes, so the lifecycle manager's validator sees identical
/// class coverage.  Artifacts stay empty — the `LifecycleManager`
/// is invoked via `launch_with_handoff` with a pre-built handoff,
/// so the plan builder's boot request is audit-only and doesn't
/// need to carry real artifact bytes.
fn build_lifecycle_spec(
    mode: &str,
    machine_id: &str,
    guest_memory_bytes: u64,
) -> control::MachineSpecification {
    let (profile_id, provider_id) = match mode {
        "test" => ("test-payload-v1", "test-payload-v1"),
        "pcitest" => ("pcitest-v1", "pcitest-v1"),
        "seabios" => ("legacy-pc-v1", "seabios-v1"),
        "linux" => ("linux-direct-v1", "linux-direct-v1"),
        "netboot" => ("netboot-v1", "ipxe-script-v1"),
        "ovmf" => ("uefi-pc-v1", "ovmf-ia32-v1"),
        // Fallback — every other mode lands on linux-direct for
        // the audit view.  The runtime path is still driven by
        // whatever the mode arm built manually.
        _ => ("linux-direct-v1", "linux-direct-v1"),
    };

    let mut spec = control::MachineSpecification::new(
        control::ProfileSelection::new(profile_id),
        control::BootSelection::new(provider_id),
    )
    .with_machine_id(machine_id)
    .with_guest_memory_bytes(guest_memory_bytes);

    for decl in devices_for_mode(mode) {
        spec = spec.with_device(control::DeviceSpec::new(
            decl.id.to_string(),
            decl.impl_kind.to_string(),
            decl.classes,
        ));
    }

    spec
}

fn run_v86() {
    install_panic_hook();
    v86_host_shim::link_all_stubs();

    // R3.0: CLI subcommand dispatch. Commands that don't need the
    // emulator initialized are handled here and return early.
    match cli::parse_args() {
        cli::Command::Resolve { name } => {
            cli::exec_resolve(&name);
            return;
        }
        cli::Command::Inspect { target } => {
            // Set env var so the existing inspect path runs below.
            cli::exec_inspect(&target);
        }
        cli::Command::Restore { target } => {
            // Set env var so the existing restore path runs below.
            cli::exec_restore(&target);
        }
        cli::Command::Publish { name, source } => {
            cli::exec_publish(&name, &source);
            return;
        }
        cli::Command::List => {
            cli::exec_list();
            return;
        }
        cli::Command::None => {
            // Fall through to env-var driven path.
        }
    }

    eprintln!(
        "v86 wasip2: allocating {} MiB of guest RAM",
        GUEST_MEMORY_SIZE >> 20,
    );
    memory::allocate_memory(GUEST_MEMORY_SIZE);

    unsafe {
        *global_pointers::memory_size = GUEST_MEMORY_SIZE;
    }

    v86_devices::init(GUEST_MEMORY_SIZE);

    let mut contract_registry = device::ContractRegistry::new();
    // Core devices present in every mode.
    register_core_contracts(&mut contract_registry);
    // Holds the NetworkDataPlane for the NE2000 when it is present.
    // Populated by attach_ne2k_contract in linux / netboot modes.
    let mut ne2k_data_plane: Option<Box<dyn device::NetworkDataPlane>> = None;

    let mode = std::env::var("V86_MODE").unwrap_or_else(|_| "seabios".to_string());
    eprintln!("v86 wasip2: V86_MODE={}", mode);

    // ---- Registry commands ----

    // V86_PUBLISH_SNAPSHOT=<name>:<source> publishes a snapshot alias.
    if let Ok(publish_ref) = std::env::var("V86_PUBLISH_SNAPSHOT") {
        let mut registry = snapshot_registry::SnapshotRegistry::open(
            &snapshot_registry::SnapshotRegistry::default_root(),
        );
        // Format: name:source (source is a path or URL to the snapshot)
        let parts: Vec<&str> = publish_ref.splitn(2, ':').collect();
        if parts.len() != 2 || parts[0].is_empty() {
            eprintln!("v86 registry: V86_PUBLISH_SNAPSHOT must be name:source");
            std::process::exit(1);
        }
        let (name, source) = (parts[0], parts[1]);

        // Load the snapshot to get its digest.
        let locator = snapshot_transport::SnapshotLocator::parse(source);
        let mut fetcher = snapshot_transport::SnapshotFetcher::new();
        match fetcher.open_snapshot(&locator) {
            Ok(artifact) => {
                let digest = &artifact.manifest.integrity.root;
                // R2.5: Sign if signer configured.
                let signer_id = std::env::var("V86_SIGNER_ID").ok();
                if let Some(ref signer) = signer_id {
                    registry.publish_signed(
                        name, digest, source, signer,
                        trust::types::SignatureAlgorithm::Ed25519,
                        "placeholder-signature", // Real crypto in future
                    ).unwrap();
                } else {
                    registry.publish(name, digest, source).unwrap();
                }
                eprintln!(
                    "v86 registry: published '{}' → {} (source: {})",
                    name, &digest[..30.min(digest.len())], source,
                );
                // R2.4: Remote publish if configured.
                if let Some(remote) = registry_client::from_env() {
                    match remote.publish(name, digest, source) {
                        Ok(()) => eprintln!("v86 registry: published to remote"),
                        Err(e) => eprintln!("v86 registry: remote publish failed: {}", e),
                    }
                }
            }
            Err(e) => {
                eprintln!("v86 registry: failed to load snapshot: {}", e);
                std::process::exit(1);
            }
        }
        return;
    }

    // V86_LIST_SNAPSHOTS=1 lists all registered snapshot aliases.
    if std::env::var("V86_LIST_SNAPSHOTS").is_ok() {
        let registry = snapshot_registry::SnapshotRegistry::open(
            &snapshot_registry::SnapshotRegistry::default_root(),
        );
        let aliases = registry.list();
        if aliases.is_empty() {
            eprintln!("v86 registry: (no snapshots published)");
        } else {
            eprintln!("v86 registry: {} published snapshots:", aliases.len());
            for (name, entry) in &aliases {
                eprintln!(
                    "  {} → {} (source: {})",
                    name,
                    &entry.digest[..30.min(entry.digest.len())],
                    entry.source,
                );
            }
        }
        // Also emit JSON to stdout.
        let json_list: Vec<serde_json::Value> = aliases.iter()
            .map(|(name, entry)| serde_json::json!({
                "name": name,
                "digest": entry.digest,
                "source": entry.source,
                "updated_at": entry.updated_at,
            }))
            .collect();
        println!("{}", serde_json::to_string_pretty(&json_list).unwrap_or_default());
        return;
    }

    // ---- Snapshot inspect ----
    // V86_INSPECT_SNAPSHOT=<path-or-url> prints snapshot metadata
    // and restore decision matrix, then exits.
    if let Ok(inspect_ref) = std::env::var("V86_INSPECT_SNAPSHOT") {
        let locator = snapshot_transport::SnapshotLocator::parse(&inspect_ref);
        let mut fetcher = snapshot_transport::SnapshotFetcher::new();
        match fetcher.open_snapshot(&locator) {
            Ok(artifact) => {
                let meta = artifact.metadata();
                let decision = artifact.restore_decision();
                let provenance = snapshot_provenance::SnapshotProvenance::load(
                    &artifact.snapshot_dir,
                );

                eprintln!("=== Snapshot Inspection ===");
                eprintln!();
                eprintln!("{}", meta.summary());
                eprintln!();
                eprintln!("--- Provenance ---");
                eprintln!("{}", provenance.summary());
                eprintln!();
                eprintln!("--- Restore Decision ---");
                eprintln!("{}", decision.summary());
                eprintln!();

                if locator.is_remote() {
                    snapshot_transport::print_transport_banner(
                        &locator, &fetcher, "inspect (metadata only)",
                    );
                }

                let output = serde_json::json!({
                    "metadata": meta,
                    "provenance": provenance,
                    "restore_decision": decision,
                });
                println!("{}", serde_json::to_string_pretty(&output).unwrap_or_default());
            }
            Err(e) => eprintln!("v86 inspect: error: {}", e),
        }
        return;
    }

    // ---- Snapshot restore fast-path ----
    // V86_RESTORE_SNAPSHOT=machine-id/snapshot-id skips the entire boot
    // provider / lifecycle setup and restores CPU + memory + device state
    // from a previously captured disk snapshot.  This is the S0.2 restore
    // fidelity gate path — a restored machine must be indistinguishable
    // from the pre-snapshot machine.
    if let Ok(restore_ref) = std::env::var("V86_RESTORE_SNAPSHOT") {
        let mut timer = restore_timing::RestoreTimer::new();

        timer.begin("env-resolve");

        // R2.3: Resolve snapshot reference — URL, local path, or registry name.
        let default_snapshot_root = std::env::var("V86_SNAPSHOT_DIR")
            .unwrap_or_else(|_| "/snapshots".into());
        let mut registry = snapshot_registry::SnapshotRegistry::open(
            &snapshot_registry::SnapshotRegistry::default_root(),
        );
        let remote_reg = registry_client::from_env();
        let resolved = snapshot_registry::resolve_snapshot_ref(
            &restore_ref,
            &default_snapshot_root,
            &mut registry,
            remote_reg.as_ref(),
        );

        let mut transport_fetcher: Option<snapshot_transport::SnapshotFetcher> = None;
        let (snapshot_root, restore_machine_id_owned, restore_snapshot_id_owned);

        match resolved {
            Ok(snapshot_registry::ResolvedRef::Locator(locator)) => {
                // URL or file locator — materialize via transport.
                eprintln!("v86 wasip2: restore from {}", locator.source_label());
                let mut fetcher = snapshot_transport::SnapshotFetcher::new();

                timer.begin("transport-materialize");
                let cache_root = snapshot_transport::SnapshotCache::default_root()
                    .parent()
                    .unwrap_or(std::path::Path::new("/tmp"))
                    .join("materialized");
                match fetcher.materialize_snapshot(&locator, &cache_root) {
                    Ok(local_dir) => {
                        let snap_id = local_dir.file_name()
                            .unwrap_or_default().to_string_lossy().to_string();
                        let machine_id = local_dir.parent()
                            .and_then(|p| p.file_name())
                            .unwrap_or_default().to_string_lossy().to_string();
                        snapshot_root = cache_root.to_string_lossy().to_string();
                        restore_machine_id_owned = machine_id;
                        restore_snapshot_id_owned = snap_id;
                        snapshot_transport::print_transport_banner(
                            &locator, &fetcher, "full snapshot",
                        );
                        transport_fetcher = Some(fetcher);
                    }
                    Err(e) => {
                        eprintln!("v86 wasip2: materialize failed: {}", e);
                        std::process::exit(1);
                    }
                }
                timer.end();
            }
            Ok(snapshot_registry::ResolvedRef::LocalPath {
                snapshot_root: sr,
                machine_id,
                snapshot_id,
            }) => {
                snapshot_root = sr;
                restore_machine_id_owned = machine_id;
                restore_snapshot_id_owned = snapshot_id;
                eprintln!(
                    "v86 wasip2: restoring from snapshot {}/{}",
                    restore_machine_id_owned, restore_snapshot_id_owned,
                );
            }
            Err(e) => {
                eprintln!("v86 wasip2: {}", e);
                std::process::exit(1);
            }
        }

        let restore_machine_id = restore_machine_id_owned.as_str();
        let restore_snapshot_id = restore_snapshot_id_owned.as_str();
        let disk_mgr = trust::DiskSnapshotManager::new(&snapshot_root);
        timer.end();

        // R2.1: Load provenance and resolve effective restore mode.
        let snap_dir = std::path::PathBuf::from(&snapshot_root)
            .join(restore_machine_id)
            .join(restore_snapshot_id);
        let provenance = snapshot_provenance::SnapshotProvenance::load(&snap_dir);
        let requested_mode = restore_surface::RestoreMode::from_env();
        let (restore_mode, provenance_warning) =
            snapshot_provenance::resolve_restore_mode(requested_mode, &provenance);
        if let Some(ref warning) = provenance_warning {
            eprintln!("v86 restore: {}", warning);
        }
        let manifest_for_banner: Option<trust::snapshot_format::SnapshotManifest> =
            std::fs::read_to_string(snap_dir.join("manifest.json"))
                .ok()
                .and_then(|json| serde_json::from_str(&json).ok());

        if let Some(ref m) = manifest_for_banner {
            let non_zero = m.segments.memory.iter()
                .filter(|s| !s.path.is_empty())
                .count() as u32;
            let zero = m.segments.memory.iter()
                .filter(|s| s.path.is_empty() && s.sha256.is_empty())
                .count() as u32;
            let digest_alg = m.segments.memory.iter()
                .find(|s| !s.sha256.is_empty())
                .and_then(|s| trust::types::DigestAlgorithm::from_digest_prefix(&s.sha256))
                .map_or("unknown".to_string(), |a| a.as_str().to_string());

            let info = restore_surface::SnapshotInfo {
                snapshot_ref: restore_ref.clone(),
                capture_class: m.flags.capture_class.clone(),
                activation_safe: m.flags.activation_safe,
                paging_enabled: m.flags.capture_class == "shell-ready",
                digest_algorithm: digest_alg,
                memory_chunks: non_zero,
                zero_chunks: zero,
                memory_bytes: m.machine_shape.memory_bytes,
                provenance_summary: provenance.summary(),
            };
            restore_surface::print_restore_banner(&info, restore_mode);
        }

        // Activation-first verification.
        timer.begin("verify-activation-set");
        match disk_mgr.verify_activation_set(restore_machine_id, restore_snapshot_id) {
            Ok(report) if report.valid => {}
            Ok(report) => {
                eprintln!("v86 restore: ACTIVATION VERIFICATION FAILURE:");
                for m in &report.mismatches {
                    eprintln!("  {}", m);
                }
                std::process::exit(1);
            }
            Err(e) => {
                eprintln!("v86 wasip2: activation verify failed: {}", e);
                std::process::exit(1);
            }
        }
        timer.end();

        // Select hot-set policies (configurable via env for A/B comparison).
        let mem_policy = std::env::var("V86_HOTSET_MEMORY")
            .ok()
            .and_then(|s| hotset_policy::MemoryHotSetPolicy::from_name(&s))
            .unwrap_or(hotset_policy::MemoryHotSetPolicy::CpuState);
        let blk_policy = std::env::var("V86_HOTSET_BLOCK")
            .ok()
            .and_then(|s| hotset_policy::BlockHotSetPolicy::from_name(&s))
            .unwrap_or(hotset_policy::BlockHotSetPolicy::BootMetadata);
        eprintln!(
            "v86 wasip2: hot-set policies — memory={} block={}",
            mem_policy.name(), blk_policy.name(),
        );

        // Restore CPU + memory + all device state (timed internally).
        let mut cmos_l = trust::device_wrappers::CmosSnapshotAdapter;
        let mut pit_l = trust::device_wrappers::PitSnapshotAdapter;
        let mut uart_l = trust::device_wrappers::UartSnapshotAdapter;
        let mut pci_l = trust::device_wrappers::PciSnapshotAdapter;
        let mut ide_l = trust::device_wrappers::IdeSnapshotAdapter;
        let mut ne2k_l = trust::device_wrappers::Ne2kSnapshotAdapter;
        let mut pic_l = trust::device_wrappers::PicSnapshotAdapter;
        let mut loader_refs: Vec<&mut dyn trust::DeviceSnapshotLoader> = vec![
            &mut cmos_l, &mut pit_l, &mut uart_l,
            &mut pci_l, &mut ide_l, &mut ne2k_l,
            &mut pic_l,
        ];
        let restore_result = unsafe {
            disk_mgr.restore_snapshot_timed(
                restore_machine_id,
                restore_snapshot_id,
                &mut loader_refs,
                &mut timer,
                mem_policy,
                blk_policy,
            )
        };
        let (mut mem_provider, mut block_provider) = match restore_result {
            Ok((m, mem_prov, blk_prov)) => {
                eprintln!(
                    "v86 wasip2: restored — {} vCPU, {} MiB RAM, {} devices",
                    m.machine_shape.vcpu_count,
                    m.machine_shape.memory_bytes >> 20,
                    m.machine_shape.devices.len(),
                );
                // (capture class and activation-safe shown in restore banner)
                (mem_prov, blk_prov)
            }
            Err(e) => {
                eprintln!("v86 wasip2: restore failed: {}", e);
                std::process::exit(1);
            }
        };

        // Mark T0 chunks as activation-verified (they were covered
        // by the activation manifest's memory_state.digest).
        mem_provider.mark_activation_verified();

        // Initialize restore telemetry.
        let mem_total = mem_provider.tier_counts();
        let blk_total = block_provider.as_ref().map_or(0, |p| {
            p.pending_count() + if p.is_fully_hydrated() { 0 } else { 0 }
        });
        let mut telemetry = restore_telemetry::RestoreTelemetry::new(
            mem_total.0 + mem_total.1 + mem_total.2 + mem_total.3,
            block_provider.as_ref().map_or(0, |_| blk_total),
        );
        telemetry.memory_policy = mem_policy.name().into();
        telemetry.block_policy = blk_policy.name().into();
        // Record prefetch stats from the providers.
        let (t0, t1, _t2, zero) = mem_provider.tier_counts();
        // T0+T1 were prefetched, zero were zero-filled.
        // Count how many T0+T1 are already loaded (non-pending).
        let mem_prefetched = mem_total.0 + mem_total.1 + mem_total.2 + mem_total.3
            - mem_provider.pending_count() - zero;
        for _ in 0..mem_prefetched {
            telemetry.memory.record_fetch(
                restore_telemetry::FetchContext::Prefetch,
                restore_telemetry::ProviderSource::Current,
                // Approximate: 1 MiB per chunk.
                1024 * 1024,
            );
        }
        telemetry.memory.record_zero_fills(zero);
        telemetry.memory.transition_to(
            restore_telemetry::HydrationState::MinimallyResumable,
        );
        if mem_provider.pending_count() == 0 {
            telemetry.memory.transition_to(
                restore_telemetry::HydrationState::FullyHydrated,
            );
        } else {
            telemetry.memory.transition_to(
                restore_telemetry::HydrationState::OperationallyWarm,
            );
        }

        if let Some(ref provider) = block_provider {
            let blk_loaded = telemetry.block.total_chunks - provider.pending_count();
            for _ in 0..blk_loaded {
                telemetry.block.record_fetch(
                    restore_telemetry::FetchContext::Prefetch,
                    restore_telemetry::ProviderSource::Current,
                    64 * 1024,
                );
            }
            telemetry.block.transition_to(
                restore_telemetry::HydrationState::MinimallyResumable,
            );
        }

        // Reset the virtual clock to match the instruction counter
        // from the snapshot.  Without this, the PIT timer's
        // start_time_ms (set during boot) is unreachable because
        // the clock starts at 0 after restore.
        timer.begin("clock-reset");
        // P0.4.2: Skip clock reset to avoid timer discontinuity.
        // The PIT start_time stays from the snapshot. The clock
        // starts fresh at 0, so the PIT won't fire until enough
        // virtual time accumulates from now. This prevents stale
        // timer callbacks from firing immediately after restore.
        // v86_devices::clock::reset_from_pit();
        timer.end();

        timer.begin("stdin-setup");
        set_stdin_nonblocking();
        timer.end();

        // P0.2: Post-restore wake diagnostics.
        unsafe {
            use v86_core::cpu::pic;
            let flags_val = *global_pointers::flags;
            let if_enabled = flags_val & 0x200 != 0; // FLAG_INTERRUPT
            let in_hlt_val = *global_pointers::in_hlt;
            eprintln!("v86 wake-diag: FLAGS={:#010x} IF={} in_hlt={}", flags_val, if_enabled, in_hlt_val);
            eprintln!(
                "v86 wake-diag: PIC master IRR={:#04x} IMR={:#04x} ISR={:#04x}",
                pic::diag_master_irr(), pic::diag_master_imr(), pic::diag_master_isr(),
            );
            eprintln!(
                "v86 wake-diag: PIC slave  IRR={:#04x} IMR={:#04x} ISR={:#04x}",
                pic::diag_slave_irr(), pic::diag_slave_imr(), pic::diag_slave_isr(),
            );

            // P0.4a: Dump IDT entry for vector 0x20 (timer) to check
            // if the handler address is valid.
            let idtr_off = *global_pointers::idtr_offset as u32;
            let idtr_size = *global_pointers::idtr_size as u32;
            // Read IDT entry via translate_address (paging-aware)
            if idtr_size >= 8 * 0x21 {
                // Vector 0x20 = PIT timer interrupt (IRQ0 + PIC base 0x20)
                for vec in [0x20u32, 0x24, 0x00, 0x0E] { // timer, UART, divide-by-zero, page fault
                    let entry_addr = idtr_off.wrapping_add(vec * 8);
                    let phys = v86cpu::translate_address_system_read(entry_addr as i32);
                    match phys {
                        Ok(pa) => {
                            let ptr = memory::mem8.add(pa as usize);
                            let lo = std::ptr::read_unaligned(ptr as *const u32);
                            let hi = std::ptr::read_unaligned(ptr.add(4) as *const u32);
                            let handler = (lo & 0xFFFF) | (hi & 0xFFFF0000);
                            let selector = (lo >> 16) & 0xFFFF;
                            let present = (hi >> 15) & 1;
                            eprintln!(
                                "v86 wake-diag: IDT[{:#04x}] handler={:#010x} sel={:#06x} present={}",
                                vec, handler, selector, present,
                            );
                        }
                        Err(_) => {
                            eprintln!("v86 wake-diag: IDT[{:#04x}] translate failed", vec);
                        }
                    }
                }
            }
        }

        // R0.2c: Activation set ground truth analysis.
        let census = unsafe { activation_analysis::analyze_activation_set() };
        census.report();

        // Skip boot — go straight to the run loop.
        // R1.1: Print structured restore summary.
        {
            // Find the verify and hydrate span times.
            let verify_us = timer.spans().iter()
                .filter(|s| s.name == "verify-activation-set")
                .map(|s| s.duration_us)
                .sum::<u64>();
            let hydrate_us = timer.spans().iter()
                .filter(|s| s.name == "hot-page-prefetch")
                .map(|s| s.duration_us)
                .sum::<u64>();

            restore_surface::print_restore_summary(
                timer.wall_elapsed_us(),
                timer.total_bytes(),
                verify_us,
                hydrate_us,
                restore_mode,
                false,
            );

            // Detailed span report (always emitted for audit/debug).
            timer.report();
        }

        // Run loop for restored machine.  Uses the same cycle limit
        // as the main boot path but defaults to u32::MAX (effectively
        // unlimited) so Linux has time to boot and the guest runs
        // until reset/shutdown.
        let restore_max = std::env::var("V86_MAX_CYCLES")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(u32::MAX);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            let mut last_ip: i32 = -1;
            let mut last_insns: u32 = 0;
            let mut stuck_cycles: u32 = 0;
            let mut hydration_done = mem_provider.is_fully_hydrated();
            let mut hydration_batches: u32 = 0;
            let mut hydration_bytes: u64 = 0;
            let mut block_hydration_done = block_provider.as_ref()
                .map_or(true, |p| p.is_fully_hydrated());
            let mut block_batches: u32 = 0;
            let mut block_bytes: u64 = 0;
            let mut access_trace = activation_analysis::RuntimeAccessTrace::new(200);

            // R0.6: post-resume stall surface profiling.
            let resume_wall = std::time::Instant::now();
            let mut prev_in_hlt = false;
            let mut hlt_enter_count: u32 = 0;
            let mut hlt_exit_count: u32 = 0;
            let mut active_cycles: u32 = 0;
            let mut hlt_cycles: u32 = 0;
            let mut first_hlt_cycle: Option<u32> = None;
            let mut hydration_events: Vec<(u32, u32, u64)> = Vec::new(); // (cycle, chunks, bytes)
            let mut profiling_done = false;
            // R1.2: deferred verification state.
            let mut verify_done = mem_provider.is_fully_verified();
            let mut verify_batches: u32 = 0;
            let mut verify_chunks: u32 = 0;
            let verify_start = std::time::Instant::now();
            const PROFILE_CYCLES: u32 = 10_000;

            // P0.4a: Timer suppression window after restore.
            // V86_TIMER_SUPPRESS_CYCLES=N suppresses ALL timer ticks
            // (including inside main_loop's run_hardware_timers) for
            // the first N cycles. Tests if timer IRQ is causing the
            // post-restore crash.
            let timer_suppress: u32 = std::env::var("V86_TIMER_SUPPRESS_CYCLES")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            if timer_suppress > 0 {
                eprintln!(
                    "v86 restore: timer suppression active for {} cycles (global)",
                    timer_suppress,
                );
                v86_devices::suppress_timers(true);
            }

            for cycle in 0..restore_max {
                // Unsuppress timers after the suppression window.
                if timer_suppress > 0 && cycle as u32 == timer_suppress {
                    v86_devices::suppress_timers(false);
                    eprintln!("v86 restore: timer suppression ended at cycle {}", cycle);
                }
                for _ in 0..50 {
                    v86_devices::clock::now_ms();
                }
                v86cpu::main_loop();
                v86_devices::pit::tick(
                    v86_devices::clock::now_ms(),
                );
                v86_devices::uart::tick();
                v86_devices::tick_virtio(memory::mem8);

                // Capture and print guest serial output.
                let tx_bytes = v86_devices::uart::take_tx_log();
                if !tx_bytes.is_empty() {
                    // Write guest output to stdout (not stderr).
                    let _ = std::io::Write::write_all(
                        &mut std::io::stdout(),
                        &tx_bytes,
                    );
                }

                // Deliver stdin to UART and wake guest immediately.
                // P1.1b: After push_rx sets the UART IRQ in the PIC,
                // call handle_irqs to deliver it to the CPU now.
                // Then run main_loop again so the CPU can execute the
                // interrupt handler immediately instead of waiting for
                // the next cycle's main_loop call.
                let was_in_hlt = *global_pointers::in_hlt;
                poll_stdin();
                if !v86_devices::timers_suppressed() {
                    v86cpu::handle_irqs();
                }
                if was_in_hlt && !*global_pointers::in_hlt {
                    // CPU was woken by input — log and run immediately.
                    static WAKE_LOG: std::sync::atomic::AtomicBool =
                        std::sync::atomic::AtomicBool::new(false);
                    if !WAKE_LOG.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        eprintln!("v86 wake: input-triggered HLT exit");
                    }
                    v86cpu::main_loop();
                }
                // Also inject a newline early to prompt the shell.
                if cycle == 100 || cycle == 1000 {
                    v86_devices::uart::push_rx(b"\n");
                }

                // Background memory hydration: load cold pages
                // during HLT idle windows when the guest is waiting
                // for interrupts.  This amortizes the remaining
                // memory restore cost across idle time.
                let in_hlt = *global_pointers::in_hlt;

                // R0.6: track HLT transitions and execution phases.
                if !profiling_done && (cycle as u32) < PROFILE_CYCLES {
                    if in_hlt {
                        hlt_cycles += 1;
                        if !prev_in_hlt {
                            hlt_enter_count += 1;
                            if first_hlt_cycle.is_none() {
                                first_hlt_cycle = Some(cycle as u32);
                            }
                        }
                    } else {
                        active_cycles += 1;
                        if prev_in_hlt {
                            hlt_exit_count += 1;
                        }
                    }
                    prev_in_hlt = in_hlt;
                } else if !profiling_done {
                    profiling_done = true;
                    let wall_ms = resume_wall.elapsed().as_micros() as f64 / 1000.0;
                    let pending = mem_provider.pending_count();
                    eprintln!("v86 post-resume: === Post-Resume Profile ({} cycles, {:.1}ms) ===", PROFILE_CYCLES, wall_ms);
                    eprintln!("v86 post-resume: active cycles: {} ({:.1}%)", active_cycles, active_cycles as f64 / PROFILE_CYCLES as f64 * 100.0);
                    eprintln!("v86 post-resume: HLT cycles: {} ({:.1}%)", hlt_cycles, hlt_cycles as f64 / PROFILE_CYCLES as f64 * 100.0);
                    eprintln!("v86 post-resume: HLT enter: {} exits: {}", hlt_enter_count, hlt_exit_count);
                    if let Some(fc) = first_hlt_cycle {
                        eprintln!("v86 post-resume: first HLT at cycle {}", fc);
                    }
                    eprintln!("v86 post-resume: hydration events: {}", hydration_events.len());
                    for (i, &(cy, chunks, bytes)) in hydration_events.iter().enumerate() {
                        eprintln!("v86 post-resume:   [{:2}] cycle={:5} chunks={} bytes={}", i, cy, chunks, bytes);
                    }
                    eprintln!("v86 post-resume: memory pending after profile: {}", pending);
                    eprintln!("v86 post-resume: === end ===");
                }

                if !hydration_done && in_hlt {
                    match mem_provider.hydrate_next_batch() {
                        Ok(Some(report)) => {
                            hydration_batches += 1;
                            hydration_bytes += report.bytes_loaded;
                            if !profiling_done {
                                hydration_events.push((cycle as u32, report.chunks_loaded, report.bytes_loaded));
                            }
                            for _ in 0..report.chunks_loaded {
                                telemetry.memory.record_fetch(
                                    restore_telemetry::FetchContext::HltIdle,
                                    restore_telemetry::ProviderSource::Current,
                                    report.bytes_loaded as u64 / report.chunks_loaded.max(1) as u64,
                                );
                            }
                            if mem_provider.is_fully_hydrated() {
                                hydration_done = true;
                                telemetry.memory.transition_to(
                                    restore_telemetry::HydrationState::FullyHydrated,
                                );
                                eprintln!(
                                    "v86 restore: memory hydration complete — {} batches, {} bytes",
                                    hydration_batches, hydration_bytes,
                                );
                            }
                        }
                        Ok(None) => {
                            hydration_done = true;
                            telemetry.memory.transition_to(
                                restore_telemetry::HydrationState::FullyHydrated,
                            );
                        }
                        Err(e) => {
                            eprintln!(
                                "v86 restore: memory hydration error: {}",
                                e,
                            );
                            hydration_done = true;
                            if mem_provider.is_tainted() {
                                eprintln!(
                                    "v86 restore: FAIL-STOP — machine tainted by verification failure"
                                );
                                break;
                            }
                        }
                    }
                }

                // Background block hydration: load cold storage
                // chunks during HLT idle.
                if !block_hydration_done && in_hlt {
                    if let Some(ref mut provider) = block_provider {
                        match provider.hydrate_next_batch() {
                            Ok(Some(report)) => {
                                block_batches += 1;
                                block_bytes += report.bytes_loaded;
                                for _ in 0..report.chunks_loaded {
                                    telemetry.block.record_fetch(
                                        restore_telemetry::FetchContext::HltIdle,
                                        restore_telemetry::ProviderSource::Current,
                                        report.bytes_loaded as u64 / report.chunks_loaded.max(1) as u64,
                                    );
                                }
                                if provider.is_fully_hydrated() {
                                    block_hydration_done = true;
                                    telemetry.block.transition_to(
                                        restore_telemetry::HydrationState::FullyHydrated,
                                    );
                                    eprintln!(
                                        "v86 restore: block hydration complete — {} batches, {} bytes",
                                        block_batches, block_bytes,
                                    );
                                } else {
                                    telemetry.block.transition_to(
                                        restore_telemetry::HydrationState::OperationallyWarm,
                                    );
                                }
                            }
                            Ok(None) => {
                                block_hydration_done = true;
                                telemetry.block.transition_to(
                                    restore_telemetry::HydrationState::FullyHydrated,
                                );
                            }
                            Err(e) => {
                                eprintln!(
                                    "v86 restore: block hydration error: {}",
                                    e,
                                );
                                block_hydration_done = true;
                            }
                        }
                    }
                }

                // R1.2: deferred verification — hash loaded chunks
                // in guest RAM during HLT idle. Fail-stop on mismatch.
                if !verify_done && in_hlt {
                    let verified = mem_provider.verify_next_batch();
                    if verified > 0 {
                        verify_batches += 1;
                        verify_chunks += verified;
                    }
                    if mem_provider.is_tainted() {
                        eprintln!(
                            "v86 restore: FAIL-STOP — deferred verification failed"
                        );
                        break;
                    }
                    if mem_provider.is_fully_verified() {
                        verify_done = true;
                        let verify_ms = verify_start.elapsed().as_micros() as f64 / 1000.0;
                        eprintln!(
                            "v86 restore: deferred verification complete — {} chunks in {} batches ({:.1}ms)",
                            verify_chunks, verify_batches, verify_ms,
                        );
                    }
                }

                let ip = *global_pointers::instruction_pointer;
                let insns = *global_pointers::instruction_counter;

                // R0.2c: record EIP for temporal access trace.
                if !access_trace.is_full() {
                    access_trace.record(cycle as u32, ip as u64);
                    if access_trace.is_full() {
                        access_trace.report();
                    }
                }

                // Stuck detection — but skip HLT (normal idle).
                // The guest HLTs waiting for PIT/UART interrupts;
                // that's not a wedge, it's the idle loop.
                if ip == last_ip && insns == last_insns && !in_hlt {
                    stuck_cycles += 1;
                    if stuck_cycles >= STUCK_CYCLE_LIMIT {
                        eprintln!(
                            "v86 wasip2: [restore] wedge detected at EIP={:#010x} — stopping",
                            ip,
                        );
                        break;
                    }
                } else {
                    stuck_cycles = 0;
                }
                last_ip = ip;
                last_insns = insns;
            }
        }));

        match result {
            Ok(()) => eprintln!("v86 wasip2: restored machine exited normally"),
            Err(e) => {
                if let Some(s) = e.downcast_ref::<&str>() {
                    eprintln!("v86 wasip2: restored machine panicked: {}", s);
                } else {
                    eprintln!("v86 wasip2: restored machine panicked (unknown)");
                }
            }
        }

        // Emit restore telemetry report.
        telemetry.report();
        return;
    }

    // Put stdin into non-blocking mode so poll_stdin() between main_loop
    // iterations can drain any waiting bytes without stalling the CPU.
    set_stdin_nonblocking();

    // Guest ROM / image paths, resolved lazily per mode.
    let bzimage_path = env_or("V86_BZIMAGE", DEFAULT_BZIMAGE_PATH);
    let busybox_path = env_or("V86_BUSYBOX", DEFAULT_BUSYBOX_PATH);
    let seabios_path = env_or("V86_SEABIOS", DEFAULT_SEABIOS_PATH);
    let vgabios_path = env_or("V86_VGABIOS", DEFAULT_VGABIOS_PATH);
    let disk_path = std::env::var("V86_DISK").ok();
    // linux and netboot both land in the linux-direct provider and
    // don't need the legacy real-mode reset trampoline that the
    // seabios / test / pcitest modes rely on.
    let skip_reset_log = mode == "linux" || mode == "netboot";

    // Collected by every mode arm that runs a boot provider.  The
    // handoff flows through substrate validation (see below) before
    // being applied to v86-core's globals — so a provider that
    // places a memory segment outside the declared resource map is
    // caught at instantiate time instead of silently corrupting
    // guest memory.
    #[allow(unused_assignments)]
    let mut boot_handoff: Option<boot::BootHandoff> = None;

    match mode.as_str() {
        "romtest" => {
            // Substrate smoke test for the firmware-window path.  Installs
            // a tiny ROM blob above RAM via the v86-core API and verifies
            // every canonical memory helper routes through the new
            // dispatch arm.  Exits cleanly without running main_loop —
            // this doesn't exercise instruction fetch from ROM (that
            // arrives with the OVMF provider) but does prove the read /
            // write / install / clear plumbing works end-to-end in a
            // running wasip2 component.
            const ROM_BASE: u32 = 0xFFE00000;
            let rom_bytes: Vec<u8> = b"Hello, ROM!\n".to_vec();
            let rom_len = rom_bytes.len() as u32;

            eprintln!(
                "v86 wasip2: romtest — installing {} bytes at 0x{:08x}",
                rom_len, ROM_BASE,
            );
            memory::install_firmware_window(ROM_BASE, rom_bytes.clone(), false);

            // Range predicate.
            assert!(memory::in_firmware_window(ROM_BASE));
            assert!(memory::in_firmware_window(ROM_BASE + rom_len - 1));
            assert!(!memory::in_firmware_window(ROM_BASE + rom_len));
            assert!(!memory::in_firmware_window(ROM_BASE - 1));
            assert!(!memory::in_firmware_window(0));

            // Byte-by-byte read through canonical read8.
            let mut read_back = Vec::with_capacity(rom_len as usize);
            for i in 0..rom_len {
                read_back.push(memory::read8(ROM_BASE + i) as u8);
            }
            eprintln!(
                "v86 wasip2: romtest — read8 returned {:?}",
                std::str::from_utf8(&read_back).unwrap(),
            );
            assert_eq!(read_back, rom_bytes);

            // read16 / read32s — confirm multi-byte dispatch.
            let r16 = memory::read16(ROM_BASE) as u16;
            assert_eq!(r16, u16::from_le_bytes([b'H', b'e']));
            let r32 = memory::read32s(ROM_BASE) as u32;
            assert_eq!(r32, u32::from_le_bytes([b'H', b'e', b'l', b'l']));
            eprintln!(
                "v86 wasip2: romtest — read16=0x{:04x} read32=0x{:08x}",
                r16, r32,
            );

            // Writes to a firmware window silently drop (ROM is read-only
            // in v1; NVRAM support is future work).
            unsafe {
                memory::write8(ROM_BASE, 0x00);
                memory::write16(ROM_BASE + 1, 0xABCD);
                memory::write32(ROM_BASE + 2, 0xDEAD_BEEFu32 as i32);
            }
            let r32_after = memory::read32s(ROM_BASE) as u32;
            assert_eq!(
                r32_after,
                u32::from_le_bytes([b'H', b'e', b'l', b'l']),
                "writes to firmware window must silently drop",
            );
            eprintln!(
                "v86 wasip2: romtest — read32 after writes = 0x{:08x} (unchanged)",
                r32_after,
            );

            // Clear and re-check the predicate.
            memory::clear_firmware_window();
            assert!(!memory::in_firmware_window(ROM_BASE));
            eprintln!("v86 wasip2: romtest — firmware window cleared; OK");
            std::process::exit(0);
        }
        "test" => {
            let request = boot::BootRequest {
                profile_id: "test-payload-v1",
                profile_version: 1,
                guest_memory_bytes: 64 * 1024 * 1024,
                provider_id: boot::test_payload::PROVIDER_ID.into(),
                artifacts: vec![boot::BootArtifact {
                    artifact_id: "payload".into(),
                    artifact_type: boot::ArtifactType::ConfigBlob,
                    source: boot::ArtifactSource::Bytes(TEST_PAYLOAD.to_vec()),
                    content_hash: None,
                    format_hint: Some(format!("load_addr=0x{:x}", TEST_PAYLOAD_ADDR)),
                    trust_state: boot::TrustState::Verified,
                }],
                config: boot::BootConfig {
                    cmdline: String::new(),
                },
                capabilities: boot::CapabilitySet {
                    artifact_read: true,
                    ..boot::CapabilitySet::default()
                },
                fallback_policy: boot::FallbackPolicy::Strict,
                determinism: boot::DeterminismMode::BestEffort,
                devices: devices_for_mode("test"),
            };
            boot_handoff = Some(prepare_boot_or_exit(&request));
        }
        "pcitest" => {
            register_ready(&mut contract_registry, Box::new(device::stubs::PciRootDevice));
            // Fast PCI dispatch verification: register the test PCI
            // device (whose config space spells "PCI!") in the device
            // plane BEFORE running the boot manager.  Then run a tiny
            // payload via the pcitest provider that reads it back and
            // prints it via port 0xE9.  Sub-second runtime.
            v86_devices::pci::register_device(v86_devices::pci::test_device());
            let request = boot::BootRequest {
                profile_id: "pcitest-v1",
                profile_version: 1,
                guest_memory_bytes: 64 * 1024 * 1024,
                provider_id: boot::pcitest::PROVIDER_ID.into(),
                artifacts: vec![
                    boot::BootArtifact {
                        artifact_id: "payload".into(),
                        artifact_type: boot::ArtifactType::ConfigBlob,
                        source: boot::ArtifactSource::Bytes(PCITEST_PAYLOAD.to_vec()),
                        content_hash: None,
                        format_hint: None,
                        trust_state: boot::TrustState::Verified,
                    },
                    boot::BootArtifact {
                        artifact_id: "reset_jump".into(),
                        artifact_type: boot::ArtifactType::ConfigBlob,
                        source: boot::ArtifactSource::Bytes(PCITEST_RESET_JUMP.to_vec()),
                        content_hash: None,
                        format_hint: None,
                        trust_state: boot::TrustState::Verified,
                    },
                ],
                config: boot::BootConfig {
                    cmdline: String::new(),
                },
                capabilities: boot::CapabilitySet {
                    artifact_read: true,
                    ..boot::CapabilitySet::default()
                },
                fallback_policy: boot::FallbackPolicy::Strict,
                determinism: boot::DeterminismMode::BestEffort,
                devices: devices_for_mode("pcitest"),
            };
            boot_handoff = Some(prepare_boot_or_exit(&request));
        }
        "linux" => {
            let bzimage = load_file("bzImage", &bzimage_path);
            let busybox = load_file("busybox", &busybox_path);
            let initramfs_bytes = initramfs::build(&busybox);

            // Linux mode bypasses SeaBIOS, so we can safely advertise
            // a PCI host bridge plus additional devices.  Linux's PCI
            // subsystem walks the bus and loads matching drivers.
            register_ready(&mut contract_registry, Box::new(device::stubs::UartDevice));
            register_ready(&mut contract_registry, Box::new(device::stubs::IdeDevice));
            register_ready(&mut contract_registry, Box::new(device::stubs::PciRootDevice));
            v86_devices::pci::register_device(v86_devices::pci::host_bridge());
            v86_devices::pci::register_device(v86_devices::ne2k_pci::pci_device(0, 1, 0));
            configure_ne2k_from_env();
            ne2k_data_plane = Some(attach_ne2k_contract(&mut contract_registry));

            // Build the BootRequest from the resolved artifacts.
            let request = boot::BootRequest {
                profile_id: "linux-direct-v1",
                profile_version: 1,
                guest_memory_bytes: 64 * 1024 * 1024,
                provider_id: boot::linux_direct::PROVIDER_ID.into(),
                artifacts: vec![
                    boot::BootArtifact {
                        artifact_id: "kernel".into(),
                        artifact_type: boot::ArtifactType::LinuxKernel,
                        source: boot::ArtifactSource::Bytes(bzimage),
                        content_hash: None,
                        format_hint: Some("bzImage".into()),
                        trust_state: boot::TrustState::Unverified,
                    },
                    boot::BootArtifact {
                        artifact_id: "initrd".into(),
                        artifact_type: boot::ArtifactType::Initrd,
                        source: boot::ArtifactSource::Bytes(initramfs_bytes),
                        content_hash: None,
                        format_hint: Some("cpio newc".into()),
                        trust_state: boot::TrustState::Verified,
                    },
                ],
                config: boot::BootConfig {
                    cmdline: LINUX_CMDLINE.into(),
                },
                capabilities: boot::CapabilitySet {
                    artifact_read: true,
                    ..boot::CapabilitySet::default()
                },
                fallback_policy: boot::FallbackPolicy::Strict,
                determinism: boot::DeterminismMode::BestEffort,
                devices: devices_for_mode("linux"),
            };

            boot_handoff = Some(prepare_boot_or_exit(&request));
        }
        "netboot" => {
            // iPXE-style netboot: read a script from V86_IPXE_SCRIPT
            // (default /assets/boot.ipxe) and let the IpxeScriptProvider
            // chain into linux-direct with the kernel/initrd named in
            // the script.  This is the first production use of the
            // boot manager's chain mechanism.
            register_ready(&mut contract_registry, Box::new(device::stubs::UartDevice));
            register_ready(&mut contract_registry, Box::new(device::stubs::IdeDevice));
            register_ready(&mut contract_registry, Box::new(device::stubs::PciRootDevice));
            v86_devices::pci::register_device(v86_devices::pci::host_bridge());
            v86_devices::pci::register_device(v86_devices::ne2k_pci::pci_device(0, 1, 0));
            configure_ne2k_from_env();
            ne2k_data_plane = Some(attach_ne2k_contract(&mut contract_registry));

            let script_path = env_or("V86_IPXE_SCRIPT", DEFAULT_IPXE_SCRIPT_PATH);
            let script_bytes = load_file("iPXE script", &script_path);
            // Parse the script up-front so the resolver knows which
            // artifacts to load.  The provider will re-parse during
            // prepare — that's fine, the script is tiny.
            let parsed = boot::ipxe_script::parse_script(
                std::str::from_utf8(&script_bytes).expect("iPXE script must be UTF-8"),
            )
            .expect("iPXE script parse");

            // Resolve artifact paths using the shared netboot resolver.
            // URL-shaped kernel / initrd paths (http:// / https://)
            // are left for the IpxeScriptProvider to fetch itself via
            // wasi:http in its prepare() step.  Non-URL names are still
            // pre-resolved here so the existing cache / local-file paths
            // continue to work for the common `bzImage` + `initramfs`
            // case.
            let kernel_bytes = if boot::ipxe_script::is_url(&parsed.kernel_path) {
                None // provider fetches
            } else {
                Some(
                    resolve_netboot_artifact(
                        "kernel",
                        &parsed.kernel_path,
                        &bzimage_path,
                        &busybox_path,
                    )
                    .expect("kernel resolution failed"),
                )
            };
            let initrd_bytes = parsed.initrd_path.as_deref().and_then(|p| {
                if boot::ipxe_script::is_url(p) {
                    None // provider fetches
                } else {
                    Some(
                        resolve_netboot_artifact("initrd", p, &bzimage_path, &busybox_path)
                            .expect("initrd resolution failed"),
                    )
                }
            });

            // The script artifact is always pre-loaded (it's tiny).
            let mut artifacts = vec![boot::BootArtifact {
                artifact_id: "script".into(),
                artifact_type: boot::ArtifactType::BootScript,
                source: boot::ArtifactSource::Bytes(script_bytes),
                content_hash: None,
                format_hint: Some("ipxe".into()),
                trust_state: boot::TrustState::Verified,
            }];
            if let Some(bytes) = kernel_bytes {
                artifacts.push(boot::BootArtifact {
                    artifact_id: "kernel".into(),
                    artifact_type: boot::ArtifactType::LinuxKernel,
                    source: boot::ArtifactSource::Bytes(bytes),
                    content_hash: None,
                    format_hint: Some("bzImage".into()),
                    trust_state: boot::TrustState::Unverified,
                });
            }
            if let Some(bytes) = initrd_bytes {
                artifacts.push(boot::BootArtifact {
                    artifact_id: "initrd".into(),
                    artifact_type: boot::ArtifactType::Initrd,
                    source: boot::ArtifactSource::Bytes(bytes),
                    content_hash: None,
                    format_hint: Some("cpio newc".into()),
                    trust_state: boot::TrustState::Verified,
                });
            }

            // Grant network_read when any URL artifact needs fetching.
            let needs_network = boot::ipxe_script::is_url(&parsed.kernel_path)
                || parsed
                    .initrd_path
                    .as_deref()
                    .map(boot::ipxe_script::is_url)
                    .unwrap_or(false);

            let request = boot::BootRequest {
                profile_id: "netboot-v1",
                profile_version: 1,
                guest_memory_bytes: 64 * 1024 * 1024,
                provider_id: boot::ipxe_script::PROVIDER_ID.into(),
                artifacts,
                config: boot::BootConfig::default(),
                capabilities: boot::CapabilitySet {
                    artifact_read: true,
                    network_read: needs_network,
                    ..boot::CapabilitySet::default()
                },
                fallback_policy: boot::FallbackPolicy::Strict,
                determinism: boot::DeterminismMode::BestEffort,
                devices: devices_for_mode("netboot"),
            };
            boot_handoff = Some(prepare_boot_or_exit(&request));
        }
        "ovmf" => {
            register_ready(&mut contract_registry, Box::new(device::stubs::UartDevice));
            register_ready(&mut contract_registry, Box::new(device::stubs::IdeDevice));
            register_ready(&mut contract_registry, Box::new(device::stubs::PciRootDevice));
            // Experimental UEFI boot via OVMF IA-32.  Registers a PCI
            // host bridge (OVMF's PCI driver walks the bus) and a
            // serial UART (OVMF uses it for the debug console when a
            // VGA adapter isn't present).
            //
            v86_devices::pci::register_device(v86_devices::pci::host_bridge());
            v86_devices::pci::register_device(v86_devices::pci::piix4_isa_bridge());
            v86_devices::pci::register_device(v86_devices::pci::piix4_ide());
            v86_devices::pci::register_device(v86_devices::pci::piix4_pm());

            // Install a FAT16 IDE disk with startup.nsh so the UEFI
            // Shell can automount and run our script.  V86_UEFI_DISK
            // overrides the default path.
            let uefi_disk_path = env_or("V86_UEFI_DISK", DEFAULT_UEFI_DISK_PATH);
            if let Some(disk) = try_load_file("UEFI disk", &uefi_disk_path) {
                eprintln!(
                    "v86 wasip2: installing UEFI IDE disk via storage boundary ({} sectors / {} KiB)",
                    disk.len() / 512,
                    disk.len() / 1024,
                );
                let mut blob_store = storage::MemoryBlobStore::new();
                let manifest = storage::import_raw_image(
                    &disk, &mut blob_store, Default::default(),
                ).expect("import UEFI disk");
                let image_data = storage::load_image_from_store(
                    &manifest, &blob_store,
                ).expect("load UEFI image");
                let mut orch = storage::StorageOrchestrator::new(
                    Box::new(blob_store),
                );
                orch.bind_machine(
                    SUBSTRATE_MACHINE_ID,
                    &manifest.image_ref,
                    image_data,
                ).expect("bind UEFI disk");
            }


            let ovmf_path = env_or("V86_OVMF", DEFAULT_OVMF_PATH);
            let mut ovmf = load_file("OVMF IA-32", &ovmf_path);

            // Patch the SEC-phase memory-polling spin-wait. This single
            // call site (at firmware offset 0x3483C1) busy-loops on a
            // firmware variable with IF=0 and no hardware timer to
            // update it.  NOP the backward jump so the function returns
            // after one iteration.  PEI/DXE delays use the ACPI PM
            // timer at port 0x0408 and don't need patching.
            let patch_off: usize = 0x3483C1;
            if patch_off + 1 < ovmf.len()
                && ovmf[patch_off] == 0xEB
                && ovmf[patch_off + 1] == 0xF0
            {
                ovmf[patch_off] = 0x90;     // NOP
                ovmf[patch_off + 1] = 0x90; // NOP
                eprintln!(
                    "v86 wasip2: patched SEC spin-wait at firmware offset 0x{:x}",
                    patch_off,
                );
            }

            let request = boot::BootRequest {
                profile_id: "uefi-pc-v1",
                profile_version: 1,
                guest_memory_bytes: 64 * 1024 * 1024,
                provider_id: boot::ovmf::PROVIDER_ID.into(),
                artifacts: vec![boot::BootArtifact {
                    artifact_id: "ovmf".into(),
                    artifact_type: boot::ArtifactType::FirmwareImage,
                    source: boot::ArtifactSource::Bytes(ovmf),
                    content_hash: None,
                    format_hint: Some("OVMF_CODE_IA32.fd".into()),
                    trust_state: boot::TrustState::Unverified,
                }],
                config: boot::BootConfig::default(),
                capabilities: boot::CapabilitySet {
                    artifact_read: true,
                    storage_read: true,
                    ..boot::CapabilitySet::default()
                },
                fallback_policy: boot::FallbackPolicy::Strict,
                determinism: boot::DeterminismMode::BestEffort,
                devices: devices_for_mode("ovmf"),
            };

            boot_handoff = Some(prepare_boot_or_exit(&request));
        }
        _ => {
            // SeaBIOS / default mode.
            register_ready(&mut contract_registry, Box::new(device::stubs::UartDevice));
            register_ready(&mut contract_registry, Box::new(device::stubs::IdeDevice));
            // Disk is a device-plane resource, not a boot artifact —
            // install it before running the boot manager.
            let disk = match &disk_path {
                Some(path) => load_file("disk image", path),
                None => default_disk_image(),
            };
            eprintln!(
                "v86 wasip2: installing IDE disk via storage boundary ({} sectors / {} KiB)",
                disk.len() / 512,
                disk.len() / 1024,
            );
            {
                let mut blob_store = storage::MemoryBlobStore::new();
                let manifest = storage::import_raw_image(
                    &disk, &mut blob_store, Default::default(),
                ).expect("import disk image");
                eprintln!(
                    "v86 wasip2: disk image imported — ref={}",
                    &manifest.image_ref[..30],
                );
                let image_data = storage::load_image_from_store(
                    &manifest, &blob_store,
                ).expect("load image from store");
                let mut orch = storage::StorageOrchestrator::new(
                    Box::new(blob_store),
                );
                orch.bind_machine(
                    SUBSTRATE_MACHINE_ID,
                    &manifest.image_ref,
                    image_data,
                ).expect("bind disk to machine");
            }

            // Resolve firmware artifacts and run them through the
            // SeaBIOS provider.
            let seabios = load_file("SeaBIOS", &seabios_path);
            let vgabios = load_file("VGA BIOS", &vgabios_path);
            let request = boot::BootRequest {
                profile_id: "legacy-pc-v1",
                profile_version: 1,
                guest_memory_bytes: 64 * 1024 * 1024,
                provider_id: boot::seabios::PROVIDER_ID.into(),
                artifacts: vec![
                    boot::BootArtifact {
                        artifact_id: "seabios".into(),
                        artifact_type: boot::ArtifactType::FirmwareImage,
                        source: boot::ArtifactSource::Bytes(seabios),
                        content_hash: None,
                        format_hint: Some("seabios.bin".into()),
                        trust_state: boot::TrustState::Verified,
                    },
                    boot::BootArtifact {
                        artifact_id: "vgabios".into(),
                        artifact_type: boot::ArtifactType::FirmwareImage,
                        source: boot::ArtifactSource::Bytes(vgabios),
                        content_hash: None,
                        format_hint: Some("vgabios.bin".into()),
                        trust_state: boot::TrustState::Verified,
                    },
                ],
                config: boot::BootConfig {
                    cmdline: String::new(),
                },
                capabilities: boot::CapabilitySet {
                    artifact_read: true,
                    storage_read: true,
                    ..boot::CapabilitySet::default()
                },
                fallback_policy: boot::FallbackPolicy::Strict,
                determinism: boot::DeterminismMode::BestEffort,
                devices: devices_for_mode("seabios"),
            };

            boot_handoff = Some(prepare_boot_or_exit(&request));
        }
    }

    // Build the execution substrate controller.  It is the outer
    // runtime driver for the `for cycle in ... { ... }` loop below:
    // instead of calling `v86cpu::main_loop()` inline, we register
    // a `V86CoreBackend` and call `controller.run(...)` on every
    // iteration so lifecycle, accounting, and fault classification
    // flow through the substrate's Phase 1-5 machinery.
    //
    // The resource map and attached-device roster are projected
    // from the live contract registry via substrate_bridge, so the
    // substrate sees the same device topology the interpreter is
    // actually running.  Firmware-booting modes get a ROM shadow
    // window so reset-vector and OVMF memory segments validate
    // cleanly.  The real `BootHandoff` returned by
    // `prepare_boot_or_exit` is passed into instantiate so the
    // substrate can validate every placed segment against the
    // resource map BEFORE any bytes land in v86-core globals — a
    // provider that tries to write outside RAM / firmware windows
    // is rejected here.
    // Lifecycle manager cutover: build a declarative
    // MachineSpecification from the mode + contract registry,
    // run it through the Phase 2/3 pipeline (resolve → validate →
    // plan), then launch_with_handoff to hand the prepared boot
    // handoff to the substrate via the manager.  The lifecycle
    // manager owns the ExecutionController; main_loop below
    // drives through lifecycle.run_slice instead of calling
    // controller.run directly.
    const SUBSTRATE_MACHINE_ID: &str = "v86-machine";
    let mut lifecycle = control::LifecycleManager::new();

    let spec = build_lifecycle_spec(
        &mode,
        SUBSTRATE_MACHINE_ID,
        GUEST_MEMORY_SIZE as u64,
    );
    let machine_id = lifecycle
        .create(spec)
        .expect("lifecycle: create machine spec");
    assert_eq!(machine_id, SUBSTRATE_MACHINE_ID);

    lifecycle
        .resolve(&machine_id)
        .expect("lifecycle: resolve spec");
    lifecycle
        .validate(&machine_id)
        .expect("lifecycle: validate spec");

    // Build the attachment roster from two sources so the
    // planner's device-attachment cross-check lines up:
    //
    //   1. physical contracts from the live registry
    //      (pit / rtc / uart-com1 / ide0 / pci-root / ne2k-pci-0)
    //   2. spec-only synthetic entries for intrinsic or
    //      registry-absent classes (cpu / ram / pic provided by
    //      v86-core directly; ne2k / kbd / nvram named by
    //      `devices_for_mode` but without matching contract
    //      adapters today)
    //
    // Any DeviceSpec from the spec that isn't already in the
    // registry snapshot gets a synthetic row with ready=true.
    let mut attached_devices =
        substrate_bridge::build_attached_devices(&contract_registry);
    {
        let existing_ids: std::collections::HashSet<String> =
            attached_devices.iter().map(|d| d.device_id.clone()).collect();
        // The spec we just ran through create/resolve/validate is
        // stored on the lifecycle record — but the simplest way
        // to get the device list here is to rebuild it locally
        // from the same helper the spec used.
        for decl in devices_for_mode(&mode) {
            let id = decl.id.to_string();
            if existing_ids.contains(&id) {
                continue;
            }
            // Use the first declared class as the primary class
            // for the synthetic entry — the planner's
            // cross-check only checks id membership, not class
            // consistency, so this is sufficient.
            let primary_class = decl
                .classes
                .first()
                .copied()
                .unwrap_or(profile::DeviceClass::CpuCore);
            attached_devices.push(substrate::AttachedDevice {
                device_id: id,
                device_class: primary_class,
                ready: true,
            });
        }
    }
    let attachment_inputs = control::DeviceAttachmentInputs {
        attached_devices,
        resource_map: substrate_bridge::build_resource_map(
            &contract_registry,
            GUEST_MEMORY_SIZE as u64,
            substrate_bridge::mode_needs_firmware_window(&mode),
        ),
    };
    lifecycle
        .plan(&machine_id, attachment_inputs)
        .expect("lifecycle: plan");

    // If the mode didn't run a boot provider, launch_with_handoff
    // still needs something to pass to substrate.instantiate.
    // Synthesize an empty handoff for the romtest short-circuit.
    let launch_handoff = boot_handoff.clone().unwrap_or_else(|| boot::BootHandoff {
        cpu: boot::CpuStartState::Reset,
        memory: vec![],
        metadata: boot::BootMetadata::default(),
        next_stage: None,
    });
    lifecycle
        .launch_with_handoff(
            &machine_id,
            launch_handoff,
            Box::new(v86_core_backend::V86CoreBackend::new()),
        )
        .expect("lifecycle: launch_with_handoff");

    // Register concrete DeviceDispatch adapters on the underlying
    // substrate controller — still a parallel path to v86-core's
    // direct port dispatch, used by host-side diagnostics and
    // tests.  Only register adapters for devices actually in the
    // contract registry for this mode.
    {
        let attached_ids: std::collections::HashSet<String> = contract_registry
            .diagnostics()
            .into_iter()
            .map(|d| d.device_id)
            .collect();
        let adapters: Vec<(&str, Box<dyn substrate::DeviceDispatch>)> = vec![
            ("pit", Box::new(substrate_dispatch::PitDispatchAdapter::new())),
            ("rtc", Box::new(substrate_dispatch::RtcDispatchAdapter::new())),
            (
                "uart-com1",
                Box::new(substrate_dispatch::UartDispatchAdapter::new()),
            ),
            ("ide0", Box::new(substrate_dispatch::IdeDispatchAdapter::new())),
            (
                "pci-root",
                Box::new(substrate_dispatch::PciRootDispatchAdapter::new()),
            ),
            (
                "ne2k-pci-0",
                Box::new(substrate_dispatch::Ne2kDispatchAdapter::new()),
            ),
        ];
        let ctrl = lifecycle.controller_mut();
        for (device_id, adapter) in adapters {
            if attached_ids.contains(device_id) {
                ctrl.register_dispatch(&machine_id, device_id, adapter)
                    .unwrap_or_else(|e| {
                        panic!("substrate: register_dispatch {device_id}: {e}")
                    });
            }
        }
    }

    // Apply the prepared handoff to v86-core's globals.  Must run
    // AFTER substrate instantiate so any placement error is caught
    // by substrate validation before the bytes actually land.
    if let Some(handoff) = boot_handoff.as_ref() {
        unsafe {
            boot::apply::apply_handoff(handoff);
        }
    }
    eprintln!(
        "v86 wasip2: lifecycle manager ready (machine={}, state={})",
        machine_id,
        lifecycle
            .query_status(&machine_id)
            .map(|s| s.control_state.to_string())
            .unwrap_or_else(|e| format!("<error: {}>", e)),
    );

    // §19.4 boot-ready boundary — after load_handoff + register_backend +
    // apply_handoff, before the first run_slice call, zero guest instructions
    // retired.  Capture a BootReady snapshot here so the state component is
    // actually load-bearing in the running pipeline and every boot run ends
    // up with a reproducibility anchor in the in-memory snapshot store.
    //
    // Device participation for Phase 2 is derived from the spec roster:
    // each attached device is declared as NoSnapshotSupport until per-device
    // snapshot adapters arrive in a later phase.  That's the honest reading —
    // a Phase 2 boot-ready anchor doesn't cover per-device runtime state,
    // and §19.2 says the manifest must say so out loud.
    let mut snapshot_manager = state::SnapshotManager::new();
    let boot_ready_descriptor = {
        let captured_manifest = lifecycle
            .manifest(&machine_id)
            .expect("lifecycle: manifest present after launch_with_handoff")
            .clone();
        let captured_handoff = boot_handoff.clone().unwrap_or_else(|| {
            boot::BootHandoff {
                cpu: boot::CpuStartState::Reset,
                memory: vec![],
                metadata: boot::BootMetadata::default(),
                next_stage: None,
            }
        });
        let participation: Vec<state::DeviceParticipationEntry> = captured_manifest
            .attached_devices
            .iter()
            .map(|d| {
                state::DeviceParticipationEntry::new(
                    &d.device_id,
                    state::DeviceStateParticipation::NoSnapshotSupport,
                )
            })
            .collect();
        let desc = snapshot_manager
            .capture_boot_ready(
                &machine_id,
                v86_core_backend::BACKEND_ID,
                captured_manifest,
                captured_handoff,
                participation,
            )
            .expect("state: capture_boot_ready");
        eprintln!(
            "v86 wasip2: boot-ready snapshot captured (id={}, class={}, backend={})",
            desc.snapshot_id, desc.snapshot_class, desc.backend_id,
        );
        desc
    };

    // Immediate restore-diagnostics pass against the captured snapshot using
    // the live manifest — proves the compare + diagnostics paths are wired
    // end-to-end and surfaces any drift between the captured manifest and
    // what the lifecycle manager sees right now.  Expected to be identical
    // at the boot-ready boundary; any diff here would be a bug.
    let diagnostics = snapshot_manager.restore_diagnostics(
        &boot_ready_descriptor.snapshot_id,
        state::SnapshotClass::BootReady,
        &machine_id,
        v86_core_backend::BACKEND_ID,
        lifecycle.manifest(&machine_id),
    );
    eprintln!("v86 wasip2: restore diagnostics — {}", diagnostics.summary());
    if let Some(cmp) = diagnostics.manifest_comparison.as_ref() {
        if !cmp.is_identical() {
            eprintln!(
                "v86 wasip2: WARN manifest drift at boot-ready boundary — {}",
                cmp.summary(),
            );
        }
    }
    if !diagnostics.is_ready() {
        for err in diagnostics.blocking_errors() {
            eprintln!("v86 wasip2: ERR restore-diagnostics — {}", err);
        }
    }

    // Trust integration: build the measurement chain at the §19.4
    // boot-ready boundary.  This makes the trust layer load-bearing.
    //
    // Chain: spec → manifest → boot-ready (plan measurement skipped
    // in v1 because LifecycleManager doesn't expose the plan; the
    // manifest already reflects the plan's structural decisions).
    let spec_for_measurement = build_lifecycle_spec(
        &mode,
        SUBSTRATE_MACHINE_ID,
        GUEST_MEMORY_SIZE as u64,
    );
    let spec_measurement = trust::measure_json(
        trust::MeasuredObjectType::Specification,
        &machine_id,
        &spec_for_measurement,
        None,
    )
    .expect("trust: measure spec");

    let manifest_measurement = trust::measure_json(
        trust::MeasuredObjectType::Manifest,
        &machine_id,
        lifecycle.manifest(&machine_id).expect("manifest present"),
        Some(&spec_measurement.digest),
    )
    .expect("trust: measure manifest");

    let boot_ready_measurement = trust::measure_json(
        trust::MeasuredObjectType::BootReady,
        &boot_ready_descriptor.snapshot_id,
        &boot_ready_descriptor.state_manifest,
        Some(&manifest_measurement.digest),
    )
    .expect("trust: measure boot-ready");

    // Evaluate trust policy (permissive default for dev/test).
    let trust_policy = trust::TrustPolicy::permissive();
    let evidence = trust::EvidenceSet::new()
        .with_measurement(spec_measurement.clone())
        .with_measurement(manifest_measurement.clone())
        .with_measurement(boot_ready_measurement.clone());
    let trust_decision = trust::evaluate(&trust_policy, &evidence);
    eprintln!(
        "v86 wasip2: trust evaluation — {} (chain: {} → {} → {})",
        trust_decision.outcome,
        spec_measurement.object_type,
        manifest_measurement.object_type,
        boot_ready_measurement.object_type,
    );
    if !trust_decision.is_allowed() {
        for reason in &trust_decision.reasons {
            eprintln!("v86 wasip2: DENY — {}", reason);
        }
    }
    for w in &trust_decision.warnings {
        eprintln!("v86 wasip2: WARN — {}", w);
    }

    // Build attestation report for the boot-ready boundary.
    let mut report_builder = trust::ReportBuilder::new();
    let boot_report = report_builder.build(
        &boot_ready_measurement,
        &trust_decision,
        Some(&spec_measurement.digest),
    );
    eprintln!(
        "v86 wasip2: attestation report {} — {}",
        boot_report.report_id,
        if boot_report.is_trusted() { "trusted" } else { "untrusted" },
    );

    // vTPM Phase 6: extend the measurement chain into PCRs.
    // Uses NullTpmBackend (in-memory) for now; a real vtpm-wasm
    // backend would be wired in via a host-side WASI import.
    let mut vtpm = trust::NullTpmBackend::new();
    #[allow(unused_imports)]
    use trust::TpmBackend as _;
    match trust::extend_measurement_chain(
        &mut vtpm,
        &[
            spec_measurement.clone(),
            manifest_measurement.clone(),
            boot_ready_measurement.clone(),
        ],
    ) {
        Ok(()) => {
            let pcr0 = vtpm.pcr_read(trust::tpm::PCR_SPECIFICATION).unwrap_or([0; 32]);
            eprintln!(
                "v86 wasip2: vTPM PCRs extended — PCR[0]={:02x}{:02x}{:02x}{:02x}...",
                pcr0[0], pcr0[1], pcr0[2], pcr0[3],
            );
        }
        Err(e) => eprintln!("v86 wasip2: vTPM extend failed: {}", e),
    }

    // Disk snapshot at the boot-ready boundary.  Captures CPU + guest
    // memory + all device state to the local filesystem so the machine
    // can be restored later without re-running firmware/boot init.
    //
    // The snapshot root defaults to /snapshots (inside the WASI preopen).
    // Each snapshot is an atomically published directory with a manifest,
    // binary segments, and integrity hashes.
    let snapshot_root = std::env::var("V86_SNAPSHOT_DIR")
        .unwrap_or_else(|_| "/snapshots".into());
    let mut disk_snapshot_mgr = trust::DiskSnapshotManager::new(&snapshot_root);
    let device_writers: Vec<Box<dyn trust::DeviceSnapshotWriter>> = vec![
        Box::new(trust::device_wrappers::CmosSnapshotAdapter),
        Box::new(trust::device_wrappers::PitSnapshotAdapter),
        Box::new(trust::device_wrappers::UartSnapshotAdapter),
        Box::new(trust::device_wrappers::PciSnapshotAdapter),
        Box::new(trust::device_wrappers::IdeSnapshotAdapter),
        Box::new(trust::device_wrappers::Ne2kSnapshotAdapter),
        Box::new(trust::device_wrappers::PicSnapshotAdapter),
    ];
    let writer_refs: Vec<&dyn trust::DeviceSnapshotWriter> =
        device_writers.iter().map(|b| b.as_ref()).collect();
    let firmware_kind = match mode.as_str() {
        "ovmf" => "ovmf",
        "seabios" | "test" | "pcitest" => "seabios",
        _ => "unknown",
    };
    match unsafe {
        disk_snapshot_mgr.create_snapshot(
            &machine_id,
            GUEST_MEMORY_SIZE as u64,
            firmware_kind,
            "sha256:boot-ready",
            &writer_refs,
            None,
            false,
            std::env::var("V86_SNAPSHOT_COMPRESS").is_ok(),
        )
    } {
        Ok(snap_ref) => {
            eprintln!(
                "v86 wasip2: disk snapshot created — id={} root={}",
                snap_ref.snapshot_id,
                &snap_ref.root_hash[..30],
            );
        }
        Err(e) => {
            eprintln!("v86 wasip2: disk snapshot skipped — {}", e);
        }
    }

    // Runtime snapshot trigger: V86_SNAPSHOT_AFTER=string causes a
    // disk snapshot to be captured when the guest's debug port (0xE9)
    // output contains the trigger string.  Used to capture shell-ready
    // snapshots after the guest has fully booted.
    let snapshot_trigger = std::env::var("V86_SNAPSHOT_AFTER").ok();
    let mut trigger_buf = String::new();
    let mut runtime_snapshot_taken = false;

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        if !skip_reset_log {
            eprintln!("v86 wasip2: reset_cpu()");
            v86cpu::reset_cpu();
        }

        // Enable ACPI/APIC for modes that need it.  Must happen AFTER
        // reset_cpu (which doesn't touch acpi_enabled but does happen
        // twice: once in apply_handoff and once here).  OVMF's DXE
        // timer driver uses the local APIC timer, which is gated
        // behind this flag.
        if mode == "ovmf" {
            *global_pointers::acpi_enabled = true;
            *global_pointers::apic_enabled = true;
        }

        let reset_ip = *global_pointers::instruction_pointer;
        // Read through the canonical dispatch so firmware-window bytes
        // report correctly — the reset vector lives in a ROM window
        // for IBM-PC-standard reset (0xFFFFFFF0), above linear RAM.
        let first_opcode = memory::read8(reset_ip as u32) & 0xFF;
        eprintln!(
            "v86 wasip2: entry CS:IP = {:#06x}:{:#010x} — opcode = {:#04x}",
            v86cpu::get_seg_cs() as u32 >> 4,
            reset_ip,
            first_opcode,
        );

        eprintln!(
            "v86 wasip2: running main_loop up to {} cycles",
            max_main_loop_cycles(),
        );
        // Track the last (ip, insns) pair. The interpreter breaks out at
        // every backward jump, so EIP tends to snap back to the top of any
        // loop — we can't use that as a progress signal. Instead, look at
        // both: if neither the instruction counter nor the EIP has moved,
        // the guest is genuinely wedged.
        let mut last_ip: i32 = -1;
        let mut last_insns: u32 = 0;
        let mut stuck_cycles: u32 = 0;
        let mut last_report_cycle: u32 = 0;
        let mut last_report_ip: i32 = -1;
        // Post-exit detection: once we've seen the kernel execute
        // (EIP in Linux's usual kernel virtual address range
        // 0xc000_0000+), any later drop of EIP below 0x0100_0000
        // means the CPU triple-faulted or `panic=-1` reset itself
        // and is now looping in the BIOS shadow region at
        // 0x000f_0000..0x0010_0000.  We treat that as a clean exit
        // instead of letting the loop run to `max_main_loop_cycles`.
        let mut was_in_kernel = false;
        const KERNEL_MIN: i32 = 0xc000_0000u32 as i32;
        const POST_RESET_MAX: i32 = 0x0100_0000;
        for cycle in 0..max_main_loop_cycles() {
            // Detect post-panic BIOS-shadow loop: the kernel triple-
            // faulted / `panic=-1`'d back to reset, the CPU jumped
            // to the reset vector, and we're now cycling through
            // 0xf1000..0x100000 forever.  The instruction counter
            // still advances, so the stuck-cycle detector below
            // doesn't catch it.  Bail as soon as we see EIP drop
            // back below the "anything could be user/kernel" line
            // after having executed real kernel code.
            if was_in_kernel && last_ip >= 0 && last_ip < POST_RESET_MAX {
                eprintln!(
                    "v86 wasip2: cycle {}: post-panic reset loop detected (EIP {:#010x}) — stopping",
                    cycle, last_ip,
                );
                lifecycle.controller_mut().record_note(
                    SUBSTRATE_MACHINE_ID,
                    format!(
                        "post-panic reset loop at cycle {} eip={:#010x}",
                        cycle, last_ip,
                    ),
                );
                break;
            }
            // Drive one interpreter tick through the lifecycle
            // manager, which forwards to ExecutionController.run
            // and translates substrate StopReasons into control-
            // plane state updates.
            let run_result = match lifecycle.run_slice(
                SUBSTRATE_MACHINE_ID,
                substrate::RunRequest::unbounded(SUBSTRATE_MACHINE_ID),
            ) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!(
                        "v86 wasip2: cycle {}: lifecycle run_slice error: {} — stopping",
                        cycle, e,
                    );
                    break;
                }
            };
            match run_result.stop_reason {
                substrate::StopReason::GuestReboot => {
                    eprintln!(
                        "v86 wasip2: cycle {}: guest requested reset (port 0xCF9) — stopping",
                        cycle,
                    );
                    break;
                }
                substrate::StopReason::GuestShutdown => {
                    eprintln!(
                        "v86 wasip2: cycle {}: guest shutdown — stopping",
                        cycle,
                    );
                    break;
                }
                substrate::StopReason::Faulted => {
                    eprintln!(
                        "v86 wasip2: cycle {}: substrate fault — stopping",
                        cycle,
                    );
                    if let Some(f) = run_result.fault.as_ref() {
                        eprintln!("  fault: {:?}", f);
                    }
                    break;
                }
                _ => {}
            }
            // Pump virtual clock during HLT idle — same fix as
            // the restore loop.  Without this, the PIT never fires
            // in jco because wall-clock deltas are sub-microsecond.
            for _ in 0..8 {
                v86_devices::clock::now_ms();
            }
            v86_devices::uart::tick();
            v86_devices::tick_virtio(memory::mem8);
            for frame in v86_devices::net_bridge::tick() {
                if let Some(dp) = ne2k_data_plane.as_mut() {
                    let _ = dp.send_frame(&frame);
                }
                v86_devices::virtio::net_push_rx_frame(&frame);
            }
            poll_stdin();

            // Runtime snapshot trigger: check UART TX output for
            // the trigger string. When matched, DEFER capture until
            // the guest enters HLT (idle loop) to ensure a quiescent
            // snapshot point with clean kernel state.
            if !runtime_snapshot_taken {
                if let Some(ref trigger) = snapshot_trigger {
                    let tx_bytes = v86_devices::uart::take_tx_log();
                    if !tx_bytes.is_empty() {
                        trigger_buf.push_str(&String::from_utf8_lossy(&tx_bytes));
                    }
                    let trigger_matched = trigger_buf.contains(trigger.as_str());
                    let guest_in_hlt = *global_pointers::in_hlt;

                    if trigger_matched && guest_in_hlt {
                        eprintln!(
                            "v86 wasip2: snapshot trigger '{}' matched + guest in HLT — capturing quiescent snapshot",
                            trigger,
                        );
                        match disk_snapshot_mgr.create_snapshot(
                                &machine_id,
                                GUEST_MEMORY_SIZE as u64,
                                firmware_kind,
                                "sha256:runtime",
                                &writer_refs,
                                None,
                                false,
                                std::env::var("V86_SNAPSHOT_COMPRESS").is_ok(),
                            ) {
                                Ok(snap_ref) => {
                                    eprintln!(
                                        "v86 wasip2: runtime snapshot captured — id={} root={}",
                                        snap_ref.snapshot_id,
                                        &snap_ref.root_hash[..30],
                                    );
                                }
                                Err(e) => eprintln!("v86 wasip2: runtime snapshot failed: {}", e),
                            }
                            runtime_snapshot_taken = true;
                    }
                }
            }

            let ip = *global_pointers::instruction_pointer;
            let insns = *global_pointers::instruction_counter;

            // Sticky flag — once set, never cleared.  The threshold
            // 0xc000_0000 is Linux's kernel virtual base on i386.
            if ip >= KERNEL_MIN {
                was_in_kernel = true;
            }

            let moved_ip = ip != last_ip;
            let moved_insns = insns != last_insns;

            if !moved_ip && !moved_insns {
                stuck_cycles += 1;
                if stuck_cycles >= STUCK_CYCLE_LIMIT {
                    eprintln!(
                        "v86 wasip2: cycle {}: wedged at EIP={:#010x}, insns={} ({} cycles no progress)",
                        cycle, ip, insns, stuck_cycles,
                    );
                    lifecycle.controller_mut().record_note(
                        SUBSTRATE_MACHINE_ID,
                        format!(
                            "wedged at cycle {} eip={:#010x} insns={} ({} cycles no progress)",
                            cycle, ip, insns, stuck_cycles,
                        ),
                    );
                    let dump_start = (ip as u32).saturating_sub(8);
                    eprint!("v86 wasip2: bytes @ {:#010x} :", dump_start);
                    for i in 0..32 {
                        let b = *memory::mem8.offset((dump_start + i) as isize);
                        eprint!(" {:02x}", b);
                    }
                    eprintln!();
                    let flags_val = *global_pointers::flags;
                    let in_hlt_val = *global_pointers::in_hlt;
                    eprintln!(
                        "v86 wasip2: FLAGS = {:#010x} (IF={}), in_hlt = {}",
                        flags_val,
                        (flags_val & 0x200) != 0,
                        in_hlt_val,
                    );
                    use std::sync::atomic::Ordering;
                    eprintln!(
                        "v86 wasip2: PIT ticks={}, IRQ0 raises={}, ctr0 mode={} reload={} start_value={} last_now_ms={}",
                        v86_devices::pit::TICK_CALL_COUNT.load(Ordering::Relaxed),
                        v86_devices::pit::IRQ0_RAISE_COUNT.load(Ordering::Relaxed),
                        v86_devices::pit::CTR0_MODE.load(Ordering::Relaxed),
                        v86_devices::pit::CTR0_RELOAD.load(Ordering::Relaxed),
                        v86_devices::pit::CTR0_LAST_START_VALUE.load(Ordering::Relaxed),
                        v86_devices::pit::CTR0_LAST_NOW_MS.load(Ordering::Relaxed),
                    );
                    // Peek at IVT[8] (= real-mode interrupt 8 vector, i.e. IRQ0).
                    // Lives at guest physical 0x20.
                    let ivt8_off = *(memory::mem8.offset(0x20) as *const u16);
                    let ivt8_seg = *(memory::mem8.offset(0x22) as *const u16);
                    let handler_linear = ((ivt8_seg as u32) << 4) + ivt8_off as u32;
                    eprintln!(
                        "v86 wasip2: IVT[8] = {:04x}:{:04x} (linear {:#07x})",
                        ivt8_seg, ivt8_off, handler_linear,
                    );
                    eprint!("v86 wasip2: handler bytes:");
                    for i in 0..32 {
                        let b = *memory::mem8.offset((handler_linear + i) as isize);
                        eprint!(" {:02x}", b);
                    }
                    eprintln!();
                    eprintln!(
                        "v86 wasip2: cpu_event_halt={} stop_idling={}",
                        v86_host_shim::cpu_hostcalls::CPU_EVENT_HALT_COUNT.load(Ordering::Relaxed),
                        v86_host_shim::cpu_hostcalls::STOP_IDLING_COUNT.load(Ordering::Relaxed),
                    );

                    let pic_addr = v86_core::cpu::pic::get_pic_addr_master() as *const u8;
                    eprintln!(
                        "v86 wasip2: master PIC mask=0x{:02x} map=0x{:02x} isr=0x{:02x} irr=0x{:02x} \
                         irq_value=0x{:02x} elcr=0x{:02x}",
                        *pic_addr,
                        *pic_addr.offset(1),
                        *pic_addr.offset(2),
                        *pic_addr.offset(3),
                        *pic_addr.offset(11),
                        *pic_addr.offset(10),
                    );
                    break;
                }
            } else {
                stuck_cycles = 0;
            }

            // OVMF runtime spin-wait patcher: when EIP hasn't moved
            // between two consecutive main_loop calls and the bytes at
            // EIP+12..+16 match the WaitForTick pattern (F3 90 EB F0 =
            // pause; jmp -16), NOP out the backward jump.  Handles any
            // copy of the function that PEI/DXE decompressed into RAM.
            if mode == "ovmf" && !moved_ip {
                let addr = ip as u32;
                let b = [
                    memory::read8(addr + 12) as u8,
                    memory::read8(addr + 13) as u8,
                    memory::read8(addr + 14) as u8,
                    memory::read8(addr + 15) as u8,
                ];
                if b == [0xF3, 0x90, 0xEB, 0xF0] {
                    memory::write16(addr + 14, 0x9090);
                    stuck_cycles = 0;
                    eprintln!(
                        "v86 wasip2: patched WaitForTick spin at 0x{:08x}",
                        addr,
                    );
                }
            }

            if cycle == 0 || ip != last_report_ip || cycle - last_report_cycle >= 50 {
                eprintln!(
                    "v86 wasip2: cycle {:>3} EIP={:#010x} insns={}",
                    cycle, ip, insns,
                );
                last_report_cycle = cycle;
                last_report_ip = ip;
            }

            last_ip = ip;
            last_insns = insns;
        }
    }));

    match result {
        Ok(()) => eprintln!("v86 wasip2: run completed without panic"),
        Err(_) => eprintln!("v86 wasip2: run panicked (caught)"),
    }

    // APIC state diagnostic for OVMF debugging.
    if mode == "ovmf" {
        unsafe {
            const APIC_BASE: u32 = 0xFEE0_0000;
            let lvt_timer = memory::read32s(APIC_BASE + 0x320) as u32;
            let init_count = memory::read32s(APIC_BASE + 0x380) as u32;
            let curr_count = memory::read32s(APIC_BASE + 0x390) as u32;
            let divider = memory::read32s(APIC_BASE + 0x3E0) as u32;
            let spurious = memory::read32s(APIC_BASE + 0x0F0) as u32;
            let flags_val = *global_pointers::flags;
            eprintln!(
                "v86 wasip2: [APIC state] LVT_Timer=0x{:08x} InitCount={} \
                 CurrCount={} Divider=0x{:x} Spurious=0x{:08x} \
                 acpi_enabled={} apic_enabled={} IF={}",
                lvt_timer,
                init_count,
                curr_count,
                divider,
                spurious,
                *global_pointers::acpi_enabled,
                *global_pointers::apic_enabled,
                (flags_val & 0x200) != 0,
            );
        }
    }

    dump_contract_diagnostics(&contract_registry, boot::DeterminismMode::BestEffort);

    // TCP gateway counters — record via substrate so they surface
    // alongside the rest of the substrate's diagnostic notes.
    if let Some(c) = v86_devices::net_bridge::gateway_counters() {
        if c.total_listens_opened > 0
            || c.bytes_forwarded_to_guest > 0
            || c.bytes_forwarded_to_peer > 0
        {
            lifecycle.controller_mut().record_note(
                SUBSTRATE_MACHINE_ID,
                format!(
                    "tcp-gw: listens={} drops={} released={} peak_active={} \
                     to_guest={} to_peer={} peer_stalls={}",
                    c.total_listens_opened,
                    c.pool_full_drops,
                    c.connections_released,
                    c.max_concurrent_active,
                    c.bytes_forwarded_to_guest,
                    c.bytes_forwarded_to_peer,
                    c.bytes_forwarded_to_peer_stalls,
                ),
            );
        }
    }

    // Substrate accounting report — Phase 5/6 diagnostics.
    if let Ok(report) = lifecycle.controller().accounting_report(SUBSTRATE_MACHINE_ID) {
        eprintln!(
            "v86 wasip2: substrate accounting: state={} ticks={} interrupts={} \
             faults={} last_stop_reason={:?}",
            report.lifecycle_state,
            report.total_steps,
            report.total_interrupts,
            report.total_faults,
            report.last_stop_reason,
        );
        eprintln!(
            "v86 wasip2: substrate lifecycle log: {} transitions",
            report.recent_transitions.len(),
        );
        for t in report.recent_transitions.iter().take(8) {
            eprintln!(
                "  [{}] {} -> {} ({})",
                t.at_step,
                t.from,
                t.to,
                t.note.as_deref().unwrap_or(""),
            );
        }
        if !report.recent_notes.is_empty() {
            eprintln!(
                "v86 wasip2: substrate diagnostic notes: {} entries",
                report.recent_notes.len(),
            );
            for note in &report.recent_notes {
                eprintln!("  - {}", note);
            }
        }
    }

    // Lifecycle manager status + manifest snapshot.
    if let Ok(status) = lifecycle.query_status(SUBSTRATE_MACHINE_ID) {
        eprintln!(
            "v86 wasip2: lifecycle status: control_state={} last_operation={:?}",
            status.control_state, status.last_operation,
        );
    }
    if let Some(manifest) = lifecycle.manifest(SUBSTRATE_MACHINE_ID) {
        match manifest.to_json() {
            Ok(json) => eprintln!(
                "v86 wasip2: machine manifest (logical_version={}):\n{}",
                manifest.logical_version, json,
            ),
            Err(e) => eprintln!(
                "v86 wasip2: manifest serialization failed: {}",
                e
            ),
        }
    }

    dump_io_log();
}

/// Install a panic hook that dumps CPU state before the default handler
/// aborts. wasip1 release builds default to panic=abort, so our
/// std::panic::catch_unwind wrapper never actually catches v86-core's
/// dbg_assert/panic paths — the hook is how we get a post-mortem.
fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        eprintln!("==== v86 wasip2 panic ====");
        unsafe { dump_cpu_state() };
        default(info);
    }));
}

unsafe fn dump_cpu_state() {
    let ip = *global_pointers::instruction_pointer;
    let prev_ip = *global_pointers::previous_ip;
    let flags_val = *global_pointers::flags;
    let idtr_size = *global_pointers::idtr_size;
    let idtr_offset = *global_pointers::idtr_offset;
    let gdtr_size = *global_pointers::gdtr_size;
    let gdtr_offset = *global_pointers::gdtr_offset;
    let cr0 = *global_pointers::cr.offset(0);
    let cr3 = *global_pointers::cr.offset(3);
    let pmode = *global_pointers::protected_mode;
    let in_hlt = *global_pointers::in_hlt;
    let cs = v86cpu::get_seg_cs();

    eprintln!(
        "  EIP={:#010x} prev_ip={:#010x}  CS={:#06x}  FLAGS={:#010x}  (IF={}, PE={})",
        ip,
        prev_ip,
        cs as u32,
        flags_val,
        (flags_val & 0x200) != 0,
        (cr0 & 1) != 0,
    );
    eprintln!(
        "  CR0={:#010x}  CR3={:#010x}  protected_mode={}  in_hlt={}",
        cr0, cr3, pmode, in_hlt,
    );
    eprintln!(
        "  IDTR: size=0x{:04x} offset={:#010x}",
        idtr_size, idtr_offset,
    );
    eprintln!(
        "  GDTR: size=0x{:04x} offset={:#010x}",
        gdtr_size, gdtr_offset,
    );

    // Dump the segment descriptor cache (ES=0, CS=1, SS=2, DS=3, FS=4, GS=5)
    let seg_names = ["ES", "CS", "SS", "DS", "FS", "GS"];
    for i in 0..6usize {
        let sel = *global_pointers::sreg.offset(i as isize);
        let base = *global_pointers::segment_offsets.offset(i as isize);
        let limit = *global_pointers::segment_limits.offset(i as isize);
        let null = *global_pointers::segment_is_null.offset(i as isize);
        let access = *global_pointers::segment_access_bytes.offset(i as isize);
        eprintln!(
            "  {}: sel={:#06x} base={:#010x} limit={:#010x} null={} access={:#04x}",
            seg_names[i], sel, base, limit, null, access,
        );
    }

    let insns = *global_pointers::instruction_counter;
    eprintln!("  insns so far: {}", insns);

    // If the IDT is supposedly set up, dump the int 8 descriptor.
    if idtr_size > 0 && idtr_offset > 0 && (idtr_offset as u32) < GUEST_MEMORY_SIZE - 64 {
        let ivt8_ptr = memory::mem8.offset(idtr_offset as isize + 8 * 8);
        eprint!("  IDT[8] (8 bytes):");
        for i in 0..8 {
            eprint!(" {:02x}", *ivt8_ptr.offset(i));
        }
        eprintln!();
    }

    // Dump 16 bytes before previous_ip and 16 bytes after EIP — previous_ip
    // is the faulting instruction start, EIP may have advanced slightly.
    let dump_from = (prev_ip as u32).saturating_sub(16);
    if dump_from + 48 < GUEST_MEMORY_SIZE {
        eprint!("  bytes @ {:#010x} (prev_ip={:#010x}, eip={:#010x}):", dump_from, prev_ip, ip);
        for i in 0..48 {
            let addr = dump_from + i;
            if addr == prev_ip as u32 {
                eprint!(" [");
            }
            let b = *memory::mem8.offset(addr as isize);
            eprint!("{:02x}", b);
            if addr == prev_ip as u32 {
                eprint!("]");
            }
            eprint!(" ");
        }
        eprintln!();
    }
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

/// Run a `BootRequest` through the manager, apply the resulting
/// handoff to the substrate, log diagnostics, and exit on failure.
/// Run the boot manager for `request`, log diagnostics, and return
/// the prepared [`boot::BootHandoff`].  Aborts the process with
/// `exit(1)` on any boot error so caller code never has to
/// unwrap-or-exit manually.
///
/// Unlike the previous `run_boot_or_exit` shape, this function does
/// **not** apply the handoff to v86-core.  The caller is responsible
/// for running `unsafe { boot::apply::apply_handoff(&handoff) }`
/// after substrate validation has accepted the handoff's memory
/// segment placement.  This keeps the ordering
/// `prepare → substrate instantiate → apply → run` explicit and
/// lets the substrate's resource map reject out-of-range segments
/// before any bytes land in guest memory.
fn prepare_boot_or_exit(request: &boot::BootRequest) -> boot::BootHandoff {
    let (result, diagnostics) = boot::manager::run(request);
    boot::manager::log_diagnostics(&diagnostics);
    let handoff = match result {
        Ok(h) => h,
        Err(err) => {
            eprintln!("v86 boot: failed: {}", err);
            std::process::exit(1);
        }
    };
    for note in &handoff.metadata.notes {
        eprintln!("v86 boot:   handoff note: {}", note);
    }
    handoff
}

/// Synthesize a tiny default disk image: a single 512-byte MBR
/// containing the hand-crafted "Booted from disk!" boot sector,
/// padded out to 1 MiB so SeaBIOS sees a meaningful drive size.
fn default_disk_image() -> Vec<u8> {
    const SECTOR_BYTES: usize = 512;
    const TOTAL_SECTORS: usize = 2016; // 1 MiB-ish
    let mut disk = vec![0u8; TOTAL_SECTORS * SECTOR_BYTES];

    // Code at offset 0x00.
    disk[..DEFAULT_BOOT_SECTOR.len()].copy_from_slice(DEFAULT_BOOT_SECTOR);
    // Message at offset 0x15 (matches `mov si, 0x7C15` in the code).
    disk[0x15..0x15 + DEFAULT_BOOT_MSG.len()].copy_from_slice(DEFAULT_BOOT_MSG);
    // 0xAA55 boot signature.
    disk[510] = 0x55;
    disk[511] = 0xAA;
    disk
}

/// Read a guest ROM / image file from the WASI preopen filesystem.
/// Aborts the process with a clear message if the file is missing —
/// you almost certainly forgot the `--dir=` argument to wasmtime.
fn load_file(label: &str, path: &str) -> Vec<u8> {
    eprintln!("v86 wasip2: loading {} from {}", label, path);
    match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => {
            eprintln!(
                "v86 wasip2: failed to read {} ({}): {}\n\
                 hint: pass `--dir=.::/` to wasmtime so the component can\n\
                 see the workspace, or set V86_{} to a different path.",
                label,
                path,
                err,
                label.to_uppercase().replace(' ', "_"),
            );
            std::process::exit(1);
        }
    }
}

/// Non-fatal variant of `load_file`: returns None if the file isn't
/// there instead of exiting.  Used for optional asset files (e.g.
/// the UEFI disk image for OVMF mode).
fn try_load_file(label: &str, path: &str) -> Option<Vec<u8>> {
    match std::fs::read(path) {
        Ok(bytes) => {
            eprintln!("v86 wasip2: loading {} from {}", label, path);
            Some(bytes)
        }
        Err(_) => {
            eprintln!("v86 wasip2: {} at {} not found — skipping", label, path);
            None
        }
    }
}

/// Root of the local netboot cache.  URLs referenced in an iPXE
/// script are mapped to files under this directory — see
/// `resolve_netboot_artifact` for the mapping rules.  Override
/// with `V86_NETBOOT_CACHE`.
const DEFAULT_NETBOOT_CACHE: &str = "/assets/netboot";

/// Resolve an artifact referenced by an iPXE script's `kernel` /
/// `initrd` directive into bytes.  Handles four name shapes:
///
///   * `bzImage`   → reads from `V86_BZIMAGE` (default
///                   `/assets/buildroot-bzimage68.bin`).  This is the
///                   same path `V86_MODE=linux` uses, so the netboot
///                   test boots the same kernel it did before.
///   * `initramfs` → synthesises an in-process cpio archive from
///                   `V86_BUSYBOX` (same as linux mode).
///   * `http://`,
///     `https://`  → cache-first: strip the scheme and host, join the
///                   remaining path onto `V86_NETBOOT_CACHE`, read the
///                   file if it exists.  On cache miss fall through to
///                   a real HTTP GET via `wasi:http/outgoing-handler`
///                   (wstd) and, on success, persist the fetched bytes
///                   back into the cache so subsequent boots are
///                   fast.  Setting `V86_NETBOOT_ALLOW_HTTP=0` disables
///                   the fetch fall-through for offline / deterministic
///                   runs.
///   * anything
///     else         → reads the name as a plain preopen-relative
///                   path, same as the v1 behavior.
fn resolve_netboot_artifact(
    label: &str,
    name: &str,
    bzimage_path: &str,
    busybox_path: &str,
) -> Result<Vec<u8>, String> {
    if name == "bzImage" {
        return Ok(load_file("bzImage", bzimage_path));
    }
    if name == "initramfs" {
        let busybox = load_file("busybox", busybox_path);
        return Ok(initramfs::build(&busybox));
    }
    if let Some(path) = strip_url_scheme(name) {
        let cache_root = env_or("V86_NETBOOT_CACHE", DEFAULT_NETBOOT_CACHE);
        // Joined path always starts with `/` because `path` already
        // begins with the URL's path component (which starts with
        // `/` after the host).  We strip the leading `/` to avoid
        // `/assets/netboot//bzImage` corner cases.
        let joined = format!(
            "{}/{}",
            cache_root.trim_end_matches('/'),
            path.trim_start_matches('/'),
        );
        if let Ok(bytes) = std::fs::read(&joined) {
            eprintln!(
                "v86 wasip2: netboot URL {:?} → cache hit {:?} ({} bytes)",
                name,
                joined,
                bytes.len(),
            );
            return Ok(bytes);
        }
        eprintln!(
            "v86 wasip2: netboot URL {:?} → cache miss at {:?}",
            name, joined,
        );
        let allow_http = env_or("V86_NETBOOT_ALLOW_HTTP", "1");
        if allow_http == "0" {
            return Err(format!(
                "cache miss for {} and V86_NETBOOT_ALLOW_HTTP=0 disables \
                 wasi-http fall-through; pre-populate {}",
                name, joined,
            ));
        }
        eprintln!("v86 wasip2: fetching {:?} via wasi-http", name);
        let bytes = http_get(name)?;
        eprintln!(
            "v86 wasip2: fetched {} bytes from {:?}",
            bytes.len(),
            name,
        );
        // Best-effort cache write.  Failures don't abort the boot —
        // the next run will just re-fetch.  Create parent directories
        // as needed so the first fetch under a fresh cache root works.
        if let Some(parent) = std::path::Path::new(&joined).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::write(&joined, &bytes) {
            Ok(()) => eprintln!("v86 wasip2: cached to {:?}", joined),
            Err(e) => eprintln!(
                "v86 wasip2: cache write to {:?} failed: {} (non-fatal)",
                joined, e,
            ),
        }
        return Ok(bytes);
    }
    Ok(load_file(label, name))
}

/// Fetch a URL via `wasi:http/outgoing-handler`, returning the full
/// response body as bytes.  Uses `wstd`'s async HTTP client under
/// `wstd::runtime::block_on` because main.rs is synchronous — the
/// netboot arm is the only caller and happens once at startup.
///
/// Errors are mapped to `String` for the resolver's uniform error
/// path.  Non-success HTTP statuses (e.g. 404) are reported as
/// errors with the status code included.
fn http_get(url: &str) -> Result<Vec<u8>, String> {
    use wstd::http::{Body, BodyExt, Client, Request};

    wstd::runtime::block_on(async {
        let client = Client::new();
        let uri: wstd::http::Uri =
            url.parse().map_err(|e| format!("parse {url}: {e}"))?;
        let request = Request::builder()
            .uri(uri)
            .body(Body::empty())
            .map_err(|e| format!("build request {url}: {e}"))?;
        let response = client
            .send(request)
            .await
            .map_err(|e| format!("send {url}: {e}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("HTTP {} for {}", status, url));
        }
        let body = response
            .into_body()
            .into_boxed_body()
            .collect()
            .await
            .map_err(|e| format!("collect body {url}: {e}"))?;
        Ok(body.to_bytes().to_vec())
    })
}

/// If `name` looks like an `http://host/path` or `https://host/path`
/// URL, strip the scheme and host and return the path component.
/// Otherwise return None.  We deliberately don't validate the host
/// — any host name is acceptable because the cache lookup only
/// uses the path.
fn strip_url_scheme(name: &str) -> Option<&str> {
    let rest = name
        .strip_prefix("http://")
        .or_else(|| name.strip_prefix("https://"))?;
    // Skip past the authority ("host" or "host:port") to the first
    // `/` of the path.  If there's no `/`, the URL has no path and
    // we return None (unreachable in practice for iPXE scripts).
    rest.find('/').map(|i| &rest[i..])
}

/// Register the core device contracts present in every machine mode:
/// PIT (Timer) and RTC (Rtc).
///
/// The PIC (InterruptController), CPU (CpuCore), and RAM (Memory)
/// are intrinsic to the v86 interpreter and have no standalone
/// adapter in v1.
fn register_core_contracts(registry: &mut device::ContractRegistry) {
    register_ready(registry, Box::new(device::stubs::PitDevice));
    register_ready(registry, Box::new(device::stubs::RtcDevice));
}

/// Register a device contract, attach it, and mark it ready.
///
/// Panics on failure — a registration error at startup indicates a
/// programming error (e.g. duplicate id), not a runtime condition.
fn register_ready(registry: &mut device::ContractRegistry, dev: Box<dyn device::DeviceContract>) {
    let id = dev.device_id().to_string();
    registry.register(dev).unwrap_or_else(|e| panic!("register {id}: {e}"));
    registry.attach(&id).unwrap_or_else(|e| panic!("attach {id}: {e}"));
    registry.ready(&id).unwrap_or_else(|e| panic!("ready {id}: {e}"));
}

/// Register the NE2000 contract adapter with the machine's
/// [`device::ContractRegistry`], advance it to `Ready`, and return
/// a separate [`device::NetworkDataPlane`] instance for use on the
/// hot frame-injection path.
///
/// Two `Ne2kNetworkDevice` instances are created:
///
/// 1. The **registry instance** — owns the lifecycle state machine
///    (`Declared → Attached → Ready`).  Its stats reflect frames
///    injected through the registry's diagnostics surface.
/// 2. The **data-plane instance** — held outside the registry as a
///    `Box<dyn NetworkDataPlane>`.  Used by the main loop to inject
///    TCP-gateway tick frames through the contract surface rather
///    than calling `ne2k_pci::push_rx` directly.
///
/// Both wrap the same `ne2k_pci` module-level globals, so they
/// agree on the underlying chip state.  Link state is tracked
/// independently; both start `Up`.
///
/// Called after `configure_ne2k_from_env()` so the bridge mode is
/// already set before the lifecycle hooks run.  Panics on failures
/// (which indicate a programming error, not a runtime condition).
fn attach_ne2k_contract(
    registry: &mut device::ContractRegistry,
) -> Box<dyn device::NetworkDataPlane> {
    let dev = device::ne2k::Ne2kNetworkDevice::new();
    registry
        .register(Box::new(dev))
        .expect("ne2k-pci-0 contract registration");
    registry.attach("ne2k-pci-0").expect("ne2k-pci-0 attach");
    registry.ready("ne2k-pci-0").expect("ne2k-pci-0 ready");
    eprintln!("v86 wasip2: ne2k-pci-0 contract Ready (MMIO 0xC100+32, IRQ 11)");

    // Data-plane instance: same adapter, link Up from construction.
    Box::new(device::ne2k::Ne2kNetworkDevice::for_data_plane())
}

/// Apply NE2000-related environment-variable toggles to the
/// freshly-registered chip.  Reads:
///
///   * `V86_NE2K_BRIDGE` — `off` (default), `loopback`, or
///     `responder`.  `loopback` bounces every TX frame back as RX
///     (session 1's pipeline exerciser); `responder` runs the
///     hand-rolled ARP + ICMP-echo responder from `net_bridge`.
///   * `V86_NE2K_BRIDGE_IP` — dotted-quad IPv4 address the bridge
///     responds for (default `10.0.0.1`, only meaningful in
///     `responder` mode).
///   * `V86_NE2K_LOOPBACK` — legacy alias for
///     `V86_NE2K_BRIDGE=loopback`.  Kept so older scripts still
///     work; ignored if `V86_NE2K_BRIDGE` is also set.
fn configure_ne2k_from_env() {
    use v86_devices::net_bridge::{configure, Bridge, BridgeMode, DEFAULT_BRIDGE_IP, DEFAULT_BRIDGE_MAC};

    let legacy_loopback = env_or("V86_NE2K_LOOPBACK", "0") != "0";
    let mode_str = env_or(
        "V86_NE2K_BRIDGE",
        if legacy_loopback { "loopback" } else { "off" },
    );
    let mode = match mode_str.as_str() {
        "off" => BridgeMode::Off,
        "loopback" => BridgeMode::Loopback,
        "responder" => BridgeMode::Responder,
        "gateway" => BridgeMode::Gateway,
        other => {
            eprintln!(
                "v86 wasip2: unknown V86_NE2K_BRIDGE={other:?}, falling back to off"
            );
            BridgeMode::Off
        }
    };
    let ip = env_or("V86_NE2K_BRIDGE_IP", "10.0.0.1");
    let parsed_ip = parse_ipv4(&ip).unwrap_or_else(|| {
        eprintln!(
            "v86 wasip2: invalid V86_NE2K_BRIDGE_IP={ip:?}, using default 10.0.0.1"
        );
        DEFAULT_BRIDGE_IP
    });
    configure(Bridge {
        mac: DEFAULT_BRIDGE_MAC,
        ip: parsed_ip,
        mode,
    });
    if mode != BridgeMode::Off {
        v86_devices::ne2k_pci::set_rx_logging(true);
        eprintln!(
            "v86 wasip2: NE2000 bridge = {mode:?}, bridge IP = {}.{}.{}.{}",
            parsed_ip[0], parsed_ip[1], parsed_ip[2], parsed_ip[3],
        );
    }
}

/// Parse a dotted-quad IPv4 string like "10.0.0.1" into a 4-byte
/// array.  Returns `None` on anything malformed — the bridge falls
/// back to its default in that case.
fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    let mut out = [0u8; 4];
    let mut parts = s.split('.');
    for b in out.iter_mut() {
        *b = parts.next()?.parse::<u8>().ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(out)
}

/// Mark stdin (fd 0) non-blocking via a direct WASI call so subsequent
/// `fd_read`s return immediately when no bytes are waiting.  Silent on
/// failure — `poll_stdin` handles errors gracefully either way, and
/// environments where stdin isn't a fdstat-configurable fd (e.g. piped
/// input) simply behave as before.
fn set_stdin_nonblocking() {
    unsafe {
        let stat = match wasi::fd_fdstat_get(0) {
            Ok(s) => s,
            Err(_) => return,
        };
        let _ = wasi::fd_fdstat_set_flags(0, stat.fs_flags | wasi::FDFLAGS_NONBLOCK);
    }
}

/// Non-blocking drain of host stdin into the UART's RX FIFO.  Called
/// once per main_loop iteration.  Reads up to 64 bytes per call —
/// enough to keep up with a human typist without starving the CPU.
fn poll_stdin() {
    let mut buf = [0u8; 64];
    let iov = wasi::Iovec {
        buf: buf.as_mut_ptr(),
        buf_len: buf.len(),
    };
    let n = match unsafe { wasi::fd_read(0, &[iov]) } {
        Ok(n) => n,
        Err(_) => return, // EAGAIN or error — no data
    };
    if n > 0 {
        // Filter out null bytes — the browser stdin shim returns
        // 0x00 as a keepalive to prevent fd_read from returning
        // EOF (which kills the shell).
        let real: Vec<u8> = buf[..n].iter().copied().filter(|&b| b != 0).collect();
        if !real.is_empty() {
            // P1.1b debug: log when input arrives.
            static STDIN_LOG_ONCE: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !STDIN_LOG_ONCE.swap(true, std::sync::atomic::Ordering::Relaxed) {
                eprintln!(
                    "v86 stdin: first input received: {} bytes insns={}",
                    real.len(),
                    unsafe { *v86_core::cpu::global_pointers::instruction_counter },
                );
            }
            v86_devices::uart::push_rx(&real);
            v86_devices::virtio::console_push_rx(&real);
        }
    }
}

/// Print a concise contract registry summary at machine teardown.
///
/// Emits one line per registered device with: id, class, final
/// lifecycle state, MMIO ranges, IRQ lines, and DMA hint count.
/// Helps diagnose lifecycle issues (a device stuck in Attached
/// indicates an on_ready failure) and confirms the resource
/// footprint that was declared.
fn dump_contract_diagnostics(
    registry: &device::ContractRegistry,
    determinism: boot::DeterminismMode,
) {
    let diags = registry.diagnostics();
    if diags.is_empty() {
        return;
    }
    eprintln!("v86 wasip2: --- contract registry ---");
    for d in &diags {
        let mmio: Vec<String> = d
            .resources
            .mmio
            .iter()
            .map(|r| format!("0x{:04x}+{}", r.base, r.size))
            .collect();
        let irqs: Vec<String> =
            d.resources.irq.iter().map(|i| format!("IRQ{}", i.irq)).collect();
        let dma_count = d.resources.dma.len();
        eprint!(
            "v86 wasip2:   {:16} [{:20}] {:10}",
            d.device_id,
            d.device_class.as_str(),
            d.state.as_str(),
        );
        if !mmio.is_empty() {
            eprint!("  mmio=[{}]", mmio.join(", "));
        }
        if !irqs.is_empty() {
            eprint!("  irq=[{}]", irqs.join(", "));
        }
        if dma_count > 0 {
            eprint!("  dma={dma_count}");
        }
        if let Some(err) = &d.last_error {
            eprint!("  err={err:?}");
        }
        eprintln!();
    }
    eprintln!("v86 wasip2: --- end contract registry ---");

    for v in registry.determinism_violations() {
        let sources: Vec<&str> =
            v.sources.iter().map(|s| s.as_str()).collect();
        let (tag, detail) = match determinism {
            boot::DeterminismMode::BestEffort => (
                "note",
                "non-determinism present but BestEffort mode allows it",
            ),
            boot::DeterminismMode::Pinned => (
                "warning",
                "Pinned mode: non-determinism may break reproducibility",
            ),
            boot::DeterminismMode::Strict => (
                "ERROR",
                "Strict mode: non-deterministic device is not allowed",
            ),
        };
        eprintln!(
            "v86 wasip2: DETERMINISM {tag}: {} [{}] sources=[{}] — {detail}",
            v.device_id,
            v.device_class.as_str(),
            sources.join(", "),
        );
    }

    for c in registry.mmio_conflicts() {
        eprintln!(
            "v86 wasip2: MMIO CONFLICT: {} ({}) overlaps {} ({}) at \
             0x{:04x}+{} bytes",
            c.device_a, c.range_a_label,
            c.device_b, c.range_b_label,
            c.overlap_base, c.overlap_size,
        );
    }
    for c in registry.irq_conflicts() {
        eprintln!(
            "v86 wasip2: IRQ CONFLICT: {} and {} both claim IRQ{}{}",
            c.device_a, c.device_b, c.irq,
            if c.both_level_triggered { " (level-triggered, sharing may be intentional)" } else { "" },
        );
    }
}

fn dump_io_log() {
    let entries = devio::take_log();
    if entries.is_empty() {
        eprintln!("v86 wasip2: no port I/O observed");
        return;
    }
    eprintln!("v86 wasip2: observed {} unique port accesses", entries.len());
    for e in entries.iter().take(64) {
        let w = match e.width {
            devio::Width::Byte => 'b',
            devio::Width::Word => 'w',
            devio::Width::Dword => 'd',
        };
        let d = match e.dir {
            devio::Dir::Read => "rd",
            devio::Dir::Write => "wr",
        };
        match e.first_value_written {
            Some(v) => eprintln!(
                "  {} {} 0x{:04x}  x{:<6}  (first value = 0x{:0x})",
                w, d, e.port, e.count, v,
            ),
            None => eprintln!("  {} {} 0x{:04x}  x{}", w, d, e.port, e.count),
        }
    }
    if entries.len() > 64 {
        eprintln!("  ... {} more", entries.len() - 64);
    }
}
