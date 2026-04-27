//! Initramfs for V86_MODE=linux: a cpio-newc archive containing a
//! statically-linked i686 busybox and a shell script /init that runs
//! a handful of commands and then execs into busybox sh.
//!
//! Without a UART RX path the shell has no way to read user input, so
//! the "interactive" shell at the end just blocks forever on read(2).
//! That's still useful as a stopping point — anything the kernel does
//! during process death stops, and output from the earlier commands
//! stays on screen.

/// ASCII art banner stored as a plain file to avoid escape-level hell.
/// Written to /tmp/.banner by the cpio archive, printed by init.
const BANNER: &[u8] = b"\n  __      __             __  __         _    _\n  \\ \\    / /_ _ ____ __ |  \\/  |__ _ __| |_ (_)_ _  ___\n   \\ \\/\\/ / _` (_-< '  \\| |\\/| / _` / _| ' \\| | ' \\/ -_)\n    \\_/\\_/\\__,_/__/_|_|_|_|  |_\\__,_\\__|_||_|_|_||_\\___|  \n\n";

const INIT_SCRIPT: &[u8] = b"#!/bin/busybox sh\n\
/bin/busybox mkdir -p /dev /dev/pts /tmp /run /bin /sbin /usr/bin /usr/sbin\n\
/bin/busybox mknod -m 600 /dev/console c 5 1 2>/dev/null\n\
/bin/busybox mknod -m 600 /dev/ttyS0 c 4 64 2>/dev/null\n\
/bin/busybox mknod -m 666 /dev/null c 1 3 2>/dev/null\n\
/bin/busybox mknod -m 660 /dev/sda b 8 0 2>/dev/null\n\
/bin/busybox mknod -m 660 /dev/sda1 b 8 1 2>/dev/null\n\
/bin/busybox mknod -m 660 /dev/sdb b 8 16 2>/dev/null\n\
/bin/busybox mknod -m 660 /dev/sdb1 b 8 17 2>/dev/null\n\
exec </dev/ttyS0 >/dev/ttyS0 2>&1\n\
/bin/busybox mount -t proc proc /proc 2>/dev/null\n\
/bin/busybox mount -t sysfs sysfs /sys 2>/dev/null\n\
/bin/busybox mount -t devpts devpts /dev/pts 2>/dev/null\n\
/bin/busybox mount -t tmpfs tmpfs /tmp 2>/dev/null\n\
/bin/busybox --install -s /bin 2>/dev/null\n\
/bin/busybox --install -s /sbin 2>/dev/null\n\
export PATH=/bin:/sbin:/usr/bin:/usr/sbin\n\
export HOME=/root\n\
export TERM=xterm\n\
mkdir -p /root /workspace\n\
if mount -t virtiofs workspace /workspace 2>/dev/null; then\n\
  echo \"  fs: virtiofs mounted at /workspace\"\n\
elif [ -b /dev/sda ]; then\n\
  if ! mount -t ext2 -o noatime,sync /dev/sda /workspace 2>/dev/null; then\n\
    mke2fs -t ext2 -L workspace /dev/sda 2>/dev/null\n\
    mount -t ext2 -o noatime,sync /dev/sda /workspace 2>/dev/null\n\
  fi\n\
  mountpoint -q /workspace && echo \"  fs: ext2 disk at /workspace\"\n\
fi\n\
export PS1='\\[\\033[1;35m\\]wm\\[\\033[0m\\] \\[\\033[1;34m\\]\\w\\[\\033[0m\\]> '\n\
echo \"export PS1='\\\\[\\\\033[1;35m\\\\]wm\\\\[\\\\033[0m\\\\] \\\\[\\\\033[1;34m\\\\]\\\\w\\\\[\\\\033[0m\\\\]> '\" > /tmp/.profile\n\
echo \"export PATH=/bin:/sbin:/usr/bin:/usr/sbin\" >> /tmp/.profile\n\
echo \"export HOME=/root\" >> /tmp/.profile\n\
echo \"export TERM=xterm\" >> /tmp/.profile\n\
echo \"cd /workspace 2>/dev/null\" >> /tmp/.profile\n\
export ENV=/tmp/.profile\n\
printf '\\033[1;36m' ; cat /etc/banner ; printf '\\033[0m'\n\
printf '  \\033[0;37mLinux %s | %s vCPU | %s MiB RAM\\033[0m\\n' \"$(uname -r)\" \"$(cat /proc/cpuinfo 2>/dev/null | grep -c processor)\" \"$(free -m 2>/dev/null | awk '/Mem/{print $2}' || echo '64')\"\n\
printf '  \\033[0;90mType \"help\" for available commands\\033[0m\\n'\n\
printf '\\n'\n\
sync\n\
echo 3 > /proc/sys/vm/drop_caches 2>/dev/null\n\
echo 'SNAPSHOT_READY'\n\
setsid sh -c 'exec sh </dev/ttyS0 >/dev/ttyS0 2>&1'\n";

/// Build the full cpio archive and return it.  Caller supplies the
/// busybox binary as a byte slice (read from the host filesystem at
/// runtime by main.rs); the rest of the contents are static.
///
/// Contents:
///   * `dev/`            directory
///   * `dev/null`        char device (1, 3)
///   * `dev/zero`        char device (1, 5)
///   * `dev/console`     char device (5, 1) — conventional
///   * `dev/tty`         char device (5, 0)
///   * `dev/ttyS0`       char device (4, 64) — our UART, opened by
///                       the init script for stdin/stdout/stderr
///   * `proc/`           directory — mount point for procfs
///   * `sys/`            directory — mount point for sysfs
///   * `bin/`            directory
///   * `bin/busybox`     statically-linked i686 binary
///   * `init`            shell script run as PID 1
/// Build initramfs. Optional extra binaries are added to /bin/.
pub fn build_with_extras(busybox: &[u8], extras: &[(&str, &[u8])]) -> Vec<u8> {
    let extra_size: usize = extras.iter().map(|(_, d)| d.len()).sum();
    let mut cpio = Vec::with_capacity(busybox.len() + extra_size + 4096);

    cpio_append_dir(&mut cpio, "dev", 0o755);
    cpio_append_chardev(&mut cpio, "dev/null", 0o666, 1, 3);
    cpio_append_chardev(&mut cpio, "dev/zero", 0o666, 1, 5);
    cpio_append_chardev(&mut cpio, "dev/console", 0o600, 5, 1);
    cpio_append_chardev(&mut cpio, "dev/tty", 0o666, 5, 0);
    cpio_append_chardev(&mut cpio, "dev/ttyS0", 0o600, 4, 64);

    cpio_append_dir(&mut cpio, "proc", 0o755);
    cpio_append_dir(&mut cpio, "sys", 0o755);

    cpio_append_dir(&mut cpio, "bin", 0o755);
    cpio_append_file(&mut cpio, "bin/busybox", 0o100755, busybox);
    for (name, data) in extras {
        cpio_append_file(&mut cpio, &format!("bin/{}", name), 0o100755, data);
    }

    cpio_append_dir(&mut cpio, "etc", 0o755);
    cpio_append_file(&mut cpio, "etc/banner", 0o100644, BANNER);
    cpio_append_file(&mut cpio, "init", 0o100755, INIT_SCRIPT);

    cpio_append_trailer(&mut cpio);
    cpio
}

pub fn build(busybox: &[u8]) -> Vec<u8> {
    build_with_extras(busybox, &[])
}

/// Build initramfs with filesystem attachment content injected at
/// arbitrary guest paths. This is the integration point for F1.0+
/// filesystem attachments.
///
/// `fs_files` maps guest-absolute paths (e.g., "/mnt/config/app.conf")
/// to file content. Directories are created automatically.
pub fn build_with_filesystem(
    busybox: &[u8],
    extras: &[(&str, &[u8])],
    fs_files: &std::collections::BTreeMap<String, Vec<u8>>,
) -> Vec<u8> {
    let extra_size: usize = extras.iter().map(|(_, d)| d.len()).sum();
    let fs_size: usize = fs_files.values().map(|d| d.len()).sum();
    let mut cpio = Vec::with_capacity(busybox.len() + extra_size + fs_size + 8192);

    // Standard initramfs content
    cpio_append_dir(&mut cpio, "dev", 0o755);
    cpio_append_chardev(&mut cpio, "dev/null", 0o666, 1, 3);
    cpio_append_chardev(&mut cpio, "dev/zero", 0o666, 1, 5);
    cpio_append_chardev(&mut cpio, "dev/console", 0o600, 5, 1);
    cpio_append_chardev(&mut cpio, "dev/tty", 0o666, 5, 0);
    cpio_append_chardev(&mut cpio, "dev/ttyS0", 0o600, 4, 64);

    cpio_append_dir(&mut cpio, "proc", 0o755);
    cpio_append_dir(&mut cpio, "sys", 0o755);

    cpio_append_dir(&mut cpio, "bin", 0o755);
    cpio_append_file(&mut cpio, "bin/busybox", 0o100755, busybox);
    for (name, data) in extras {
        cpio_append_file(&mut cpio, &format!("bin/{}", name), 0o100755, data);
    }

    cpio_append_dir(&mut cpio, "etc", 0o755);
    cpio_append_file(&mut cpio, "etc/banner", 0o100644, BANNER);

    // Filesystem attachment content — inject at guest paths
    // First, collect all directories that need to exist
    let mut dirs_created = std::collections::BTreeSet::new();
    for path in fs_files.keys() {
        // Strip leading / for cpio (paths are relative to root)
        let rel = path.trim_start_matches('/');
        // Create all parent directories
        let mut current = String::new();
        for component in rel.split('/') {
            if !current.is_empty() {
                current.push('/');
            }
            current.push_str(component);
            // Check if this is a parent dir (not the file itself)
            if current != rel && !dirs_created.contains(&current) {
                cpio_append_dir(&mut cpio, &current, 0o755);
                dirs_created.insert(current.clone());
            }
        }
    }

    // Then, append all files
    for (path, content) in fs_files {
        let rel = path.trim_start_matches('/');
        cpio_append_file(&mut cpio, rel, 0o100644, content);
    }

    cpio_append_file(&mut cpio, "init", 0o100755, INIT_SCRIPT);

    cpio_append_trailer(&mut cpio);
    cpio
}

/// Parse a cpio-newc archive and extract file names and sizes.
/// Used for test verification of initramfs content.
pub fn list_cpio_entries(data: &[u8]) -> Vec<(String, usize)> {
    let mut entries = Vec::new();
    let mut offset = 0;

    while offset + 110 <= data.len() {
        // Verify magic
        if &data[offset..offset + 6] != b"070701" {
            break;
        }

        // Parse fields from ASCII hex
        let namesize = parse_hex(&data[offset + 94..offset + 102]) as usize;
        let filesize = parse_hex(&data[offset + 54..offset + 62]) as usize;

        // Name starts after 110-byte header
        let name_start = offset + 110;
        if name_start + namesize > data.len() { break; }

        let name_bytes = &data[name_start..name_start + namesize - 1]; // exclude NUL
        let name = String::from_utf8_lossy(name_bytes).to_string();

        if name == "TRAILER!!!" { break; }

        entries.push((name, filesize));

        // Advance: header + name (padded) + data (padded)
        let name_pad = align4(110 + namesize) - 110;
        let data_pad = align4(filesize);
        offset = offset + 110 + name_pad + data_pad;
    }

    entries
}

fn parse_hex(bytes: &[u8]) -> u32 {
    let s = std::str::from_utf8(bytes).unwrap_or("0");
    u32::from_str_radix(s, 16).unwrap_or(0)
}

fn align4(n: usize) -> usize {
    (n + 3) & !3
}

// ---- cpio newc format ------------------------------------------------------
//
// 110-byte ASCII-hex header followed by the file name (NUL-terminated,
// padded to 4 bytes), followed by the file data (padded to 4 bytes).

fn next_ino() -> u32 {
    static INO_COUNTER: std::sync::atomic::AtomicU32 =
        std::sync::atomic::AtomicU32::new(1);
    INO_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn cpio_append_file(out: &mut Vec<u8>, name: &str, mode: u32, data: &[u8]) {
    write_cpio_header(
        out,
        next_ino(),
        mode,
        1, // nlink
        data.len() as u32,
        0,
        0,
        (name.len() + 1) as u32,
    );
    out.extend_from_slice(name.as_bytes());
    out.push(0);
    pad_to_4(out);
    out.extend_from_slice(data);
    pad_to_4(out);
}

fn cpio_append_dir(out: &mut Vec<u8>, name: &str, mode: u32) {
    // S_IFDIR = 0o040000
    write_cpio_header(
        out,
        next_ino(),
        0o040000 | (mode & 0o7777),
        2, // nlink: directories usually have nlink=2
        0, // no data
        0,
        0,
        (name.len() + 1) as u32,
    );
    out.extend_from_slice(name.as_bytes());
    out.push(0);
    pad_to_4(out);
}

fn cpio_append_chardev(out: &mut Vec<u8>, name: &str, mode: u32, major: u32, minor: u32) {
    // S_IFCHR = 0o020000
    write_cpio_header(
        out,
        next_ino(),
        0o020000 | (mode & 0o7777),
        1,
        0,
        major,
        minor,
        (name.len() + 1) as u32,
    );
    out.extend_from_slice(name.as_bytes());
    out.push(0);
    pad_to_4(out);
}

fn cpio_append_trailer(out: &mut Vec<u8>) {
    write_cpio_header(out, 0, 0, 1, 0, 0, 0, b"TRAILER!!!\0".len() as u32);
    out.extend_from_slice(b"TRAILER!!!\0");
    pad_to_4(out);
}

#[allow(clippy::too_many_arguments)]
fn write_cpio_header(
    out: &mut Vec<u8>,
    ino: u32,
    mode: u32,
    nlink: u32,
    filesize: u32,
    rdevmajor: u32,
    rdevminor: u32,
    namesize: u32,
) {
    out.extend_from_slice(b"070701"); // new ASCII magic
    push_hex8(out, ino);
    push_hex8(out, mode);
    push_hex8(out, 0); // uid
    push_hex8(out, 0); // gid
    push_hex8(out, nlink);
    push_hex8(out, 0); // mtime
    push_hex8(out, filesize);
    push_hex8(out, 0); // devmajor
    push_hex8(out, 0); // devminor
    push_hex8(out, rdevmajor);
    push_hex8(out, rdevminor);
    push_hex8(out, namesize);
    push_hex8(out, 0); // check (unused for newc)
}

fn push_hex8(out: &mut Vec<u8>, value: u32) {
    let s = format!("{:08x}", value);
    out.extend_from_slice(s.as_bytes());
}

fn pad_to_4(out: &mut Vec<u8>) {
    while out.len() % 4 != 0 {
        out.push(0);
    }
}
