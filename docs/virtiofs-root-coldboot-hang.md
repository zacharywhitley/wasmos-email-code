# Bug: virtiofs-root cold boot hangs after FUSE INIT + GETATTR

**Status:** open. Localized to the guest kernel's virtiofs **root-mount completion**
path; the v86 device side serves the requests correctly. Needs a backtrace of the
wedged mount thread to pin the final cause.

## Summary

Booting Linux with the virtiofs root filesystem (`V86_VIRTIOFS_ROOT=1` + the
virtiofs kernel) mounts the root — the guest issues exactly two FUSE requests,
`FUSE_INIT` and `GETATTR` on the root inode, both of which the device answers
correctly — and then the guest **idles forever** at the kernel `sti; hlt` loop. It
never reaches "Mounted root", never frees init memory, never execs init. The CPU is
not dead: the PIT/IRQ0 keeps waking it; the swapper just has nothing runnable
because the mount thread is wedged. This is **not** a CPython/payload issue and is
reproducible with a plain busybox workspace.

## Reproduce

Minimal (no payload needed):

```sh
cd ~/git/v86
printf '\npoweroff -f\n' | \
  V86_MODE=linux V86_VIRTIOFS_ROOT=1 V86_MAX_CYCLES=60000000 \
  V86_BZIMAGE=/artifacts/kernels/virtiofs/6.8.12/5b8aac174bd7e410/bzImage \
  timeout 220 bash scripts/run.sh 2>&1 | tee /tmp/boot.log
```

Then:

```sh
grep -c 'virtio-fs: op' /tmp/boot.log     # => 2  (INIT + GETATTR, no more)
grep -oE 'EIP=0x[0-9a-f]+' /tmp/boot.log | tail -1   # => stuck EIP (idle loop)
```

The default kernel (`assets/p04-bzimage.bin`) instead **panics** under
`rootfstype=virtiofs` ("Unable to mount root fs") because it has no virtiofs
driver — so the virtiofs kernel above is required to get as far as the hang.

## Observed behavior

Guest serial (relevant tail, with `initcall_debug ignore_loglevel`):

```
fuse: init (API version 7.39)
...
initcall 0xc11a0714 returned 0 after 253 usecs        # last initcall, returns OK
virtio-fs: op=26 nodeid=0 len=104 (request #0)        # FUSE_INIT
virtio-fs: INIT (FUSE 7.31)
virtio-fs: response 80 bytes ...                      # device replies
virtio-fs: op=3  nodeid=1 len=56  (request #1)        # FUSE_GETATTR on root
virtio-fs: response 120 bytes ...                     # device replies
<no further output — guest idles forever>
```

The decoded idle EIP is the kernel `native_safe_halt` (`sti; hlt; cli; ret`,
bytes `fb f4 fa c3`) — i.e. the swapper idle, not a busy spin.

## Diagnosis — ruled out (with evidence)

| Hypothesis | Verdict | Evidence |
| --- | --- | --- |
| CPython / payload size | **no** | minimal busybox workspace (no payload) hangs identically |
| PIC / IRQ delivery | **no** | live PIC dump during the hang: `m_irr=00 m_en=15 m_isr=00 s_irr=00 s_en=10 s_isr=00` — IRQ12 (virtio-fs) **unmasked**, nothing pending/in-service, timer IRQ0 working |
| MSI-X | **no** | device advertises none (`virtio/config_io.rs`); driver uses legacy INTx |
| PIC cascade logic | **no** | `cpu/pic.rs` `set_irq`/`check_irqs_slave`/`pic_acknowledge_irq` correctly cascade slave→IR2 (upstream v86, boots real Linux) |
| `tick_virtio` not called | **no** | cold-boot loop calls it every iteration (`crates/v86-component/src/main.rs:3514`); `fs.process_requests` runs and sets `irq_pending` |
| FUSE response content | **no** | INIT reply 7.31 (64-byte `fuse_init_out`); GETATTR returns valid root attrs (`S_IFDIR\|0o755`, nlink=2, ino=1) — kernel accepts both (it proceeds INIT→GETATTR) |
| FUSE opcode coverage | **no** | LOOKUP/OPEN/READ/READDIR/etc. all implemented (`virtio/fs.rs`) |
| virtqueue avail-index logic | **no** | `virtio/queue.rs` `pop`/`sync_from_guest` advance `last_avail_idx` correctly |
| RCU grace-period stall | **no** | with `rcupdate.rcu_cpu_stall_timeout=7` and suppression removed, **no** stall fired over minutes of guest time |

Note: `process_requests` services only `REQUEST_QUEUE` (index 1); the **hiprio
queue (index 0) is never serviced** (`virtio/fs.rs:312-316`). This is a real gap
but is *not* the mount blocker — the mount requests ride the (serviced) request
queue, and hiprio carries FORGET/INTERRUPT which the mount path doesn't await. It
should still be fixed eventually.

## Localization

`initcall_debug` shows **all initcalls complete** before the two FUSE ops, so the
ops occur in the post-initcall `prepare_namespace` / `mount_root` path (the init
kthread). The device answers `FUSE_INIT` and `GETATTR(root)` correctly and their
completion IRQs are taken (the PIC is quiescent afterwards). Then the kernel
**wedges in the virtiofs root-mount completion** — after both requests are
answered, before "Mounted root" / init exec — without issuing any further FUSE
request.

So the wedge is on the **kernel side of the mount completion**, not in the device
serving requests. The most likely shapes: a wakeup/completion in the kernel's
virtio_fs request-done path that doesn't fire on this single-CPU
(`maxcpus=1`, `noapic nolapic`) emulated config, or a virtqueue
notification/used-event subtlety where the device's used-ring update isn't seen as
"completed" by the waiter even though the IRQ was delivered.

## Where to look in this tree

- `crates/v86-component/src/main.rs:92` — `LINUX_CMDLINE_VIRTIOFS` (note the
  pre-existing `rcupdate.rcu_normal=1 rcupdate.rcu_cpu_stall_suppress=1` — RCU was
  evidently a prior pain point).
- `crates/v86-component/src/main.rs:3514` — cold-boot loop `tick_virtio` call.
- `crates/v86-devices/src/virtio/fs.rs` — `process_requests` (queue service +
  `irq_pending`), `handle_init`, `handle_getattr`, `make_attr`.
- `crates/v86-devices/src/virtio/queue.rs` — `push_used` / `sync_to_guest` (used
  ring + used-event / `VRING_USED_F_NO_NOTIFY` handling is worth auditing against
  what the guest's virtio_fs driver waits on).
- `crates/v86-devices/src/virtio/bridge.rs:362` — `tick()` (per-device
  `process` + `pic::set_irq`).
- Related prior work: `docs/p0.4a-t3-irq-dump.md`, `docs/p0.4a-t2-symbolization.md`,
  and the `WaitForTick` byte-patch in `main.rs` (`F3 90 EB F0` → NOPs) — this class
  of single-CPU boot wedge has been hand-patched before.

## Recommended next step

Get a backtrace of the blocked mount thread — that names the exact wait:

1. **Rebuild the virtiofs guest kernel with `CONFIG_DETECT_HUNG_TASK=y`** (and a
   short `hung_task_timeout_secs`). It will dump the stuck task's stack after the
   timeout, identifying the precise wait (e.g. `request_wait_answer`,
   `virtio_fs_*`, a `wait_for_completion`, or a scheduler wakeup). The kernel-build
   path already exists (`scripts/build-kernel-*.sh`, `.github/workflows/build-kernel*`,
   `artifacts/kernels/virtiofs/.../config.fragment`).
2. Or walk the guest kernel stack of the wedged task from the emulator.

## Diagnostic methods used (all reverted)

- **PIC dump:** temporary `eprintln!` after the `tick_virtio` call in the cold-boot
  loop, printing `pic::diag_master_irr/imr/isr` + `diag_slave_*` (env-gated on
  `V86_PICDUMP`).
- **Stall + boot trace:** appended `rcupdate.rcu_cpu_stall_timeout=7 ignore_loglevel
  initcall_debug` to `LINUX_CMDLINE_VIRTIOFS` (and removed
  `rcu_cpu_stall_suppress`).
- **Idle-EIP decode:** extracted `vmlinux` from the bzImage (first gzip member,
  `1f 8b 08`) and matched the bytes at the stuck EIP to `native_safe_halt`.

## Environment

macOS arm64; `wasmtime 45.0.0`; `v86.wasm` built from this tree
(`target/wasm32-wasip2/release/v86.wasm`). Guest kernel
`artifacts/kernels/virtiofs/6.8.12/5b8aac174bd7e410/bzImage` (6.8.12, HZ_100,
PREEMPT_NONE, !SMP). Context: encountered while bringing up a native CPython in the
guest for `~/git/python-wasm` (see that repo's `docs/tier1-v86-integration.md`).
