# Sumi development workflow

These instructions apply to Codex sessions in this checkout. The main session coordinates the work. When assigned a subagent role, perform only that assignment, report to the coordinator and stop. Never delegate recursively or commit as a subagent.

## Start in the right checkout

- Confirm the repository root, branch, HEAD, worktree and existing changes. Stay in the assigned worktree. Protect user edits, other sessions' changes and the existing index.
- Read the user's requirements, the relevant milestone in `docs/superpowers/plans/`, the approved design in `docs/superpowers/specs/` and applicable rules in `docs/invariants.md`. Identify acceptance criteria, exclusions and shared interfaces. Flag conflicts and missing decisions.
- For questions and exploration, stay read-only. For implementation, work in small, reviewable increments. These instructions do not authorize a commit, merge or push.

## Assess documentation impact

Before every implementation milestone, including code-only and documentation-only work, follow this sequence from any starting directory.

1. Locate the assigned worktree with `git rev-parse --show-toplevel`. Read its root `AGENTS.md`, then `docs/AGENTS.md`. Identify affected readers across the six audiences and shared reference in `docs/README.md`. Explicitly read each affected `docs/<audience>/AGENTS.md` before editing, even when working outside docs. Repeat for newly discovered scope.
2. List affected pages, examples and figures. Check additions, changes, deletions and both paths of renames against declared sources and assess unmapped paths by hand. Update affected material with behavior changes. Follow the shared guidance for existing documents.
3. Recheck the actual diff. Report affected readers and paths, verification evidence and any gaps. For every omission, including a conclusion that no prose needs changing, explain what you checked and why. Track legacy gaps separately without blocking unrelated work. Do not mark a new subsystem complete while required topics are missing.

## Delegate implementation and verification

1. Give `sumi_implementer` a bounded task, acceptance criteria, owned paths and checks. Start with a failing regression test or a recorded baseline when applicable. Parallelize only independent work with disjoint ownership. Workers share the checkout. Keep shared protocol, dependency, image and runner changes under one owner.
2. Integrate and inspect the whole change. Ask `sumi_verifier` to validate the proposed result independently. Supply acceptance criteria and relevant test commands. The coordinator may implement directly for small changes or when delegation is unavailable. Verification and both reviews still apply before committing.
3. Use focused host tests first. Examples include `cargo test -p <crate>` and `cargo test --manifest-path user-std/Cargo.toml -p <crate> --lib`. Avoid `cargo test --workspace`. Follow the milestone's guest and architecture checks for affected behavior. Use disposable guest disks, isolated test accounts and separate output paths. Preserve personal Kura pools and local credentials. Record commands, target, results, skips and remaining risks. For documentation or configuration, validate the actual examples, syntax and discovery as applicable.

## Mandatory reviews before every commit

This applies to code, tests, documentation, configuration, fixes, amendments and merge commits. For operations that create commits automatically, arrange review before creating each commit. A fast-forward creates no commit.

### Choose the tier

Decide the tier from the actual diff before review. Record the tier and the reason in the session. When in doubt, choose Full. A reviewer that finds the candidate belongs in a higher tier blocks it, and it is reviewed again at that tier.

**Full tier.** Use it for any change that touches one of these:
- The on-disk format, or anything that writes, repairs, scrubs, rewinds, recovers or erases stored data.
- Security, privacy or permissions. That covers privd, policy, capabilities, credentials, who may see what, notices and alerts.
- A wire protocol or shared interface in `sumi-proto`, or kernel and user ABI.
- Boot, startup ordering, init, rescue or installation.
- A merge commit, or any commit that lands on `main`.
- A change that a previous review blocked for a correctness, safety or privacy reason, until it passes at this tier.

The Full tier needs three things:
1. A verifier pass from `sumi_verifier`, with the checks the milestone requires.
2. A fresh `sumi_spec_reviewer`, which must return **PASS**.
3. A separate fresh `sumi_quality_reviewer`, which must also return **PASS**.

**Standard tier.** Use it for code changes that touch none of the Full-tier areas. Examples: xtask tooling that never writes to a personal disk or pool, a UI layout or wording change, logging, refactors with no change in behaviour, test-only changes and documentation that changes behaviour.

The Standard tier needs two things:
1. A verifier pass.
2. One fresh combined reviewer. Give it the instructions of both `sumi_spec_reviewer` and `sumi_quality_reviewer`. It must return **PASS** on both counts.

**Light tier.** Use it only for these:
- A fix that touches only docs, comments, messages or test names, applied to a candidate that has already passed its own tier. The fix must change no code behaviour, no test logic and no requirement.
- Documentation-only changes that record decisions already made, such as owner rulings or status. They must not change any requirement or interface.

The Light tier needs one fresh combined reviewer, given the earlier verdicts and only the new diff. It checks that the change is accurate and changes nothing else. The checks needing to pass are those the changed files affect. For docs, that means the build and doc tests where they exist.

### Steps

1. Stage only the intended changes by explicit path or hunk. If unrelated staged work prevents isolating the candidate safely, pause for coordination. Inspect `git diff --cached --check` and `git diff --cached --stat`. Record the base commit (`git rev-parse HEAD`) and candidate tree (`git write-tree`). Include all intended parents for a merge and the complete replacement diff for an amendment.
2. Run the reviews the tier requires, each on that candidate tree. Give every reviewer:
   - the requirements, design and plan references;
   - the base, the candidate tree and the intended parents;
   - the scope, the tier and the verification evidence.
   Reviewers inspect the actual diff and return a verdict.
   - In the Full tier, obtain the spec **PASS** before the quality review, or run both side by side and resolve both.
   - The implementer, coordinator and verifier cannot substitute for an independent reviewer.
   - Keep reviewers read-only and separate from implementation.
3. Address findings at their source. What happens after a change:
   - **The code or behaviour changed:** repeat the affected checks and every review the tier requires.
   - **Only docs, comments or messages changed:** use the Light tier for that change, but only if the earlier tier passed.
   - **Only the base moved:** repeat the affected checks. Repeat the reviews if the move touched the same files or interfaces.
   - **Only the base moved, docs-only overlap:** a rebase may apply cleanly with each increment's own patch line-identical before and after, and overlap the new base only in documentation, sharing no code or interface. Then repeat the affected checks and have one fresh combined reviewer check the merged doc regions, at the Light tier. A conflict, or any shared code or interface, means the reviews are repeated at the candidate's tier.
4. Never count silence, missing evidence or a failed agent as approval. If a custom role is unavailable, give a fresh general agent its corresponding instructions from `.codex/agents/`. If independent review is unavailable or prohibited, report the gap and leave the work uncommitted.
5. Minor, non-blocking findings may be collected and fixed together in a later clean-up commit. That commit is reviewed at the tier its own diff calls for.
6. Record each reviewer's verdict, tier, candidate identity, outstanding nonblocking notes and test evidence in the session. Immediately before committing, recheck HEAD, parents and `git write-tree` against the approved candidate. Commit only that index, without automatic staging or path arguments. Verify the resulting tree and parents, and report discrepancies immediately. Do not silently amend or rewrite history.

Keep review notes outside the candidate unless they are themselves part of the reviewed change. Do not weaken tests, skip required checks, pick a lower tier to save time, or approve unresolved blockers to finish a milestone.
