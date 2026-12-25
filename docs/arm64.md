# Running ARM Sumi

`cargo xtask` and `cargo xtask run` choose the native guest. On Apple
Silicon this includes running an Intel build of xtask under Rosetta.
`--arch` works before or after a subcommand. Cross-architecture runs
use TCG. Keep the two [desktop disks](desktop.md) separate. A new
`cargo xtask --arch aarch64 kura-image --run` image comes with Sumi
Edit and asks for its own administrator on console 1. Interactive
`desktop --login` uses the persistent ARM disk. The x86_64 login
desktop uses a fresh disposable disk.

| Command | Purpose |
| --- | --- |
| `cargo xtask doctor --arch aarch64` | Check the toolchain and show the selected QEMU binary and version |
| `cargo xtask build --arch aarch64` | Prepare ARM kernel, userspace, ESP and system files |
| `cargo xtask run --arch x86_64` | Run x86 on an ARM Mac |
| `cargo xtask run --arch aarch64 --console` | Start ARM in text mode |
| `cargo xtask run --arch aarch64 --recovery` | Open [recovery](kura.md#start-the-independent-recovery-console) on the interactive ARM disk without host refresh |
| `cargo xtask kura-boot graphical-nopool --arch aarch64` | Check recovery on an isolated blank test disk |
| `cargo xtask hvf-check` | Require HVF and test services, driver restarts, graphical login, storage and power with disposable guests |
| `cargo xtask boot-check --arch aarch64 --cpu host --cores 4` | Check the ARM platform and run an offline disk check |
| `cargo xtask ktest all --arch aarch64` | Run the ARM kernel suite including separate panic boots |
| `cargo xtask test --all-arch --jobs 1` | Check prerequisites, run both suites and desktop pressure, test the ARM CPU matrix and blank disk, exchange a Kura disk and require HVF on ARM Macs. See the [Phase 11 milestone 4 report](engineering/networking/guest-network-checks.md#run-and-record) for the host test failures recorded on both targets at that revision. |

If the host reports `NoSpace` refreshing an ARM image, the previous
system can still boot. Stop the guest, preserve the ARM disk and [check the refusal](administration/kurafs/space-and-alerts.md).
For a running system, [check the pool](users/kurafs/space-and-alerts.md)
on the ARM console.

The interactive recovery command uses `run/aarch64/disk.img` in the
current worktree. Stop any guest using it before launch. The
[recovery console](administration/kurafs/independent-recovery.md) can
check a readable pool even if the installed accounts are unavailable.
Each detailed report requires a current administrator’s password.
For a [preserving reinstall](administration/kurafs/independent-recovery.md#reinstall-from-the-running-build),
save files first and use `cargo xtask run --arch aarch64 --recovery --install-media`.
This supplies the ARM build on a read-only second disk. The trial leaves
the previous default in place until Keep.

## Tools and acceleration

Install the repository toolchain and both Rust targets
`aarch64-unknown-none-softfloat` and `aarch64-unknown-none`. The kernel
uses the soft-float target. Use QEMU 11.1.4 with EDK2 and Limine v11.2.1.
xtask looks for each `qemu-system-*` executable under
`third_party-fetched/qemu/bin` in the current worktree, then in the
primary checkout. It pairs the selected executable with that checkout’s
`third_party-fetched/qemu/share/qemu`. Otherwise it uses PATH and
`/opt/homebrew/share/qemu`. Set `SUMI_QEMU_SHARE` for firmware in another
location. The emulator also needs its own matching display ROMs.

Interactive ARM runs probe a paused four-core HVF machine on Apple Silicon
before opening the disk. Failed preflight selects TCG and prints the reason.
QEMU 9.1 failed during graphical input on the test Mac and is skipped for
automatic HVF. Once a guest has started, a failure is reported directly.
Set `SUMI_ARM_ACCEL=hvf` to require acceleration, `tcg` to force emulation
or `auto` to probe explicitly. Headless checks default to TCG.
`boot-check` takes an explicit CPU instead. Use `max` or `cortex-a72` for
TCG and `host` for HVF. The supported core counts are one through four.

## Platform invariants

- Both accelerators use QEMU virt with GICv3, the userspace interrupt
  controller, low PCI windows and a device tree. The kernel checks the
  memory ranges and PCI requester mapping before using the ITS. The
  framebuffer uses Bochs display. In the 1920×1200 mode the scanout has a
  2048-pixel stride. The padded length is a multiple of the 16 KiB HVF
  host page size. Consumers must read the reported pitch.
  [VirtIO GPU 2D](virtio-gpu.md) takes over once userspace starts,
  unless `--gpu bochs` is selected. Bochs remains available for early
  boot, recovery and panic.
- Kernel mappings stay in TTBR1. The user root in TTBR0 uses broadcast
  invalidation across cores. EL0 faults follow the shared VM, process,
  accounting and signal paths. CPU-local state includes FP and TLS.
- The TTBR1 root and its upper tables are Limine's. Once every AP runs
  on its idle thread's stack, the kernel returns Limine's other
  bootloader-reclaimable memory to the frame allocator and keeps only
  the live tables. An AP that was never started or declined keeps all
  of it (invariant M16).
- The BSP owns the ITS collection. The system disk at slot 2, keyboard
  and mouse at slots 4 and 5, optional GPU at slot 6, network card at
  slot 7 and optional second disk at slot 8 each have one exclusive
  MSI-X route. Slot 3 remains reserved for the firmware boot disk.
  [The ITS layout](../kernel/src/arch/aarch64/its/layout.rs) assigns
  each device a separate 16 KiB translation table.
- Six DeviceID bits cover the network card at `00:07.0` (VirtIO net
  `1af4:1041`, requester `0x38`, interrupts 12288–13311). `boot-check`
  and the HVF probe start without the card. The export disk or read-only
  installation medium at `00:08.0` (VirtIO block `1af4:1042`, requester
  `0x40`, interrupts 13312–14335) needs at least seven DeviceID bits.
  A six-bit controller still serves the earlier slots.
- The hardware authority gates PCI IRQ creation.
  The interrupt table serializes route lookup and teardown. CLEAR, DISCARD
  and SYNC retire a mapping before vector release. A separate range of
  1024 event identifiers per device rotates on rebind.
- The clock counts `CNTVCT_EL0` at the rate that the firmware left in `CNTFRQ_EL0`. Nothing
  measures it, unlike on x86 ([X12](invariants.md#9-hardware)).
- The timer uses PPI 27. A priority mask allows the stop interrupt while
  an IRQ spinlock is held. PSCI handles poweroff and restart. PL011 carries
  the test records. Boot checks require a complete ordered transcript,
  a delivered disk MSI-X and a verified scratch disk or explicit blank case.
- Random initialization mixes the DT boot seed into the shared generator
  and erases the property in place. The RNDRRS and RNDR instructions are
  gated by the CPU feature register. A clock-only seed emits a warning.
- ARM builds use the AArch64 ELF machine, relocation rules, native TLS
  layout and musl interpreter. The Kura format is shared. Only exchange
  detached copies and refresh the sealed system for the destination ISA.
