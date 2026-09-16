//! Host-driven ZeroFS seeding for the v86 boot path.
//!
//! Called before the guest is instantiated, using the sync `ZfsHandle` from
//! `zerofs-host` to run async ZeroFS ops on the worker thread and block for
//! completion. Two spec formats supported via env:
//!
//!   * `V86_FS_SYMLINK=/bin/sh->/bin/busybox;/bin/ls->/bin/busybox`
//!     Seeds ZeroFS with the symlinks v86's virtio-fs device can't create.
//!   * `V86_FS_PRELOAD=/host/path=/guest/path;...`
//!     Copies native host files into ZeroFS (bzImage, busybox, etc.).

use anyhow::{Context, Result};
use bytes::Bytes;

use zerofs::fs::errors::FsError;
use zerofs::fs::inode::InodeId;
use zerofs::fs::types::{SetAttributes, SetSize};
use zerofs_host::ZfsHandle;

use crate::{auth, components, creds, ROOT};

/// Ensure a directory exists at `path` (guest-absolute), creating every missing
/// component. Returns the directory's inode. Idempotent.
pub(crate) async fn ensure_dir(
    fs: &zerofs::fs::ZeroFS,
    path: &str,
) -> Result<InodeId, FsError> {
    let c = creds();
    let mut dir = ROOT;
    for comp in components(path) {
        dir = match fs.lookup(&c, dir, comp.as_bytes()).await {
            Ok(id) => id,
            Err(_) => {
                fs.mkdir(&c, dir, comp.as_bytes(), &SetAttributes::default())
                    .await?
                    .0
            }
        };
    }
    Ok(dir)
}

/// Write `data` to the guest-absolute file `path`, creating parent directories
/// and the file as needed, then truncating+overwriting. Used to seed ZeroFS with
/// the kernel bzImage + busybox before booting v86.
pub(crate) async fn write_file(
    fs: &zerofs::fs::ZeroFS,
    path: &str,
    data: &[u8],
) -> Result<(), FsError> {
    let c = creds();
    let comps: Vec<String> = components(path).into_iter().map(String::from).collect();
    let (name, parents) = comps.split_last().ok_or(FsError::InvalidArgument)?;
    let parent_path = format!("/{}", parents.join("/"));
    let dir = ensure_dir(fs, &parent_path).await?;
    let inode = match fs.lookup(&c, dir, name.as_bytes()).await {
        Ok(id) => {
            let sa = SetAttributes {
                size: SetSize::Set(0),
                ..Default::default()
            };
            fs.setattr(&c, id, &sa).await?;
            id
        }
        Err(_) => {
            fs.create(&c, dir, name.as_bytes(), &SetAttributes::default())
                .await?
                .0
        }
    };
    // Write in chunks; ZeroFS buffers until fsync.
    let mut off = 0u64;
    for chunk in data.chunks(1 << 20) {
        fs.write(&auth(), inode, off, &Bytes::copy_from_slice(chunk))
            .await?;
        off += chunk.len() as u64;
    }
    Ok(())
}

/// Create a symlink at guest-absolute `link` pointing to `target` (the link's
/// text contents), creating parent directories as needed. Idempotent-ish:
/// replaces an existing entry of the same name.
pub(crate) async fn make_symlink(
    fs: &zerofs::fs::ZeroFS,
    link: &str,
    target: &str,
) -> Result<(), FsError> {
    let c = creds();
    let comps: Vec<String> = components(link).into_iter().map(String::from).collect();
    let (name, parents) = comps.split_last().ok_or(FsError::InvalidArgument)?;
    let parent_path = format!("/{}", parents.join("/"));
    let dir = ensure_dir(fs, &parent_path).await?;
    if fs.lookup(&c, dir, name.as_bytes()).await.is_ok() {
        let _ = fs.remove(&auth(), dir, name.as_bytes()).await;
    }
    fs.symlink(
        &c,
        dir,
        name.as_bytes(),
        target.as_bytes(),
        &SetAttributes::default(),
    )
    .await
    .map(|_| ())
}

/// Seed ZeroFS with busybox symlinks under `V86_FS_SYMLINK`, a `;`-separated
/// list of `link->target` pairs. v86's virtio-fs device does NOT implement the
/// FUSE_SYMLINK opcode, so `busybox --install -s` inside the guest silently
/// fails to create /bin/sh etc.; we must pre-seed them host-side (ZeroFS DOES
/// support symlinks) so init's `exec sh` resolves.
pub(crate) fn preload_symlinks(zfs: &ZfsHandle, spec: &str) -> Result<()> {
    let mut links: Vec<(String, String)> = Vec::new();
    for pair in spec.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let (link, target) = pair
            .split_once("->")
            .with_context(|| format!("bad V86_FS_SYMLINK entry {pair:?} (want link->target)"))?;
        links.push((link.trim().to_string(), target.trim().to_string()));
    }
    if links.is_empty() {
        return Ok(());
    }
    let n = links.len();
    zfs.block(move |fs| async move {
        for (link, target) in &links {
            make_symlink(&fs, link, target)
                .await
                .map_err(|e| format!("symlink {link} -> {target}: {e:?}"))?;
        }
        fs.client_fsync()
            .await
            .map_err(|e| format!("fsync: {e:?}"))?;
        Ok::<(), String>(())
    })
    .map_err(|e| anyhow::anyhow!("preload symlinks into ZeroFS failed: {e}"))?;
    println!("[v86-fs-host] preloaded {n} symlink(s) + fsynced");
    Ok(())
}

/// Copy native host files into ZeroFS at the paths v86 will read them from, then
/// fsync so everything is durable in the object store. Spec is a `;`-separated
/// list of `host_path=guest_path` pairs from `V86_FS_PRELOAD`.
pub(crate) fn preload(zfs: &ZfsHandle, spec: &str) -> Result<()> {
    let mut jobs: Vec<(String, Vec<u8>)> = Vec::new();
    for pair in spec.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let (host, guest) = pair
            .split_once('=')
            .with_context(|| format!("bad V86_FS_PRELOAD entry {pair:?} (want host=guest)"))?;
        let data = std::fs::read(host).with_context(|| format!("reading preload file {host}"))?;
        println!(
            "[v86-fs-host] preload {} -> {} ({} bytes)",
            host,
            guest,
            data.len()
        );
        jobs.push((guest.to_string(), data));
    }
    if jobs.is_empty() {
        return Ok(());
    }
    zfs.block(move |fs| async move {
        for (guest, data) in &jobs {
            write_file(&fs, guest, data)
                .await
                .map_err(|e| format!("write {guest}: {e:?}"))?;
        }
        fs.client_fsync()
            .await
            .map_err(|e| format!("fsync: {e:?}"))?;
        Ok::<(), String>(())
    })
    .map_err(|e| anyhow::anyhow!("preload into ZeroFS failed: {e}"))?;
    println!("[v86-fs-host] preload complete + fsynced");
    Ok(())
}
