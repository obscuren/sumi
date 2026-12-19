//! Audit the generated service configuration, after composing the two
//! inputs. The desktop broker is a logind child, never a global service.
use sumi_config::{Desktop, Grant, Restart};

fn names(base: &str, path: &str) -> bool {
    base == "/" || path == base || path.strip_prefix(base).is_some_and(|s| s.starts_with('/'))
}
/// Only test-account login, power and Doom scripts synchronise on
/// windowd presentation logs. The owner profile must remain silent.
pub(super) fn scripted_services(text: &str) -> String {
    if text.contains("[service windowd]\nargs = --desktop-capacity") {
        return text.replacen(
            "args = --desktop-capacity",
            "args = --desktop-capacity --frame-timings",
            1,
        );
    }
    text.replacen(
        "[service windowd]",
        "[service windowd]\nargs = --frame-timings",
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
                94 << 20
            } else {
                34 << 20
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
        || window.args.iter().map(String::as_str).ne(capacity
            .into_iter()
            .chain(scripted.then_some("--frame-timings")))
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
        assert!(profile(true, &scripted.replace("--frame-timings", "--other"), &late).is_err());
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
