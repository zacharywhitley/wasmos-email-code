# Device Doctrine — WasmMachine Platform Boundary

## Principle

WasmMachine does not pursue multimedia PC fidelity. Only devices
that contribute to execution, storage, networking, console I/O,
timing, or explicit capability projection are first-class.

## Supported device classes

| Class | Devices | Purpose |
|-------|---------|---------|
| CPU | x86-32 (v86 interpreter) | Instruction execution |
| Timer | 8253 PIT | System timing, scheduling |
| Interrupt | 8259 PIC (master + slave) | Interrupt routing |
| Console | 16550 UART (COM1) | Serial console I/O |
| Storage | IDE/ATA (PATA legacy) | Block device access |
| Network | NE2000 PCI (RTL8029AS) | Network connectivity |
| System | CMOS/RTC, Port 0x61, A20 | System configuration |
| Bus | PCI host bridge | Device enumeration |

## Excluded device classes

| Class | Rationale |
|-------|-----------|
| Sound / Audio | No validated workload requires audio output. SB16 adds IRQ/DMA complexity with no execution value. |
| Video / VGA | Guest console is serial-only. No graphical output surface. |
| USB | No validated workload requires USB. |
| Floppy | No validated workload requires floppy media. |
| PS/2 keyboard/mouse | Console I/O via serial UART. |

## Sound Blaster removal rationale

The vendor v86 codebase includes a Sound Blaster 16 emulator
(sb16.js, speaker.js, dma.js). This code:

- Registers 24 I/O ports (0x220-0x22F, 0x330-0x331, 0x388-0x389)
- Uses IRQ 5 and DMA channels 1/5
- Adds ~3,400 lines of JavaScript
- Serializes audio state into snapshots
- Has no corresponding Rust implementation in WasmMachine

WasmMachine's Rust I/O dispatch does NOT route these ports.
The SB16 emulation is inert in our execution path. No WasmMachine
workload (dev-shell, rescue shell, batch runner, compute projection)
requires audio output.

## Policy

- Legacy multimedia devices are excluded unless required by a
  validated workload with explicit architectural justification.
- Reintroduction requires workload-based justification, not
  "PC compatibility completeness."
- The canonical WasmMachine machine shape does NOT include audio
  hardware in its device list or identity hash.
