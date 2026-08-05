# `wasmos-nanos-boot-integration`

End-to-end Nanos boot integration harness. Boots a real
`wasmos-nanos-node` ELF under real QEMU with a real `swtpm` attached
as a CRB TPM, and asserts on the JSON boot summary + kernel-side
`rprintf` lines the guest emits over the serial console.

## Why this exists

This suite closes the "we tracked down a lot of bugs but the tests
didn't catch them" gap. Every one of the following boundary-layer
bugs sailed past the unit-test tier, because each lives at the
Rust ↔ Nanos-kernel ↔ swtpm interface — a boundary that only a real
guest boot can cover.

| Commit    | Bug                                                      |
| --------- | -------------------------------------------------------- |
| `a091d3d` | ABI struct mismatch (Rust vs C kernel struct layout)     |
| `ebf7f2d` | Syscall gate not firing (`target_os` cfg vs ELF target)  |
| `6520829f` | Kernel CRB locality offset wrong                        |
| `881e9cf4` | Kernel ACPI page-align panic                            |
| `5902ec85` | ACPI TPM2 discovery missing                             |
| `62d9721` | Manufacturer discovery gap                               |
| `87c390cc` | Kernel `TPM2_Startup` missing                           |

The harness asserts on the observable *effects* of each fix — the
JSON boot summary fields (`tpm.present`, `tpm.health`,
`tpm.interface`, `tpm.provider_count`, `tpm.provider_id`,
`tpm.manufacturer`) plus the kernel's own `tpm: discovery ok` and
`tpm: startup ok` `rprintf` lines. Regressions in any of the seven
above surfaces show up as a red assertion here.

See `../../deploy/nanos/patches/README.md` for the kernel-side patch
bundle each of the last five commits sits inside.

## Prereqs

The harness self-skips (with a clear `SKIP: <reason>` message) if any
of the following are missing:

* `qemu-system-x86_64` — QEMU emulator (with `tpm-crb` support built in;
  the Homebrew and Debian packages both have it).
* `swtpm` — software TPM emulator.
* `python3` — serves the fixture webroot on port 8000.
* `just` — invoked to build the ELF when it isn't present.
* `ops` — Nanos image builder. Installer's default location is
  `~/.ops/bin/ops`; the harness accepts that OR any `$PATH` location.
* `cargo-zigbuild` + `zig` — needed by
  `just build-nanos-node-x86_64-linux` to cross-build the ELF. Not
  probed directly — a failing `just` invocation surfaces the missing
  tool via stderr.
* Nanos kernel image — defaults to
  `/Users/zacharywhitley/git/nanos/output/platform/pc/bin/kernel.img`;
  override via `WASMOS_NANOS_KERNEL`. Build via the tegmentum/nanos
  fork with the patch bundle applied (see
  `../../deploy/nanos/patches/README.md`).

### Install

macOS (Homebrew):

```sh
brew install qemu swtpm python3 just zig
cargo install cargo-zigbuild
brew tap messense/macos-cross-toolchains
brew install FiloSottile/musl-cross/musl-cross
curl https://ops.city/get.sh -sSfL | sh
```

Ubuntu / Debian:

```sh
sudo apt install qemu-system-x86 swtpm python3 just
cargo install cargo-zigbuild
# zig 0.16+: download from https://ziglang.org/download/ (apt version is old)
curl https://ops.city/get.sh -sSfL | sh
```

## Running

```sh
just test-nanos-boot
# or, without just:
cd tests/nanos-boot-integration
cargo test -- --nocapture --ignored
```

Both `#[test]` fns are `#[ignore]`d by default — `cargo test
--workspace` at the repo root never invokes them, keeping the
default developer-inner-loop fast. `just test-nanos-boot` opts in
explicitly via `--ignored`.

## What it asserts

`boot_smoke_reports_tpm_present` (the golden path):

1. Boots the ELF under QEMU with `swtpm` attached over `-chardev
   socket` + `-tpmdev emulator` + `-device tpm-crb`.
2. Waits for the JSON summary line beginning with
   `{"adr":"0019"` on serial (60s hard cap; a stalled boot fails
   with a serial-log tail instead of a timeout mystery).
3. Asserts:
   * `phase == "N1"`, `adr == "0019"`, `manifest_name == "nanos-boot-smoke"`
   * `tpm.present == true`
   * `tpm.health == "ready"`
   * `tpm.interface == "crb"`
   * `tpm.provider_count == 5`
   * `tpm.provider_id == "citadel-tpm2-nanos-crb"`
   * `tpm.manufacturer != "unknown"` (swtpm reports `"IBM"` today; the
     assertion stays robust to vendor-tag drift)
4. Greps the serial log for both kernel `rprintf` lines:
   * `tpm: discovery ok` (ACPI TPM2 + CRB init)
   * `tpm: startup ok` (`TPM2_Startup(TPM_SU_CLEAR)` — commit `87c390cc`)

`boot_smoke_survives_missing_tpm` (the no-TPM path):

Same setup minus the QEMU TPM triplet. Asserts the boot still
completes and reports `tpm.present == false`, `tpm.health ==
"absent"`, and that neither kernel `rprintf` fires.

## CI notes

Linux CI runners are the natural home for this suite — with
`/dev/kvm` writable, one full boot takes ~10s. macOS CI runners
work via `-machine ...,accel=tcg`; ~30-40s per boot.

Expected wall-time budget (macOS/TCG local run, both tests
together): ~60-90s. Add ~5 minutes for the first-time
`just build-nanos-node-x86_64-linux` cargo build; subsequent
invocations reuse the built ELF.

## Layout

```
tests/nanos-boot-integration/
  Cargo.toml            # isolated [workspace] — no source deps on wasmos
  README.md             # this file
  fixtures/
    nanos-node-musl.json    # ops config, path-templated
    webroot/                # served by python3 -m http.server
      wasmos.manifest.json  # nanos-boot-smoke manifest, 3 blake3 digests
      blake3/               # controller + control-plane + target blobs
  src/
    lib.rs                  # empty; harness lives under tests/
  tests/
    boot_smoke.rs           # the harness
```

The fixture manifest names three trivial blobs (a byte each) — this
suite is not testing the workload, just the boot path. The blobs are
what the ADR-0019 delivery-layer + JSON summary code path exercises
on every boot.
