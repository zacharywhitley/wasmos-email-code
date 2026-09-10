//! Fly persistent-volume metadata layer.
//!
//! Unlike the sibling `wasmos-platform-cloudflare::r2` / `kv` modules,
//! this module does NOT wrap byte-level I/O. Fly `[mounts]` volumes
//! appear as regular Linux mount points inside the Firecracker microVM
//! — `wasi:filesystem` already gives the wasm guest full byte-level
//! access. The value-add here is **identity tagging**: which mount
//! point corresponds to which Fly-volume name, region, and (where
//! reachable) size.
//!
//! ## Detection strategy
//!
//! Two layered sources, in this precedence order:
//!
//! 1. **Env-provided manifest** — [`crate::VOLUMES_ENV`]
//!    (`WASMOS_FLY_VOLUMES=name1:/mount1,name2:/mount2`). Fully
//!    replaces the auto-detected mount list when set. This is the
//!    reliable path: the operator declares the mapping once in
//!    `[env]` of `fly.toml` and it survives across `/proc/mounts`
//!    schema drift.
//! 2. **`/proc/mounts` auto-detection** — parses each line and keeps
//!    only entries whose mount-point path starts with `/var/lib/`,
//!    `/data`, or `/mnt` (the conventional Fly-volume mount roots)
//!    AND whose device path looks like a Fly volume device (`/dev/vd*`
//!    on modern Firecracker). The volume `name` cannot be recovered
//!    from `/proc/mounts` alone — Fly does not stamp the volume name
//!    into the mount source — so this fallback derives the name from
//!    the mount-point basename (`/var/lib/wasmos` → `wasmos`).
//!
//! The auto-detection is deliberately conservative: it MUST NOT
//! misclassify a host-managed mount (e.g. `/proc`, `/sys`, `/tmp`) as
//! a Fly volume. Operators who need certainty are pointed at the env
//! manifest.
//!
//! ## Not scoped
//!
//! * Actual mount-and-unmount operations. Fly manages that side; the
//!   crate only describes what's already mounted.
//! * Size metadata beyond what `/proc/mounts` carries (which is
//!   nothing — the size is discoverable via `statvfs`, but that's out
//!   of scope for the identity-tagging pass).
//! * Cross-machine volume discovery (the Machines API surfaces peer
//!   machine volumes; that lives on [`crate::machines`]).

use std::fs;
use std::path::PathBuf;

use crate::FlyEnv;

/// Prefixes on the mount-point path that mark a mount as a
/// "conventional Fly-volume destination". Kept conservative — only
/// paths under these roots are considered by `/proc/mounts` auto-detect.
///
/// * `/var/lib/` — the Fly docs' example destination
///   (`/var/lib/wasmos` in this repo).
/// * `/data` — a common Fly community convention.
/// * `/mnt` — the Linux-generic mount root; Fly operators sometimes
///   land volumes here for parity with other cloud providers.
pub const CONVENTIONAL_MOUNT_ROOTS: &[&str] = &["/var/lib/", "/data", "/mnt"];

/// Device-path prefixes that identify a Fly-mounted volume in
/// `/proc/mounts`. Firecracker attaches volumes as `virtio-blk`
/// devices, which the kernel names `/dev/vd<letter>`. Anything not
/// matching is filtered out — this keeps `/proc` / `/sys` / tmpfs
/// entries from being misclassified.
pub const VOLUME_DEVICE_PREFIXES: &[&str] = &["/dev/vd", "/dev/sd"];

/// Immutable per-volume metadata. Values pass straight into the
/// [`crate::security`] configuration bag on emitted rows, so anything
/// stamped here rides through to the operator UX / audit log verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlyVolumeInfo {
    /// Fly-volume name — the identifier operators create with
    /// `fly volumes create <name>`. Corresponds to `[mounts].source`
    /// in `fly.toml`. When derived from `/proc/mounts` the name is
    /// the mount-point basename.
    pub name: String,
    /// Absolute path where the volume is mounted inside the
    /// Firecracker microVM. Corresponds to `[mounts].destination`.
    pub mount_point: PathBuf,
    /// Fly region tag (`iad`, `sjc`, `fra`, …). Copied from
    /// [`crate::FLY_REGION_ENV`] on the current machine; `None` when
    /// the Fly runtime didn't stamp `FLY_REGION` (rare in production;
    /// common in tests).
    pub region: Option<String>,
    /// Optional size hint in bytes. Currently always `None` — reserved
    /// for a future `statvfs`-based pass that reads the on-disk
    /// capacity. Kept in the struct now so downstream consumers don't
    /// break when the pass lands.
    pub size_bytes_hint: Option<u64>,
}

impl FlyVolumeInfo {
    /// Bare-minimum constructor. Callers that want to hand-build a
    /// volume info (typically tests) can use this instead of parsing
    /// a manifest string.
    #[must_use]
    pub fn new(name: impl Into<String>, mount_point: impl Into<PathBuf>) -> Self {
        Self {
            name: name.into(),
            mount_point: mount_point.into(),
            region: None,
            size_bytes_hint: None,
        }
    }

    /// Attach a region tag. Chainable so the env-driven path can
    /// stamp `FLY_REGION` onto every parsed entry with one call site.
    #[must_use]
    pub fn with_region(mut self, region: impl Into<String>) -> Self {
        self.region = Some(region.into());
        self
    }
}

/// Enumerable catalogue of Fly-attached volumes on the current
/// machine. Constructed from env / `/proc/mounts` (see the module
/// docs); read-only afterwards.
#[derive(Debug, Clone, Default)]
pub struct FlyVolumeCatalog {
    volumes: Vec<FlyVolumeInfo>,
}

impl FlyVolumeCatalog {
    /// Empty catalogue — no volumes known. Useful as a resolver's
    /// "no-op" starting point and for tests that don't want any
    /// volume rows emitted.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Build a catalogue from an already-parsed set of volume entries.
    /// Bypasses env / `/proc/mounts` inspection entirely — intended
    /// for testing and for callers that maintain their own volume
    /// registry outside this crate.
    #[must_use]
    pub fn from_entries(volumes: Vec<FlyVolumeInfo>) -> Self {
        Self { volumes }
    }

    /// Build a catalogue from a manifest string in
    /// `<name1>:/mount1,<name2>:/mount2` format.
    ///
    /// Entries missing the `:` separator, or with empty name /
    /// mount-point halves, are silently skipped — the manifest is
    /// operator-facing and a bad entry should not crash the daemon.
    /// The skip is observable through the returned length: a
    /// two-entry manifest that only parses one gives a one-length
    /// catalogue. Callers that want strict validation can compare
    /// the manifest's comma count to the catalogue's length.
    #[must_use]
    pub fn from_manifest(manifest: &str, region: Option<&str>) -> Self {
        let mut volumes = Vec::new();
        for entry in manifest.split(',') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let Some((name, mount)) = entry.split_once(':') else {
                continue;
            };
            let name = name.trim();
            let mount = mount.trim();
            if name.is_empty() || mount.is_empty() {
                continue;
            }
            let mut info = FlyVolumeInfo::new(name, PathBuf::from(mount));
            if let Some(r) = region {
                info = info.with_region(r);
            }
            volumes.push(info);
        }
        Self { volumes }
    }

    /// Build a catalogue by parsing an already-read `/proc/mounts`
    /// snapshot. Public + pure so tests can inject the exact bytes
    /// they want to parse without touching the host's real
    /// `/proc/mounts`.
    ///
    /// The parse is line-oriented — each line whitespace-splits to
    /// `device mount_point fs_type options dump pass` per the
    /// `proc(5)` `/proc/mounts` schema. A line is kept iff its
    /// `device` starts with a [`VOLUME_DEVICE_PREFIXES`] entry AND
    /// its `mount_point` starts with a [`CONVENTIONAL_MOUNT_ROOTS`]
    /// entry. Both filters are conservative — a bare `/dev/sda1`
    /// mounted at `/` is NOT classified as a Fly volume.
    ///
    /// Volume `name` is derived from the mount-point basename — Fly
    /// does not stamp the volume name into the mount source, so this
    /// is the best we can do without operator input. Callers that
    /// need the exact `fly volumes create` name should set the env
    /// manifest instead.
    #[must_use]
    pub fn from_proc_mounts(contents: &str, region: Option<&str>) -> Self {
        let mut volumes = Vec::new();
        for line in contents.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut cols = line.split_whitespace();
            let Some(device) = cols.next() else { continue };
            let Some(mount_point) = cols.next() else {
                continue;
            };
            if !VOLUME_DEVICE_PREFIXES.iter().any(|p| device.starts_with(p)) {
                continue;
            }
            if !CONVENTIONAL_MOUNT_ROOTS
                .iter()
                .any(|p| mount_point.starts_with(p))
            {
                continue;
            }
            let name = PathBuf::from(mount_point)
                .file_name()
                .map(|os| os.to_string_lossy().into_owned())
                .unwrap_or_else(|| mount_point.trim_start_matches('/').to_string());
            if name.is_empty() {
                continue;
            }
            let mut info = FlyVolumeInfo::new(name, PathBuf::from(mount_point));
            if let Some(r) = region {
                info = info.with_region(r);
            }
            volumes.push(info);
        }
        Self { volumes }
    }

    /// Resolve a catalogue from the crate's env-var convention.
    /// Applies the precedence documented on the module: env manifest
    /// wins over `/proc/mounts`. When neither is available (env unset
    /// AND `/proc/mounts` unreadable OR empty of matching entries),
    /// returns an empty catalogue.
    ///
    /// `/proc/mounts` is only consulted on Linux hosts (via
    /// [`std::fs::read_to_string`] — the "file" is a virtual kernel
    /// interface; on macOS / Windows the read fails, and the empty
    /// catalogue is returned). This is the documented behaviour —
    /// operators running tests on their laptop should use the env
    /// manifest rather than relying on `/proc/mounts` scaffolding.
    #[must_use]
    pub fn from_env(env: &FlyEnv) -> Self {
        if let Some(manifest) = env.volumes.as_deref() {
            return Self::from_manifest(manifest, env.region.as_deref());
        }
        // No env manifest — try /proc/mounts. Missing / unreadable
        // /proc/mounts collapses to the empty catalogue.
        match fs::read_to_string("/proc/mounts") {
            Ok(contents) => Self::from_proc_mounts(&contents, env.region.as_deref()),
            Err(_) => Self::empty(),
        }
    }

    /// Every volume in the catalogue, in the order it was discovered.
    /// Env-manifest order is stable (input order); `/proc/mounts`
    /// order matches the kernel's mount table order.
    #[must_use]
    pub fn list_volumes(&self) -> &[FlyVolumeInfo] {
        &self.volumes
    }

    /// Look up one volume by [`FlyVolumeInfo::name`]. First-match
    /// wins if the operator declared duplicates (which is an
    /// operator error the crate does not try to correct).
    #[must_use]
    pub fn get_volume(&self, name: &str) -> Option<&FlyVolumeInfo> {
        self.volumes.iter().find(|v| v.name == name)
    }

    /// Convenience — is this catalogue empty? Used by
    /// [`crate::security::discover_providers`] to decide whether to
    /// emit any `platform-fly-volume` rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.volumes.is_empty()
    }

    /// Total volume count. Included for symmetry with `is_empty` —
    /// callers with paged UI want the count separately.
    #[must_use]
    pub fn len(&self) -> usize {
        self.volumes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FlyEnv;

    // -----------------------------------------------------------------
    // Manifest parsing
    // -----------------------------------------------------------------

    #[test]
    fn list_volumes_parses_env_convention() {
        // The doc'd shape: `name1:/mount1,name2:/mount2`. Both entries
        // must survive with their exact name + mount point.
        let cat =
            FlyVolumeCatalog::from_manifest("wasmos_state:/var/lib/wasmos,data:/data", Some("iad"));
        assert_eq!(cat.len(), 2);
        assert_eq!(cat.list_volumes()[0].name, "wasmos_state");
        assert_eq!(
            cat.list_volumes()[0].mount_point,
            PathBuf::from("/var/lib/wasmos"),
        );
        assert_eq!(cat.list_volumes()[0].region.as_deref(), Some("iad"));
        assert_eq!(cat.list_volumes()[1].name, "data");
        assert_eq!(cat.list_volumes()[1].mount_point, PathBuf::from("/data"));
    }

    #[test]
    fn manifest_tolerates_whitespace_and_skips_bad_entries() {
        // A trailing comma, whitespace padding, and one deliberately
        // malformed entry (`bad-no-colon`) should not crash the parse.
        let cat = FlyVolumeCatalog::from_manifest(
            "  wasmos_state : /var/lib/wasmos , bad-no-colon , : /empty-name , data:/data,",
            None,
        );
        assert_eq!(cat.len(), 2);
        assert_eq!(cat.list_volumes()[0].name, "wasmos_state");
        assert_eq!(cat.list_volumes()[1].name, "data");
    }

    // -----------------------------------------------------------------
    // /proc/mounts fallback
    // -----------------------------------------------------------------

    #[test]
    fn list_volumes_falls_back_to_proc_mounts_when_env_absent() {
        // A synthesised /proc/mounts fixture with the two entries the
        // filter keeps (a virtio disk under /var/lib and one under
        // /data) plus three entries it must drop (a tmpfs, a /proc
        // entry, and a virtio disk mounted at `/` — the root filesystem
        // is not a Fly volume).
        let proc_mounts = "\
proc /proc proc rw,nosuid,nodev,noexec,relatime 0 0
tmpfs /tmp tmpfs rw,nosuid,nodev 0 0
/dev/vda / ext4 rw,relatime 0 0
/dev/vdb /var/lib/wasmos ext4 rw,relatime 0 0
/dev/vdc /data ext4 rw,relatime 0 0
";
        let cat = FlyVolumeCatalog::from_proc_mounts(proc_mounts, Some("sjc"));
        assert_eq!(cat.len(), 2);
        // Derived name = mount-point basename.
        assert_eq!(cat.list_volumes()[0].name, "wasmos");
        assert_eq!(
            cat.list_volumes()[0].mount_point,
            PathBuf::from("/var/lib/wasmos"),
        );
        assert_eq!(cat.list_volumes()[0].region.as_deref(), Some("sjc"));
        assert_eq!(cat.list_volumes()[1].name, "data");
    }

    #[test]
    fn proc_mounts_filter_ignores_non_virtio_devices() {
        // A loopback + a bind mount under /var/lib both look like
        // "conventional" mount points but the device prefix does not
        // match — they must be skipped.
        let proc_mounts = "\
/dev/loop0 /var/lib/snap ext4 rw 0 0
overlay /var/lib/overlay overlay rw 0 0
";
        let cat = FlyVolumeCatalog::from_proc_mounts(proc_mounts, None);
        assert!(cat.is_empty(), "unexpected: {:?}", cat.list_volumes());
    }

    #[test]
    fn proc_mounts_filter_ignores_conventional_paths_without_volume_devices() {
        // A tmpfs at /var/lib/foo — the path matches
        // CONVENTIONAL_MOUNT_ROOTS but the device does not.
        let proc_mounts = "tmpfs /var/lib/tmp tmpfs rw 0 0\n";
        let cat = FlyVolumeCatalog::from_proc_mounts(proc_mounts, None);
        assert!(cat.is_empty());
    }

    #[test]
    fn empty_proc_mounts_yields_empty_catalogue() {
        let cat = FlyVolumeCatalog::from_proc_mounts("", None);
        assert!(cat.is_empty());
    }

    // -----------------------------------------------------------------
    // Lookup
    // -----------------------------------------------------------------

    #[test]
    fn get_volume_by_name_returns_expected_metadata() {
        let cat =
            FlyVolumeCatalog::from_manifest("wasmos_state:/var/lib/wasmos,data:/data", Some("iad"));
        let v = cat.get_volume("data").expect("data volume present");
        assert_eq!(v.name, "data");
        assert_eq!(v.mount_point, PathBuf::from("/data"));
        assert_eq!(v.region.as_deref(), Some("iad"));

        assert!(cat.get_volume("nonexistent").is_none());
    }

    // -----------------------------------------------------------------
    // Env orchestration
    // -----------------------------------------------------------------

    #[test]
    fn from_env_prefers_manifest_over_proc_mounts() {
        // A non-None `volumes` short-circuits the /proc/mounts read.
        let env = FlyEnv {
            api_base: String::from("http://_api.internal:4280"),
            api_token: None,
            app_name: None,
            volumes: Some("only-one:/mnt/only".to_string()),
            region: Some("fra".to_string()),
        };
        let cat = FlyVolumeCatalog::from_env(&env);
        assert_eq!(cat.len(), 1);
        assert_eq!(cat.list_volumes()[0].name, "only-one");
        assert_eq!(cat.list_volumes()[0].region.as_deref(), Some("fra"));
    }
}
