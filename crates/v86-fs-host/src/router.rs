//! Guest-path routing between the host's real filesystem and the ZeroFS
//! subtree, plus the helper that normalizes relative-to-descriptor paths
//! into guest-absolute component vectors.

use std::path::PathBuf;

/// Routing policy: a fast host-backed base, with one guest-path subtree served
/// from ZeroFS.
#[derive(Clone)]
pub(crate) struct Router {
    /// The real host directory serving everything OUTSIDE the ZeroFS subtree.
    /// `None` = legacy all-ZeroFS mode (`V86_FS_HOST_ROOT` unset): every path
    /// is ZeroFS-backed and the guest root maps to ZeroFS inode 0.
    pub(crate) host_root: Option<PathBuf>,
    /// Guest-path components of the ZeroFS-backed subtree prefix (e.g.
    /// `["workspace"]`). Only meaningful when `host_root` is `Some`.
    pub(crate) zerofs_prefix: Vec<String>,
}

impl Router {
    /// True if `guest_path` is at or below the ZeroFS subtree prefix.
    pub(crate) fn is_zerofs(&self, guest_path: &[String]) -> bool {
        if self.host_root.is_none() {
            return true; // legacy: everything is ZeroFS
        }
        let p = &self.zerofs_prefix;
        guest_path.len() >= p.len() && guest_path[..p.len()] == p[..]
    }

    /// The ZeroFS-relative path of `guest_path` (strips the subtree prefix). In
    /// legacy mode there is no prefix, so the whole guest path is returned.
    pub(crate) fn zerofs_subpath<'a>(&self, guest_path: &'a [String]) -> &'a [String] {
        if self.host_root.is_none() {
            guest_path
        } else {
            &guest_path[self.zerofs_prefix.len()..]
        }
    }

    /// The real OS path for a host-backed `guest_path`.
    pub(crate) fn host_os_path(&self, guest_path: &[String]) -> PathBuf {
        let mut p = self.host_root.clone().unwrap_or_default();
        for c in guest_path {
            p.push(c);
        }
        p
    }
}

/// Normalize a base guest path + a relative path into guest-absolute
/// components, resolving `.`/`..` (`..` cannot escape the guest root).
pub(crate) fn resolve(base: &[String], path: &str) -> Vec<String> {
    let mut out: Vec<String> = if path.starts_with('/') {
        Vec::new()
    } else {
        base.to_vec()
    };
    for comp in path.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            c => out.push(c.to_string()),
        }
    }
    out
}
