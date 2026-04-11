//! Minimal initramfs: a cpio-newc archive containing a single i386 Linux
//! ELF at `/init` that writes "Hello from init!\n" to stdout via the
//! write(2) syscall and then calls exit(0).
//!
//! Purpose: the smallest possible proof that userspace code executes on
//! the emulator.  Hand-crafted end to end so there's no cross-toolchain
//! dependency.

/// Build the full cpio archive and return it.  Cheap (~700 bytes).
///
/// Contents:
///   * `dev/`            directory
///   * `dev/console`     char device (5, 1) — conventional.
///   * `dev/ttyS0`       char device (4, 64) — the actual serial port
///                       we use for output.  Opening /dev/console fails
///                       with -ENODEV on this kernel because no console
///                       ever got promoted, but /dev/ttyS0 goes through
///                       the regular 8250 driver and works.
///   * `init`            ELF executable
pub fn build() -> Vec<u8> {
    let init_elf = build_init_elf();

    let mut cpio = Vec::with_capacity(1024);
    cpio_append_dir(&mut cpio, "dev", 0o755);
    cpio_append_chardev(&mut cpio, "dev/console", 0o600, 5, 1);
    cpio_append_chardev(&mut cpio, "dev/ttyS0", 0o600, 4, 64);
    cpio_append_file(&mut cpio, "init", 0o100755, &init_elf);
    cpio_append_trailer(&mut cpio);
    cpio
}

// ---- i386 ELF ----------------------------------------------------------------
//
// Layout (file offsets):
//   0x00..0x34  ELF32 header (52 bytes)
//   0x34..0x54  Program header (one LOAD segment, 32 bytes)
//   0x54..0x8A  Code
//   0x8A..      data: "/dev/console\0" then "Hello from init!\n"
//
// Base vaddr is 0x08048000.  Code entry point is 0x08048054.
//
// What the code does:
//   fd = open("/dev/console", O_WRONLY);    // eax = fd
//   if (fd >= 0) write(fd, msg, len);
//   exit(fd);                                // exit code = fd (or -errno)
//
// Exit code semantics, decoded from the kernel panic message:
//   do_exit((code & 0xff) << 8), so our value shifted left 8 bits.
//   0x00000?00 with ? >= 0x00 and < 0x80 => open succeeded (fd number)
//   0x0000??00 with ? >= 0x80            => -errno (negative)

const ELF_BASE_VADDR: u32 = 0x08048000;
const CODE_OFFSET: u32 = 0x54;

fn build_init_elf() -> Vec<u8> {
    let code: [u8; 54] = [
        // fd = open(path, O_WRONLY, 0)
        0xB8, 0x05, 0x00, 0x00, 0x00,       // mov eax, 5 (SYS_open)
        0xBB, 0, 0, 0, 0,                    // mov ebx, <path_vaddr>   (patched)
        0xB9, 0x01, 0x00, 0x00, 0x00,       // mov ecx, 1 (O_WRONLY)
        0xBA, 0x00, 0x00, 0x00, 0x00,       // mov edx, 0 (mode)
        0xCD, 0x80,                          // int 0x80
        // if eax < 0 jump to exit_with_eax
        0x85, 0xC0,                          // test eax, eax
        0x78, 0x13,                          // js  +0x13  (skip write)
        // write(eax, msg, msg_len)
        0x89, 0xC3,                          // mov ebx, eax (fd)
        0xB8, 0x04, 0x00, 0x00, 0x00,       // mov eax, 4 (SYS_write)
        0xB9, 0, 0, 0, 0,                    // mov ecx, <msg_vaddr>    (patched)
        0xBA, 0, 0, 0, 0,                    // mov edx, <msg_len>      (patched)
        0xCD, 0x80,                          // int 0x80
        // exit_with_eax:
        0x89, 0xC3,                          // mov ebx, eax
        0xB8, 0x01, 0x00, 0x00, 0x00,       // mov eax, 1 (SYS_exit)
        0xCD, 0x80,                          // int 0x80
    ];
    let code_len = code.len() as u32;
    let path_offset = CODE_OFFSET + code_len;
    let path = b"/dev/ttyS0\0";
    let msg_offset = path_offset + path.len() as u32;
    let msg = b"Hello from init!\n";
    let total_size = msg_offset + msg.len() as u32;

    let path_vaddr = ELF_BASE_VADDR + path_offset;
    let msg_vaddr = ELF_BASE_VADDR + msg_offset;
    let msg_len = msg.len() as u32;

    let mut out = Vec::with_capacity(total_size as usize);

    // ---- ELF32 header (52 bytes) -----------------------------------------
    out.extend_from_slice(&[
        0x7F, b'E', b'L', b'F', // magic
        1, // EI_CLASS = ELFCLASS32
        1, // EI_DATA = ELFDATA2LSB
        1, // EI_VERSION
        0, // EI_OSABI = ELFOSABI_SYSV
        0, // EI_ABIVERSION
        0, 0, 0, 0, 0, 0, 0, // EI_PAD
    ]);
    out.extend_from_slice(&2u16.to_le_bytes()); // e_type = ET_EXEC
    out.extend_from_slice(&3u16.to_le_bytes()); // e_machine = EM_386
    out.extend_from_slice(&1u32.to_le_bytes()); // e_version
    out.extend_from_slice(&(ELF_BASE_VADDR + CODE_OFFSET).to_le_bytes()); // e_entry
    out.extend_from_slice(&0x34u32.to_le_bytes()); // e_phoff
    out.extend_from_slice(&0u32.to_le_bytes()); // e_shoff
    out.extend_from_slice(&0u32.to_le_bytes()); // e_flags
    out.extend_from_slice(&0x34u16.to_le_bytes()); // e_ehsize
    out.extend_from_slice(&0x20u16.to_le_bytes()); // e_phentsize
    out.extend_from_slice(&1u16.to_le_bytes()); // e_phnum
    out.extend_from_slice(&0u16.to_le_bytes()); // e_shentsize
    out.extend_from_slice(&0u16.to_le_bytes()); // e_shnum
    out.extend_from_slice(&0u16.to_le_bytes()); // e_shstrndx

    // ---- Program header: one PT_LOAD segment -----------------------------
    out.extend_from_slice(&1u32.to_le_bytes()); // p_type = PT_LOAD
    out.extend_from_slice(&0u32.to_le_bytes()); // p_offset
    out.extend_from_slice(&ELF_BASE_VADDR.to_le_bytes()); // p_vaddr
    out.extend_from_slice(&ELF_BASE_VADDR.to_le_bytes()); // p_paddr
    out.extend_from_slice(&total_size.to_le_bytes()); // p_filesz
    out.extend_from_slice(&total_size.to_le_bytes()); // p_memsz
    out.extend_from_slice(&5u32.to_le_bytes()); // p_flags = PF_R | PF_X
    out.extend_from_slice(&0x1000u32.to_le_bytes()); // p_align

    assert_eq!(out.len() as u32, CODE_OFFSET);

    // ---- Code ------------------------------------------------------------
    // Copy the template and patch in absolute addresses.
    // Each `mov reg, imm32` is 5 bytes: one opcode byte + four little-endian
    // immediate bytes. So the imm lives at `opcode_offset + 1 ..= + 4`.
    let mut code_bytes = code;
    // mov ebx, <path_vaddr>: opcode BB at byte 5, imm at bytes 6..10.
    assert_eq!(code_bytes[5], 0xBB);
    code_bytes[6..10].copy_from_slice(&path_vaddr.to_le_bytes());
    // mov ecx, <msg_vaddr>:  opcode B9 at byte 33, imm at bytes 34..38.
    assert_eq!(code_bytes[33], 0xB9);
    code_bytes[34..38].copy_from_slice(&msg_vaddr.to_le_bytes());
    // mov edx, <msg_len>:    opcode BA at byte 38, imm at bytes 39..43.
    assert_eq!(code_bytes[38], 0xBA);
    code_bytes[39..43].copy_from_slice(&msg_len.to_le_bytes());
    out.extend_from_slice(&code_bytes);

    assert_eq!(out.len() as u32, path_offset);
    out.extend_from_slice(path);

    assert_eq!(out.len() as u32, msg_offset);
    out.extend_from_slice(msg);

    assert_eq!(out.len() as u32, total_size);
    out
}

// ---- cpio newc format ------------------------------------------------------
//
// 110-byte ASCII-hex header followed by the file name (NUL-terminated,
// padded to 4 bytes), followed by the file data (padded to 4 bytes).
// Everything is little-endian-independent because it's all ASCII hex.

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
        0, 0, // no rdev for regular files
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
        0, 0,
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
        1, // nlink
        0, // no file data
        major, minor,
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
