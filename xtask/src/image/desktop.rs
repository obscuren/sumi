//! Audit the generated service configuration, after composing the two
//! inputs. The desktop broker is a logind child, never a global service.
use sumi_config::{Desktop, Grant, Restart};

fn names(base: &str, path: &str) -> bool {
    base == "/" || path == base || path.strip_prefix(base).is_some_and(|s| s.starts_with('/'))
}
/// Only test-account login, power and Doom scripts synchronise on
/// windowd presentation logs. They click at fixed places, so the desktop must not
/// slide there. The owner profile must remain silent, and slides.
pub(super) fn scripted_services(text: &str) -> String {
    if text.contains("[service windowd]\nargs = --desktop-capacity") {
        return text.replacen(
            "args = --desktop-capacity",
            "args = --desktop-capacity --frame-timings --no-motion",
            1,
        );
    }
    text.replacen(
        "[service windowd]",
        "[service windowd]\nargs = --frame-timings --no-motion",
        1,
    )
}

pub(super) fn check_profile(
    scripted: bool,
    text: &str,
    system: &str,
    budget: super::DesktopBudget,
    gpu: bool,
    cursor: bool,
) -> Result<(), String> {
    let (mut config, second) = sumi_config::two_stage(text, system)
        .map_err(|e| format!("desktop service check: {e:?}"))?;
    config.nodes.extend(second.nodes);
    let node = |name: &str| {
        config
            .nodes
            .iter()
            .find(|n| n.name == name)
            .ok_or_else(|| format!("missing {name}"))
    };
    let display = node("dispd")?;
    let login = node("logind")?;
    let window = node("windowd")?;
    for (n, program) in [
        (display, "/boot/bin/dispd"),
        (login, "/sys/services/logind"),
        (window, "/boot/bin/windowd"),
    ] {
        if n.parent.as_deref() != Some("init")
            || n.program.as_deref() != Some(program)
            || n.restart != Restart::Always
            || n.bind.is_some()
        {
            return Err(format!("invalid desktop service {}", n.name));
        }
    }
    let capacity = budget.expanded.then_some("--desktop-capacity");
    if display.limits.frames != Some(sumi_config::Amount::Exact(budget.display))
        || window.limits.frames != Some(sumi_config::Amount::Exact(budget.window))
        || window.limits.kernel_bytes
            != Some(sumi_config::Amount::Exact(if budget.expanded {
                109 << 20
            } else {
                49 << 20
            }))
        || login.limits.frames != Some(sumi_config::Amount::Exact(65_536 + budget.clients))
    {
        return Err("unexpected graphical service limits".into());
    }
    let expected: &[&str] = if budget.compact() {
        &["graphical", "compact-seat", "virtio-gpu"]
    } else if gpu {
        &["graphical", "virtio-gpu"]
    } else {
        &["graphical"]
    };
    for service in &config.nodes {
        if service.ns.iter().any(|base| names(base, "/dev/gpu0"))
            != (gpu && service.name == "dispd")
        {
            return Err(format!("unexpected scanout namespace for {}", service.name));
        }
    }
    if (cursor && !gpu)
        || display.args.iter().map(String::as_str).ne(expected
            .iter()
            .copied()
            .chain(cursor.then_some("cursor-plane")))
        || display.grants != [Grant::Framebuffer]
        || login
            .args
            .iter()
            .map(String::as_str)
            .ne(std::iter::once("graphical").chain(capacity))
        || login.grants != [Grant::Job, Grant::App, Grant::IdentityAuthority]
        || window
            .args
            .iter()
            .map(String::as_str)
            .ne(capacity.into_iter().chain(
                scripted
                    .then_some(["--frame-timings", "--no-motion"])
                    .into_iter()
                    .flatten(),
            ))
        || !window.grants.is_empty()
        || window.desktop != Some(Desktop::Boot)
        || window.ns != ["/admin/display/desktop"]
        || window.publish != [("broker".into(), "/admin/window/admission".into())]
    {
        return Err("unexpected graphical profile or grant".into());
    }
    // A parent prefix exposes the protected path too. The consent and
    // admission endpoints are supplied only in init's private derived view.
    let paths = [
        ("dispd", "marks", "/admin/display/marks", "logind"),
        ("dispd", "prompt", "/admin/display/prompt", "privd"),
        ("dispd", "desktop", "/admin/display/desktop", "windowd"),
        ("dispd", "consent", "/admin/display/consent", ""),
        ("windowd", "broker", "/admin/window/admission", ""),
    ];
    for (owner, key, path, reader) in paths {
        let mut writers = config
            .nodes
            .iter()
            .flat_map(|n| n.publish.iter().map(move |p| (&n.name, p)))
            .filter(|(_, (_, p))| names(p, path));
        if !matches!(writers.next(),Some((n,(k,p))) if n==owner && k==key && p==path)
            || writers.next().is_some()
        {
            return Err(format!("unexpected publisher for {path}"));
        }
        for n in &config.nodes {
            if n.ns.iter().any(|base| names(base, path)) != (n.name == reader) {
                return Err(format!("unexpected access to {path} for {}", n.name));
            }
        }
    }
    for n in &config.nodes {
        if n.program.as_deref() == Some("/boot/bin/appd")
            || n.name == "appd"
            || n.publish.iter().any(|(_, p)| names("/test", p))
            || n.ns.iter().any(|p| names("/test", p))
        {
            return Err(format!("test or global issuer in {}", n.name));
        }
    }
    Ok(())
}

/// The pages `elf`, a program of `guest`, takes in memory: what the loader copies into its job.
fn loaded_pages(elf: &[u8], guest: crate::guest::Guest) -> Result<u64, String> {
    use sumi_elf::layout::{PT_LOAD, headers_for};
    const PAGE: u64 = super::PAGE as u64;
    let loads = headers_for(elf, guest.elf())?.phdrs;
    Ok(loads
        .iter()
        .filter(|p| p.kind == PT_LOAD)
        .map(|p| p.vaddr.saturating_add(p.memsz).div_ceil(PAGE) - p.vaddr / PAGE)
        .sum())
}

/// What the job of `appd` holds at the start of the tray besides the programs' own pages: heaps,
/// window buffers, page tables and kernel stacks. Measured 280 and 288 on x86_64 and 275 on
/// aarch64 (1920x1200, 24 December 2026), and 32, two steps of a heap, to spare.
const TRAY_START_REST: u64 = 320;

/// The frame limit of the jobs of the panel and the tray, each a gallery
/// (`user-std/appd/src/fixture/editor.rs`), and what such a job holds besides gallery's pages:
/// the panel had 790 frames with 678 pages of it (x86_64, 1920x1200), and 32 to spare, as above.
const COMPONENT_FRAMES: u64 = 2048;
const COMPONENT_REST: u64 = 144;

/// Refuses a boot module `initrd` with which the tray of the desktop test boots may not start,
/// because the frame limit of the tray's own job, or that of `appd` in `system`, the second stage's
/// services, is too small for the programs. The rule for `appd` is in
/// `user/testconf/desktop-clients.conf`. The sizes come from the image, since every addition to a
/// library they share makes them grow. Without this the boot would only say "not enough memory".
pub(super) fn check_tray_start(
    initrd: &[u8],
    system: &str,
    guest: crate::guest::Guest,
) -> Result<(), String> {
    let config = sumi_config::parse(system).map_err(|e| format!("desktop test services: {e:?}"))?;
    let limit = match config
        .nodes
        .iter()
        .find(|n| n.name == "appd")
        .map(|n| n.limits.frames)
    {
        Some(Some(sumi_config::Amount::Exact(n))) => n,
        _ => return Err("the desktop test image needs a fixed frame limit for appd".into()),
    };
    // The pages of a program's file, and those it takes in memory.
    let sizes = |path: &str| -> Result<(u64, u64), String> {
        let elf = sumi_initrd::Archive::new(initrd)
            .find(path)
            .ok_or_else(|| format!("the desktop test image needs {path}"))?;
        let loaded = loaded_pages(elf, guest).map_err(|e| format!("{path} {e}"))?;
        Ok((elf.len().div_ceil(super::PAGE) as u64, loaded))
    };
    // Gallery and windowprobe count as files and as programs: the larger of the two.
    let (file, loaded) = sizes("bin/gallery")?;
    // The panel and the tray first, as a higher limit of `appd` does not give them more. Their job
    // has no copy of the file.
    let need = loaded + COMPONENT_REST;
    if need > COMPONENT_FRAMES {
        return Err(format!(
            "the panel and the tray of the desktop test boots may not start: each needs {loaded} \
             (bin/gallery) + {COMPONENT_REST} = {need} frames, and its job has {COMPONENT_FRAMES}. \
             Make gallery smaller, or raise the limit in user-std/appd/src/fixture/editor.rs and \
             COMPONENT_FRAMES in xtask/src/image/desktop.rs"
        ));
    }
    let gallery = file.max(loaded);
    let (_, appd) = sizes("bin/appd")?;
    let (file, loaded) = sizes("bin/windowprobe")?;
    let probe = file.max(loaded);
    let need = 3 * gallery + appd + 3 * probe + TRAY_START_REST;
    if need > limit {
        return Err(format!(
            "the tray of the desktop test boots may not start: it needs 3 x {gallery} (bin/gallery) \
             + {appd} (bin/appd) + 3 x {probe} (bin/windowprobe, which runs as Meter) \
             + {TRAY_START_REST} = {need} frames, and appd has {limit}. Make the programs smaller \
             or raise the limit in user/testconf/desktop-clients.conf"
        ));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::super::{Ramdisk, desktop_services};
    use super::*;
    const BASE: &str = include_str!("../../../user/testconf/desktop.conf");
    fn system(disk: Ramdisk) -> String {
        super::super::service_text(
            super::super::DESKTOP_SYSTEM,
            include_str!("../../../user/testconf/desktop-system.conf"),
            disk,
        )
    }
    fn profile(scripted: bool, text: &str, system: &str) -> Result<(), String> {
        let budget = super::super::DesktopBudget::new(
            true,
            crate::guest::Guest::X86,
            false,
            crate::desktop_memory::Memory::Low,
        );
        check_profile(scripted, text, system, budget, false, false)
    }
    fn check(text: &str, system: &str) -> Result<(), String> {
        profile(false, text, system)
    }
    #[test]
    fn only_scripted_login_accepts_frame_timings() {
        let local = desktop_services(BASE, Ramdisk::Graphical);
        let scripted = scripted_services(&local);
        let late = system(Ramdisk::Graphical);
        assert!(profile(true, &scripted, &late).is_ok());
        assert!(profile(false, &scripted, &late).is_err());
        assert!(profile(true, &local, &late).is_err());
        for arg in ["--frame-timings", "--no-motion"] {
            assert!(profile(true, &scripted.replace(arg, "--other"), &late).is_err());
            assert!(profile(true, &scripted.replace(arg, ""), &late).is_err());
        }
    }
    #[test]
    fn only_authenticated_configuration_can_supply_the_private_desktop() {
        check(
            &desktop_services(BASE, Ramdisk::Graphical),
            &system(Ramdisk::Graphical),
        )
        .unwrap();
        for disk in [Ramdisk::DesktopControl, Ramdisk::Terminal, Ramdisk::Desktop] {
            assert!(check(&desktop_services(BASE, disk), &system(disk)).is_err());
        }
    }
    #[test]
    fn reject_ambient_grants_diagnostic_nodes_and_ancestor_paths() {
        let text = desktop_services(BASE, Ramdisk::Graphical);
        for (old, new) in [
            ("program = /boot/bin/consoled", "program = /boot/bin/appd"),
            ("grants = framebuffer", "grants = framebuffer job"),
            (
                "ns = /boot /svc/display",
                "ns = /boot /svc/display /admin/display",
            ),
            (
                "ns = /boot /svc/display",
                "ns = /boot /svc/display /admin/window/admission",
            ),
            (
                "publish = /svc/display",
                "publish = test:/test/control /svc/display",
            ),
            ("desktop = boot", "desktop = first-f6"),
            ("args = graphical", "args = graphical debug"),
        ] {
            let changed = text.replacen(old, new, 1);
            assert_ne!(changed, text);
            assert!(
                check(&changed, &system(Ramdisk::Graphical)).is_err(),
                "{new}"
            );
        }
        let late = system(Ramdisk::Graphical);
        for (old, new) in [
            ("args = graphical", "args = graphical debug"),
            ("ns = /boot /etc", "ns = /boot /etc /admin/window"),
            (
                "program = /sys/services/logind",
                "program = /boot/bin/logind",
            ),
        ] {
            let changed = late.replacen(old, new, 1);
            assert_ne!(changed, late);
            assert!(check(&text, &changed).is_err(), "{new}");
        }
        assert!(!names("/admin/window", "/admin/window2"));
    }
    /// A program of `guest` whose file has `file` pages, the last one not full, and which has
    /// `loaded` pages in memory.
    fn program(file: usize, loaded: u64, guest: crate::guest::Guest) -> Vec<u8> {
        let mut elf = crate::pie::testing::static_pie_for(guest);
        let more = loaded - loaded_pages(&elf, guest).unwrap();
        let table = u64::from_le_bytes(elf[32..40].try_into().unwrap()) as usize;
        let load = (0..)
            .map(|i| table + 56 * i)
            .find(|&at| elf[at..at + 4] == 1u32.to_le_bytes())
            .unwrap();
        let size = u64::from_le_bytes(elf[load + 40..load + 48].try_into().unwrap());
        elf[load + 40..load + 48].copy_from_slice(&(size + more * 4096).to_le_bytes());
        assert!(elf.len() <= file * 4096 - 100);
        elf.resize(file * 4096 - 100, 0);
        elf
    }
    /// The check of the desktop test image with these programs in `bin/`, each `(name, pages of
    /// the file, pages in memory)`, and `frames` as the limit of `appd`.
    fn tray(
        programs: &[(&str, usize, u64)],
        frames: u64,
        guest: crate::guest::Guest,
    ) -> Result<(), String> {
        let mut w = sumi_initrd::Writer::new();
        w.add_dir("bin").unwrap();
        for &(name, file, loaded) in programs {
            w.add_file(&format!("bin/{name}"), &program(file, loaded, guest))
                .unwrap();
        }
        let late = system(Ramdisk::Desktop);
        let changed = late.replace(
            "frames:3584 processes:4",
            &format!("frames:{frames} processes:4"),
        );
        assert_eq!(changed != late, frames != 3584);
        let made = [("etc/services.conf".to_string(), changed.into_bytes())];
        super::super::validate_desktop(Ramdisk::Desktop, &w.finish(), &made, guest, false)
    }
    #[test]
    fn programs_too_big_for_the_trays_start_are_refused() {
        use crate::guest::Guest;
        for guest in [Guest::X86, Guest::Arm] {
            // The x86_64 sizes of 24 December 2026. Of appd's file, 138 pages are never loaded.
            let sizes = |gallery: usize, appd: u64, probe: usize| {
                [
                    ("gallery", gallery, gallery as u64),
                    ("appd", 625, appd),
                    ("windowprobe", probe, probe as u64),
                ]
            };
            let now = sizes(701, 487, 111);
            tray(&now, 3584, guest).unwrap();
            tray(&now, 3243, guest).unwrap();
            let e = tray(&now, 3242, guest).unwrap_err();
            for part in [
                "3 x 701 (bin/gallery)",
                "487 (bin/appd)",
                "3 x 111 (bin/windowprobe",
                "320",
                "= 3243",
                "has 3242",
                "user/testconf/desktop-clients.conf",
            ] {
                assert!(e.contains(part), "{part}: {e}");
            }
            // Room for 40 more pages in each. One program alone may grow more, up to a point.
            tray(&sizes(741, 527, 151), 3584, guest).unwrap();
            // A program counts as its file and as it is in memory, whichever is more: copies of
            // the file and loaded programs are both held.
            for (file, loaded) in [(100, 815), (815, 100)] {
                let mut bss = now;
                bss[0] = ("gallery", file, loaded);
                assert!(tray(&bss, 3584, guest).is_err(), "gallery {file} {loaded}");
                bss[0] = ("gallery", file.min(814), loaded.min(814));
                tray(&bss, 3584, guest).unwrap();
            }
            for (file, loaded) in [(100, 225), (225, 100)] {
                let mut bss = now;
                bss[2] = ("windowprobe", file, loaded);
                assert!(
                    tray(&bss, 3584, guest).is_err(),
                    "windowprobe {file} {loaded}"
                );
                bss[2] = ("windowprobe", file.min(224), loaded.min(224));
                tray(&bss, 3584, guest).unwrap();
            }
            // With a higher limit of appd, gallery still has to fit in the job of the tray.
            tray(&sizes(1904, 487, 111), 7200, guest).unwrap();
            for frames in [7200, 3584] {
                // Of two limits that are too small, the message names the one that a higher limit
                // of appd leaves as it is.
                let e = tray(&sizes(1905, 487, 111), frames, guest).unwrap_err();
                for part in [
                    "1905 (bin/gallery)",
                    "= 2049",
                    "has 2048",
                    "COMPONENT_FRAMES",
                    "appd/src/fixture/editor.rs",
                ] {
                    assert!(e.contains(part), "{part}: {e}");
                }
            }
            // That job holds only what is loaded, and no copy of the file.
            let mut long = now;
            long[0] = ("gallery", 2000, 1904);
            tray(&long, 7200, guest).unwrap();
            for (fits, too_big) in [
                (sizes(814, 487, 111), sizes(815, 487, 111)),
                (sizes(701, 828, 111), sizes(701, 829, 111)),
                (sizes(701, 487, 224), sizes(701, 487, 225)),
            ] {
                tray(&fits, 3584, guest).unwrap();
                assert!(tray(&too_big, 3584, guest).is_err());
            }
            // The programs and the limit with which the tray did not start.
            assert!(tray(&sizes(678, 474, 99), 3088, guest).is_err());
            for missing in 0..3 {
                let mut left = now.to_vec();
                let (name, ..) = left.remove(missing);
                let e = tray(&left, 3584, guest).unwrap_err();
                assert!(e.contains(&format!("bin/{name}")), "{name}: {e}");
            }
        }
    }
    #[test]
    fn the_components_limit_is_that_of_the_fixture_that_starts_them() {
        let editor = include_str!("../../../user-std/appd/src/fixture/editor.rs");
        let limit = format!("}} else if graphical {{\n                {COMPONENT_FRAMES}\n");
        assert!(editor.contains(&limit));
    }
    #[test]
    fn the_tray_check_needs_a_fixed_frame_limit_of_appd() {
        let late = system(Ramdisk::Desktop);
        for limit in ["", "frames:50% "] {
            let changed = late.replace("frames:3584 ", limit);
            assert_ne!(changed, late);
            let e = check_tray_start(&[], &changed, crate::guest::Guest::X86).unwrap_err();
            assert!(e.contains("needs a fixed frame limit for appd"), "{e}");
        }
    }
    /// The program is made here, so that nothing else that counts pages is taken for granted.
    #[test]
    fn a_program_takes_every_page_that_its_load_segments_touch() {
        use crate::guest::Guest;
        for guest in [Guest::X86, Guest::Arm] {
            let mut elf = vec![0u8; 64];
            elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
            elf[18..20].copy_from_slice(&guest.machine().to_le_bytes());
            elf[32..40].copy_from_slice(&64u64.to_le_bytes());
            elf[54..56].copy_from_slice(&56u16.to_le_bytes());
            elf[56..58].copy_from_slice(&3u16.to_le_bytes());
            // (kind, address, bytes in the file, bytes in memory)
            for (kind, at, filesz, memsz) in [
                // 32 bytes over the border of pages 0 and 1: 2 pages.
                (1u32, 0x0ff0u64, 0x20u64, 0x20u64),
                // From the middle of page 5 into page 7, the end of it zeros: 3 pages.
                (1, 0x5800, 0x100, 0x1900),
                // No segment to load.
                (2, 0x9000, 0x3000, 0x3000),
            ] {
                let mut header = [0u8; 56];
                header[..4].copy_from_slice(&kind.to_le_bytes());
                header[16..24].copy_from_slice(&at.to_le_bytes());
                header[32..40].copy_from_slice(&filesz.to_le_bytes());
                header[40..48].copy_from_slice(&memsz.to_le_bytes());
                elf.extend(header);
            }
            assert_eq!(loaded_pages(&elf, guest), Ok(5));
        }
    }
    #[test]
    fn console_profiles_have_no_active_desktop_issuer() {
        for text in [BASE, include_str!("../../../user/conf/services.conf")] {
            let c = sumi_config::parse(text).unwrap();
            assert!(c.nodes.iter().all(|n| n.desktop.is_none()
                && !matches!(n.name.as_str(), "windowd" | "appd")
                && !n.args.iter().any(|s| s == "graphical")));
        }
    }
}
