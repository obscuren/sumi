# Phase 11 milestone 4 additions: Fude's `only`, and the network card on ARM

> **For agentic workers:** use superpowers:subagent-driven-development. Steps use checkbox syntax.

**Goal:** `only` works in every Sumi terminal and `only net` gives a command the network. The aarch64 QEMU machine has the same `virtio-net` card as x86.

**Why here:** the owner added both to milestone 4 on 21 December 2026, to be planned and built after its planned tasks and before it closes. The ARM card is the QEMU `virt` machine's, not a Raspberry Pi's.

**Spec:** `docs/superpowers/specs/2026-12-19-sumi-phase11-networking-design.md`. The milestone's plan is `docs/superpowers/plans/2026-12-21-sumi-phase11-m4-tools.md`. Its Global Constraints apply here.

## Decisions

1. **`only` keeps what the shell has.** `/boot`, `/sys`, `/bin` and `/svc/accounts` are kept if the shell's own view has them. A desktop terminal's view has no `/boot`, and today every `only` there is refused. A folder the user names is still required.
2. **`net` means the socket and name services.** It adds `/svc/net` and `/svc/dns`, where the shell has them. It never adds `/svc/privilege`, so listening outside loopback and changing network settings stay refused under `only net`. If the session has no network, the command runs without it and Fude says so.
3. **The card sits at PCI slot 7** (`00:07.0`, requester `0x38`), as `drivers-arm.conf` pins every device. Slot 8 stays the export disk's.
4. **The interrupt table is laid out by a pure module,** `kernel/src/arch/aarch64/its/layout.rs`: the devices as pairs of requester and PCI identity, and translation tables packed after the five fixed 64 KiB pages. The KuraFS stage 7 branch makes the same change for the export disk with the same names. Whichever lands second keeps both rows. The disk stays at index 0 and the keyboard at index 1.
5. **`devd` reserves for seven drivers:** 2304 frames, 4352 KiB of kernel memory and a stop wait of 14 s, up from 2048, 4 MiB and 13 s, in every configuration that starts it.
6. **ARM boots check what x86 boots check.** The steps that `guest_steps` and the login boot drop on ARM come back, and the no-card variants go.

## Review Focus

- `only` when the view cannot be read: refused, nothing started.
- `only /tmp` on a system with a network: no socket and no name service.
- An interrupt written late by a stopped `virtio-net` must not reach the next owner of its vector.
- A machine whose controller has only six device ID bits: slots up to 7 still work.
- `cargo xtask run` on ARM with the network driver missing or failed: the system starts, and `net` says there is no card.

### Task 15: `only` and `only net`

**Files:** `fude/src/narrow.rs`, `builtins.rs`, `launcher.rs`, `sumi/launcher.rs`, `sumi/mod.rs`, `fude/tests/`. Then guest steps in `xtask/src/main.rs` (the `fude-net` boot) and `xtask/src/desktop/login.rs` (Suzuri).

- [ ] Failing tests for decisions 1 and 2, at the narrowing and at the launcher with its fake spawner.
- [ ] Read what the shell's view holds from its `/` and `/svc` directories. Compute the kept paths in one place for the launcher, `reach` and the status text.
- [ ] Host tests, and the Sumi-target check on both architectures.
- [ ] Guest steps: `only net -- ping -c 1 127.0.0.1` succeeds, `only /tmp -- ping -c 1 127.0.0.1` finds no network service, and one `only` in Suzuri succeeds.
- [ ] Full-tier reviews, then commit.

### Task 16: `virtio-net` on aarch64

**Files:** `kernel/src/arch/aarch64/its.rs` and `its/layout.rs`; `user/conf/drivers-arm.conf` and every configuration with a `devd`; `crates/sumi-config` tests; `xtask/src/{arm_boot,qemu,main,net_tools,image,user}.rs`.

- [ ] Host tests of `layout.rs`: only the listed requesters are accepted, each with its PCI identity; translation tables and interrupt ranges do not overlap; six device ID bits cover slot 7.
- [ ] The kernel uses the layout and accepts `1af4:1041` at `0x38`.
- [ ] The `[driver virtio-net]` section at `@00:07.0`, and the reserves of decision 5, with the tests that pin them.
- [ ] `arm_boot::command` takes the network profile and adds the card. `boot_devices` stops dropping it. The HVF probe and `boot-check` keep no card.
- [ ] Remove the ARM exceptions in the boot steps, the login boot check, the network tool steps and the image's test hosts.
- [ ] Host tests and both kernel builds.
- [ ] Guest runs: `cargo xtask --arch aarch64 test --boots`, `cargo xtask --arch x86_64 test --boots`, and the ARM kernel tests.
- [ ] Full-tier reviews, then commit.

The milestone's documentation task (Task 13) follows, so the pages are written once for both architectures.
