//! Owner-only recovery requests (D19, D29). Planning and copying each
//! need a separate password. Never use a private login to authorize a
//! public tree handle or let the caller supply a uid or volume number.

use super::authority::{Owner, Plan, Principal};
use super::*;
use sumi_kurafs_serve::export::{Selection, SourceFault};

/// Bind every field in the canonical question except the transport
/// transaction ID. BeginRead carries an event and the repeated request is
/// a call. Separate the selection from a later Run and bind the actual
/// admission, even on a second consent for the same disk.
fn binding(msg: &[u8], destination: [u8; 32], generation: u64) -> [u8; 32] {
    let mut hash = blake3::Hasher::new_derive_key("org.sumi.kurafs.private.select.v1");
    hash.update(&destination);
    hash.update(&generation.to_le_bytes());
    hash.update(&msg[HEADER_LEN..]);
    *hash.finalize().as_bytes()
}

/// Run's consent includes the privacy acknowledgement and the review token.
/// The service already bound every file and path in the held selection.
/// Extend that binding with the exact consent. Never replace the reviewed
/// selection with data supplied in the confirmation.
fn copy_action(owner: Owner, mut plan: Plan, name: &str, msg: &[u8]) -> Action {
    let mut hash = blake3::Hasher::new_derive_key("org.sumi.kurafs.private.copy.v1");
    hash.update(&plan.selection);
    hash.update(&(name.len() as u64).to_le_bytes());
    hash.update(name.as_bytes());
    hash.update(&msg[HEADER_LEN..]);
    plan.selection = *hash.finalize().as_bytes();
    Action::Export(owner, plan)
}

/// A canonical private question. The hidden credential itself travels
/// only through the dedicated password channel. On Run the login comes
/// from the reviewed plan, never from a second caller-supplied path.
pub(in crate::rescue) struct Personal {
    pub(in crate::rescue) name: String,
    ask: ExportAsk,
}

impl<D: Disk + 'static> Served<RescueDisk<D>> {
    /// Resolve service facts without probing the account record, listing
    /// the home or revealing whether a name exists. Recompute the same
    /// binding when the password arrives on this connection.
    pub(in crate::rescue) fn question(
        &self,
        conn: u64,
        msg: &[u8],
    ) -> Option<(Action, Option<Personal>)> {
        if let Some(q) = action(msg) {
            return Some((q, None));
        }
        let ask = ExportAsk::decode(msg).ok()?;
        let (q, name) = match &ask {
            ExportAsk::Select { owner, .. } if sumi_accounts::files::valid_name(owner) => {
                let (destination, generation) = self.private_target(conn)?;
                (
                    Action::Choose(binding(msg, destination, generation)),
                    owner.clone(),
                )
            }
            ExportAsk::Run { token, privacy } => {
                let (login, uid, home, plan) = self.private_plan(conn, *token, *privacy)?;
                (
                    copy_action(Owner { uid, home }, plan, login, msg),
                    login.to_owned(),
                )
            }
            _ => return None,
        };
        Some((q, Some(Personal { name, ask })))
    }

    /// The verifier has checked this person's canonical home path in the
    /// private account record. Check the volume and owner independently.
    pub(in crate::rescue) fn verified_home(&mut self, login: &str, uid: u32) -> Option<Principal> {
        let home = Selection::owner_home(self.fs.pool_mut(), login, uid).ok()?;
        Some(Principal::Account(Owner { uid, home }))
    }

    /// Spend once, *before* walking private files or starting the job.
    /// The caller checks the verifier is live, supplies the current
    /// source and caller, and bounds the password exchange. Reopen the
    /// live root under the storage lock just as for detailed inspection.
    pub(in crate::rescue) fn personal_answer(
        &mut self,
        conn: u64,
        asker: Asker<'_>,
        current: Request,
        principal: Principal,
        msg: &[u8],
    ) -> Option<ExportAnswer>
    where
        D: Send,
    {
        let Principal::Account(owner) = principal else {
            return None;
        };
        let (action, personal) = self.question(conn, msg)?;
        let ask = personal?.ask;
        let current = Request {
            action,
            client: self.client(conn, asker.stamp)?,
            ..current
        }
        .resolved(principal)?;
        let action = self.authority.consume(
            asker.clock,
            current,
            Some(principal),
            std::convert::identity,
        )?;
        let source = current.source;
        let record = self.fs.pool().install_record();
        if !source.matches_pool(self.fs.pool())
            || !Pool::open(&mut self.view, Mode::ReadOnly)
                .is_ok_and(|fresh| source.matches_pool(&fresh) && fresh.install_record() == record)
        {
            self.authority.revoke();
            return None;
        }
        let identity = (owner.uid, owner.home);
        match (action, &ask) {
            (
                Action::Select(..),
                ExportAsk::Select {
                    owner: name, path, ..
                },
            ) => {
                let (dir, selection) = match Selection::for_owner(
                    self.fs.pool_mut(),
                    name,
                    owner.uid,
                    owner.home,
                    path,
                ) {
                    Ok(s) => s,
                    Err(SourceFault::SelectionTooLarge) => {
                        return Some(refused(
                            ExportRefusal::Source,
                            "This selection is too large. Choose a smaller folder.",
                        ));
                    }
                    Err(_) => return None,
                };
                Some(self.review_copy(conn, ask, asker, dir, selection, Some(identity)))
            }
            (Action::Export(..), ExportAsk::Run { token, privacy }) => {
                Some(self.run_export(conn, asker, *token, *privacy, Some(identity)))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded_question(ask: ExportAsk) -> Vec<u8> {
        let mut buf = vec![0; rescue::EXPORT_ASK_MAX];
        let n = ask.encode(&mut buf).unwrap();
        buf.truncate(n);
        buf
    }

    #[test]
    fn select_binds_every_field_and_the_same_destination_admission() {
        let select =
            |owner: &str, path: &str, target: &str, best_effort, skip_collisions, fresh| {
                encoded_question(ExportAsk::Select {
                    owner: owner.to_owned(),
                    path: path.to_owned(),
                    target: target.to_owned(),
                    best_effort,
                    skip_collisions,
                    fresh,
                })
            };
        let mut first = select("amy", "x", "y", false, false, false);
        let challenge = binding(&first, [2; 32], 3);
        set_txid(&mut first, 7).unwrap();
        assert_eq!(challenge, binding(&first, [2; 32], 3));
        assert_ne!(challenge, binding(&first, [8; 32], 3));
        assert_ne!(challenge, binding(&first, [2; 32], 4));
        for changed in [
            select("ann", "x", "y", false, false, false),
            select("amy", "z", "y", false, false, false),
            select("amy", "x", "z", false, false, false),
            select("amy", "x", "y", true, false, false),
            select("amy", "x", "y", false, true, false),
            select("amy", "x", "y", false, false, true),
        ] {
            assert_ne!(challenge, binding(&changed, [2; 32], 3));
        }
    }

    #[test]
    fn run_preserves_the_frozen_review_and_binds_the_exact_second_consent() {
        let run = |token, privacy| encoded_question(ExportAsk::Run { token, privacy });
        let owner = Owner {
            uid: 1000,
            home: [5; 16],
        };
        let plan = Plan {
            selection: [6; 32],
            destination: [7; 32],
            media_generation: 8,
            target: [9; 32],
            options: Default::default(),
            attempt: [10; 16],
        };
        let mut msg = run([1; 16], true);
        let expected = copy_action(owner, plan, "amy", &msg);
        set_txid(&mut msg, 15).unwrap();
        assert!(expected == copy_action(owner, plan, "amy", &msg));
        assert!(expected != copy_action(owner, plan, "ann", &msg));
        assert!(expected != copy_action(owner, plan, "amy", &run([2; 16], true)));
        assert!(expected != copy_action(owner, plan, "amy", &run([1; 16], false)));
        let changed = Plan {
            selection: [3; 32],
            ..plan
        };
        assert!(expected != copy_action(owner, changed, "amy", &msg));
    }
}
