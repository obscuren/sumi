# KuraFS: open owner questions after Stage 6 (2026-12-20)

**Answered 21 December 2026.** The questions and defaults below record the
handoff. Follow the [Stage 7 decisions](../specs/2026-12-21-sumi-kura-stage7-design.md#owner-decisions)
and [implementation plan](2026-12-21-sumi-kura-stage7-plan.md).
The original questions below are historical. The plan tracks implementation and verification.

| Original question | Disposition |
|---|---|
| A1, A1b | D03, D21 · One confirmed source action and a preview-specific rewind code |
| A2 | D01, D15, D19, D29 · Public checks and existing passwords for restricted actions |
| A3, A4 | D12, D04 · Keep the optional wait and add graphical fallback |
| A5, A6 | D02, D05, D08, D19, D30 · Menu export, disk and plan consents, private FAT32 warning |
| A7, A9 | D07 · Read-only check or cancellation on dirty FAT32 with agreeing copies |
| A8 | D06 · Verified resume or fresh export |
| A10, A11 | D09–D11, D34 · Preserve retention and the hold budget, deliver known alerts |
| A12, A13, A14 | D13, D14, D16 · First boot on new run disks, keep the password rule, include Edit on new desktops |
| A15 | Already settled by Stage 4 R83–R85 and invariant K10 |
| Part B | D20 · Keep consistent choices and flag conflicts |
| Remaining handoff work | D31 governs rewind. D32–D33 narrow installation. D22–D24 and D35 govern review and tests. |

Stage 6 was merged into main at `4c4dfb3d` on 2026-12-20, without guest
suites, by the owner's choice ("Merge without"). The work it leaves is in
the Stage 6 plan's last section, "Moved to Stage 7"
(`2026-12-17-sumi-kura-stage6-plan.md`). This file collects the questions
only the owner can answer, so that a new session can put them to the owner
and pick the work up from here.

Every question below is built on its default. A default stays in force
until the owner answers. Changing it later means changing the code and the
tests it names. "Plan" below means the Stage 6 plan, and line numbers are
those at `4c4dfb3d`.

## How to pick this up

1. Read "Moved to Stage 7" (plan, from line 6577) for the work list.
2. Put the questions in part A to the owner. Each says what it decides,
   the default and what waits on it.
3. Show the owner part B, the choices made without them, and ask which
   to change.
4. Record each answer in the plan, beside the question's source. Then
   update the code, the tests and `docs/invariants.md` (the entries named
   here).
5. Guest evidence is still owed for all of Stage 6 (plan, "Guest
   evidence owed"). Long or guest runs need the owner's go. The 6N
   campaigns run only on the owner's separate test machine, never on the
   development Mac.

## A. Open questions

### Recovery console (rescue)

**A1. May rescue write the pool, and how? (6J-7 ruling 1, "the write
window")**
- **Decides:** the trial-system action that owner ruling Q12 asks for
  ("plus a rescue action"), and 6L-5's rewind. Both need a writable pool,
  and K-R2 says rescue never writes it.
- **Options:**
  - **(a)** A rescue write session. Close the read-only pool and every
    tree connection, reopen `/dev/blk0` for writing, run the purge
    interlock, act, then reopen read-only. K-R2 is amended for exactly
    that window.
  - **(b)** A new engine call that writes only the installation record's
    copies, through a disk that admits writes to those extents alone.
  - **(c)** No rescue write: online `kura system keep`/`discard` plus the
    automatic fallback are enough. This reverses Q12's "plus a rescue
    action".
- **Default:** none of them is built. The menu shows the action disabled.
  The coordinating session recommends (a), built with 6L-5.
- **Waiting on it:** 6L-5 (the rewind) and the rescue keep/discard
  action.
- **Source:** plan line 1743.

**A1b. What code should the operator type to confirm a rewind? (6L-4
ruling 5, for 6L-5)**
- **Options:**
  - **Default:** the engine's `RewindToken::confirmation()` code. It names
    this preview (pool, record, newest root and target), so it changes
    whenever the preview changes. The menu shows the target's commit
    number, its `RootId` digest and the pool beside it.
  - **Alternative, for the owner:** keep 6J-2's `REWIND <pool short id>`
    and compare the token behind it. The operator recognises the pool,
    but the code does not name the preview.
- **Built so far:** `Confirm::rewind` takes only the engine's form
  (6J-7 unseen ruling 8). The confirmation screen itself is 6L-5's.
- **Source:** plan line 5020.

**A2. What may the passwordless recovery console read beyond public
state? (6J-7 unseen ruling 19, `sumi_rescue::ADMIN_READS`)**
- **Decides:** whether the console may show the administrator's health
  report, a damage check's result, and the rewind list and preview. The
  rewind preview names homes, commits and integrity findings.
- **Default:** no. The switch is off. Inspect, Check and Rewind are
  disabled with "Needs a recovery-read permission that is not built
  yet.", and `kura` in rescue runs only `status`.
- **Ways to change it:**
  - A "yes" from the owner flips `ADMIN_READS`, its pinning test
    `the_administrators_reads_wait_for_the_owner`, and `kura`'s
    `RESCUE_ONLY` text.
  - Or a narrow recovery-read permission is designed instead, the way
    owner ruling 20 names.
- **Cost of the default:** the recovery contract's "the menu runs
  diagnosis first" is not met (K-R5's gap).
- **Source:** plan line 1841; invariants K-R5.

**A3. Is a rescue start 5 s longer acceptable when no export disk is
attached? (6K-1 Q1)**
- **Background:** the rescue `kurafsd` keeps `/dev/blk1` as optional.
  When no export disk is attached, it waits 5 s for it.
- **Default:** accepted.
- **Alternative:** a `devd` "done matching" signal would end the wait
  early. It is not built.
- **Source:** plan line 3438; invariants K-R3's gap.

**A4. Should the graphical image get a recovery stage? (G1)**
- **Background:** only the console image has `etc/rescue.conf`, so a
  graphical install has three paths that never reach recovery:
  - no pool, or a broken system;
  - Shift held at boot;
  - the account service given up.
- **Default:** none. It is recorded as gap B14. Adding one is a design
  change that no step plans: the boot module, `init`'s hand-off from the
  desktop, the console over the splash.
- **Source:** plan line 5817; invariants B14.

### Export to a second disk (6K-6, built on defaults in 6K-6a)

**A5. May the recovery export copy files that not every account may
read, and with what extra confirmation? (6K-6 Q1)**
- **Default:** no. Public files only. Private folders and files are
  listed as skipped and never opened.
- **Source:** plan line 3762.
- **Known edge:** a public file under a folder that only uid or gid 90
  (the console's own identity) may search is still exported. It is
  listed under clean-up wave B in "Moved to Stage 7".

**A6. Should the K-R4/K-R5 amendment be accepted? (6K-6 Q2)**
- **The amendment:** the passwordless console may write the admitted
  export disk, through a confirmed session. It follows from owner ruling
  Q8 and 6K-5 ruling 2. Its text, at invariants K-R5's 6K-6a note:
  > runs nothing that writes the pool; its only write is an export to the
  > admitted export disk, after the console confirmed that disk; a Kura
  > export disk's leftovers may be settled when the plan is made, before
  > it is shown
- **Default:** built as proposed. It takes effect once the owner accepts
  it and the console sends it (6K-6c).
- **Source:** plan line 3765.

**A7. What should happen with a dirty FAT export disk whose copies agree?
(6K-6 Q3)**
- **Choices:** Cancel only, or "check an earlier export".
- **Default:** Cancel only.
- **Source:** plan line 3767.

**A8. Should re-running the same export resume it, through a derived job
id? (6K-6 Q4)**
- **Default:** yes. The id is derived from the job, so a rerun resumes.
- **Source:** plan line 3768.

**A9. May recovery resume writing to a dirty FAT volume whose FAT copies
agree? (6K-4 ruling 7)**
- **Default:** no. Such a volume is checked read-only and admitted for
  checking only (`CheckOnly`). The message says to format the volume and
  export again.
- **Source:** plan lines 2917 and 3041; invariants K-E1's gap.

### Pool behaviour

**A10. Should ordinary pools get the cross-kind space fix? (6K-4b)**
- **Background:** under pressure, only a Kura export destination may give
  up saved history for room (`Pool::give_history_for_room`, opt-in).
  On an ordinary pool, removing files can leave a write blocked until
  retained roots expire. The S3 test
  `a_full_pool_answers_no_space_and_recovers_after_normal_retention`
  exercises this case without changing the policy.
- **Default:** export destinations only.
- **Source:** plan line 2835.

**A11. Should every approval that binds a revision hold background
publication under the K-I2 budget? (H1)**
- **Default:** yes, all of them, not only maintenance approvals.
- **Cost:** health turns and the immediate damage alerts can wait up to
  120 s behind any administrator's approval box.
- **Source:** plan line 5832.

### Installation and accounts

**A12. Should `kura-image` make a first-boot disk by default? (6M-3 Q1)**
- **Background:** 6M-2 choice 17 promised first-boot disks, with seeding
  kept only for automated or disposable disks. `kura-image` makes the
  owner's run disk.
- **Default:** no. `kura-image` still seeds accounts, and `--first-boot`
  is optional.
- **Source:** plan line 6062; invariants K-R6.

**A13. Should the first administrator's password have a minimum length,
and `passwd` too? (6M-3 Q2)**
- **Default:** no new rule.
- **Source:** plan line 6065.

### Raised by the merge into main

**A14. Which disks should get Sumi Edit preinstalled?**
- **Background:** main's `aca0f966` preinstalled Edit on new interactive
  graphical disks on both architectures. Since Stage 6 (6F, 6J-1),
  interactive launches never make a disk. So today only a fresh x86_64
  disk from `cargo xtask desktop --login` gets Edit.
  - AArch64 makes no such disk.
  - `kura-image` disks carry no applications.
  - First-boot disks get no Edit.
- **Questions for the owner:**
  - Should the preinstall be restored on AArch64, or retired?
  - Should `kura-image` disks get Edit?
  - Should first-boot disks get Edit?
- **Default:** unchanged; existing disks can install Edit by hand
  (docs/desktop.md).
- **Source:** "Moved to Stage 7"; invariants K-R6.

### Carried from Stage 3, not re-checked against Stage 6

**A15. Who may read raw `/dev/blk0`? (Stage 3 ruling R81)**
- **Background:** raw `/dev/blk0` is reachable by every view that keeps
  `/dev` whole. Until this is ruled on, a compromised `ramfsd`,
  `devdemo`, `dispd`, `logind` or `privd` could read every hash and
  corrupt the pool.
- **Options:**
  - give `kurafsd` exclusive hold of `blk0`;
  - or narrow the `/dev` keeps and drop `devdemo`'s `blk0` read.
- **Source:** `2026-12-13-sumi-phase10-stage3-kurafsd.md` line 906. Check
  whether Stage 6's narrowing (K10 for `blk1`) changed it before asking.

## B. Choices made without the owner

Each list below was built into the code and tests. Any of them can
change. Show the owner the headings and ask which to revisit:

| Increment | Where in the plan (line) |
|---|---|
| 6J-5, rulings 1–7 (ruling 3, the Shift wait, is accepted) | 1494 |
| 6J-5b, rulings 8–13 | 1494 (same section) |
| 6J-6 | 1573 |
| 6J-6b | 1673 |
| 6J-7 (ruling 1 is A1, ruling 19 is A2) | 1734 |
| 6K-4 (ruling 7 is A9) | 2890 |
| 6K-5 (ruling 15: K-R2 says "never writes the pool", not "never writes blk0") | 2999 |
| 6K-4b | 3108 |
| 6K-1a | 3424 |
| 6K-1b, choices 1–11 (end-on-change for the export disk alone was the coordinator's direction, not an owner ruling) | 3591 |
| 6K-6a, choices 1–13 (choices 1–4 are A5–A8) | 3829 |
| 6L-3 | 4268 |
| 6L-3b | 4483 |
| 6L-2b | 4762 |
| 6L-4 | 4975 |
| 6M-1b | 5181 |
| 6M-2 (choice 17 is A12) | 5500 |
| 6G-R (G1 is A4, H1 is A11) | 5811 |
| 6M-3a | 5984 |
| 6M-3b-1 | 6220 |
| 6M-3b-2, rulings 24–32 | 6489 |

The owner's own answers so far are in "Owner rulings 2026-12-19 (6J–6M
questions)" (plan line 1428), and in the memory notes of the sessions that
asked them.

## Found in phase 12 (2026-12-22)

- **Open: on a pool opened read-only, one harmless open makes `SYNC` and a clean stop fail.** Opening an existing
  file with `CREATE` (as `>> file` in a shell does) succeeds and `Fs::with_room` counts it as a change, though nothing
  changed. `Fs::sync` and `Fs::close` then try a commit, which a read-only pool refuses, and answer `IO`. A host test
  showed the `IO`; by reading, a stop then logs `closing the pool failed` and `kurafsd` exits with 5. Nothing is lost,
  as nothing was written. Likely fix: `with_room` counts nothing on a read-only pool. Older than phase 12.
