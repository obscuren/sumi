//! The requests of `tell`, and how those of `security` are sent.
use super::*;
use crate::UNCLEAR;
use sumi_proto::app::{
    Instance, Intent,
    action::{ACTION, Body, Call, MAX, Message},
    control::{self, Open, ResultCode as Code},
    permissions::{Identity, RECORD, Record},
};
use sumi_proto::{Header, Status};

const NONE: Instance = Instance {
    session: 0,
    serial: 0,
};
pub(super) enum Said {
    /// With the number of the app that it is about.
    Code(Code, u64),
    Action(Instance, Body),
    Rights(Identity, Rights),
}
fn read(b: &[u8]) -> Option<(u64, Said)> {
    Some(match Header::decode(b).ok()?.ordinal {
        ACTION => {
            let m = Message::decode(b, 0).ok()?;
            (m.serial, Said::Action(m.target, m.body))
        }
        RECORD => {
            let r = Record::decode(b).ok()?;
            (r.serial, Said::Rights(r.identity, security::rights(&r)))
        }
        _ => {
            let a = control::Answer::decode(b).ok()?;
            (a.serial, Said::Code(a.result, a.instance))
        }
    })
}

impl<W: Wire> Talk<W> {
    /// None if nobody knows what came of it.
    pub(super) fn exchange(
        &mut self,
        encode: impl FnOnce(u64, &mut [u8]) -> Result<usize, Status>,
    ) -> io::Result<Option<Said>> {
        let mut b = vec![0; MAX];
        let n = encode(self.serial + 1, &mut b).map_err(|_| io::ErrorKind::InvalidInput)?;
        match self.ask(&b[..n], None, MAX, read)? {
            Got::Clear(said) => Ok(Some(said)),
            Got::Busy => Err(Refused(Code::Busy).into()),
            Got::Unclear => Ok(None),
        }
    }
    fn action(&mut self, target: Instance, body: Body) -> io::Result<Option<Said>> {
        self.exchange(|serial, b| {
            let m = Message {
                serial,
                target,
                body,
            };
            m.encode(b)
        })
    }
    /// The answer to a request that changes nothing was not clear.
    pub(super) fn lost<T>(&mut self) -> io::Result<T> {
        self.wire = None;
        Err(io::ErrorKind::NotConnected.into())
    }

    pub fn running(&mut self) -> io::Result<Vec<Running>> {
        let (mut all, mut last) = (Vec::new(), 0);
        loop {
            match self.action(NONE, Body::List(last))? {
                Some(Said::Code(Code::Stale, _)) => return Ok(all),
                Some(Said::Code(why, _)) => return Err(Refused(why).into()),
                Some(Said::Action(
                    target,
                    Body::Running {
                        directory,
                        home,
                        background,
                        ready,
                    },
                )) if target.serial > last => {
                    last = target.serial;
                    self.session = target.session;
                    let origin = if home { Origin::Home } else { Origin::System };
                    all.push(Running {
                        instance: target.serial,
                        place: Place { origin, directory },
                        background,
                        ready,
                    });
                }
                _ => break,
            }
        }
        self.lost()
    }

    /// The one running app that `t` means, and the name of its bundle.
    fn exact(&mut self, t: &Target) -> io::Result<(Instance, String)> {
        if let Target {
            app: Some(app),
            instance: Some(serial @ 1..),
        } = t
            && self.session != 0
        {
            // `appd` checks that these two fit.
            let session = self.session;
            let serial = *serial;
            return Ok((Instance { session, serial }, app.clone()));
        }
        let mut found = self.running()?.into_iter().filter(|r| t.fits(r));
        let Some(r) = found.next() else {
            return Err(Refused(Code::Stale).into());
        };
        if found.next().is_some() {
            return Err(Refused(Code::Ambiguous).into());
        }
        let target = Instance {
            session: self.session,
            serial: r.instance,
        };
        Ok((target, r.place.directory))
    }

    pub fn describe(&mut self, t: &Target) -> io::Result<Vec<Method>> {
        let (target, _) = self.exact(t)?;
        let mut all = Vec::new();
        for n in 0..=u16::MAX {
            match self.action(target, Body::Describe(n))? {
                Some(Said::Code(Code::Unsupported, _)) => return Ok(all),
                Some(Said::Code(why, _)) => return Err(Refused(why).into()),
                Some(Said::Action(i, Body::Description { method, label })) if i == target => {
                    all.push(Method {
                        name: method.name,
                        arguments: method.arguments,
                        result: method.result,
                        about: label,
                    });
                }
                _ => break,
            }
        }
        self.lost()
    }

    pub fn send(
        &mut self,
        t: &Target,
        action: &str,
        values: &[Value],
    ) -> io::Result<Option<Value>> {
        let (target, directory) = self.exact(t)?;
        let call = Call {
            name: action.into(),
            arguments: values.to_vec(),
        };
        match self.action(target, Body::Send { directory, call })? {
            Some(Said::Action(i, Body::Result(v))) if i == target => {
                Ok((v != Value::Unit).then_some(v))
            }
            said => Err(self.refused(said)),
        }
    }
    pub fn activate(&mut self, t: &Target) -> io::Result<()> {
        self.control(t, Intent::Reopen)
    }
    pub fn quit(&mut self, t: &Target) -> io::Result<()> {
        self.control(t, Intent::Quit)
    }
    fn control(&mut self, t: &Target, intent: Intent) -> io::Result<()> {
        let (target, directory) = self.exact(t)?;
        let said = self.exchange(|serial, b| {
            let q = Open {
                serial,
                target: target.serial,
                directory: &directory,
                intent,
            };
            q.encode(b)
        })?;
        match said {
            Some(Said::Code(Code::Handled, i)) if i == target.serial => Ok(()),
            said => Err(self.refused(said)),
        }
    }
    /// Why something was not done. A success that is not for this request says nothing.
    pub(super) fn refused(&mut self, said: Option<Said>) -> io::Error {
        match said {
            Some(Said::Code(code, _)) if !matches!(code, Code::Handled | Code::Reset) => {
                Refused(code).into()
            }
            _ => {
                self.wire = None;
                UNCLEAR.into()
            }
        }
    }
}
