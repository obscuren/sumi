//! A case is a fixed command or a named disposable boot. A matrix row
//! can require many such observations and a separate independent check.
//! Never translate a successful test process into a row-level verdict.
use crate::{guest::Guest, kura_boot};

const ENGINE: &str = "sumi-kurafs";
const SERVICE: &str = "sumi-kurafs-serve";

/// Targets and filters are not command-line input. In particular there is
/// no wildcard, ignored-test switch, disk argument or shell fragment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Action {
    Test(&'static str, &'static str),
    Boot(Guest, &'static str),
    Workload(&'static str),
}

#[derive(Clone, Debug)]
pub(super) struct Case {
    pub id: String,
    pub rows: &'static str,
    pub action: Action,
}

impl Case {
    /// An exact, single manual authorization is needed for each long run.
    pub fn held(&self) -> Option<&'static str> {
        match self.action {
            Action::Workload(scope) if scope != "smoke" => Some(scope),
            _ => None,
        }
    }

    pub fn description(&self) -> String {
        match self.action {
            Action::Test(package, test) => format!(
                "cargo test --locked --offline -p {package} --lib -- {test} --exact --test-threads=1"
            ),
            Action::Boot(arch, name) => {
                format!("cargo xtask kura-boot {name} --arch {}", arch.name())
            }
            Action::Workload(name) => {
                let extra = self
                    .held()
                    .map(|s| format!(" --authorized-on-separate-machine {s}"))
                    .unwrap_or_default();
                let profile = if self.held().is_some() {
                    " --release"
                } else {
                    ""
                };
                format!(
                    "cargo run --locked --offline{profile} -p sumi-kurafs --example qualification -- {name}{extra}"
                )
            }
        }
    }

    pub fn expected(&self) -> String {
        match self.action {
            Action::Test(_, test) => format!("test {test} ... ok"),
            Action::Boot(_, _) => "script and stopped-image checks passed".into(),
            Action::Workload("smoke") => {
                "rehearsal complete images=4 sequences=4 lost_acknowledged_change=detected".into()
            }
            Action::Workload("faults") => {
                "faults complete images=100000 sequences=10000 lost_acknowledged_change=detected"
                    .into()
            }
            Action::Workload(name) => format!(
                "{name} complete continuous_seconds_min={}",
                if name == "endurance-24h" {
                    86400
                } else {
                    259200
                }
            ),
        }
    }
}

/// Keep each short case independently selectable. A name appears exactly
/// once. The matrix lists additional controls outside these components.
pub(super) fn inventory() -> Vec<Case> {
    let tests = [
        (
            "layout",
            "I01 I08",
            ENGINE,
            "tests::snapshot::quota::mixed_protection_charges_actual_copies_across_clone_and_history",
        ),
        (
            "repair",
            "I02",
            ENGINE,
            "tests::repair_worker::repair_only_writes_the_bad_copy_then_flushes_and_reads_it_back",
        ),
        (
            "damage",
            "I03",
            ENGINE,
            "tests::check::both_copies_bad_names_what_is_below",
        ),
        (
            "health",
            "I04",
            ENGINE,
            "health::tests::unsupported_history_restricts_and_verified_quarantine_degrades_an_intact_view",
        ),
        (
            "scrub-clock",
            "I05",
            ENGINE,
            "scrub::tests::out_of_range_clocks_allow_controls_without_dating_them",
        ),
        (
            "retained",
            "I06",
            ENGINE,
            "tests::check::retained_only_data_and_bitmap_replicas_are_observed",
        ),
        (
            "alerts",
            "I07 S06",
            SERVICE,
            "health::tests::alert::audiences::a_damage_alert_parks_everyone_and_wakes_administrators",
        ),
        (
            "pressure",
            "I08 S06",
            SERVICE,
            "tests::policy::a_full_pool_answers_no_space_and_recovers_after_normal_retention",
        ),
        (
            "quarantine",
            "I09",
            ENGINE,
            "allocator::quarantine_alloc::one_bad_block_in_a_hole_retires_the_whole_chunk_for_placement",
        ),
        (
            "conversion",
            "I10 C02",
            ENGINE,
            "protection::control::tests::each_control_and_policy_reversal_survives_cuts_as_one_change",
        ),
        (
            "notice",
            "I11 S06",
            SERVICE,
            "health::tests::loss::a_held_acknowledgement_does_not_force_an_unrelated_foreground_commit",
        ),
        (
            "rewind",
            "R03 S03 C02",
            ENGINE,
            "pool::recovery::tests::cuts_and_lost_replies_never_rearm_a_rewound_installation",
        ),
        (
            "provision",
            "R05 S07 C02",
            ENGINE,
            "pool::install::tests::a_cut_while_marking_a_fresh_pool_leaves_fresh_or_provisioned",
        ),
        (
            "reinstall",
            "R06 S08 C02",
            ENGINE,
            "pool::recovery::reinstall::tests::failed_flush_or_silent_loss_cannot_be_reported_as_verified",
        ),
        (
            "blank",
            "R06 S09 C02",
            ENGINE,
            "pool::recovery::blank::tests::refusal_before_writes_for_capacity_identity_schema_and_stale_review",
        ),
        (
            "publication",
            "C02",
            ENGINE,
            "tests::snapshot::recovery::crash_at_each_file_publication_step",
        ),
    ];
    let mut cases: Vec<_> = tests
        .into_iter()
        .map(|(name, rows, package, test)| Case {
            id: format!("host/{name}"),
            rows,
            action: Action::Test(package, test),
        })
        .collect();
    for (name, rows) in [
        ("smoke", "S10"),
        ("faults", "C01 C02"),
        ("endurance-24h", "C05"),
        ("endurance-72h", "C05"),
    ] {
        cases.push(Case {
            id: format!("host/{name}"),
            rows,
            action: Action::Workload(name),
        });
    }
    for guest in [Guest::X86, Guest::Arm] {
        for name in kura_boot::names() {
            let rows = match name {
                "normal-firstboot" | "normal-firstboot-cut" => "R05 S07",
                "graphical-install" => "R06 S09",
                "normal-noaccounts" => "R01 S02",
                "rescue-export" | "rescue-export-pool" => "R04 S04",
                "login-persist" => "I11 S06",
                _ => "R01 S01",
            };
            cases.push(Case {
                id: format!("{}/{name}", guest.name()),
                rows,
                action: Action::Boot(guest, name),
            });
        }
    }
    cases
}

pub(super) fn select(ids: &[String], permit: Option<&str>) -> Result<Vec<Case>, String> {
    if ids.is_empty() {
        return Err("name at least one case from kura-qualify list".into());
    }
    let mut choices = inventory();
    let mut selected = Vec::new();
    for id in ids {
        let i = choices
            .iter()
            .position(|c| &c.id == id)
            .ok_or("unknown or repeated case (use kura-qualify list)")?;
        selected.push(choices.swap_remove(i));
    }
    let held = selected.iter().find_map(Case::held);
    if held != permit || held.is_some() && selected.len() != 1 {
        return Err("held or out-of-scope run: campaigns require separate, exact authorization on the test machine".into());
    }
    Ok(selected)
}

/// Use the approved lane tables themselves. In particular, keep the
/// independent X lane visible when neither guest can establish it.
pub(super) fn matrix() -> String {
    let mut out = String::from("Qualification pending. Case passes are observations only.\n");
    for table in [
        include_str!(
            "../../../../docs/superpowers/plans/2026-12-17-sumi-kura-stage6-qualification.md"
        ),
        include_str!(
            "../../../../docs/superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md"
        ),
    ] {
        for line in table.lines() {
            let cells: Vec<_> = line.split('|').map(str::trim).collect();
            let Some(&id) = cells.get(1) else { continue };
            if !matches!(
                id.as_bytes(),
                [b'I' | b'R' | b'C' | b'S', b'0'..=b'9', b'0'..=b'9']
            ) {
                continue;
            }
            let status = if id.starts_with('C') {
                "held"
            } else {
                "pending"
            };
            out.push_str(&format!(
                "{id} {status} [{}]\n",
                cells[3].replace('G', "x86_64 aarch64")
            ));
        }
    }
    out
}
